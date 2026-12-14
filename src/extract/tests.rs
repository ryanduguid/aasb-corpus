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
    /// The page lists OCR was asked for, one per call.
    requested: std::cell::RefCell<Vec<Vec<u32>>>,
}
fn fake(pages: &[(&'static str, bool)], ocr: &[(u32, &'static str)]) -> Fake {
    Fake {
        pages: pages.to_vec(),
        ocr: ocr.to_vec(),
        during: |_| {},
        requested: std::cell::RefCell::default(),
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
    fn ocr(&self, _: &Path, pages: &[u32]) -> Result<Vec<(u32, String)>> {
        self.requested.borrow_mut().push(pages.to_vec());
        Ok(self
            .ocr
            .iter()
            .filter(|(page, _)| pages.contains(page))
            .map(|(page, text)| (*page, (*text).into()))
            .collect())
    }
}

fn read(path: &Path) -> String {
    fs::read_to_string(path).unwrap()
}

fn parse_json<T: serde::de::DeserializeOwned>(text: &str) -> T {
    let mut de = serde_json::Deserializer::from_str(text);
    let value = T::deserialize(&mut de).unwrap();
    de.end().unwrap();
    value
}

#[derive(Deserialize)]
struct RecordedFailure {
    filename: String,
    error: String,
}

#[derive(Deserialize)]
struct FailureReceipt {
    failures: Vec<RecordedFailure>,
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
fn native_libraries_load_only_from_absolute_paths_that_exist() {
    let here = Path::new(env!("CARGO_MANIFEST_DIR"));
    for path in [
        None,
        Some("Cargo.toml".into()),
        Some(here.join("missing.so")),
    ] {
        let error = library("ORT_DYLIB_PATH", path.clone()).unwrap_err();
        assert_eq!(
            error.to_string(),
            "ORT_DYLIB_PATH must be the absolute path of an existing library",
            "{path:?}"
        );
    }
    assert!(library("PDFIUM_LIB_PATH", Some(here.join("Cargo.toml"))).is_ok());
}

#[test]
fn blank_matches_python_strip() {
    assert!(blank(" \t\n\u{1c}\u{1f}\u{a0}"));
    assert!(!blank(" a "));
}

#[test]
fn the_recorded_version_is_the_locked_crate() {
    let lock = include_str!("../../Cargo.lock");
    let entry = format!("name = \"pdf-inspector\"\nversion = \"{EXTRACTOR_VERSION}\"\n");
    assert!(lock.replace("\r\n", "\n").contains(&entry));
}

#[test]
fn native_and_ocr_pages_are_written_as_the_python_extractor_wrote_them() {
    let same: &[u8] = b"Fabricated PDF bytes";
    let root = snapshot(&[("a.pdf", same, json!(3)), ("b.pdf", same, json!(3))]);
    let reader = fake(
        &[("one \"q\"\n\u{1}\u{e9}", false), ("", true), (" ", false)],
        &[(2, "two read by OCR")],
    );
    let summary = command(&root.0, &reader).unwrap();
    assert_eq!(
        summary,
        json!({"documents": 1, "pages": 3, "review_pages": 2})
    );
    // Only the flagged page, once: the duplicate copy is not read again.
    assert_eq!(*reader.requested.borrow(), [[2]]);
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
    let receipt: FailureReceipt =
        parse_json(&read(&root.0.join("extracted.partial/manifest.json")));
    assert_eq!(receipt.failures[0].filename, "a.pdf", "{reason}");
    let recorded = &receipt.failures[0].error;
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
    let skipped = fake(&[("one", true), ("two", false)], &[(2, "not requested")]);
    fails(|_| {}, &skipped, 2, "OCR omitted a requested page");
    assert_eq!(*skipped.requested.borrow(), [[1]]);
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
        "source filename must be a single relative filename"
    );
    assert!(!root.0.join("extracted.partial").exists());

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

#[test]
fn oversized_download_manifest_is_refused() {
    let root = snapshot(&[("a.pdf", b"Fabricated PDF bytes", json!(1))]);
    let path = root.0.join("source/manifest.json");
    let limit = usize::try_from(MAX_MANIFEST_BYTES).unwrap();
    fs::write(&path, vec![b' '; limit + 1]).unwrap();
    let error = command(&root.0, &fake(&[("one", false)], &[])).unwrap_err();
    assert_eq!(
        error.to_string(),
        format!("Download manifest exceeds {MAX_MANIFEST_BYTES} bytes")
    );
    assert!(!root.0.join("extracted.partial").exists());
}

#[test]
fn malformed_manifests_and_missing_entry_fields_are_refused() {
    for raw in [&b""[..], b"{not json", br#"{"files":[]} trailing"#] {
        assert!(parse_manifest(raw).is_err(), "{raw:?}");
    }
    let same: &[u8] = b"Fabricated PDF bytes";
    let sha = hash(same);
    for (entry, expected) in [
        (
            json!({"filename": "a.pdf", "sha256": sha, "page_count": -1}),
            "Download manifest page_count is not a positive integer: a.pdf",
        ),
        (
            json!({"filename": "a.pdf", "sha256": sha, "page_count": null}),
            "Download manifest page_count is not a positive integer: a.pdf",
        ),
        (
            json!({"filename": "a.pdf", "sha256": sha}),
            "Download manifest page_count is not a positive integer: a.pdf",
        ),
        (
            json!({"filename": "a.pdf", "page_count": 1}),
            "Download manifest is missing sha256: a.pdf",
        ),
        (
            json!({"filename": "a.pdf", "sha256": "", "page_count": 1}),
            "Download manifest is missing sha256: a.pdf",
        ),
    ] {
        let root = snapshot(&[("a.pdf", same, json!(1))]);
        fs::write(
            root.0.join("source/manifest.json"),
            json!({"files": [entry]}).to_string(),
        )
        .unwrap();
        let error = command(&root.0, &fake(&[("one", false)], &[])).unwrap_err();
        assert_eq!(error.to_string(), expected);
        assert!(!root.0.join("extracted.partial").exists());
    }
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
    out.extend(format!("trailer\n<< /Size 6 /Root 1 0 R >>\nstartxref\n{table}\n%%EOF\n").bytes());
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
    command(&root.0, &PdfInspector::from_env().unwrap()).unwrap();
    let pages = |name: &[u8]| -> Page {
        let folder = root.0.join("extracted").join(hash(name));
        parse_json(&read(&folder.join("pages.jsonl")))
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
