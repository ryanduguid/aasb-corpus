//! `extract SNAPSHOT`: reads each source PDF once with pdf-inspector, runs offline OCR only
//! on the pages it flags, and stages `extracted.partial/` before renaming it to `extracted/`.
use super::{Document, Result, file_hash, filename, hash};
use aasb_corpus::Page;
use pdf_inspector::vision::{ModelDownloadPolicy, OcrPdfOptions, process_pdf_with_ocr};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

/// The pdf-inspector release `Cargo.lock` holds; a test keeps the two equal.
const EXTRACTOR_VERSION: &str = "1.26.0";
/// Upper bound for `source/manifest.json` so an oversized manifest cannot exhaust memory.
const MAX_MANIFEST_BYTES: u64 = 16 * 1024 * 1024;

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

impl PdfInspector {
    /// Refuses to start unless both native libraries are named by absolute path, so neither
    /// loads from the working directory or the loader's search path.
    pub(crate) fn from_env() -> Result<Self> {
        for name in ["PDFIUM_LIB_PATH", "ORT_DYLIB_PATH"] {
            library(name, std::env::var_os(name).map(PathBuf::from))?;
        }
        Ok(Self)
    }
}

fn library(name: &str, path: Option<PathBuf>) -> Result<()> {
    match path {
        Some(path) if path.is_absolute() && path.exists() => Ok(()),
        _ => Err(format!("{name} must be the absolute path of an existing library").into()),
    }
}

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

#[derive(Deserialize)]
#[serde(untagged)]
enum PageCount {
    Integer(u64),
    Invalid(serde::de::IgnoredAny),
}

#[derive(Deserialize)]
struct ManifestEntry {
    #[serde(default)]
    filename: String,
    #[serde(default)]
    sha256: Option<String>,
    page_count: Option<PageCount>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum ManifestFiles {
    List(Vec<ManifestEntry>),
    Invalid(serde::de::IgnoredAny),
}

#[derive(Deserialize)]
struct SourceManifest {
    files: Option<ManifestFiles>,
}

struct ValidatedEntry<'a> {
    filename: &'a str,
    sha256: &'a str,
    page_count: u64,
}

fn read_bounded(path: &Path, limit: u64) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    File::open(path)?.take(limit + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err(format!("Download manifest exceeds {limit} bytes").into());
    }
    Ok(bytes)
}

fn parse_manifest(bytes: &[u8]) -> Result<SourceManifest> {
    let mut de = serde_json::Deserializer::from_slice(bytes);
    let manifest = SourceManifest::deserialize(&mut de)?;
    de.end()?;
    Ok(manifest)
}

/// Extracts one source file into `stage/<sha>/`; `None` for a copy already extracted.
fn document(
    reader: &impl Reader,
    path: &Path,
    entry: &ValidatedEntry<'_>,
    stage: &Path,
    done: &HashSet<String>,
) -> Result<Option<(Document, Vec<Review>, usize)>> {
    let sha = file_hash(path)?;
    if entry.sha256 != sha {
        return Err("Source SHA-256 differs from the download manifest".into());
    }
    if done.contains(&sha) {
        return Ok(None);
    }
    let (pages, ocr_pages) = read_pages(reader, path, entry.page_count)?;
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
        page_count: u32::try_from(pages.len())?,
        pages_sha256,
    };
    Ok(Some((row, review, ocr_pages)))
}

/// Refuses a download manifest whose filenames, digests or page counts are invalid or
/// disagree for one SHA-256, before anything is written.
fn check_counts(manifest: &SourceManifest) -> Result<Vec<ValidatedEntry<'_>>> {
    let Some(ManifestFiles::List(files)) = &manifest.files else {
        return Err("Download manifest has no files list".into());
    };
    let mut counts = HashMap::new();
    let mut validated = Vec::with_capacity(files.len());
    for entry in files {
        let name = filename(entry.filename.as_str())?;
        let sha256 = entry
            .sha256
            .as_deref()
            .filter(|sha| !sha.is_empty())
            .ok_or_else(|| format!("Download manifest is missing sha256: {name}"))?;
        let count = match entry.page_count {
            Some(PageCount::Integer(count)) if count >= 1 => count,
            _ => {
                return Err(format!(
                    "Download manifest page_count is not a positive integer: {name}"
                )
                .into());
            }
        };
        if *counts.entry(sha256).or_insert(count) != count {
            return Err(
                format!("Download manifest page_count conflicts for one SHA-256: {name}").into(),
            );
        }
        validated.push(ValidatedEntry {
            filename: name,
            sha256,
            page_count: count,
        });
    }
    Ok(validated)
}

/// Extracts every source PDF of the snapshot at `root`. A failed document leaves
/// `extracted.partial/` and its manifest for inspection and promotes nothing.
pub(crate) fn command(root: &Path, reader: &impl Reader) -> Result<Value> {
    let source = root.join("source");
    let manifest_path = source.join("manifest.json");
    let manifest_bytes = read_bounded(&manifest_path, MAX_MANIFEST_BYTES)?;
    let manifest = parse_manifest(&manifest_bytes)?;
    let (finished, stage) = (root.join("extracted"), root.join("extracted.partial"));
    if finished.exists() || stage.exists() {
        return Err("Extraction destination already exists; choose a new snapshot".into());
    }
    let files = check_counts(&manifest)?;
    fs::create_dir(&stage)?;
    let mut done = HashSet::new();
    let (mut documents, mut review_pages, mut failures) = (Vec::new(), Vec::new(), Vec::new());
    for entry in &files {
        let name = entry.filename;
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
    if hash(&read_bounded(&manifest_path, MAX_MANIFEST_BYTES)?) != manifest_sha {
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
    // Windows refuses to rename a folder that holds an open file.
    drop(out);
    if !receipt.failures.is_empty() {
        let failed = receipt.failures.len();
        return Err(format!(
            "{failed} documents failed; retained extracted.partial for inspection"
        )
        .into());
    }
    fs::rename(stage, finished)?;
    Ok(json!({"documents": receipt.documents.len(),
        "pages": receipt.documents.iter().map(|row| u64::from(row.page_count)).sum::<u64>(),
        "review_pages": receipt.review_pages.len()}))
}

#[cfg(test)]
mod tests;
