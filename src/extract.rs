//! `extract SNAPSHOT`: reads each source PDF once with pdf-inspector, runs offline OCR only
//! on the pages it flags, and stages `extracted.partial/` before renaming it to `extracted/`.
use super::{Result, file_hash, hash};
use aasb_corpus::Page;
use pdf_inspector::vision::{ModelDownloadPolicy, OcrPdfOptions, process_pdf_with_ocr};
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::Path;

/// The pdf-inspector release `Cargo.lock` holds; a test keeps the two equal.
const EXTRACTOR_VERSION: &str = "1.26.0";

/// One page as pdf-inspector's native reader returns it; `page` counts from 0.
pub(crate) struct Native {
    pub page: u32,
    pub markdown: String,
    pub needs_ocr: bool,
}

/// The 2 pdf-inspector calls, so tests can replace them.
pub(crate) trait Reader {
    fn native(&self, path: &Path) -> Result<Vec<Native>>;
    /// OCR of the 1-based `pages`, as (page, markdown) pairs.
    fn ocr(&self, path: &Path, pages: &[u32]) -> Result<Vec<(u32, String)>>;
}

pub(crate) struct PdfInspector;

impl Reader for PdfInspector {
    fn native(&self, path: &Path) -> Result<Vec<Native>> {
        let result = pdf_inspector::extract_pages_markdown(path, None)?;
        Ok(result
            .pages
            .into_iter()
            .map(|page| Native {
                page: page.page,
                markdown: page.markdown,
                needs_ocr: page.needs_ocr,
            })
            .collect())
    }

    fn ocr(&self, path: &Path, pages: &[u32]) -> Result<Vec<(u32, String)>> {
        // Offline models only, rendered at 200 DPI; 0.9 is the confidence below which
        // pdf-inspector recommends a hosted reader. OCR pages need review either way.
        let mut options = OcrPdfOptions::auto().page_numbers(pages.iter().copied());
        options.render.dpi = 200.0;
        options.hosted_recommendation_confidence = 0.9;
        options.ocr.model_downloads = ModelDownloadPolicy::Offline;
        let result = process_pdf_with_ocr(path, options)?;
        Ok(result
            .pages
            .into_iter()
            .map(|page| (page.page_number, page.markdown))
            .collect())
    }
}

#[derive(Serialize)]
struct Document {
    sha256: String,
    page_count: usize,
    pages_sha256: String,
}
#[derive(Serialize)]
struct Review {
    sha256: String,
    page: u32,
    reason: &'static str,
}
#[derive(Serialize)]
struct Failure {
    filename: String,
    error: String,
}
#[derive(Serialize)]
struct Receipt {
    schema_version: u32,
    extractor: &'static str,
    extractor_version: &'static str,
    source_manifest_sha256: String,
    documents: Vec<Document>,
    review_pages: Vec<Review>,
    failures: Vec<Failure>,
}

/// JSON with Python's default `", "` and `": "` separators, so a page line matches the bytes
/// the earlier Python extractor wrote.
struct Spaced;
impl serde_json::ser::Formatter for Spaced {
    fn begin_object_key<W: ?Sized + Write>(&mut self, out: &mut W, first: bool) -> io::Result<()> {
        if first { Ok(()) } else { out.write_all(b", ") }
    }
    fn begin_object_value<W: ?Sized + Write>(&mut self, out: &mut W) -> io::Result<()> {
        out.write_all(b": ")
    }
}

/// A manifest filename that names one file inside `source/`.
fn safe_file(name: Option<&str>) -> Result<&str> {
    match name {
        Some(name) if !matches!(name, "" | "." | "..") && !name.contains([':', '/', '\\']) => {
            Ok(name)
        }
        _ => Err("Manifest filename must be a single filename".into()),
    }
}

/// Adapted completeness invariant from fadden/extract.py::check_chunks_complete.
fn check_pages(pages: &[Page], expected: u64) -> Result<()> {
    if pages
        .iter()
        .map(|page| u64::from(page.page))
        .eq(1..=expected)
    {
        Ok(())
    } else {
        Err("Extraction omitted, repeated or reordered a PDF page".into())
    }
}

/// True when `text` is empty after Python's `str.strip()`, which also strips U+001C to U+001F.
fn blank(text: &str) -> bool {
    text.chars()
        .all(|c| c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c))
}

fn create(path: &Path) -> Result<File> {
    Ok(File::options().write(true).create_new(true).open(path)?)
}

/// Reads every page natively, then OCRs the pages pdf-inspector flags; also returns how many
/// pages went to OCR.
fn read_pages(reader: &impl Reader, path: &Path, expected: u64) -> Result<(Vec<Page>, usize)> {
    let mut pages: Vec<Page> = reader
        .native(path)?
        .into_iter()
        .map(|page| Page {
            page: page.page + 1,
            text: page.markdown,
            provenance: "native".into(),
            needs_review: page.needs_ocr,
        })
        .collect();
    check_pages(&pages, expected)?;
    let needs_ocr: Vec<u32> = pages
        .iter()
        .filter(|page| page.needs_review)
        .map(|page| page.page)
        .collect();
    if !needs_ocr.is_empty() {
        let mut recovered: HashMap<u32, String> =
            reader.ocr(path, &needs_ocr)?.into_iter().collect();
        // OCR pages keep needs_review even when the engine reports high confidence.
        for page in pages.iter_mut().filter(|page| page.needs_review) {
            page.text = recovered
                .remove(&page.page)
                .ok_or("OCR omitted a requested page")?;
            page.provenance = "ocr".into();
        }
    }
    for page in &mut pages {
        page.needs_review |= blank(&page.text);
    }
    Ok((pages, needs_ocr.len()))
}

/// Writes `pages.jsonl` and `document.md` into a new `folder`; returns the digest of
/// `pages.jsonl`.
fn write_pages(folder: &Path, pages: &[Page]) -> Result<String> {
    fs::create_dir(folder)?;
    let page_file = folder.join("pages.jsonl");
    let mut lines = io::BufWriter::new(create(&page_file)?);
    let mut markdown = String::new();
    for page in pages {
        page.serialize(&mut serde_json::Serializer::with_formatter(
            &mut lines, Spaced,
        ))?;
        lines.write_all(b"\n")?;
        markdown += &format!("<!-- PDF page {} -->\n\n{}\n\n", page.page, page.text);
    }
    lines.flush()?;
    create(&folder.join("document.md"))?.write_all(markdown.as_bytes())?;
    file_hash(&page_file)
}

/// Extracts one source file into `stage/<sha>/`; `None` for a copy already extracted.
fn document(
    reader: &impl Reader,
    path: &Path,
    entry: &Value,
    stage: &Path,
    done: &HashSet<String>,
) -> Result<Option<(Document, Vec<Review>, usize)>> {
    let sha = file_hash(path)?;
    if entry["sha256"].as_str() != Some(sha.as_str()) {
        return Err("Source SHA-256 differs from the download manifest".into());
    }
    if done.contains(&sha) {
        return Ok(None);
    }
    let expected = entry["page_count"].as_u64().unwrap_or_default();
    let (pages, ocr_pages) = read_pages(reader, path, expected)?;
    if file_hash(path)? != sha {
        return Err("Source changed during extraction".into());
    }
    let pages_sha256 = write_pages(&stage.join(&sha), &pages)?;
    let review = pages
        .iter()
        .filter(|page| page.needs_review)
        .map(|page| Review {
            sha256: sha.clone(),
            page: page.page,
            reason: if page.provenance == "ocr" {
                "OCR"
            } else {
                "empty native text"
            },
        })
        .collect();
    let row = Document {
        sha256: sha,
        page_count: pages.len(),
        pages_sha256,
    };
    Ok(Some((row, review, ocr_pages)))
}

/// Refuses a download manifest whose page counts are not positive integers or disagree for
/// one SHA-256, before anything is written.
fn check_counts(manifest: &Value) -> Result<&Vec<Value>> {
    let files = manifest["files"]
        .as_array()
        .ok_or("Download manifest has no files list")?;
    let mut counts = HashMap::new();
    for entry in files {
        let name = entry["filename"].as_str().unwrap_or_default();
        let count = entry["page_count"]
            .as_u64()
            .filter(|count| *count >= 1)
            .ok_or(format!(
                "Download manifest page_count is not a positive integer: {name}"
            ))?;
        if *counts.entry(&entry["sha256"]).or_insert(count) != count {
            return Err(
                format!("Download manifest page_count conflicts for one SHA-256: {name}").into(),
            );
        }
    }
    Ok(files)
}

/// Extracts every source PDF of the snapshot at `root`. A failed document leaves
/// `extracted.partial/` and its manifest for inspection and promotes nothing.
pub(crate) fn command(root: &Path, reader: &impl Reader) -> Result<Value> {
    let source = root.join("source");
    let manifest_bytes = fs::read(source.join("manifest.json"))?;
    let manifest: Value = serde_json::from_slice(&manifest_bytes)?;
    let finished = root.join("extracted");
    let stage = root.join("extracted.partial");
    if finished.exists() || stage.exists() {
        return Err("Extraction destination already exists; choose a new snapshot".into());
    }
    let files = check_counts(&manifest)?;
    fs::create_dir(&stage)?;
    let mut done = HashSet::new();
    let mut documents = Vec::new();
    let mut review_pages = Vec::new();
    let mut failures = Vec::new();
    for entry in files {
        let name = safe_file(entry["filename"].as_str())?;
        match document(reader, &source.join(name), entry, &stage, &done) {
            Ok(Some((row, review, ocr_pages))) => {
                done.insert(row.sha256.clone());
                println!(
                    "{}",
                    json!({"completed": done.len(), "filename": name, "pages": row.page_count, "ocr_pages": ocr_pages})
                );
                documents.push(row);
                review_pages.extend(review);
            }
            Ok(None) => {}
            Err(error) => failures.push(Failure {
                filename: name.into(),
                error: error.to_string(),
            }),
        }
    }
    let manifest_sha = hash(&manifest_bytes);
    if file_hash(&source.join("manifest.json"))? != manifest_sha {
        return Err("Source manifest changed during extraction".into());
    }
    let receipt = Receipt {
        schema_version: 1,
        extractor: "pdf-inspector",
        extractor_version: EXTRACTOR_VERSION,
        source_manifest_sha256: manifest_sha,
        documents,
        review_pages,
        failures,
    };
    finish(&stage, &finished, &receipt)
}

/// Writes the extraction manifest into the stage, then promotes the stage unless a document
/// failed.
fn finish(stage: &Path, finished: &Path, receipt: &Receipt) -> Result<Value> {
    let mut out = create(&stage.join("manifest.json"))?;
    serde_json::to_writer_pretty(&mut out, receipt)?;
    out.write_all(b"\n")?;
    out.sync_all()?;
    if !receipt.failures.is_empty() {
        let failed = receipt.failures.len();
        return Err(format!(
            "{failed} documents failed; retained extracted.partial for inspection"
        )
        .into());
    }
    fs::rename(stage, finished)?;
    Ok(json!({"documents": receipt.documents.len(),
        "pages": receipt.documents.iter().map(|row| row.page_count).sum::<usize>(),
        "review_pages": receipt.review_pages.len()}))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A snapshot folder under `target/test-data`, removed when the test finishes.
    struct Folder(std::path::PathBuf);
    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    /// Writes source files and their download manifest; `files` holds (name, bytes, pages).
    fn snapshot(files: &[(&str, &[u8], Value)]) -> Folder {
        static COUNT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let count = COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("target/test-data")
            .join(format!("extract-{}-{count}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("source")).unwrap();
        let entries: Vec<Value> = files
            .iter()
            .map(|(name, content, pages)| {
                fs::write(root.join("source").join(name), content).unwrap();
                json!({"filename": name, "sha256": hash(content), "page_count": pages})
            })
            .collect();
        fs::write(
            root.join("source/manifest.json"),
            json!({"files": entries}).to_string(),
        )
        .unwrap();
        Folder(root)
    }

    /// Fabricated pdf-inspector results: (markdown, needs_ocr) for each page, then OCR pages.
    struct Fake {
        pages: Vec<(&'static str, bool)>,
        ocr: Vec<(u32, &'static str)>,
        /// Runs inside the native read, to change files mid-extraction.
        during: fn(&Path),
    }
    fn fake(pages: &[(&'static str, bool)], ocr: &[(u32, &'static str)]) -> Fake {
        Fake {
            pages: pages.to_vec(),
            ocr: ocr.to_vec(),
            during: |_| {},
        }
    }
    impl Reader for Fake {
        fn native(&self, path: &Path) -> Result<Vec<Native>> {
            (self.during)(path);
            if self.pages.is_empty() {
                return Err("fabricated reader failure".into());
            }
            Ok((0..)
                .zip(&self.pages)
                .map(|(page, (text, needs_ocr))| Native {
                    page,
                    markdown: (*text).into(),
                    needs_ocr: *needs_ocr,
                })
                .collect())
        }
        fn ocr(&self, _: &Path, _: &[u32]) -> Result<Vec<(u32, String)>> {
            Ok(self
                .ocr
                .iter()
                .map(|(page, text)| (*page, (*text).into()))
                .collect())
        }
    }

    fn read(path: &Path) -> String {
        fs::read_to_string(path).unwrap()
    }

    #[test]
    fn every_printed_page_must_be_present_once_in_order() {
        let pages = |numbers: &[u32]| -> Vec<Page> {
            numbers
                .iter()
                .map(|page| Page {
                    page: *page,
                    text: String::new(),
                    provenance: String::new(),
                    needs_review: false,
                })
                .collect()
        };
        assert!(check_pages(&pages(&[1, 2]), 2).is_ok());
        for wrong in [&[1][..], &[1, 1], &[2, 1], &[0, 1], &[1, 2, 3]] {
            assert!(check_pages(&pages(wrong), 2).is_err(), "{wrong:?}");
        }
    }

    #[test]
    fn manifest_paths_cannot_select_another_folder() {
        for value in [
            "",
            ".",
            "..",
            "C:foo",
            "../other.pdf",
            "a/b.pdf",
            "a\\b.pdf",
        ] {
            assert!(safe_file(Some(value)).is_err(), "{value}");
        }
        assert!(safe_file(None).is_err());
        assert_eq!(safe_file(Some("001-source.pdf")).unwrap(), "001-source.pdf");
    }

    #[test]
    fn blank_matches_python_strip() {
        assert!(blank(" \t\n\u{1c}\u{1f}\u{a0}"));
        assert!(!blank(" a "));
    }

    #[test]
    fn the_recorded_version_is_the_locked_crate() {
        let lock = include_str!("../Cargo.lock");
        let entry = format!("name = \"pdf-inspector\"\nversion = \"{EXTRACTOR_VERSION}\"\n");
        assert!(lock.replace("\r\n", "\n").contains(&entry));
    }

    #[test]
    fn native_and_ocr_pages_are_written_as_the_python_extractor_wrote_them() {
        let same: &[u8] = b"Fabricated PDF bytes";
        let root = snapshot(&[("a.pdf", same, json!(3)), ("b.pdf", same, json!(3))]);
        let reader = fake(
            &[("one \"q\"\n\u{1}\u{e9}", false), ("", true), (" ", false)],
            &[(2, "two read by OCR"), (9, "unrequested")],
        );
        let summary = command(&root.0, &reader).unwrap();
        assert_eq!(
            summary,
            json!({"documents": 1, "pages": 3, "review_pages": 2})
        );
        let sha = hash(same);
        let folder = root.0.join("extracted").join(&sha);
        let pages = read(&folder.join("pages.jsonl"));
        assert_eq!(
            pages,
            concat!(
                "{\"page\": 1, \"text\": \"one \\\"q\\\"\\n\\u0001\u{e9}\", \"provenance\": \"native\", \"needs_review\": false}\n",
                "{\"page\": 2, \"text\": \"two read by OCR\", \"provenance\": \"ocr\", \"needs_review\": true}\n",
                "{\"page\": 3, \"text\": \" \", \"provenance\": \"native\", \"needs_review\": true}\n",
            )
        );
        assert_eq!(
            read(&folder.join("document.md")),
            "<!-- PDF page 1 -->\n\none \"q\"\n\u{1}\u{e9}\n\n<!-- PDF page 2 -->\n\ntwo read by OCR\n\n<!-- PDF page 3 -->\n\n \n\n"
        );
        let manifest = hash(&fs::read(root.0.join("source/manifest.json")).unwrap());
        let review = |page, reason| {
            format!(
                "    {{\n      \"sha256\": \"{sha}\",\n      \"page\": {page},\n      \"reason\": \"{reason}\"\n    }}"
            )
        };
        assert_eq!(
            read(&root.0.join("extracted/manifest.json")),
            format!(
                "{{\n  \"schema_version\": 1,\n  \"extractor\": \"pdf-inspector\",\n  \"extractor_version\": \"{EXTRACTOR_VERSION}\",\n  \"source_manifest_sha256\": \"{manifest}\",\n  \"documents\": [\n    {{\n      \"sha256\": \"{sha}\",\n      \"page_count\": 3,\n      \"pages_sha256\": \"{}\"\n    }}\n  ],\n  \"review_pages\": [\n{},\n{}\n  ],\n  \"failures\": []\n}}\n",
                hash(pages.as_bytes()),
                review(2, "OCR"),
                review(3, "empty native text"),
            )
        );
        assert!(!root.0.join("extracted.partial").exists());
        let again = command(&root.0, &reader).unwrap_err().to_string();
        assert_eq!(
            again,
            "Extraction destination already exists; choose a new snapshot"
        );
    }

    /// Extracts a one-file snapshot of `pages` pages that `damage` alters first, and checks
    /// that the document's failure names `reason` and nothing is promoted.
    fn fails(damage: fn(&Path), reader: &Fake, pages: u64, reason: &str) {
        let root = snapshot(&[("a.pdf", b"Fabricated PDF bytes", json!(pages))]);
        damage(&root.0);
        let error = command(&root.0, reader).unwrap_err().to_string();
        assert_eq!(
            error, "1 documents failed; retained extracted.partial for inspection",
            "{reason}"
        );
        assert!(!root.0.join("extracted").exists(), "{reason}");
        let receipt: Value =
            serde_json::from_str(&read(&root.0.join("extracted.partial/manifest.json"))).unwrap();
        assert_eq!(receipt["failures"][0]["filename"], "a.pdf", "{reason}");
        let recorded = receipt["failures"][0]["error"].as_str().unwrap();
        assert!(recorded.contains(reason), "{reason}: {recorded}");
    }

    #[test]
    fn a_failed_document_keeps_the_partial_extraction_and_promotes_nothing() {
        let one = fake(&[("one", false)], &[]);
        let not_the_manifests = |root: &Path| fs::write(root.join("source/a.pdf"), b"x").unwrap();
        fails(not_the_manifests, &one, 1, "Source SHA-256 differs");
        let missing = |root: &Path| fs::remove_file(root.join("source/a.pdf")).unwrap();
        fails(missing, &one, 1, "(os error 2)");
        fails(|_| {}, &one, 2, "omitted, repeated or reordered");
        let skipped = fake(&[("one", true), ("two", false)], &[]);
        fails(|_| {}, &skipped, 2, "OCR omitted a requested page");
        let mut changes = fake(&[("one", false)], &[]);
        changes.during = |path| fs::write(path, b"Changed while reading").unwrap();
        fails(|_| {}, &changes, 1, "Source changed during extraction");
        fails(|_| {}, &fake(&[], &[]), 1, "fabricated reader failure");
    }

    #[test]
    fn invalid_page_counts_unsafe_names_and_manifest_changes_are_refused() {
        let same: &[u8] = b"Fabricated PDF bytes";
        for bad in [json!(0), json!(true), json!("1"), json!(1.0)] {
            let root = snapshot(&[("a.pdf", same, bad.clone())]);
            let error = command(&root.0, &fake(&[("one", false)], &[])).unwrap_err();
            assert_eq!(
                error.to_string(),
                "Download manifest page_count is not a positive integer: a.pdf",
                "{bad}"
            );
            assert!(!root.0.join("extracted.partial").exists());
        }
        let root = snapshot(&[("a.pdf", same, json!(1)), ("b.pdf", same, json!(2))]);
        let error = command(&root.0, &fake(&[("one", false)], &[])).unwrap_err();
        assert_eq!(
            error.to_string(),
            "Download manifest page_count conflicts for one SHA-256: b.pdf"
        );
        assert!(!root.0.join("extracted.partial").exists());

        let root = snapshot(&[("a.pdf", same, json!(1))]);
        fs::write(root.0.join("source/manifest.json"), "{\"files\":{}}").unwrap();
        let error = command(&root.0, &fake(&[], &[])).unwrap_err();
        assert_eq!(error.to_string(), "Download manifest has no files list");

        let root = snapshot(&[("a.pdf", same, json!(1))]);
        let entry = json!({"filename": "../a.pdf", "sha256": hash(same), "page_count": 1});
        fs::write(
            root.0.join("source/manifest.json"),
            json!({"files": [entry]}).to_string(),
        )
        .unwrap();
        let error = command(&root.0, &fake(&[("one", false)], &[])).unwrap_err();
        assert_eq!(
            error.to_string(),
            "Manifest filename must be a single filename"
        );
        assert!(!root.0.join("extracted.partial/manifest.json").exists());

        let root = snapshot(&[("a.pdf", same, json!(1))]);
        let mut changes = fake(&[("one", false)], &[]);
        changes.during = |path| {
            fs::write(path.with_file_name("manifest.json"), "{\"files\":[]}").unwrap();
        };
        let error = command(&root.0, &changes).unwrap_err();
        assert_eq!(
            error.to_string(),
            "Source manifest changed during extraction"
        );
        assert!(!root.0.join("extracted").exists());
        assert!(!root.0.join("extracted.partial/manifest.json").exists());
    }

    /// A one-page PDF of `width` by `height` points whose page draws `content` with
    /// `resources`; object 5 is `resource`.
    fn pdf(width: u32, height: u32, resources: &str, content: &[u8], resource: Vec<u8>) -> Vec<u8> {
        let stream = |dict: &str, data: &[u8]| {
            let mut out = format!("<< {dict} /Length {} >>\nstream\n", data.len()).into_bytes();
            out.extend(data);
            out.extend(b"\nendstream");
            out
        };
        let objects = [
            b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
            b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
            format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {width} {height}] /Resources << {resources} >> /Contents 4 0 R >>").into_bytes(),
            stream("", content),
            if resource.starts_with(b"<<") { resource } else { stream(
                &format!("/Type /XObject /Subtype /Image /Width {} /Height {} /ColorSpace /DeviceGray /BitsPerComponent 8", width * 25 / 9, height * 25 / 9),
                &resource) },
        ];
        let mut out = b"%PDF-1.4\n".to_vec();
        let mut offsets = Vec::new();
        for (number, body) in (1..).zip(&objects) {
            offsets.push(out.len());
            out.extend(format!("{number} 0 obj\n").bytes());
            out.extend(body);
            out.extend(b"\nendobj\n");
        }
        let table = out.len();
        out.extend(b"xref\n0 6\n0000000000 65535 f \n");
        for offset in offsets {
            out.extend(format!("{offset:010} 00000 n \n").bytes());
        }
        out.extend(
            format!("trailer\n<< /Size 6 /Root 1 0 R >>\nstartxref\n{table}\n%%EOF\n").bytes(),
        );
        out
    }

    /// The real adapter on a generated native PDF and an image-only render of it. Needs
    /// PDFium, ONNX Runtime and the OCR models, which CI fetches by digest on Linux x64.
    #[test]
    #[cfg_attr(
        not(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu")),
        ignore = "needs the OCR runtime"
    )]
    fn the_adapter_reads_native_text_and_ocrs_an_image_only_page() {
        let words = "Lease liability at commencement";
        let native = pdf(
            612,
            216,
            "/Font << /F1 5 0 R >>",
            format!("BT /F1 28 Tf 72 100 Td ({words}) Tj ET").as_bytes(),
            b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_vec(),
        );
        let scan = scan_of(&native);
        let root = snapshot(&[
            ("native.pdf", &native, json!(1)),
            ("scan.pdf", &scan, json!(1)),
        ]);
        command(&root.0, &PdfInspector).unwrap();
        let pages = |name: &[u8]| -> Page {
            let folder = root.0.join("extracted").join(hash(name));
            serde_json::from_str(&read(&folder.join("pages.jsonl"))).unwrap()
        };
        let native = pages(&native);
        assert_eq!(
            (native.provenance.as_str(), native.needs_review),
            ("native", false)
        );
        assert!(native.text.contains(words), "{}", native.text);
        let scan = pages(&scan);
        assert_eq!((scan.provenance.as_str(), scan.needs_review), ("ocr", true));
        assert!(scan.text.contains("liability"), "{}", scan.text);
    }

    /// An image-only PDF of the 612 by 216 point page `native`, rendered by PDFium at 200 DPI.
    fn scan_of(native: &[u8]) -> Vec<u8> {
        use pdf_inspector::vision::{PdfiumRenderer, RenderOptions, RenderPixelFormat};
        let rendered = PdfiumRenderer::load()
            .unwrap()
            .render_pages(
                native,
                &[1],
                None,
                &RenderOptions::new()
                    .dpi(200.0)
                    .pixel_format(RenderPixelFormat::Gray8),
            )
            .unwrap()
            .remove(0);
        let width = rendered.width() as usize;
        let pixels: Vec<u8> = rendered
            .pixels()
            .chunks(rendered.stride())
            .flat_map(|row| &row[..width])
            .copied()
            .collect();
        pdf(
            612,
            216,
            "/XObject << /Im1 5 0 R >>",
            b"q 612 0 0 216 0 0 cm /Im1 Do Q",
            pixels,
        )
    }
}
