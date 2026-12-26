use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::error::Error;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read};
use std::path::{Component, Path, PathBuf};
use unicode_normalization::UnicodeNormalization;

mod checklist;
use checklist::gap_check;
mod derived;
#[cfg(feature = "extract")]
mod extract;
mod mcp;
mod paragraphs;
mod stale;
use aasb_corpus::Page;

type Result<T> = std::result::Result<T, Box<dyn Error>>;

#[derive(Deserialize)]
struct Sources {
    retrieved_date: Option<String>,
    files: Vec<Source>,
}
#[derive(Deserialize)]
struct Source {
    filename: String,
    source_url: String,
    sha256: String,
    page_count: u32,
    etag: Option<String>,
}
#[derive(Deserialize)]
struct Extraction {
    source_manifest_sha256: String,
    documents: Vec<Document>,
    failures: Vec<Value>,
}
#[derive(Deserialize, serde::Serialize)]
struct Document {
    sha256: String,
    page_count: u32,
    pages_sha256: String,
}
fn hex_digest(digest: impl AsRef<[u8]>) -> String {
    digest
        .as_ref()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}
fn hash(bytes: &[u8]) -> String {
    hex_digest(Sha256::digest(bytes))
}
fn file_hash(path: &Path) -> Result<String> {
    let mut reader = BufReader::with_capacity(65_536, File::open(path)?);
    let mut hasher = Sha256::new();
    loop {
        let chunk = reader.fill_buf()?;
        if chunk.is_empty() {
            return Ok(hex_digest(hasher.finalize()));
        }
        let len = chunk.len();
        hasher.update(chunk);
        reader.consume(len);
    }
}
/// Upper bound for `source/manifest.json` so an oversized manifest cannot exhaust memory.
const MAX_MANIFEST_BYTES: u64 = 16 * 1024 * 1024;

fn read_bounded(path: &Path, limit: u64) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    File::open(path)?.take(limit + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err(format!("Download manifest exceeds {limit} bytes").into());
    }
    Ok(bytes)
}
fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T> {
    Ok(serde_json::from_slice(&fs::read(path)?)?)
}
fn filename(value: &str) -> Result<&str> {
    if value.is_empty()
        || value.contains(['/', '\\', ':'])
        || !matches!(
            Path::new(value).components().next(),
            Some(Component::Normal(_))
        )
        || Path::new(value).components().count() != 1
    {
        return Err("source filename must be a single relative filename".into());
    }
    Ok(value)
}
fn valid_sha(value: &str) -> Result<()> {
    if value.len() != 64
        || !value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return Err("invalid SHA-256 identifier".into());
    }
    Ok(())
}

// Adapted from fadden/as_at.py::_literal and quote_in_text at the recorded upstream revision.
fn literal(text: &str) -> String {
    if text.is_ascii() {
        return text.to_owned();
    }
    text.nfkc().collect::<String>().replace('\u{2010}', "-")
}

// Fewer consecutive words than this are too common to locate a quotation.
const PARTIAL_MIN_WORDS: usize = 4;

/// The longest quotation graded, in characters as the MCP schema's `maxLength` counts them.
/// Grading costs page words times quotation words on every page searched.
const MAX_QUOTE_CHARS: usize = 16_384;

/// The longest quotation graded, in words: almost twice the 1,071 words of the 2026-10-15
/// snapshot's longest page, which bounds any quotation that one page can hold.
const MAX_QUOTE_WORDS: usize = 2_048;

/// The longest page graded, in words: almost 4 times the 2026-10-15 snapshot's longest page.
/// With `MAX_QUOTE_WORDS` it bounds one page's partial grading at about 8.4 million steps.
const MAX_PAGE_WORDS: usize = 4_096;

/// A word at either end of a quotation must be complete. Punctuation may
/// abut text, for example a clause "(a)" in "12(a)ii".
fn contains_quote(text: &str, quote: &str) -> bool {
    let word = |c: char| {
        c.is_alphanumeric() || c == '_' || unicode_normalization::char::is_combining_mark(c)
    };
    let first = quote.chars().next().expect("nonblank quotation");
    let left = word(first);
    let right = quote.ends_with(word);
    let mut from = 0;
    while let Some(offset) = text[from..].find(quote) {
        let start = from + offset;
        if !(left && text[..start].ends_with(word)
            || right && text[start + quote.len()..].starts_with(word))
        {
            return true;
        }
        // A later valid match can overlap this one, as in "xnet net net".
        from = start + first.len_utf8();
        if left {
            from = text.len() - text[from..].trim_start_matches(word).len();
        }
    }
    false
}

struct QuoteScratch {
    run: Vec<usize>,
    seen: Vec<u64>,
    step: u64,
}

impl QuoteScratch {
    fn new(quote_len: usize) -> Self {
        Self {
            run: vec![0; quote_len + 1],
            seen: vec![0; quote_len + 1],
            step: 0,
        }
    }
}

/// Precomputed normalised quotation and descending 1-based word positions for sparse DP.
struct PreparedQuote<'a> {
    raw: &'a str,
    norm: &'a str,
    words: &'a [&'a str],
    positions: HashMap<&'a str, Vec<usize>>,
}

impl<'a> PreparedQuote<'a> {
    fn new(raw: &'a str, norm: &'a str, words: &'a [&'a str]) -> Result<Self> {
        if words.is_empty() {
            return Err("a blank quotation is not valid".into());
        }
        let mut positions: HashMap<&str, Vec<usize>> = HashMap::new();
        for (idx, &word) in words.iter().enumerate().rev() {
            positions.entry(word).or_default().push(idx + 1);
        }
        Ok(Self {
            raw,
            norm,
            words,
            positions,
        })
    }

    fn longest_run(&self, page_words: &[&str], scratch: &mut QuoteScratch) -> (usize, usize) {
        // Advance past the previous page's last step so no run carries over.
        scratch.step += 2;
        let (mut length, mut end) = (0, 0);
        for &word in page_words {
            let step = scratch.step;
            scratch.step += 1;
            if let Some(indices) = self.positions.get(word) {
                for &j in indices {
                    let prev = if scratch.seen[j - 1] == step - 1 {
                        scratch.run[j - 1]
                    } else {
                        0
                    };
                    let next = prev + 1;
                    scratch.run[j] = next;
                    scratch.seen[j] = step;
                    if next > length {
                        (length, end) = (next, j);
                    }
                }
            }
        }
        (length, end)
    }

    fn grade(&self, text: &str, scratch: &mut QuoteScratch) -> Result<Value> {
        let norm_text = literal(text);
        let page_words: Vec<&str> = norm_text.split_whitespace().collect();
        if page_words.len() > MAX_PAGE_WORDS {
            return Err("an indexed page over 4,096 words is not graded; rebuild the index".into());
        }
        if contains_quote(text, self.raw) {
            return Ok(json!({"grade":"exact"}));
        }
        if ((norm_text != text || self.norm != self.raw) && contains_quote(&norm_text, self.norm))
            || page_words
                .windows(self.words.len())
                .any(|window| window == self.words)
        {
            return Ok(json!({"grade":"normalised"}));
        }
        if self.words.len() < PARTIAL_MIN_WORDS {
            return Ok(json!({"grade":"none"}));
        }
        let (length, end) = self.longest_run(&page_words, scratch);
        if length < PARTIAL_MIN_WORDS {
            return Ok(json!({"grade":"none"}));
        }
        Ok(
            json!({"grade":"partial","matched_words":length,"quote_words":self.words.len(),
            "first_matched_word":end - length + 1}),
        )
    }
}

fn grade_rank(grade: &Value) -> (usize, u64) {
    let rank = match grade["grade"].as_str() {
        Some("exact") => 3,
        Some("normalised") => 2,
        Some("partial") => 1,
        _ => 0,
    };
    (rank, grade["matched_words"].as_u64().unwrap_or(0))
}

fn schema(connection: &Connection) -> Result<()> {
    connection.execute_batch("
        CREATE TABLE documents(sha256 TEXT PRIMARY KEY, page_count INTEGER NOT NULL,
            aliases TEXT NOT NULL, metadata TEXT NOT NULL, pages_sha256 TEXT NOT NULL);
        CREATE TABLE pages(id INTEGER PRIMARY KEY, document_sha256 TEXT NOT NULL REFERENCES documents(sha256),
            page INTEGER NOT NULL, text TEXT NOT NULL, text_sha256 TEXT NOT NULL,
            provenance TEXT NOT NULL, needs_review INTEGER NOT NULL,
            UNIQUE(document_sha256,page));
        CREATE VIRTUAL TABLE pages_fts USING fts5(text, content='pages', content_rowid='id');
        CREATE VIRTUAL TABLE pages_stem USING fts5(text, content='pages', content_rowid='id',
            tokenize='porter unicode61');
        CREATE TABLE paragraphs(id INTEGER PRIMARY KEY,
            document_sha256 TEXT NOT NULL REFERENCES documents(sha256), ordinal INTEGER NOT NULL,
            label TEXT NOT NULL, pdf_page INTEGER NOT NULL, needs_review INTEGER NOT NULL,
            candidate TEXT NOT NULL, text TEXT NOT NULL, UNIQUE(document_sha256,ordinal));
        CREATE INDEX paragraphs_label ON paragraphs(document_sha256,label);
        CREATE VIRTUAL TABLE paragraphs_fts USING fts5(text, content='paragraphs', content_rowid='id');
        CREATE VIRTUAL TABLE paragraphs_stem USING fts5(text, content='paragraphs', content_rowid='id',
            tokenize='porter unicode61');
        CREATE TABLE document_facts(document_sha256 TEXT PRIMARY KEY REFERENCES documents(sha256),
            validity TEXT NOT NULL, reporting_tier TEXT NOT NULL);
        CREATE TABLE citations(id INTEGER PRIMARY KEY,
            citing_document_sha256 TEXT NOT NULL REFERENCES documents(sha256),
            pdf_page INTEGER NOT NULL, line INTEGER NOT NULL, cited_standard TEXT NOT NULL,
            cited_label TEXT NOT NULL, kind TEXT NOT NULL);
        CREATE INDEX citations_cited ON citations(cited_standard,cited_label);
        PRAGMA user_version=4;
    ")?;
    Ok(())
}

fn metadata_for(catalogue: &Value, aliases: &[&Source]) -> Vec<Value> {
    ["versions", "amendments"]
        .iter()
        .flat_map(|key| catalogue[*key].as_array().into_iter().flatten())
        .filter(|row| {
            row["download_url"]
                .as_str()
                .is_some_and(|url| aliases.iter().any(|source| source.source_url == url))
        })
        .cloned()
        .collect()
}

fn build(root: &Path) -> Result<Value> {
    let target = root.join("index.sqlite3");
    let staging = root.join("index.sqlite3.partial");
    if target.exists() || staging.exists() {
        return Err("index destination exists; choose a new snapshot".into());
    }
    let result = build_staged(root, &staging, &target);
    if result.is_err() {
        // This call created any staging file; remove it so a corrected snapshot can be rebuilt.
        let _ = fs::remove_file(&staging);
    }
    result
}

fn build_staged(root: &Path, staging: &Path, target: &Path) -> Result<Value> {
    let source_path = root.join("source/manifest.json");
    let sources: Sources = read_json(&source_path)?;
    let extraction: Extraction = read_json(&root.join("extracted/manifest.json"))?;
    if !extraction.failures.is_empty()
        || file_hash(&source_path)? != extraction.source_manifest_sha256
    {
        return Err("extraction failures or changed source manifest".into());
    }
    let catalogue: Value = read_json(&root.join("catalogue.json"))?;
    let mut grouped = group_sources(root, &sources)?;
    if extraction.documents.len() != grouped.len() {
        return Err("extraction document coverage differs".into());
    }
    let mut connection = Connection::open(staging)?;
    connection.execute_batch(
        "PRAGMA foreign_keys=ON; PRAGMA journal_mode=OFF;
        PRAGMA synchronous=OFF; PRAGMA cache_size=-65536;",
    )?;
    let second_reader = SecondReaderIndex::load(root)?;
    let transaction = connection.transaction()?;
    schema(&transaction)?;
    let mut page_count = 0;
    for document in &extraction.documents {
        valid_sha(&document.sha256)?;
        let aliases = grouped
            .remove(document.sha256.as_str())
            .ok_or("missing or duplicate document identity")?;
        page_count += index_document(
            &transaction,
            root,
            &catalogue,
            document,
            &aliases,
            second_reader.as_ref(),
        )?;
    }
    finish_tables(&transaction, &catalogue)?;
    transaction.commit()?;
    connection.execute_batch("PRAGMA journal_mode=DELETE; PRAGMA synchronous=FULL;")?;
    check_integrity(&connection)?;
    // Every statement is finished by here, so closing cannot fail; dropping closes it.
    drop(connection);
    // Flush pages written under synchronous=OFF before exposing the file by rename.
    let attempt = fs::OpenOptions::new().write(true).open(staging)?;
    attempt.sync_all()?;
    fs::rename(staging, target)?;
    Ok(
        json!({"documents":extraction.documents.len(),"source_files":sources.files.len(),"pages":page_count,"index":target}),
    )
}

/// Builds and checks the search tables, then stores the facts that need every document.
fn finish_tables(connection: &Connection, catalogue: &Value) -> Result<()> {
    for table in [
        "pages_fts",
        "pages_stem",
        "paragraphs_fts",
        "paragraphs_stem",
    ] {
        let attempt = connection.execute(
            &format!("INSERT INTO {table}({table}) VALUES('rebuild')"),
            [],
        );
        attempt?;
        let attempt = connection.execute(
            &format!("INSERT INTO {table}({table}) VALUES('integrity-check')"),
            [],
        );
        attempt?;
    }
    insert_facts(connection, catalogue)
}

fn group_sources<'a>(
    root: &Path,
    sources: &'a Sources,
) -> Result<BTreeMap<&'a str, Vec<&'a Source>>> {
    let mut grouped: BTreeMap<&str, Vec<&Source>> = BTreeMap::new();
    for source in &sources.files {
        valid_sha(&source.sha256)?;
        if file_hash(&root.join("source").join(filename(&source.filename)?))? != source.sha256 {
            return Err(format!("source changed: {}", source.filename).into());
        }
        grouped.entry(&source.sha256).or_default().push(source);
    }
    Ok(grouped)
}

/// Inserts the document's pages and returns them in page order.
fn insert_pages(
    connection: &Connection,
    document: &Document,
    page_path: &Path,
) -> Result<Vec<Page>> {
    let mut reader = BufReader::with_capacity(65_536, File::open(page_path)?);
    let mut hasher = Sha256::new();
    let mut line = Vec::new();
    let mut statement = connection.prepare_cached(
        "INSERT INTO pages(document_sha256,page,text,text_sha256,provenance,needs_review)
        VALUES (?1,?2,?3,?4,?5,?6)",
    )?;
    let mut pages = Vec::new();
    let mut expected = 1;
    loop {
        line.clear();
        if reader.read_until(b'\n', &mut line)? == 0 {
            break;
        }
        hasher.update(&line);
        let page: Page = serde_json::from_slice(&line)?;
        if page.page != expected {
            return Err("missing, duplicated or reordered page".into());
        }
        let attempt = statement.execute(params![
            document.sha256,
            page.page,
            page.text,
            hash(page.text.as_bytes()),
            page.provenance,
            page.needs_review || page.text.trim().is_empty()
        ]);
        attempt?;
        pages.push(page);
        expected += 1;
    }
    if expected != document.page_count + 1 {
        return Err("page coverage differs or extraction changed during indexing".into());
    }
    if hex_digest(hasher.finalize()) != document.pages_sha256 {
        return Err("extracted pages changed".into());
    }
    Ok(pages)
}

/// One stored paragraph: ordinal, label, anchor page, review flag, candidate and search text.
type ParagraphRow = (i64, String, u32, bool, Value, String);

/// Every anchored paragraph of one PDF as `build` stores it and `verify` re-derives it.
fn paragraph_rows(pages: &[Page], readings: Option<&[String]>) -> Result<Vec<ParagraphRow>> {
    let mut rows = Vec::new();
    for (ordinal, anchored) in paragraphs::index(pages, readings).into_iter().enumerate() {
        let review = anchored.candidate["needs_review"] == true;
        rows.push((
            i64::try_from(ordinal)?,
            anchored.label,
            anchored.pdf_page,
            review,
            anchored.candidate,
            anchored.text,
        ));
    }
    Ok(rows)
}

/// Stores every anchored paragraph with the candidate `paragraph` reports for it.
/// `readings` is the second reader's text of each page, which places labels extraction lost.
fn insert_paragraphs(
    connection: &Connection,
    sha: &str,
    pages: &[Page],
    readings: Option<&[String]>,
) -> Result<()> {
    let attempt = connection.prepare(
        "INSERT INTO paragraphs(document_sha256,ordinal,label,pdf_page,needs_review,candidate,text)
        VALUES (?1,?2,?3,?4,?5,?6,?7)",
    );
    let mut statement = attempt?;
    for (ordinal, label, page, review, candidate, text) in paragraph_rows(pages, readings)? {
        let attempt = statement.execute(params![
            sha,
            ordinal,
            label,
            page,
            review,
            candidate.to_string(),
            text
        ]);
        attempt?;
    }
    Ok(())
}

fn index_document(
    connection: &Connection,
    root: &Path,
    catalogue: &Value,
    document: &Document,
    aliases: &[&Source],
    second_reader: Option<&SecondReaderIndex>,
) -> Result<u64> {
    if aliases
        .iter()
        .any(|source| source.page_count != document.page_count)
    {
        return Err("source and extraction page counts differ".into());
    }
    let page_path = root
        .join("extracted")
        .join(&document.sha256)
        .join("pages.jsonl");
    let alias_json: Vec<Value> = aliases
        .iter()
        .map(|source| json!({"filename":source.filename,"source_url":source.source_url}))
        .collect();
    let metadata = metadata_for(catalogue, aliases);
    let attempt = connection.execute(
        "INSERT INTO documents VALUES (?1,?2,?3,?4,?5)",
        params![
            document.sha256,
            document.page_count,
            serde_json::to_string(&alias_json)?,
            serde_json::to_string(&metadata)?,
            document.pages_sha256
        ],
    );
    attempt?;
    let pages = insert_pages(connection, document, &page_path)?;
    let reading = match second_reader {
        Some(index) => index.reading(&document.sha256, pages.len())?,
        None => None,
    };
    let readings = reading.as_ref().map(|(_, texts)| texts.as_slice());
    insert_paragraphs(connection, &document.sha256, &pages, readings)?;
    insert_citations(connection, &document.sha256, &metadata, &pages)?;
    Ok(u64::from(document.page_count))
}

/// Stores each paragraph the document's pages cite, with the kind of citing document.
fn insert_citations(
    connection: &Connection,
    sha: &str,
    metadata: &[Value],
    pages: &[Page],
) -> Result<()> {
    let attempt = connection.prepare(
        "INSERT INTO citations(citing_document_sha256,pdf_page,line,cited_standard,cited_label,kind)
        VALUES (?1,?2,?3,?4,?5,?6)",
    );
    let mut statement = attempt?;
    for (page, line, standard, label, kind) in citation_rows(metadata, pages)? {
        statement.execute(params![sha, page, line, standard, label, kind])?;
    }
    Ok(())
}

/// One stored citation: page, line, cited standard key, cited label and citing kind.
type CitationRow = (u32, i64, String, String, String);

/// Each paragraph the document's pages cite, as `build` stores it and `verify` re-derives it.
fn citation_rows(metadata: &[Value], pages: &[Page]) -> Result<Vec<CitationRow>> {
    let kind = derived::kind(metadata);
    derived::citations(pages)
        .into_iter()
        .map(|citation| {
            Ok((
                citation.pdf_page,
                i64::try_from(citation.line)?,
                standard_key(&citation.standard),
                citation.label,
                kind.to_owned(),
            ))
        })
        .collect()
}

/// The principal standards a document's catalogue rows name, as `standard_key`s.
fn standard_keys(metadata: &[Value]) -> Vec<String> {
    metadata
        .iter()
        .filter_map(|row| row["standard"].as_str())
        .map(standard_key)
        .collect()
}

/// Each document's validity and reporting tier, in hash order. A version is superseded by
/// the versions of the same standard whose stated periods begin on its stated end date.
fn derive_facts(connection: &Connection, catalogue: &Value) -> Result<Vec<(String, Value, Value)>> {
    let mut statement =
        connection.prepare("SELECT sha256,metadata FROM documents ORDER BY sha256")?;
    let mut facts = Vec::new();
    for row in statement.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))? {
        let (sha, metadata) = row?;
        let metadata: Vec<Value> = serde_json::from_str(&metadata)?;
        let validity = derived::validity(catalogue, &metadata);
        facts.push((
            sha,
            standard_keys(&metadata),
            validity,
            derived::reporting_tier(catalogue, &metadata),
        ));
    }
    for index in 0..facts.len() {
        let (_, keys, validity, _) = &facts[index];
        let successors: Vec<&String> = facts
            .iter()
            .filter(|(_, other_keys, other, _)| {
                validity["applies_before"].is_string()
                    && other["applies_from"] == validity["applies_before"]
                    && other_keys.iter().any(|key| keys.contains(key))
            })
            .map(|(sha, _, _, _)| sha)
            .collect();
        let successors = json!(successors);
        facts[index].2["superseded_by"] = successors;
    }
    Ok(facts
        .into_iter()
        .map(|(sha, _, validity, tier)| (sha, validity, tier))
        .collect())
}

/// Stores each document's validity and reporting tier.
fn insert_facts(connection: &Connection, catalogue: &Value) -> Result<()> {
    for (sha, validity, tier) in derive_facts(connection, catalogue)? {
        let attempt = connection.execute(
            "INSERT INTO document_facts VALUES (?1,?2,?3)",
            params![sha, validity.to_string(), tier.to_string()],
        );
        attempt?;
    }
    Ok(())
}

/// A document's stored validity and reporting tier; `None` before schema 4.
fn document_facts(connection: &Connection, sha: &str) -> Result<Option<(Value, Value)>> {
    if schema_version(connection)? < 4 {
        return Ok(None);
    }
    let attempt = connection
        .prepare_cached(
            "SELECT validity,reporting_tier FROM document_facts WHERE document_sha256=?1",
        )?
        .query_row([sha], |r| Ok((r.get(0)?, r.get(1)?)));
    let (validity, tier): (String, String) = attempt?;
    Ok(Some((
        serde_json::from_str(&validity)?,
        serde_json::from_str(&tier)?,
    )))
}

const DERIVED_BOUNDARY: &str = "validity restates the catalogue's period text against its retrieval date (as_at); it does not decide which version applies to a reporting period. reporting_tier is what a catalogue title states, and null where no title states one. cited_by lists pages of other standards' documents whose text cites this standard and label; a citation names no version, and a range cites only its endpoints.";

const CITED_BY: &str =
    "SELECT c.citing_document_sha256,c.pdf_page,c.line,c.kind,d.metadata FROM citations c
        JOIN documents d ON d.sha256=c.citing_document_sha256
        WHERE c.cited_standard IN (SELECT value FROM json_each(?1)) AND c.cited_label=?2
        ORDER BY c.kind,c.citing_document_sha256,c.pdf_page,c.line";

/// The pages of other documents whose text cites `label` of this document's standard,
/// grouped by the citing document's kind; at most 20 of each kind.
fn cited_by(connection: &Connection, metadata: &[Value], label: &str) -> Result<Value> {
    let keys = standard_keys(metadata);
    let mut statement = connection.prepare(CITED_BY)?;
    let mut groups: BTreeMap<&str, Vec<Value>> = [
        "interpretation",
        "agenda_decision",
        "amending_standard",
        "standard",
        "other",
    ]
    .into_iter()
    .map(|kind| (kind, Vec::new()))
    .collect();
    let mut total = 0;
    let rows = statement.query_map(params![serde_json::to_string(&keys)?, label], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, u32>(1)?,
            r.get::<_, u32>(2)?,
            r.get::<_, String>(3)?,
            r.get::<_, String>(4)?,
        ))
    })?;
    for row in rows {
        let (sha, page, line, kind, citing) = row?;
        let citing: Vec<Value> = serde_json::from_str(&citing)?;
        // Other versions of the same standard cite their own paragraphs.
        if standard_keys(&citing).iter().any(|key| keys.contains(key)) {
            continue;
        }
        total += 1;
        let title = citing
            .first()
            .map(|row| row.get("version_label").unwrap_or(&row["title"]).clone());
        if let Some(group) = groups
            .get_mut(kind.as_str())
            .filter(|group| group.len() < 20)
        {
            group.push(json!({"document_sha256":sha,"pdf_page":page,"line":line,"title":title}));
        }
    }
    let shown: usize = groups.values().map(Vec::len).sum();
    Ok(
        json!({"interpretations":groups["interpretation"],"agenda_decisions":groups["agenda_decision"],
        "amending_standards":groups["amending_standard"],"standards":groups["standard"],
        "other":groups["other"],"total":total,"truncated":shown < total}),
    )
}

fn schema_version(connection: &Connection) -> Result<i64> {
    Ok(connection
        .prepare_cached("PRAGMA user_version")?
        .query_row([], |row| row.get(0))?)
}

/// The refusal every command and MCP tool gives when `root` has no index, naming the
/// commands that build one.
fn snapshot_missing(root: &Path) -> Option<String> {
    let built = root.join("index.sqlite3").is_file();
    let root = root.display();
    (!built).then(|| {
        format!(
            "snapshot_missing: {root} has no index.sqlite3. Build it with `aasb-corpus build {root}`; \
             if {root} has no extracted/ folder yet, first run `aasb-corpus extract {root}` \
             (built with `--features extract`) and `python -X utf8 tools/second_reader.py {root}` \
             from a Python environment with pypdf (README, 'Rebuild a new snapshot')."
        )
    })
}

fn open(root: &Path) -> Result<Connection> {
    if let Some(guidance) = snapshot_missing(root) {
        return Err(guidance.into());
    }
    let connection =
        Connection::open_with_flags(root.join("index.sqlite3"), OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    // Version 1 lacks the stem table and version 2 the paragraph table; both stay usable,
    // so citations keep their index digests.
    if !(1..=4).contains(&schema_version(&connection)?) {
        return Err("unsupported corpus schema".into());
    }
    // Let SQLite read up to 256 MiB of this read-only snapshot through the
    // OS page cache. The build connection never maps the file for writing.
    connection.execute_batch("PRAGMA mmap_size=268435456;")?;
    Ok(connection)
}

fn stats(connection: &Connection) -> Result<Value> {
    let count = |sql: &str| -> Result<i64> { Ok(connection.query_row(sql, [], |row| row.get(0))?) };
    let mut empty_pages = 0;
    let mut statement = connection.prepare("SELECT text FROM pages WHERE needs_review=1")?;
    for text in statement.query_map([], |row| row.get::<_, String>(0))? {
        if text?.trim().is_empty() {
            empty_pages += 1;
        }
    }
    let mut result = json!({"documents":count("SELECT count(*) FROM documents")?,
        "pages":count("SELECT count(*) FROM pages")?,
        "review_pages":count("SELECT count(*) FROM pages WHERE needs_review=1")?,
        "empty_pages":empty_pages});
    if schema_version(connection)? >= 3 {
        result["paragraphs"] = json!(count("SELECT count(*) FROM paragraphs")?);
    }
    Ok(result)
}

const DEFAULT_SEARCH_LIMIT: u32 = 20;

#[derive(Debug)]
struct QueryOptions {
    standard: Option<String>,
    version: Option<String>,
    as_at: Option<String>,
    limit: u32,
    offset: i64,
    stem: bool,
    paragraphs: bool,
}

impl Default for QueryOptions {
    fn default() -> Self {
        Self {
            standard: None,
            version: None,
            as_at: None,
            limit: DEFAULT_SEARCH_LIMIT,
            offset: 0,
            stem: false,
            paragraphs: false,
        }
    }
}

const AS_AT_BOUNDARY: &str = "superseded and validity restate catalogue period text against as_at; null means the source did not state a readable period or rows disagreed. superseded_by lists versions starting at applies_before regardless of as_at. They do not decide reporting-period applicability.";

impl QueryOptions {
    fn parse(arguments: &[String]) -> Result<Self> {
        let mut options = Self::default();
        let mut seen = std::collections::BTreeSet::new();
        let (pairs, remainder) = arguments.as_chunks::<2>();
        for pair in pairs {
            if !seen.insert(pair[0].as_str()) {
                return Err(format!("duplicate option: {}", pair[0]).into());
            }
            match pair[0].as_str() {
                "--standard" if !pair[1].trim().is_empty() => {
                    options.standard = Some(pair[1].clone())
                }
                "--version" => {
                    valid_sha(&pair[1])?;
                    options.version = Some(pair[1].clone());
                }
                "--as-at" => {
                    options.as_at = Some(parse_as_at(&pair[1])?);
                }
                "--limit" => options.limit = pair[1].parse()?,
                "--offset" => options.offset = pair[1].parse()?,
                _ => return Err(format!("invalid option: {}", pair[0]).into()),
            }
        }
        if !remainder.is_empty() {
            return Err("each option requires a value".into());
        }
        options.validate()?;
        Ok(options)
    }

    fn validate(&self) -> Result<()> {
        if !(1..=100).contains(&self.limit)
            || self.offset < 0
            || self.offset.checked_add(i64::from(self.limit)).is_none()
        {
            return Err("limit must be 1..100 and offset a non-negative supported integer".into());
        }
        Ok(())
    }

    fn filters(&self) -> Value {
        let mut filters = json!({"standard": self.standard, "version": self.version});
        if let Some(as_at) = &self.as_at {
            filters["as_at"] = json!(as_at);
        }
        filters
    }
}

fn standard_key(value: &str) -> String {
    value
        .chars()
        .filter(|c| !c.is_whitespace())
        .flat_map(char::to_uppercase)
        .collect()
}

fn matches_standard(metadata: &[Value], wanted_key: &str) -> bool {
    metadata.iter().any(|m| {
        m["standard"]
            .as_str()
            .is_some_and(|s| standard_key(s) == wanted_key)
    })
}

fn matching_documents(connection: &Connection, options: &QueryOptions) -> Result<Vec<Value>> {
    let sql = if options.version.is_some() {
        "SELECT sha256,page_count,aliases,metadata FROM documents WHERE sha256=?1"
    } else {
        "SELECT sha256,page_count,aliases,metadata FROM documents ORDER BY sha256"
    };
    let wanted = options.standard.as_deref().map(standard_key);
    let mut statement = connection.prepare_cached(sql)?;
    let rows = statement.query_map(rusqlite::params_from_iter(options.version.iter()), |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, u32>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, String>(3)?,
        ))
    })?;
    let mut documents = Vec::new();
    let mut version_exists = options.version.is_none();
    for row in rows {
        let (sha, count, aliases, metadata) = row?;
        version_exists = true;
        let metadata: Vec<Value> = serde_json::from_str(&metadata)?;
        if wanted
            .as_deref()
            .is_some_and(|w| !matches_standard(&metadata, w))
        {
            continue;
        }
        let mut document = json!({"document_sha256":sha,"page_count":count,
            "sources":serde_json::from_str::<Value>(&aliases)?,"version_metadata":&metadata});
        attach_document_facts(
            connection,
            &sha,
            &metadata,
            options.as_at.as_deref(),
            &mut document,
        )?;
        documents.push(document);
    }
    if !version_exists {
        return Err("version is not present in this snapshot".into());
    }
    Ok(documents)
}

fn catalogue(connection: &Connection, options: &QueryOptions) -> Result<Value> {
    let documents = matching_documents(connection, options)?;
    let total = documents.len();
    let results: Vec<_> = documents
        .into_iter()
        .skip(usize::try_from(options.offset).unwrap_or(usize::MAX))
        .take(options.limit as usize)
        .collect();
    let has_more = i128::from(options.offset) + i128::from(options.limit) < total as i128;
    let boundary = if options.as_at.is_some() {
        "Version identifiers are exact PDF hashes. Catalogue dates do not determine applicability; validity restates them against as_at. Standard filters select principal documents, not related amendments."
    } else {
        "Version identifiers are exact PDF hashes. Catalogue dates do not determine applicability; validity only restates them against the catalogue's retrieval date. Standard filters select principal documents, not related amendments."
    };
    let mut result = json!({"results":results,"filters":options.filters(),"total_documents":total,
        "limit":options.limit,"offset":options.offset,"has_more":has_more,
        "next_offset":has_more.then_some(options.offset + i64::from(options.limit)),
        "boundary":boundary});
    if options.as_at.is_some() {
        result["as_at_boundary"] = json!(AS_AT_BOUNDARY);
    }
    Ok(result)
}

#[derive(Default)]
struct SearchCache {
    schema_version: Option<i64>,
    known_versions: std::collections::HashSet<String>,
    pages: std::collections::HashMap<String, Option<(i64, i64)>>,
    paragraphs: std::collections::HashMap<String, Option<(i64, i64)>>,
    documents: std::collections::HashMap<String, (Value, Vec<Value>)>,
    standards: std::collections::HashMap<String, String>,
}

fn cached_schema_version(connection: &Connection, cache: Option<&mut SearchCache>) -> Result<i64> {
    if let Some(version) = cache.as_ref().and_then(|c| c.schema_version) {
        return Ok(version);
    }
    let version = schema_version(connection)?;
    if let Some(c) = cache {
        c.schema_version = Some(version);
    }
    Ok(version)
}

fn selected_version(
    connection: &Connection,
    sha: &str,
    standard: Option<&str>,
    cache: Option<&mut SearchCache>,
) -> Result<Option<String>> {
    let Some(standard) = standard else {
        if cache
            .as_ref()
            .is_some_and(|c| c.known_versions.contains(sha))
        {
            return Ok(Some(sha.to_owned()));
        }
        let mut statement = connection.prepare_cached("SELECT 1 FROM documents WHERE sha256=?1")?;
        if !statement.exists([sha])? {
            return Err("version is not present in this snapshot".into());
        }
        if let Some(c) = cache {
            c.known_versions.insert(sha.to_owned());
        }
        return Ok(Some(sha.to_owned()));
    };
    let wanted = standard_key(standard);
    if let Some((_, metadata)) = cache.as_ref().and_then(|c| c.documents.get(sha)) {
        return Ok(matches_standard(metadata, &wanted).then(|| sha.to_owned()));
    }
    let mut statement =
        connection.prepare_cached("SELECT metadata FROM documents WHERE sha256=?1")?;
    let attempt = statement
        .query_row([sha], |r| r.get::<_, String>(0))
        .optional();
    let Some(raw) = attempt? else {
        return Err("version is not present in this snapshot".into());
    };
    let metadata: Vec<Value> = serde_json::from_str(&raw)?;
    if let Some(c) = cache {
        c.known_versions.insert(sha.to_owned());
    }
    Ok(matches_standard(&metadata, &wanted).then(|| sha.to_owned()))
}

fn selected_standard(
    connection: &Connection,
    standard: &str,
    cache: Option<&mut SearchCache>,
) -> Result<String> {
    let wanted = standard_key(standard);
    if let Some(cached) = cache.as_ref().and_then(|c| c.standards.get(&wanted)) {
        return Ok(cached.clone());
    }
    let mut statement =
        connection.prepare_cached("SELECT sha256,metadata FROM documents ORDER BY sha256")?;
    let mut rows = statement.query([])?;
    let mut shas = Vec::new();
    while let Some(row) = rows.next()? {
        let sha: String = row.get(0)?;
        let matched = if let Some((_, meta)) = cache.as_ref().and_then(|c| c.documents.get(&sha)) {
            matches_standard(meta, &wanted)
        } else {
            let meta: Vec<Value> = serde_json::from_str(row.get_ref(1)?.as_str()?)?;
            matches_standard(&meta, &wanted)
        };
        if matched {
            shas.push(sha);
        }
    }
    let encoded = serde_json::to_string(&shas)?;
    // Bound the cache to standards present in the snapshot.
    if !shas.is_empty()
        && let Some(c) = cache
    {
        c.standards.insert(wanted, encoded.clone());
    }
    Ok(encoded)
}

fn selected_documents(
    connection: &Connection,
    options: &QueryOptions,
    cache: Option<&mut SearchCache>,
) -> Result<Option<String>> {
    match (options.version.as_deref(), options.standard.as_deref()) {
        (Some(sha), standard) => selected_version(connection, sha, standard, cache),
        (None, Some(standard)) => selected_standard(connection, standard, cache).map(Some),
        (None, None) => Ok(None),
    }
}

fn document_bounds(
    connection: &Connection,
    content: &str,
    sha: &str,
    cache: Option<&mut SearchCache>,
) -> Result<Option<(i64, i64)>> {
    let map = cache.map(|c| {
        if content == "paragraphs" {
            &mut c.paragraphs
        } else {
            &mut c.pages
        }
    });
    if let Some(bounds) = map.as_ref().and_then(|m| m.get(sha)) {
        return Ok(*bounds);
    }
    let sql = format!("SELECT min(id),max(id) FROM {content} WHERE document_sha256=?1");
    let (lo, hi): (Option<i64>, Option<i64>) = connection
        .prepare_cached(&sql)?
        .query_row([sha], |row| Ok((row.get(0)?, row.get(1)?)))?;
    let bounds = lo.zip(hi);
    if let Some(m) = map {
        m.insert(sha.to_owned(), bounds);
    }
    Ok(bounds)
}

fn search(connection: &Connection, query: &str, options: &QueryOptions) -> Result<Value> {
    search_with_cache(connection, query, options, None)
}

fn check_search_tables(
    connection: &Connection,
    options: &QueryOptions,
    cache: Option<&mut SearchCache>,
) -> Result<()> {
    if options.stem || options.paragraphs {
        let version = cached_schema_version(connection, cache)?;
        if options.stem && version < 2 {
            return Err("this index has no stem table; rebuild it as the README describes".into());
        }
        if options.paragraphs && version < 3 {
            return Err(
                "this index has no paragraph table; rebuild it as the README describes".into(),
            );
        }
    }
    Ok(())
}

fn search_with_cache(
    connection: &Connection,
    query: &str,
    options: &QueryOptions,
    mut cache: Option<&mut SearchCache>,
) -> Result<Value> {
    if query.trim().is_empty() {
        return Err("search query must not be blank".into());
    }
    check_search_tables(connection, options, cache.as_deref_mut())?;
    let unit = if options.paragraphs {
        "paragraphs"
    } else {
        "pages"
    };
    let table = format!("{unit}_{}", if options.stem { "stem" } else { "fts" });
    let selected = selected_documents(connection, options, cache.as_deref_mut())?;
    let mut hits = search_hits(
        connection,
        unit,
        &table,
        query,
        selected.as_deref(),
        options,
        cache,
    )?;
    let has_more = hits.len() > options.limit as usize;
    hits.truncate(options.limit as usize);
    let mut result = json!({"query":query,"results":hits,"limit":options.limit,"offset":options.offset,
        "filters":options.filters(),"has_more":has_more,
        "next_offset":has_more.then_some(options.offset + i64::from(options.limit)),
        "boundary":"Search covers captured versions; it does not determine reporting-period applicability."});
    if options.as_at.is_some() {
        result["as_at_boundary"] = json!(AS_AT_BOUNDARY);
    }
    if options.paragraphs {
        result["paragraphs"] = json!(true);
    }
    if options.stem {
        result["stemmed"] = json!(true);
        result["stem_boundary"] = json!(
            "Stemmed hits match word forms, not the query's words. Check any quotation with verify-quote."
        );
    }
    Ok(result)
}

fn apply_as_at(stored: Option<&Value>, metadata: &[Value], day: &str, row: &mut Value) {
    let mut validity = derived::validity_at(Some(day), metadata);
    if let Some(stored_validity) = stored {
        validity["superseded_by"] = stored_validity["superseded_by"].clone();
    }
    row["superseded"] = json!(derived::superseded_flag(&validity));
    row["validity"] = validity;
}

/// Attaches stored schema-4 facts and, when `as_at` is set, dated validity and
/// `superseded` flags to a catalogue document in one query.
fn attach_document_facts(
    connection: &Connection,
    sha: &str,
    metadata: &[Value],
    as_at: Option<&str>,
    document: &mut Value,
) -> Result<()> {
    let facts = document_facts(connection, sha)?;
    if let Some((validity, tier)) = &facts {
        document["validity"] = validity.clone();
        document["reporting_tier"] = tier.clone();
    }
    if let Some(day) = as_at {
        apply_as_at(facts.as_ref().map(|(v, _)| v), metadata, day, document);
    }
    Ok(())
}

fn parse_as_at(day: &str) -> Result<String> {
    if !derived::valid_iso_date(day) {
        return Err("as_at must be a valid YYYY-MM-DD date".into());
    }
    Ok(day.into())
}

fn attach_optional_as_at(
    connection: &Connection,
    sha: &str,
    metadata: &[Value],
    as_at: Option<&str>,
    result: &mut Value,
) -> Result<()> {
    if let Some(day) = as_at {
        attach_dated_validity(connection, sha, metadata, day, result)?;
        result["as_at_boundary"] = json!(AS_AT_BOUNDARY);
    }
    Ok(())
}

/// Evaluates catalogue period metadata at `day` and attaches `superseded` (`true`,
/// `false` or `null` when the source is silent) plus `validity` to a result row.
fn attach_dated_validity(
    connection: &Connection,
    sha: &str,
    metadata: &[Value],
    day: &str,
    row: &mut Value,
) -> Result<()> {
    let facts = document_facts(connection, sha)?;
    apply_as_at(facts.as_ref().map(|(v, _)| v), metadata, day, row);
    Ok(())
}

struct HitRow {
    sha: String,
    page: u32,
    snippet: String,
    detail: String,
    ordinal: i64,
    needs_review: bool,
}

fn build_search_hit(
    connection: &Connection,
    row: HitRow,
    sources: &Value,
    version_metadata: &[Value],
    options: &QueryOptions,
) -> Result<Value> {
    let mut hit = json!({"document_sha256":row.sha,"pdf_page":row.page,"snippet":row.snippet,
        "needs_review":row.needs_review,
        "sources":sources,"version_metadata":version_metadata});
    if options.paragraphs {
        hit["paragraph"] = json!(row.detail);
        hit["ordinal"] = json!(row.ordinal);
    } else {
        hit["provenance"] = json!(row.detail);
    }
    if let Some(day) = options.as_at.as_deref() {
        attach_dated_validity(connection, &row.sha, version_metadata, day, &mut hit)?;
    }
    Ok(hit)
}

fn search_sql(table: &str, options: &QueryOptions, compare: bool) -> String {
    // Paragraph hits name their label and position; page hits their provenance.
    let (content, page, detail, position) = if options.paragraphs {
        ("paragraphs", "p.pdf_page", "p.label,p.ordinal", "p.ordinal")
    } else {
        ("pages", "p.page", "p.provenance,0", "p.page")
    };
    let fields = format!(
        "p.document_sha256,{page},
        snippet({table},0,'[',']',' … ',40),{detail},p.needs_review,d.aliases,d.metadata"
    );
    if options.version.is_some() {
        let body = if compare {
            format!(",p.text,bm25({table}) AS score")
        } else {
            String::new()
        };
        let order = if compare {
            "score".to_owned()
        } else {
            format!("bm25({table})")
        };
        // Limit FTS to the document's row range passed as ?5 and ?6. The hash
        // still excludes unrelated rows in snapshots where documents are interleaved.
        return format!(
            "SELECT {fields}{body} FROM {table} JOIN {content} p ON p.id={table}.rowid
            JOIN documents d ON d.sha256=p.document_sha256
            WHERE {table} MATCH ?1 AND p.document_sha256=?2 AND {table}.rowid BETWEEN ?5 AND ?6
            ORDER BY {order},p.document_sha256,{position} LIMIT ?3 OFFSET ?4"
        );
    }
    let filter = if options.standard.is_some() {
        " AND p.document_sha256 IN (SELECT value FROM json_each(?2))"
    } else {
        ""
    };
    // Rank narrow rows first. Keep the second MATCH on the selected rowids
    // so snippet() sees the same query without rendering discarded results.
    format!(
        "WITH hits AS MATERIALIZED (
            SELECT p.id,bm25({table}) AS score,p.document_sha256 AS sha,{position} AS pos
            FROM {table} JOIN {content} p ON p.id={table}.rowid
            WHERE {table} MATCH ?1{filter}
            ORDER BY score,sha,pos LIMIT ?3 OFFSET ?4
        )
        SELECT {fields}
        FROM hits CROSS JOIN {table} CROSS JOIN {content} p
        JOIN documents d ON d.sha256=p.document_sha256
        WHERE {table}.rowid=hits.id AND {table} MATCH ?1 AND p.id=hits.id
        ORDER BY hits.score,hits.sha,hits.pos"
    )
}

const PROTECTED_HITS: usize = 3;
const SHORTLIST: usize = 5;
const MAX_ORDER_TERMS: usize = 8;

// Only compare wording for short, plain queries within one version.
fn order_terms<'a>(query: &'a str, options: &QueryOptions) -> Option<Vec<&'a str>> {
    let (start, end) = if options.stem {
        (PROTECTED_HITS, DEFAULT_SEARCH_LIMIT as usize)
    } else {
        (SHORTLIST - 1, SHORTLIST + 1)
    };
    if !options.paragraphs
        || options.version.is_none()
        || options.offset >= end as i64
        || options.offset + i64::from(options.limit) <= start as i64
    {
        return None;
    }
    let words: Vec<_> = query
        .split_ascii_whitespace()
        .take(MAX_ORDER_TERMS + 1)
        .collect();
    ((3..=MAX_ORDER_TERMS).contains(&words.len())
        && words.iter().enumerate().all(|(i, word)| {
            word.bytes().all(|b| b.is_ascii_alphabetic())
                && !matches!(*word, "AND" | "OR" | "NOT")
                && !words[..i].iter().any(|t| t.eq_ignore_ascii_case(word))
        }))
    .then_some(words)
}

#[derive(Debug, PartialEq, Eq)]
enum Wording {
    StemOnly,
    Literal(usize),
    InOrder(usize),
}

fn wording(text: &str, terms: &[&str]) -> Wording {
    let mut first_mask = 0u32;
    for term in terms {
        first_mask |= 1u32 << ((term.as_bytes()[0] | 0x20) - b'a');
    }
    let mut seen = [false; MAX_ORDER_TERMS];
    let mut found = 0;
    let mut start = 0;
    let mut ordered = true;
    let words = text.split(|ch: char| !ch.is_alphanumeric());
    for (pos, word) in words.filter(|s| !s.is_empty()).enumerate() {
        let b0 = word.as_bytes()[0] | 0x20;
        if b0.is_ascii_lowercase()
            && (first_mask & (1u32 << (b0 - b'a'))) != 0
            && let Some(index) = terms
                .iter()
                .position(|term| term.eq_ignore_ascii_case(word))
            && !seen[index]
        {
            if found == 0 {
                start = pos;
            }
            seen[index] = true;
            ordered &= index == found;
            found += 1;
            if found == terms.len() {
                return if ordered {
                    Wording::InOrder(pos - start)
                } else {
                    Wording::Literal(pos - start)
                };
            }
        }
    }
    Wording::StemOnly
}

fn wording_swap(matches: &[Wording]) -> Option<(usize, usize)> {
    let preferred = matches
        .iter()
        .position(|m| matches!(m, Wording::InOrder(_)))
        .or_else(|| {
            matches
                .iter()
                .position(|m| matches!(m, Wording::Literal(_)))
        })?;
    let earlier = (PROTECTED_HITS..preferred).find(|&i| matches[i] == Wording::StemOnly)?;
    Some((earlier, preferred))
}

fn close_score([fifth, sixth]: [f64; 2]) -> bool {
    fifth > sixth && sixth >= 0.995 * fifth
}

// Compare the spans of the first occurrences at the shortlist boundary.
// Equal scores retain source order.
fn near_tie(pair: &[Wording], scores: [f64; 2]) -> bool {
    use Wording::{InOrder, Literal};
    close_score(scores)
        && matches!(
            pair,
            [Literal(wide) | InOrder(wide), InOrder(narrow)] if narrow < wide
        )
}

struct SearchWindow {
    sql_offset: i64,
    skip: i64,
    window: usize,
    fifth: usize,
    limit: i64,
}

fn search_window(options: &QueryOptions, compare: bool) -> SearchWindow {
    // Rank the same window for every page size. Stemmed queries check rows
    // 0..20; exact queries only need rows 4 and 5, so keep the SQL offset up to 4.
    let (sql_offset, skip, window, fifth) = match (compare, options.stem) {
        (true, true) => (
            0,
            options.offset,
            DEFAULT_SEARCH_LIMIT as usize,
            SHORTLIST - 1,
        ),
        (true, false) => {
            let start = options.offset.min((SHORTLIST - 1) as i64);
            let fifth = (SHORTLIST - 1) - start as usize;
            (start, options.offset - start, fifth + 2, fifth)
        }
        (false, _) => (options.offset, 0, 0, 0),
    };
    let mut limit = i64::from(options.limit) + 1 + skip;
    if compare && options.stem {
        limit = limit.max(window as i64);
    }
    SearchWindow {
        sql_offset,
        skip,
        window,
        fifth,
        limit,
    }
}

fn read_hit_row(
    row: &rusqlite::Row<'_>,
    docs: &mut std::collections::HashMap<String, (Value, Vec<Value>)>,
) -> Result<HitRow> {
    let sha: String = row.get(0)?;
    if !docs.contains_key(&sha) {
        let aliases: Value = serde_json::from_str(row.get_ref(6)?.as_str()?)?;
        let metadata: Vec<Value> = serde_json::from_str(row.get_ref(7)?.as_str()?)?;
        docs.insert(sha.clone(), (aliases, metadata));
    }
    Ok(HitRow {
        sha,
        page: row.get(1)?,
        snippet: row.get(2)?,
        detail: row.get(3)?,
        ordinal: row.get(4)?,
        needs_review: row.get(5)?,
    })
}

fn reorder_hits(
    hits: &mut [HitRow],
    matches: &[Wording],
    scores: [f64; 2],
    fifth: usize,
    stem: bool,
) {
    if stem && let Some((earlier, preferred)) = wording_swap(matches) {
        hits.swap(earlier, preferred);
    } else if near_tie(matches.get(fifth..=fifth + 1).unwrap_or(&[]), scores) {
        hits.swap(fifth, fifth + 1);
    }
}

fn record_wording(
    row: &rusqlite::Row<'_>,
    words: &[&str],
    w: &SearchWindow,
    stem: bool,
    scores: &mut [f64; 2],
    matches: &mut Vec<Wording>,
) -> Result<()> {
    let i = matches.len();
    if i == w.fifth || i == w.fifth + 1 {
        scores[i - w.fifth] = -row.get::<_, f64>(9)?;
    }
    let needed = stem || i == w.fifth || (i == w.fifth + 1 && close_score(*scores));
    matches.push(if needed {
        wording(row.get_ref(8)?.as_str()?, words)
    } else {
        Wording::StemOnly
    });
    Ok(())
}

fn search_hits(
    connection: &Connection,
    content: &str,
    table: &str,
    query: &str,
    selected: Option<&str>,
    options: &QueryOptions,
    mut cache: Option<&mut SearchCache>,
) -> Result<Vec<Value>> {
    let terms = order_terms(query, options);
    let mut statement = connection.prepare_cached(&search_sql(table, options, terms.is_some()))?;
    let w = search_window(options, terms.is_some());
    let bounds = match selected.filter(|_| options.version.is_some()) {
        Some(sha) => document_bounds(connection, content, sha, cache.as_deref_mut())?,
        None => None,
    };
    let mut local_docs = std::collections::HashMap::new();
    let docs = cache.map_or(&mut local_docs, |c| &mut c.documents);
    let mut rows = if options.version.is_some() {
        let (lo, hi) = bounds.unzip();
        statement.query(params![query, selected, w.limit, w.sql_offset, lo, hi])?
    } else {
        statement.query(params![query, selected, w.limit, w.sql_offset])?
    };
    let (mut hits, mut matches, mut scores) = (Vec::new(), Vec::new(), [0.0; 2]);
    while let Some(row) = rows.next()? {
        if let Some(words) = &terms
            && hits.len() < w.window
        {
            record_wording(row, words, &w, options.stem, &mut scores, &mut matches)?;
        }
        hits.push(read_hit_row(row, docs)?);
    }
    reorder_hits(&mut hits, &matches, scores, w.fifth, options.stem);
    hits.into_iter()
        .skip(usize::try_from(w.skip)?)
        .take(options.limit as usize + 1)
        .map(|row| {
            let (sources, metadata) = &docs[&row.sha];
            build_search_hit(connection, row, sources, metadata, options)
        })
        .collect()
}

#[derive(Deserialize)]
struct SecondReader {
    schema_version: u32,
    reader: String,
    reader_version: String,
    source_manifest_sha256: String,
    documents: Vec<Document>,
    failures: Vec<ReaderFailure>,
}
#[derive(Deserialize)]
struct ReaderFailure {
    sha256: String,
}
#[derive(Deserialize)]
struct Reading {
    page: u32,
    text: String,
}

struct SecondReaderIndex {
    reader_label: String,
    folder: PathBuf,
    documents: HashMap<String, (u32, String)>,
    failures: HashSet<String>,
}

fn check_second_reader(root: &Path, manifest: &SecondReader) -> Result<()> {
    if manifest.schema_version != 1
        || manifest.reader != "pypdf"
        || manifest.reader_version.trim().is_empty()
    {
        return Err("unsupported second-reader manifest".into());
    }
    let source_bytes = read_bounded(&root.join("source/manifest.json"), MAX_MANIFEST_BYTES)?;
    if hash(&source_bytes) != manifest.source_manifest_sha256 {
        return Err("second reading was made from a different source manifest".into());
    }
    let sources: Sources = serde_json::from_slice(&source_bytes)?;
    let expected: HashSet<&str> = sources.files.iter().map(|s| s.sha256.as_str()).collect();
    let mut covered = HashSet::with_capacity(expected.len());
    let recorded = manifest.documents.iter().map(|d| d.sha256.as_str());
    let failed = manifest.failures.iter().map(|f| f.sha256.as_str());
    if !recorded.chain(failed).all(|digest| covered.insert(digest)) || covered != expected {
        return Err("second reading does not cover each source document exactly once".into());
    }
    Ok(())
}

impl SecondReaderIndex {
    fn load(root: &Path) -> Result<Option<Self>> {
        let folder = root.join("second-reader");
        if !folder.exists() {
            return Ok(None);
        }
        let manifest: SecondReader = read_json(&folder.join("manifest.json"))?;
        check_second_reader(root, &manifest)?;
        let reader_label = format!("{} {}", manifest.reader, manifest.reader_version);
        let documents = manifest
            .documents
            .into_iter()
            .map(|d| (d.sha256, (d.page_count, d.pages_sha256)))
            .collect();
        let failures = manifest.failures.into_iter().map(|f| f.sha256).collect();
        Ok(Some(Self {
            reader_label,
            folder,
            documents,
            failures,
        }))
    }

    fn reading(&self, sha: &str, page_count: usize) -> Result<Option<(String, Vec<String>)>> {
        if self.failures.contains(sha) {
            return Ok(None);
        }
        let (expected_pages, expected_sha) = self
            .documents
            .get(sha)
            .ok_or("document is not in the second reading")?;
        let path = self.folder.join(sha).join("pages.jsonl");
        let mut reader = BufReader::with_capacity(65_536, File::open(path)?);
        let mut hasher = Sha256::new();
        let mut line = Vec::new();
        let mut pages = Vec::new();
        loop {
            line.clear();
            if reader.read_until(b'\n', &mut line)? == 0 {
                break;
            }
            hasher.update(&line);
            let reading: Reading = serde_json::from_slice(&line)?;
            if reading.page as usize != pages.len() + 1 {
                return Err("second reading has a missing, duplicated or reordered page".into());
            }
            pages.push(reading.text);
        }
        if hex_digest(hasher.finalize()) != *expected_sha {
            return Err("second-reader pages changed".into());
        }
        if pages.len() != page_count || *expected_pages as usize != page_count {
            return Err("second-reader page coverage differs".into());
        }
        Ok(Some((self.reader_label.clone(), pages)))
    }
}

/// Loads one PDF's independent page texts from `tools/second_reader.py`. `None` means the
/// snapshot has no `second-reader` folder or pypdf's failure on this PDF is recorded; a
/// changed, stale, incomplete or unknown reading is an error.
fn second_reading(
    root: &Path,
    sha: &str,
    page_count: usize,
) -> Result<Option<(String, Vec<String>)>> {
    match SecondReaderIndex::load(root)? {
        Some(index) => index.reading(sha, page_count),
        None => Ok(None),
    }
}

fn aliases_metadata(connection: &Connection, sha: &str) -> Result<(String, String, u32)> {
    valid_sha(sha)?;
    let attempt = connection.query_row(
        "SELECT aliases,metadata,page_count FROM documents WHERE sha256=?1",
        [sha],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    );
    attempt.map_err(Into::into)
}

fn require_paragraph_table(connection: &Connection) -> Result<()> {
    if schema_version(connection)? < 3 {
        return Err("this index has no paragraph table; rebuild it as the README describes".into());
    }
    Ok(())
}

fn stored_paragraph_sql(label: Option<&str>) -> &'static str {
    if label.is_some() {
        // Select by label first. Otherwise SQLite can walk the whole PDF in ordinal order.
        "WITH matches AS MATERIALIZED (
            SELECT ordinal,label,candidate FROM paragraphs WHERE document_sha256=?1 AND label=?2
        )
        SELECT ordinal,label,candidate FROM matches
        WHERE ordinal BETWEEN ?3 AND ?4 ORDER BY ordinal"
    } else {
        "SELECT ordinal,label,candidate FROM paragraphs WHERE document_sha256=?1
        AND ordinal BETWEEN ?3 AND ?4 ORDER BY ordinal"
    }
}

/// One PDF's stored paragraphs with ordinals in `range`, as `(ordinal, label, candidate)`.
fn stored_paragraphs(
    connection: &Connection,
    sha: &str,
    label: Option<&str>,
    range: (i64, i64),
) -> Result<Vec<(i64, String, Value)>> {
    let mut statement = connection.prepare(stored_paragraph_sql(label))?;
    let rows = statement.query_map(params![sha, label, range.0, range.1], |r| {
        Ok((r.get(0)?, r.get(1)?, r.get::<_, String>(2)?))
    })?;
    let mut paragraphs = Vec::new();
    for row in rows {
        let (ordinal, label, candidate) = row?;
        paragraphs.push((ordinal, label, serde_json::from_str(&candidate)?));
    }
    Ok(paragraphs)
}

/// Keeps only neighbours continuing `label`'s series in reading order.
fn trim_series(label: &str, side: Vec<Value>, forward: bool) -> Vec<Value> {
    let mut previous = label.to_owned();
    let mut kept: Vec<Value> = side
        .into_iter()
        .take_while(|row| {
            let next = row["paragraph"].as_str().unwrap_or_default();
            let continues = if forward {
                paragraphs::same_series(&previous, next)
            } else {
                paragraphs::same_series(next, &previous)
            };
            previous = next.to_owned();
            continues
        })
        .collect();
    if !forward {
        kept.reverse();
    }
    kept
}

/// Adds up to `context` stored neighbours on each side of every returned candidate.
fn add_context(
    connection: &Connection,
    sha: &str,
    result: &mut Value,
    ordinals: &[i64],
    context: i64,
) -> Result<()> {
    let label = result["paragraph"].as_str().unwrap_or_default().to_owned();
    let candidates = result["candidates"]
        .as_array_mut()
        .ok_or("lookup has no candidates")?;
    for (candidate, ordinal) in candidates.iter_mut().zip(ordinals) {
        let mut sides = [Vec::new(), Vec::new()];
        let range = (ordinal - context, ordinal + context);
        for (neighbour, label, mut row) in stored_paragraphs(connection, sha, None, range)? {
            if neighbour != *ordinal {
                row["paragraph"] = json!(label);
                row["ordinal"] = json!(neighbour);
                sides[usize::from(neighbour > *ordinal)].push(row);
            }
        }
        let [mut before, after] = sides;
        before.reverse();
        let before = trim_series(&label, before, false);
        let after = trim_series(&label, after, true);
        candidate["context"] = json!({"ordinal":ordinal,"before":before,"after":after});
    }
    result["context_boundary"] = json!(
        "Context paragraphs are stored neighbours in reading order, stopping where the label series changes or restarts, such as at an appendix, a copyright notice or reproduced text. The second reader does not check them; look each one up to confirm it."
    );
    Ok(())
}

/// The candidates for `label` with their stored ordinals; an index without the paragraph
/// table resolves them from its pages and has no ordinals.
fn candidates(connection: &Connection, sha: &str, label: &str) -> Result<(Value, Vec<i64>)> {
    if schema_version(connection)? >= 3 {
        let stored = stored_paragraphs(connection, sha, Some(label), (0, i64::MAX))?;
        let ordinals = stored.iter().map(|(ordinal, _, _)| *ordinal).collect();
        let found = stored.into_iter().map(|(_, _, candidate)| candidate);
        return Ok((paragraphs::resolve(label, found.collect()), ordinals));
    }
    let pages = document_pages(connection, sha)?;
    Ok((paragraphs::lookup(&pages, label)?, Vec::new()))
}

fn document_pages(connection: &Connection, sha: &str) -> Result<Vec<Page>> {
    let attempt = connection.prepare(
        "SELECT page,text,provenance,needs_review FROM pages WHERE document_sha256=?1 ORDER BY page",
    );
    let mut statement = attempt?;
    let pages = statement
        .query_map([sha], |r| {
            Ok(Page {
                page: r.get(0)?,
                text: r.get(1)?,
                provenance: r.get(2)?,
                needs_review: r.get(3)?,
            })
        })?
        .collect::<std::result::Result<_, _>>()?;
    Ok(pages)
}

fn attach_paragraph_facts(
    connection: &Connection,
    sha: &str,
    metadata: &[Value],
    label: &str,
    as_at: Option<&str>,
    result: &mut Value,
) -> Result<()> {
    let facts = document_facts(connection, sha)?;
    if let Some((validity, tier)) = &facts {
        result["cited_by"] = cited_by(connection, metadata, label)?;
        result["validity"] = validity.clone();
        result["reporting_tier"] = tier.clone();
        result["derived_boundary"] = json!(DERIVED_BOUNDARY);
    }
    if let Some(day) = as_at {
        apply_as_at(facts.as_ref().map(|(v, _)| v), metadata, day, result);
        result["as_at_boundary"] = json!(AS_AT_BOUNDARY);
    }
    Ok(())
}

fn paragraph(
    root: &Path,
    connection: &Connection,
    sha: &str,
    label: &str,
    context: Option<i64>,
    as_at: Option<&str>,
) -> Result<Value> {
    let (aliases, metadata, page_count) = aliases_metadata(connection, sha)?;
    paragraphs::check_label(label)?;
    if context.is_some() {
        require_paragraph_table(connection)?;
    }
    let (mut result, ordinals) = candidates(connection, sha, label)?;
    let sources: Value = serde_json::from_str(&aliases)?;
    // A reading of replaced or removed source bytes cannot confirm the indexed text.
    let problems = if result["status"] == "found" {
        source_problems(root, sha, &sources)?
    } else {
        Vec::new()
    };
    let reading = if result["status"] == "found" && problems.is_empty() {
        second_reading(root, sha, page_count as usize)?
    } else {
        None
    };
    paragraphs::confirm(&mut result, reading.as_ref())?;
    if !problems.is_empty() {
        result["second_reader"] = json!({"status":"source_changed","reasons":problems});
    }
    if let Some(context) = context {
        add_context(connection, sha, &mut result, &ordinals, context)?;
    }
    let version_metadata: Vec<Value> = serde_json::from_str(&metadata)?;
    attach_paragraph_facts(
        connection,
        sha,
        &version_metadata,
        label,
        as_at,
        &mut result,
    )?;
    result["document_sha256"] = json!(sha);
    result["sources"] = sources;
    result["version_metadata"] = json!(version_metadata);
    Ok(result)
}

/// Removes a flag that takes no value; reports whether it was present.
fn take_flag(arguments: &mut Vec<String>, flag: &str) -> bool {
    let position = arguments.iter().position(|argument| argument == flag);
    if let Some(position) = position {
        arguments.remove(position);
    }
    position.is_some()
}

/// Parses the paragraph options: `--context N` (1 to 5) and `--as-at YYYY-MM-DD`.
fn paragraph_options(arguments: &[String]) -> Result<(Option<i64>, Option<String>)> {
    if !arguments.len().is_multiple_of(2) {
        return Err("invalid paragraph option; use --context N or --as-at YYYY-MM-DD".into());
    }
    let mut context = None;
    let mut as_at = None;
    for pair in arguments.as_chunks::<2>().0 {
        match pair[0].as_str() {
            "--context" if context.is_none() => match pair[1].parse() {
                Ok(count @ 1..=5) => context = Some(count),
                _ => return Err("context must be 1 to 5 paragraphs".into()),
            },
            "--as-at" if as_at.is_none() => as_at = Some(parse_as_at(&pair[1])?),
            _ => {
                return Err(
                    "invalid paragraph option; use --context N or --as-at YYYY-MM-DD".into(),
                );
            }
        }
    }
    Ok((context, as_at))
}

fn optional_as_at_arg(arguments: &[String]) -> Result<Option<String>> {
    match arguments {
        [] => Ok(None),
        [flag, day] if flag == "--as-at" => parse_as_at(day).map(Some),
        _ => Err("invalid command or arguments".into()),
    }
}

fn page(connection: &Connection, sha: &str, number: u32, as_at: Option<&str>) -> Result<Value> {
    valid_sha(sha)?;
    let (text, provenance, needs_review, aliases, metadata) = connection.query_row(
        "SELECT p.text,p.provenance,p.needs_review,d.aliases,d.metadata FROM pages p
        JOIN documents d ON d.sha256=p.document_sha256 WHERE p.document_sha256=?1 AND p.page=?2",
        params![sha, number],
        |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, bool>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
            ))
        },
    )?;
    let version_metadata: Vec<Value> = serde_json::from_str(&metadata)?;
    let mut result = json!({"document_sha256":sha,"pdf_page":number,"text":text,"provenance":provenance,
        "needs_review":needs_review,"sources":serde_json::from_str::<Value>(&aliases)?,
        "version_metadata":&version_metadata});
    attach_optional_as_at(connection, sha, &version_metadata, as_at, &mut result)?;
    Ok(result)
}

/// Rehashes each source file recorded for a PDF and returns one reason per faulty file;
/// empty when every file is unchanged.
fn source_problems(root: &Path, sha: &str, aliases: &Value) -> Result<Vec<String>> {
    let names = aliases.as_array().map(Vec::as_slice).unwrap_or_default();
    if names.is_empty() {
        return Ok(vec![
            "No source PDF file is recorded for this document.".into(),
        ]);
    }
    let mut problems = Vec::new();
    for alias in names {
        let name = filename(alias["filename"].as_str().unwrap_or_default())?;
        match file_hash(&root.join("source").join(name)) {
            Err(_) => problems.push(format!("Source PDF file {name} is missing or unreadable.")),
            Ok(digest) if digest != sha => problems.push(format!(
                "Source PDF file {name} no longer matches the document hash."
            )),
            Ok(_) => {}
        }
    }
    Ok(problems)
}

fn graded_pages(
    connection: &Connection,
    sha: &str,
    number: Option<u32>,
    quote: &str,
    norm: &str,
    words: &[&str],
) -> Result<Vec<Value>> {
    let attempt = connection.prepare(
        "SELECT page,text,text_sha256,provenance,needs_review FROM pages
        WHERE document_sha256=?1 AND (?2 IS NULL OR page=?2) ORDER BY page",
    );
    let mut statement = attempt?;
    let mut prepared: Option<PreparedQuote<'_>> = None;
    let mut scratch = QuoteScratch::new(words.len());
    let mut pages = Vec::new();
    for row in statement.query_map(params![sha, number], |r| {
        Ok((
            r.get::<_, u32>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, String>(3)?,
            r.get::<_, bool>(4)?,
        ))
    })? {
        let (page, text, digest, provenance, needs_review) = row?;
        if hash(text.as_bytes()) != digest {
            return Err("indexed text digest differs".into());
        }
        let quote_data = match prepared.take() {
            Some(p) => p,
            None => PreparedQuote::new(quote, norm, words)?,
        };
        let mut result = quote_data.grade(&text, &mut scratch)?;
        prepared = Some(quote_data);
        result["pdf_page"] = json!(page);
        result["page_text_sha256"] = json!(digest);
        result["provenance"] = json!(provenance);
        result["needs_review"] = json!(needs_review);
        pages.push(result);
    }
    if pages.is_empty() {
        return Err("page is not present in this document".into());
    }
    Ok(pages)
}

/// Only an exact match on a named native page, with every source PDF file unchanged, is
/// verified; `unverified_reasons` lists every condition that is not met.
fn verify_quote(
    root: &Path,
    connection: &Connection,
    sha: &str,
    number: Option<u32>,
    quote: &str,
    as_at: Option<&str>,
) -> Result<Value> {
    if quote.chars().count() > MAX_QUOTE_CHARS {
        return Err(
            "a quotation over 16,384 characters is not graded; quote a shorter passage".into(),
        );
    }
    let norm = literal(quote);
    let words: Vec<&str> = norm.split_whitespace().collect();
    if words.len() > MAX_QUOTE_WORDS {
        return Err("a quotation over 2,048 words is not graded; quote a shorter passage".into());
    }
    let (aliases, metadata, _) = aliases_metadata(connection, sha)?;
    let mut pages = graded_pages(connection, sha, number, quote, &norm, &words)?;
    let best = pages.iter().map(grade_rank).max().unwrap_or_default();
    let mut result = if number.is_some() {
        pages.swap_remove(0)
    } else {
        let located: Vec<_> = pages
            .into_iter()
            .filter(|page| best.0 > 0 && grade_rank(page) == best)
            .collect();
        json!({"pdf_page":null,"grade":(["none","partial","normalised","exact"][best.0]),
            "located_page_count":located.len(),"pages_truncated":located.len() > 20,
            "pages":located.into_iter().take(20).collect::<Vec<_>>()})
    };
    let sources: Value = serde_json::from_str(&aliases)?;
    let reasons = verify_quote_reasons(root, sha, number, &result, &sources)?;
    let verified = reasons.is_empty();
    result["verified"] = json!(verified);
    result["unverified_reasons"] = json!(reasons);
    result["matches"] = json!(verified);
    result["document_sha256"] = json!(sha);
    result["sources"] = sources;
    let version_metadata: Vec<Value> = serde_json::from_str(&metadata)?;
    attach_optional_as_at(connection, sha, &version_metadata, as_at, &mut result)?;
    result["version_metadata"] = json!(version_metadata);
    result["boundary"] = json!(
        "Only an exact match on a named native page of the selected PDF, with its source files unchanged, is verified. Normalised and partial grades, OCR or review pages and searches without a page locate candidates for review. A text match does not establish accounting applicability."
    );
    Ok(result)
}

fn verify_quote_reasons(
    root: &Path,
    sha: &str,
    number: Option<u32>,
    result: &Value,
    sources: &Value,
) -> Result<Vec<String>> {
    let mut reasons: Vec<String> = Vec::new();
    if number.is_none() {
        reasons.push("No page was named; a search only locates candidate pages.".into());
    }
    if result["grade"] != "exact" {
        reasons.push("The quotation is not an exact match.".into());
    }
    if number.is_some() && (result["provenance"] != "native" || result["needs_review"] != false) {
        reasons.push("The page is OCR text or flagged for review.".into());
    }
    reasons.extend(source_problems(root, sha, sources)?);
    Ok(reasons)
}

/// The stored paragraphs must be exactly those the indexed pages yield today.
fn check_paragraphs(
    connection: &Connection,
    sha: &str,
    pages: &[Page],
    readings: Option<&[String]>,
) -> Result<()> {
    let attempt = connection.prepare(
        "SELECT ordinal,label,pdf_page,needs_review,candidate,text FROM paragraphs
        WHERE document_sha256=?1 ORDER BY ordinal",
    );
    let mut statement = attempt?;
    let mut stored = Vec::new();
    for row in statement.query_map([sha], |r| {
        Ok((
            r.get(0)?,
            r.get(1)?,
            r.get(2)?,
            r.get(3)?,
            r.get::<_, String>(4)?,
            r.get(5)?,
        ))
    })? {
        let (ordinal, label, page, review, candidate, text) = row?;
        stored.push((
            ordinal,
            label,
            page,
            review,
            serde_json::from_str(&candidate)?,
            text,
        ));
    }
    if stored != paragraph_rows(pages, readings)? {
        return Err("paragraph table differs from the indexed pages; rebuild the index".into());
    }
    Ok(())
}

const DERIVED_DIFFERS: &str = "derived facts differ from the snapshot's sources; rebuild the index";

/// Every stored paragraph (schema 3), citation and document fact (schema 4) must be what
/// the indexed pages, the stored catalogue rows and `catalogue.json` yield today.
fn check_derived(root: &Path, connection: &Connection) -> Result<()> {
    let schema = schema_version(connection)?;
    let documents: Vec<(String, String)> = connection
        .prepare("SELECT sha256,metadata FROM documents")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<std::result::Result<_, _>>()?;
    let second_reader = SecondReaderIndex::load(root)?;
    for (sha, metadata) in documents {
        let pages = document_pages(connection, &sha)?;
        let reading = match second_reader.as_ref() {
            Some(index) => index.reading(&sha, pages.len())?,
            None => None,
        };
        let readings = reading.as_ref().map(|(_, texts)| texts.as_slice());
        check_paragraphs(connection, &sha, &pages, readings)?;
        let citations = if schema >= 4 {
            check_citations(connection, &sha, &metadata, &pages)
        } else {
            Ok(())
        };
        citations?;
    }
    if schema >= 4 {
        check_facts(root, connection)
    } else {
        Ok(())
    }
}

/// The stored citations of one document must be those its pages and metadata yield.
fn check_citations(
    connection: &Connection,
    sha: &str,
    metadata: &str,
    pages: &[Page],
) -> Result<()> {
    let metadata: Vec<Value> = serde_json::from_str(metadata)?;
    let attempt = connection.prepare_cached(
        "SELECT pdf_page,line,cited_standard,cited_label,kind FROM citations
        WHERE citing_document_sha256=?1 ORDER BY id",
    );
    let stored = attempt?
        .query_map([sha], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
        })?
        .collect::<std::result::Result<Vec<CitationRow>, _>>()?;
    derived_matches(stored == citation_rows(&metadata, pages)?)
}

/// The error for a stored paragraph, citation or fact that differs from what the pages give.
fn derived_matches(same: bool) -> Result<()> {
    if same {
        Ok(())
    } else {
        Err(DERIVED_DIFFERS.into())
    }
}

fn check_facts(root: &Path, connection: &Connection) -> Result<()> {
    let catalogue: Value = read_json(&root.join("catalogue.json"))?;
    let attempt = connection.prepare(
        "SELECT document_sha256,validity,reporting_tier FROM document_facts
        ORDER BY document_sha256",
    );
    let mut statement = attempt?;
    let mut stored = Vec::new();
    for row in statement.query_map([], |r| {
        Ok((r.get(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?))
    })? {
        let (sha, validity, tier): (String, String, String) = row?;
        let facts = (
            sha,
            serde_json::from_str(&validity)?,
            serde_json::from_str(&tier)?,
        );
        stored.push(facts);
    }
    if stored != derive_facts(connection, &catalogue)? {
        return Err(DERIVED_DIFFERS.into());
    }
    Ok(())
}

/// Fails unless SQLite's own consistency check of the index reads `ok`.
fn check_integrity(connection: &Connection) -> Result<()> {
    let integrity: String = connection.query_row("PRAGMA integrity_check", [], |row| row.get(0))?;
    if integrity == "ok" {
        Ok(())
    } else {
        Err(format!("SQLite integrity check failed: {integrity}").into())
    }
}

fn verify(root: &Path, connection: &Connection) -> Result<Value> {
    check_integrity(connection)?;
    let sources: Sources = read_json(&root.join("source/manifest.json"))?;
    for source in sources.files {
        if file_hash(&root.join("source").join(filename(&source.filename)?))? != source.sha256 {
            return Err(format!("source digest differs: {}", source.filename).into());
        }
    }
    let mut statement =
        connection.prepare("SELECT sha256,page_count,pages_sha256 FROM documents")?;
    for row in statement.query_map([], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, u32>(1)?,
            row.get::<_, String>(2)?,
        ))
    })? {
        let (sha, expected, digest) = row?;
        valid_sha(&sha)?;
        if file_hash(&root.join("extracted").join(&sha).join("pages.jsonl"))? != digest {
            return Err("extraction digest differs".into());
        }
        let attempt = connection.query_row(
            "SELECT count(*) FROM pages WHERE document_sha256=?1",
            [&sha],
            |row| row.get(0),
        );
        let actual: u32 = attempt?;
        if actual != expected {
            return Err("indexed page count differs".into());
        }
    }
    let derived = if schema_version(connection)? >= 3 {
        check_derived(root, connection)
    } else {
        Ok(())
    };
    derived?;
    let mut statement = connection.prepare("SELECT text,text_sha256 FROM pages")?;
    for row in statement.query_map([], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
    })? {
        let (text, digest) = row?;
        if hash(text.as_bytes()) != digest {
            return Err("indexed text digest differs".into());
        }
    }
    Ok(
        json!({"verified":true,"index_sha256":file_hash(&root.join("index.sqlite3"))?,
        "stats":stats(connection)?}),
    )
}

#[cfg(feature = "extract")]
fn extract_command(root: &Path) -> Result<Value> {
    extract::command(root, &extract::PdfInspector::from_env()?)
}
#[cfg(not(feature = "extract"))]
fn extract_command(_: &Path) -> Result<Value> {
    Err(
        "extract is not in this build; build with `cargo build --release --features extract`"
            .into(),
    )
}

fn run_search(connection: &Connection, query: &str, raw_flags: &[String]) -> Result<Value> {
    let mut words = raw_flags.to_vec();
    let stem = take_flag(&mut words, "--stem");
    let paragraphs = take_flag(&mut words, "--paragraphs");
    let mut options = QueryOptions::parse(&words)?;
    options.stem = stem;
    options.paragraphs = paragraphs;
    search(connection, query, &options)
}

fn run_verify_quote(root: &Path, connection: &Connection, arguments: &[String]) -> Result<Value> {
    let (positional, as_at) = if arguments.len() >= 4 && arguments[arguments.len() - 2] == "--as-at"
    {
        (
            &arguments[..arguments.len() - 2],
            Some(parse_as_at(&arguments[arguments.len() - 1])?),
        )
    } else {
        (arguments, None)
    };
    match positional {
        [sha, quote] => verify_quote(root, connection, sha, None, quote, as_at.as_deref()),
        [sha, page_arg, quote] => verify_quote(
            root,
            connection,
            sha,
            Some(page_arg.parse()?),
            quote,
            as_at.as_deref(),
        ),
        _ => Err("invalid command or arguments".into()),
    }
}

fn run(arguments: &[String]) -> Result<Value> {
    if arguments.len() < 2 {
        return Err(
            "usage: aasb-corpus <extract|build|stats|catalogue|search|paragraph|page|verify-quote|verify|checklist|gap-check|mcp|stale> SNAPSHOT [arguments]"
                .into(),
        );
    }
    let root = Path::new(&arguments[1]);
    match (arguments[0].as_str(), arguments.len()) {
        ("extract", 2) => return extract_command(root),
        ("build", 2) => return build(root),
        ("stale", _) => return stale::command(root, &arguments[2..]),
        _ => {}
    }
    let connection = open(root)?;
    match arguments
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .as_slice()
    {
        ["stats", _] => stats(&connection),
        ["catalogue", _, ..] => catalogue(&connection, &QueryOptions::parse(&arguments[2..])?),
        ["search", _, query, ..] => run_search(&connection, query, &arguments[3..]),
        ["paragraph", _, doc, label, ..] => {
            let (context, as_at) = paragraph_options(&arguments[4..])?;
            paragraph(root, &connection, doc, label, context, as_at.as_deref())
        }
        ["page", _, doc, num, ..] => {
            let as_at = optional_as_at_arg(&arguments[4..])?;
            page(&connection, doc, num.parse()?, as_at.as_deref())
        }
        ["verify", _] => verify(root, &connection),
        ["checklist", _, doc] => checklist::checklist(&connection, doc),
        ["gap-check", _, doc, path] => gap_check(&connection, doc, path),
        ["verify-quote", _, _, _, ..] => run_verify_quote(root, &connection, &arguments[2..]),
        _ => Err("invalid command or arguments".into()),
    }
}

fn main() {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    if arguments == ["--version"] {
        println!("aasb-corpus {}", env!("CARGO_PKG_VERSION"));
        return;
    }
    // The server owns stdout, so it prints no result of its own.
    let outcome = if arguments.len() == 2 && arguments[0] == "mcp" {
        mcp::serve(Path::new(&arguments[1])).map(|()| None)
    } else {
        run(&arguments).map(Some)
    };
    match outcome {
        Ok(Some(value)) => {
            println!(
                "{}",
                serde_json::to_string_pretty(&value).expect("JSON output")
            );
            if arguments[0] == "stale" {
                std::process::exit(stale::exit_code(&value));
            }
            if arguments[0] == "verify-quote" && value["grade"] == "none" {
                std::process::exit(1);
            }
        }
        Ok(None) => {}
        Err(error) => {
            eprintln!("{error}");
            std::process::exit(1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    /// Fixture snapshot folder, removed when the test finishes.
    struct Fixture(std::path::PathBuf);
    impl std::ops::Deref for Fixture {
        type Target = Path;
        fn deref(&self) -> &Path {
            &self.0
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    fn fixture() -> Fixture {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        static COUNT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let count = COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("target/test-data")
            .join(format!("{}-{unique}-{count}", std::process::id()));
        fs::create_dir_all(root.join("source")).unwrap();
        let content =
            b"Fabricated source bytes from the Croft Manor library for an index contract test";
        let sha = hash(content);
        fs::write(root.join("source/sample.pdf"), content).unwrap();
        let sources = json!({"files":[{"filename":"sample.pdf","source_url":"https://example.invalid/sample.pdf","sha256":sha,"page_count":1}]});
        fs::write(
            root.join("source/manifest.json"),
            serde_json::to_vec(&sources).unwrap(),
        )
        .unwrap();
        let folder = root.join("extracted").join(&sha);
        fs::create_dir_all(&folder).unwrap();
        let pages = "{\"page\":1,\"text\":\"A fabricated lease liability\",\"provenance\":\"native\",\"needs_review\":false}\n";
        fs::write(folder.join("pages.jsonl"), pages).unwrap();
        let extraction = json!({"source_manifest_sha256":file_hash(&root.join("source/manifest.json")).unwrap(),
            "documents":[{"sha256":sha,"page_count":1,"pages_sha256":hash(pages.as_bytes())}],"failures":[]});
        fs::write(
            root.join("extracted/manifest.json"),
            serde_json::to_vec(&extraction).unwrap(),
        )
        .unwrap();
        fs::write(
            root.join("catalogue.json"),
            "{\"versions\":[],\"amendments\":[]}",
        )
        .unwrap();
        Fixture(root)
    }
    #[test]
    fn complete_build_verifies_and_refuses_to_replace_an_index() {
        let root = fixture();
        assert_eq!(build(&root).unwrap()["pages"], 1);
        let connection = open(&root).unwrap();
        let verified = verify(&root, &connection).unwrap();
        assert_eq!(verified["verified"], true);
        assert_eq!(
            verified["index_sha256"],
            file_hash(&root.join("index.sqlite3")).unwrap()
        );
        assert!(build(&root).is_err());
        fs::write(root.join("source/sample.pdf"), b"Changed source").unwrap();
        assert!(verify(&root, &connection).is_err());
    }
    #[test]
    fn oversized_paragraphs_keep_their_search_text() {
        let text = format!(
            "35 A fabricated requirement {}.\nfabricatedmarker ends it.\n36 Next.",
            "word ".repeat(14_000)
        );
        let pages = [Page {
            page: 1,
            text,
            provenance: "native".into(),
            needs_review: false,
        }];
        let rows = paragraph_rows(&pages, None).unwrap();
        let (_, label, _, review, candidate, search) = &rows[0];
        assert_eq!(label, "35");
        assert!(review);
        assert_eq!(candidate["fragments"][0]["text"], Value::Null);
        assert!(search.starts_with("35 A fabricated requirement word"));
        assert!(search.ends_with("fabricatedmarker ends it."));
    }

    #[test]
    fn verify_refuses_a_paragraph_table_that_differs_from_the_pages() {
        let root = fixture();
        build(&root).unwrap();
        let connection = Connection::open(root.join("index.sqlite3")).unwrap();
        assert_eq!(verify(&root, &connection).unwrap()["verified"], true);
        // The fixture page has no paragraph anchor, so any stored row is stale.
        connection
            .execute(
                "INSERT INTO paragraphs(document_sha256,ordinal,label,pdf_page,needs_review,candidate,text)
                SELECT sha256,0,'1',1,0,'{}','' FROM documents",
                [],
            )
            .unwrap();
        assert!(verify(&root, &connection).is_err());
    }
    #[test]
    fn changed_extraction_cannot_publish_an_index() {
        let root = fixture();
        let extraction: Extraction = read_json(&root.join("extracted/manifest.json")).unwrap();
        fs::write(
            root.join("extracted")
                .join(&extraction.documents[0].sha256)
                .join("pages.jsonl"),
            "changed",
        )
        .unwrap();
        assert!(build(&root).is_err());
        assert!(!root.join("index.sqlite3").exists());
        // A failed build must not leave a staging file that blocks a corrected rebuild.
        assert!(!root.join("index.sqlite3.partial").exists());
    }
    fn grade_quote(quote: &str, text: &str) -> Result<Value> {
        let norm = literal(quote);
        let words: Vec<&str> = norm.split_whitespace().collect();
        let prepared = PreparedQuote::new(quote, &norm, &words)?;
        let mut scratch = QuoteScratch::new(prepared.words.len());
        prepared.grade(text, &mut scratch)
    }
    fn grade(quote: &str, text: &str) -> Value {
        grade_quote(quote, text).unwrap()["grade"].clone()
    }
    #[test]
    fn quotation_is_case_sensitive_and_rejects_blank() {
        assert_eq!(grade("deduct from", "You can deduct from income"), "exact");
        assert_eq!(grade("Deduct from", "You can deduct from income"), "none");
        assert!(grade_quote("  ", "text").is_err());
    }
    #[test]
    fn quoted_words_cannot_match_inside_a_different_word() {
        for (quote, text) in [
            ("recognise", "derecognise"),
            ("recognise", "recognised"),
            ("recognise", "érecognise"),
            ("recognise", "recognise_1"),
            ("9", "19"),
            ("cafe", "cafe\u{301}"),
            ("\u{301}", "e\u{301}"),
            ("office", "backof\u{fb01}ce"),
            ("oﬃce", "offices"),
            ("recognise this", "derecognise  this"),
        ] {
            assert_eq!(grade(quote, text), "none", "{quote} in {text}");
        }
        assert_eq!(
            grade("recognise", "derecognise, then (recognise)."),
            "exact"
        );
        assert_eq!(grade("net net", "xnet net net"), "exact");
        assert_eq!(grade("oﬃce", "The (office)."), "normalised");
        assert_eq!(grade("é é", "ré é é"), "exact");
        assert_eq!(grade("(a", "(ab (a)"), "exact");
        assert_eq!(grade("(a)", "12(a)ii"), "exact");
        assert_eq!(grade("office", "backoffice (of\u{fb01}ce)"), "normalised");
    }

    #[test]
    fn compatibility_matching_preserves_the_tax_corpus_contract() {
        assert_eq!(grade("40-1", "40\u{2011}1"), "normalised");
        assert_eq!(grade("office", "of\u{fb01}ce"), "normalised");
        assert_eq!(
            grade("can deduct from", "You can\n deduct  from"),
            "normalised"
        );
    }
    #[test]
    fn partial_grades_report_the_longest_run_of_quotation_words() {
        let text = "A fabricated lessee measures the lease liability at cost.";
        let partial = grade_quote(
            "Always: a lessee measures the lease liability at fair value.",
            text,
        )
        .unwrap();
        assert_eq!(partial["grade"], "partial");
        assert_eq!(partial["matched_words"], 6);
        assert_eq!(grade_rank(&partial), (1, 6));
        assert_eq!(partial["quote_words"], 10);
        assert_eq!(partial["first_matched_word"], 3);
        assert_eq!(grade("the lease liability differs", text), "none");
    }

    /// Fixture snapshot whose only source PDF is indexed with 3 fabricated pages.
    fn quote_fixture() -> (Fixture, Connection, String) {
        let root = fixture();
        let sources: Sources = read_json(&root.join("source/manifest.json")).unwrap();
        let sha = sources.files[0].sha256.clone();
        let connection = Connection::open_in_memory().unwrap();
        schema(&connection).unwrap();
        connection
            .execute(
                "INSERT INTO documents VALUES(?1,3,'[{\"filename\":\"sample.pdf\"}]','[]',?1)",
                [&sha],
            )
            .unwrap();
        for (number, text, provenance) in [
            (1, "A fabricated lease\nliability is measured.", "native"),
            (2, "A fabricated lease liability is measured.", "native"),
            (3, "A fabricated lease liability is measured.", "ocr"),
        ] {
            connection.execute("INSERT INTO pages(document_sha256,page,text,text_sha256,provenance,needs_review) VALUES(?1,?2,?3,?4,?5,?6)",
                params![sha,number,text,hash(text.as_bytes()),provenance,provenance == "ocr"]).unwrap();
        }
        (root, connection, sha)
    }
    #[test]
    fn a_quotation_over_the_limit_is_refused_before_grading() {
        let (root, connection, sha) = quote_fixture();
        // Characters, not bytes: 16,384 two-byte characters are still graded.
        let at_limit = "é".repeat(MAX_QUOTE_CHARS);
        let graded = verify_quote(&root, &connection, &sha, Some(2), &at_limit, None).unwrap();
        assert_eq!(graded["grade"], "none");
        let over = "word ".repeat(MAX_QUOTE_CHARS / 5 + 1);
        for page in [Some(2), None] {
            let error = verify_quote(&root, &connection, &sha, page, &over, None).unwrap_err();
            assert!(
                error.to_string().contains("over 16,384 characters"),
                "{error}"
            );
        }
    }

    /// `count` distinct 6-character words with the given first letter.
    fn distinct_words(letter: char, count: usize) -> String {
        (0..count).map(|n| format!("{letter}{n:05} ")).collect()
    }

    #[test]
    fn a_quotation_over_2048_words_is_refused_before_grading() {
        let (root, connection, sha) = quote_fixture();
        let at_limit = "word ".repeat(MAX_QUOTE_WORDS);
        let graded = verify_quote(&root, &connection, &sha, Some(2), &at_limit, None).unwrap();
        assert_eq!(graded["grade"], "none");
        let over = "word ".repeat(MAX_QUOTE_WORDS + 1);
        for page in [Some(2), None] {
            let error = verify_quote(&root, &connection, &sha, page, &over, None).unwrap_err();
            assert!(error.to_string().contains("over 2,048 words"), "{error}");
        }
    }

    #[test]
    fn a_page_over_4096_words_is_refused() {
        let at_limit = distinct_words('p', MAX_PAGE_WORDS);
        assert_eq!(grade("p00000 p00001", &at_limit), "exact");
        let over = distinct_words('p', MAX_PAGE_WORDS + 1);
        let error = grade_quote("p00000 p00001", &over).unwrap_err();
        assert!(error.to_string().contains("over 4,096 words"), "{error}");
    }

    #[test]
    fn the_largest_accepted_grading_finishes_within_5_seconds() {
        // Worst case: no exact or normalised match, so every page word meets every
        // quotation word in the partial search; equal-length words force full comparisons.
        let page = distinct_words('p', MAX_PAGE_WORDS);
        let quote = distinct_words('q', MAX_QUOTE_WORDS);
        let started = std::time::Instant::now();
        assert_eq!(grade(&quote, &page), "none");
        let elapsed = started.elapsed();
        assert!(elapsed < std::time::Duration::from_secs(5), "{elapsed:?}");
    }

    #[test]
    fn only_exact_matches_on_a_named_native_page_are_verified() {
        let (root, connection, sha) = quote_fixture();
        let verify_quote = |page, quote| verify_quote(&root, &connection, &sha, page, quote, None);
        let quote = "fabricated lease liability";
        let exact = verify_quote(Some(2), quote).unwrap();
        assert_eq!(exact["grade"], "exact");
        assert_eq!(exact["verified"], true);
        assert_eq!(exact["unverified_reasons"], json!([]));
        assert_eq!(exact["matches"], true);
        assert_eq!(exact["pdf_page"], 2);
        assert_eq!(
            exact["page_text_sha256"],
            hash(b"A fabricated lease liability is measured.")
        );
        assert_eq!(exact["document_sha256"], sha);
        for (page, grade) in [(1, "normalised"), (3, "exact")] {
            let found = verify_quote(Some(page), quote).unwrap();
            assert_eq!(found["grade"], grade);
            assert_eq!(found["verified"], false);
            assert_eq!(found["matches"], false);
            assert_eq!(found["unverified_reasons"].as_array().unwrap().len(), 1);
        }
        let searched = verify_quote(None, quote).unwrap();
        assert_eq!(searched["grade"], "exact");
        assert_eq!(searched["verified"], false);
        assert_eq!(searched["located_page_count"], 2);
        assert_eq!(searched["pages"][0]["pdf_page"], 2);
        let missing = verify_quote(None, "an unrelated quotation").unwrap();
        assert_eq!(missing["grade"], "none");
        assert_eq!(missing["pages"], json!([]));
        assert!(verify_quote(Some(4), quote).is_err());
        connection
            .execute("UPDATE pages SET text='changed' WHERE page=2", [])
            .unwrap();
        assert!(verify_quote(Some(2), quote).is_err());
    }
    #[test]
    fn a_missing_or_replaced_source_pdf_is_never_verified() {
        let (root, connection, sha) = quote_fixture();
        let checked =
            || verify_quote(&root, &connection, &sha, Some(2), "lease liability", None).unwrap();
        assert_eq!(checked()["verified"], true);
        let source = root.join("source/sample.pdf");
        fs::write(&source, b"Replaced fabricated bytes").unwrap();
        let replaced = checked();
        assert_eq!(replaced["verified"], false);
        assert_eq!(replaced["matches"], false);
        assert!(
            replaced["unverified_reasons"][0]
                .as_str()
                .unwrap()
                .contains("no longer matches")
        );
        fs::remove_file(&source).unwrap();
        let removed = checked();
        assert_eq!(removed["verified"], false);
        assert!(
            removed["unverified_reasons"][0]
                .as_str()
                .unwrap()
                .contains("missing")
        );
    }
    #[test]
    fn every_missing_or_replaced_source_file_is_reported() {
        let (root, connection, sha) = quote_fixture();
        connection
            .execute(
                "UPDATE documents SET aliases='[{\"filename\":\"sample.pdf\"},{\"filename\":\"copy.pdf\"}]'",
                [],
            )
            .unwrap();
        fs::write(root.join("source/sample.pdf"), b"Replaced fabricated bytes").unwrap();
        let checked =
            verify_quote(&root, &connection, &sha, Some(2), "lease liability", None).unwrap();
        assert_eq!(checked["verified"], false);
        assert_eq!(
            checked["unverified_reasons"],
            json!([
                "Source PDF file sample.pdf no longer matches the document hash.",
                "Source PDF file copy.pdf is missing or unreadable."
            ])
        );
    }
    #[test]
    fn source_names_cannot_escape_the_snapshot() {
        for name in ["", ".", "..", "../a.pdf", "a/b.pdf", "a\\b.pdf", "C:foo"] {
            assert!(filename(name).is_err());
        }
        assert_eq!(filename("001-source.pdf").unwrap(), "001-source.pdf");
    }
    #[test]
    fn fts_search_and_page_lookup_preserve_citations() {
        let connection = Connection::open_in_memory().unwrap();
        schema(&connection).unwrap();
        let sha = "a".repeat(64);
        connection.execute("INSERT INTO documents VALUES(?1,1,?2,'[]',?1)",params![sha,"[{\"filename\":\"sample.pdf\",\"source_url\":\"https://example.invalid/sample.pdf\"}]"]).unwrap();
        connection
            .execute(
                "INSERT INTO pages(document_sha256,page,text,text_sha256,provenance,needs_review)
            VALUES(?1,1,'A lease liability is measured here',?2,'native',0)",
                params![sha, hash(b"A lease liability is measured here")],
            )
            .unwrap();
        connection
            .execute("INSERT INTO pages_fts(pages_fts) VALUES('rebuild')", [])
            .unwrap();
        let found = search(&connection, "\"lease liability\"", &QueryOptions::default()).unwrap();
        assert_eq!(found["results"][0]["pdf_page"], 1);
        assert_eq!(found["results"][0]["sources"][0]["filename"], "sample.pdf");
        assert_eq!(
            page(&connection, &sha, 1, None).unwrap()["text"],
            "A lease liability is measured here"
        );
        assert!(page(&connection, &sha, 2, None).is_err());
        assert!(search(&connection, "   ", &QueryOptions::default()).is_err());
        assert!(search(&connection, "\"", &QueryOptions::default()).is_err());
    }
    fn paragraph_fixture() -> (Fixture, Connection, String) {
        let root = fixture();
        let sources: Sources = read_json(&root.join("source/manifest.json")).unwrap();
        let sha = sources.files[0].sha256.clone();
        let connection = Connection::open_in_memory().unwrap();
        schema(&connection).unwrap();
        let text = "35 A fabricated requirement.\n36 Next requirement.";
        connection
            .execute(
                "INSERT INTO documents VALUES(?1,1,'[{\"filename\":\"sample.pdf\"}]','[]',?1)",
                [&sha],
            )
            .unwrap();
        connection.execute("INSERT INTO pages(document_sha256,page,text,text_sha256,provenance,needs_review) VALUES(?1,1,?2,?3,'native',0)",
            params![sha, text, hash(text.as_bytes())]).unwrap();
        store_paragraphs(&connection);
        (root, connection, sha)
    }
    fn lookup_35(root: &Path, connection: &Connection, sha: &str) -> Result<Value> {
        paragraph(root, connection, sha, "35", None, None)
    }
    /// Stores the paragraphs and document facts of what was inserted so far, as `build` does.
    fn store_paragraphs(connection: &Connection) {
        connection
            .execute_batch("DELETE FROM paragraphs; DELETE FROM document_facts;")
            .unwrap();
        insert_facts(connection, &json!({})).unwrap();
        let mut statement = connection.prepare("SELECT sha256 FROM documents").unwrap();
        let documents: Vec<String> = statement
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<std::result::Result<_, _>>()
            .unwrap();
        for sha in documents {
            let pages = document_pages(connection, &sha).unwrap();
            insert_paragraphs(connection, &sha, &pages, None).unwrap();
        }
    }
    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "one fixture walks each way a second reading can be stale, in sequence"
    )]
    fn paragraph_lookup_requires_an_unchanged_second_reading() {
        let (root, connection, sha) = paragraph_fixture();
        let source_manifest = root.join("source/manifest.json");
        let status = || lookup_35(&root, &connection, &sha).map(|r| r["status"].clone());
        assert_eq!(status().unwrap(), "found_unconfirmed");
        let folder = root.join("second-reader");
        fs::create_dir_all(folder.join(&sha)).unwrap();
        let entry = |digest: &str| json!([{"sha256":sha,"page_count":1,"pages_sha256":digest}]);
        let write = |pages: &str, change: &dyn Fn(&mut Value)| {
            fs::write(folder.join(&sha).join("pages.jsonl"), pages).unwrap();
            let mut manifest = json!({"schema_version":1,"reader":"pypdf","reader_version":"0-test",
                "source_manifest_sha256":file_hash(&source_manifest).unwrap(),
                "documents":entry(&hash(pages.as_bytes())),"failures":[]});
            change(&mut manifest);
            fs::write(folder.join("manifest.json"), manifest.to_string()).unwrap();
        };
        let reading = "{\"page\":1,\"text\":\"35 A fabri cated requirement. 36 Next\"}\n";
        write(reading, &|_| {});
        assert_eq!(status().unwrap(), "found");
        let other = "{\"page\":1,\"text\":\"35 Another requirement. 36 Next\"}\n";
        write(other, &|_| {});
        assert_eq!(status().unwrap(), "needs_review");
        // A recorded pypdf failure for this PDF is the only other unavailable case.
        write(reading, &|m| {
            m["documents"] = json!([]);
            m["failures"] = json!([{"filename":"sample.pdf","sha256":sha,"error":"fabricated"}]);
        });
        assert_eq!(status().unwrap(), "found_unconfirmed");
        let stale: [&dyn Fn(&mut Value); 7] = [
            &|m| m["documents"] = entry(&hash(other.as_bytes())),
            &|m| m["documents"] = json!([]),
            &|m| m["failures"] = json!([{"sha256":sha}]),
            &|m| m["schema_version"] = json!(2),
            &|m| m["reader"] = json!("another reader"),
            &|m| m["source_manifest_sha256"] = json!("0".repeat(64)),
            &|m| m["documents"][0]["page_count"] = json!(2),
        ];
        for change in stale {
            write(reading, change);
            assert!(status().is_err());
        }
        let two = format!("{reading}{{\"page\":2,\"text\":\"\"}}\n");
        write(&two, &|_| {});
        assert!(status().is_err());
        write("{\"page\":2,\"text\":\"\"}\n", &|_| {});
        assert!(status().is_err());
        write(reading, &|_| {});
        let original = fs::read(&source_manifest).unwrap();
        fs::write(&source_manifest, [original.as_slice(), b" "].concat()).unwrap();
        assert!(status().is_err());
        fs::write(&source_manifest, original).unwrap();
        assert_eq!(status().unwrap(), "found");
        fs::remove_file(folder.join("manifest.json")).unwrap();
        assert!(status().is_err());
    }
    #[test]
    fn source_problems_are_reported_when_a_wordless_fragment_needs_review() {
        let (root, connection, sha) = paragraph_fixture();
        let first = "35 A fabricated requirement.";
        connection
            .execute(
                "UPDATE pages SET text=?1,text_sha256=?2",
                params![first, hash(first.as_bytes())],
            )
            .unwrap();
        let second = "--\n36 Next requirement.";
        connection.execute("INSERT INTO pages(document_sha256,page,text,text_sha256,provenance,needs_review) VALUES(?1,2,?2,?3,'native',0)",
            params![sha, second, hash(second.as_bytes())]).unwrap();
        store_paragraphs(&connection);
        fs::write(root.join("source/sample.pdf"), b"Replaced fabricated bytes").unwrap();
        let result = paragraph(&root, &connection, &sha, "35", None, None).unwrap();
        assert_eq!(result["candidates"][0]["fragments"][1]["text"], "--");
        assert_eq!(result["status"], "needs_review");
        assert_eq!(result["second_reader"]["status"], "source_changed");
        assert_eq!(
            result["second_reader"]["reasons"],
            json!(["Source PDF file sample.pdf no longer matches the document hash."])
        );
    }
    #[test]
    fn a_replaced_or_removed_source_pdf_is_never_confirmed() {
        let (root, connection, sha) = paragraph_fixture();
        let folder = root.join("second-reader");
        fs::create_dir_all(folder.join(&sha)).unwrap();
        let pages = "{\"page\":1,\"text\":\"35 A fabricated requirement. 36 Next\"}\n";
        fs::write(folder.join(&sha).join("pages.jsonl"), pages).unwrap();
        let manifest = json!({"schema_version":1,"reader":"pypdf","reader_version":"0-test",
            "source_manifest_sha256":file_hash(&root.join("source/manifest.json")).unwrap(),
            "documents":[{"sha256":sha,"page_count":1,"pages_sha256":hash(pages.as_bytes())}],
            "failures":[]});
        fs::write(folder.join("manifest.json"), manifest.to_string()).unwrap();
        let lookup = || paragraph(&root, &connection, &sha, "35", None, None).unwrap();
        assert_eq!(lookup()["status"], "found");
        let source = root.join("source/sample.pdf");
        fs::write(&source, b"Replaced fabricated bytes").unwrap();
        let replaced = lookup();
        assert_eq!(replaced["status"], "found_unconfirmed");
        assert_eq!(replaced["second_reader"]["status"], "source_changed");
        assert_eq!(
            replaced["second_reader"]["reasons"],
            json!(["Source PDF file sample.pdf no longer matches the document hash."])
        );
        fs::remove_file(&source).unwrap();
        let removed = lookup();
        assert_eq!(removed["status"], "found_unconfirmed");
        assert_eq!(
            removed["second_reader"]["reasons"],
            json!(["Source PDF file sample.pdf is missing or unreadable."])
        );
    }
    #[test]
    fn whitespace_pages_are_counted_for_review() {
        let connection = Connection::open_in_memory().unwrap();
        schema(&connection).unwrap();
        let sha = "b".repeat(64);
        connection
            .execute("INSERT INTO documents VALUES(?1,1,'[]','[]',?1)", [&sha])
            .unwrap();
        for (page, text) in [(1, "\n\t\u{a0}"), (2, "Reviewable text")] {
            connection
                .execute(
                    "INSERT INTO pages(document_sha256,page,text,text_sha256,provenance,needs_review)
                    VALUES(?1,?2,?3,?4,'native',1)",
                    params![sha, page, text, hash(text.as_bytes())],
                )
                .unwrap();
        }
        assert_eq!(stats(&connection).unwrap()["empty_pages"], 1);
    }

    #[test]
    fn catalogue_handles_legacy_documents_and_caps_citations_by_kind() {
        let connection = search_fixture();
        connection.execute_batch("PRAGMA user_version=3;").unwrap();
        let documents = matching_documents(&connection, &QueryOptions::default()).unwrap();
        assert_eq!(documents.len(), 3);
        assert!(documents[0].get("validity").is_none());

        for (line, kind) in (1..=21)
            .map(|line| (line, "standard"))
            .chain([(1, "other")])
        {
            connection
                .execute(
                    "INSERT INTO citations(citing_document_sha256,pdf_page,line,cited_standard,cited_label,kind)
                    VALUES(?1,1,?2,'AASB16','35',?3)",
                    params!["a".repeat(64), line, kind],
                )
                .unwrap();
        }
        let citations = cited_by(&connection, &[json!({"standard":"AASB 16"})], "35").unwrap();
        assert_eq!(citations["total"], 22);
        assert_eq!(citations["truncated"], true);
        assert_eq!(citations["standards"].as_array().unwrap().len(), 20);
        assert_eq!(citations["other"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn derived_checks_reject_invalid_stored_row_types() {
        let (root, connection, sha) = paragraph_fixture();
        connection
            .execute("UPDATE pages SET provenance=x'FF'", [])
            .unwrap();
        let page_error = document_pages(&connection, &sha).err().unwrap();
        connection
            .execute_batch(
                "UPDATE pages SET provenance='native'; UPDATE documents SET metadata=x'FF';",
            )
            .unwrap();
        let metadata_error = check_derived(&root, &connection).unwrap_err();
        connection
            .execute(
                "INSERT INTO citations(citing_document_sha256,pdf_page,line,cited_standard,cited_label,kind)
                 VALUES(?1,'invalid',1,'AASB 16','35','standard')",
                [&sha],
            )
            .unwrap();
        let citation_error = check_citations(&connection, &sha, "[]", &[]).unwrap_err();
        for (error, column) in [
            (page_error, "provenance"),
            (metadata_error, "metadata"),
            (citation_error, "pdf_page"),
        ] {
            assert!(
                matches!(error.downcast_ref::<rusqlite::Error>(),
                    Some(rusqlite::Error::InvalidColumnType(_, name, _)) if name == column),
                "{error}"
            );
        }
    }

    fn search_fixture() -> Connection {
        let connection = Connection::open_in_memory().unwrap();
        schema(&connection).unwrap();
        for (id, standard) in [('a', "AASB 1"), ('b', "AASB 16"), ('c', "AASB 16")] {
            let sha = id.to_string().repeat(64);
            let metadata = json!([{"standard":standard,"version_label":format!("Fabricated {id}"),"applies_to_periods_text":"Fabricated period"}]);
            connection
                .execute(
                    "INSERT INTO documents VALUES(?1,3,'[]',?2,?1)",
                    params![sha, metadata.to_string()],
                )
                .unwrap();
            for number in 1..=3 {
                let text = "35 A fabricated lease liability requirement.\n36 Next requirement.";
                connection.execute("INSERT INTO pages(document_sha256,page,text,text_sha256,provenance,needs_review) VALUES(?1,?2,?3,?4,'native',0)",
                    params![sha,number,text,hash(text.as_bytes())]).unwrap();
            }
        }
        connection
            .execute("INSERT INTO pages_fts(pages_fts) VALUES('rebuild')", [])
            .unwrap();
        store_paragraphs(&connection);
        connection
    }

    #[test]
    fn ordered_terms_require_distinct_plain_words_in_one_version() {
        let options = QueryOptions {
            stem: true,
            paragraphs: true,
            version: Some("a".repeat(64)),
            ..Default::default()
        };
        for query in [
            "cash flow",
            "cash AND flow",
            "cash OR flow",
            "cash NOT flow",
            "cash flow Cash",
            "cash flow invest*",
            "cash \"flow from\" investing",
            "one two three four five six seven eight nine",
        ] {
            assert!(order_terms(query, &options).is_none(), "{query}");
        }
        let words = order_terms("Cash  flow\tinvesting", &options).unwrap();
        assert_eq!(
            wording("26 cash and cash FLOW from investing.", &words),
            Wording::InOrder(5)
        );
        assert_eq!(
            wording("flows, cashflow and investing", &words),
            Wording::StemOnly
        );
        assert_eq!(
            wording("Flow then cash flow from investing", &words),
            Wording::Literal(5)
        );
    }

    #[test]
    fn wording_prefers_query_order_without_displacing_literal_hits() {
        use Wording::{InOrder, Literal, StemOnly};
        let mut matches = [
            StemOnly,
            StemOnly,
            StemOnly,
            Literal(4),
            StemOnly,
            Literal(4),
            InOrder(4),
        ];
        assert_eq!(wording_swap(&matches), Some((4, 6)));
        assert_eq!(wording_swap(&matches[..6]), None);
        matches[3] = StemOnly;
        assert_eq!(wording_swap(&matches[..6]), Some((3, 5)));
        matches[0] = InOrder(4);
        assert_eq!(wording_swap(&matches), None);
    }

    #[test]
    fn shortlist_requires_a_tighter_ordered_match_and_a_small_score_gap() {
        use Wording::{InOrder, Literal};
        let mut pair = [InOrder(10), InOrder(9)];
        assert!(near_tie(&pair, [200.0, 199.0]));
        assert!(!near_tie(&pair, [200.0, 198.9]));
        assert!(!near_tie(&pair, [200.0, 200.0]));
        assert!(!near_tie(&pair[..1], [200.0, 199.0]));
        pair[0] = Literal(12);
        assert!(near_tie(&pair, [200.0, 199.0]));
        pair[1] = InOrder(12);
        assert!(!near_tie(&pair, [200.0, 199.0]));
        pair[1] = Literal(4);
        assert!(!near_tie(&pair, [200.0, 199.0]));
    }

    #[test]
    fn document_bounds_cache_pages_paragraphs_and_empty_documents() {
        let connection = search_fixture();
        let empty = "e".repeat(64);
        connection
            .execute("INSERT INTO documents VALUES(?1,0,'[]','[]',?1)", [&empty])
            .unwrap();
        let sha = "a".repeat(64);
        let mut cache = SearchCache::default();
        let page_bounds = document_bounds(&connection, "pages", &sha, Some(&mut cache)).unwrap();
        assert!(page_bounds.is_some());
        assert_eq!(cache.pages.get(&sha).copied(), Some(page_bounds));
        assert_eq!(
            document_bounds(&connection, "pages", &sha, Some(&mut cache)).unwrap(),
            page_bounds
        );
        let para_bounds =
            document_bounds(&connection, "paragraphs", &sha, Some(&mut cache)).unwrap();
        assert!(para_bounds.is_some());
        assert_eq!(
            document_bounds(&connection, "paragraphs", &sha, Some(&mut cache)).unwrap(),
            para_bounds
        );
        for _ in 0..2 {
            assert_eq!(
                document_bounds(&connection, "paragraphs", &empty, Some(&mut cache)).unwrap(),
                None
            );
        }
    }

    #[test]
    fn search_cache_covers_version_and_standard_lookups() {
        let connection = search_fixture();
        let rebuild = "INSERT INTO paragraphs_stem(paragraphs_stem) VALUES('rebuild')";
        connection.execute(rebuild, []).unwrap();
        let (sha, doc_b) = ("a".repeat(64), "b".repeat(64));
        let mut cache = SearchCache::default();
        let run = |o: &QueryOptions, c: &mut SearchCache| {
            search_with_cache(&connection, "lease", o, Some(c)).unwrap()
        };
        let mut opts = QueryOptions {
            paragraphs: true,
            stem: true,
            version: Some(sha.clone()),
            ..Default::default()
        };
        let first = run(&opts, &mut cache);
        assert_eq!(cache.schema_version, Some(4));
        assert!(cache.known_versions.contains(&sha) && cache.documents.contains_key(&sha));
        assert_eq!(first, run(&opts, &mut cache));
        opts.standard = Some("AASB 16".into());
        assert_eq!(run(&opts, &mut cache)["results"], json!([]));
        opts.version = Some(doc_b.clone());
        let b_miss = run(&opts, &mut cache);
        assert_eq!(b_miss["results"][0]["document_sha256"], doc_b);
        assert_eq!(b_miss, run(&opts, &mut cache));
        opts.version = None;
        opts.standard = Some("aasb16".into());
        let std_miss = run(&opts, &mut cache);
        assert!(cache.standards.contains_key("AASB16"));
        assert_eq!(std_miss, run(&opts, &mut cache));
        opts.standard = Some("AASB 999".into());
        assert_eq!(run(&opts, &mut cache)["results"], json!([]));
        assert!(!cache.standards.contains_key("AASB999"));
    }

    #[test]
    fn search_cache_reports_missing_versions_empty_docs_and_missing_tables() {
        let connection = search_fixture();
        let rebuild = "INSERT INTO paragraphs_stem(paragraphs_stem) VALUES('rebuild')";
        connection.execute(rebuild, []).unwrap();
        let empty = "e".repeat(64);
        connection
            .execute("INSERT INTO documents VALUES(?1,0,'[]','[]',?1)", [&empty])
            .unwrap();
        let mut cache = SearchCache::default();
        let mut opts = QueryOptions {
            paragraphs: true,
            stem: true,
            version: Some("f".repeat(64)),
            ..Default::default()
        };
        for standard in [Some("AASB 16".into()), None] {
            opts.standard = standard;
            let err = search_with_cache(&connection, "lease", &opts, Some(&mut cache)).unwrap_err();
            assert_eq!(err.to_string(), "version is not present in this snapshot");
        }
        assert!(catalogue(&connection, &opts).is_err());
        opts.version = Some(empty);
        let empty_res = search_with_cache(&connection, "lease", &opts, Some(&mut cache)).unwrap();
        assert_eq!(empty_res["results"], json!([]));
        let missing_docs = Connection::open_in_memory().unwrap();
        for standard in [None, Some("AASB 16".into())] {
            let missing = QueryOptions {
                version: Some("a".repeat(64)),
                standard,
                ..Default::default()
            };
            let err = selected_documents(&missing_docs, &missing, None).unwrap_err();
            assert!(err.to_string().contains("no such table: documents"));
        }
    }

    fn ordered_paragraph_fixture() -> (Connection, String) {
        let connection = Connection::open_in_memory().unwrap();
        schema(&connection).unwrap();
        let sha = "a".repeat(64);
        connection
            .execute("INSERT INTO documents VALUES(?1,1,'[]','[]',?1)", [&sha])
            .unwrap();
        for i in 0..25 {
            let text = if i == 19 || i == 20 {
                "cash flow investing"
            } else {
                "investing cash flows"
            };
            connection.execute(
                "INSERT INTO paragraphs(document_sha256,ordinal,label,pdf_page,needs_review,candidate,text)
                 VALUES(?1,?2,?2,1,0,'{}',?3)", params![sha,i,text]
            ).unwrap();
        }
        finish_tables(&connection, &json!({})).unwrap();
        (connection, sha)
    }

    #[test]
    fn label_lookup_skips_unrelated_rows_and_preserves_reading_order() -> Result<()> {
        use rusqlite::StatementStatus;

        let (connection, sha) = ordered_paragraph_fixture();
        for ordinal in [27, 26, -1] {
            connection.execute(
                "INSERT INTO paragraphs VALUES(NULL,?1,?2,'35',1,0,'{}','')",
                params![sha, ordinal],
            )?;
        }
        let range = (0, i64::MAX);
        let lookup = || stored_paragraphs(&connection, &sha, Some("35"), range);
        let rows = lookup()?;
        assert_eq!(rows.iter().map(|r| r.0).collect::<Vec<_>>(), [26, 27]);

        let miss_steps = || -> Result<i32> {
            let label = Some("99");
            let mut query = connection.prepare(stored_paragraph_sql(label))?;
            let found = query.exists(params![sha, label, range.0, range.1])?;
            assert!(!found, "the fixture has no paragraph 99");
            Ok(query.get_status(StatementStatus::VmStep))
        };
        let indexed = miss_steps()?;
        connection.execute_batch("DROP INDEX paragraphs_label; PRAGMA user_version=3;")?;
        assert_eq!(lookup()?, rows);
        assert!(
            indexed < miss_steps()?,
            "a missing label should use the index"
        );
        Ok(())
    }

    fn assert_shortlist_slices(
        connection: &Connection,
        sha: &str,
        query: &str,
        stem: bool,
        all: &Value,
    ) {
        let mut options = QueryOptions {
            paragraphs: true,
            stem,
            version: Some(sha.to_owned()),
            ..Default::default()
        };
        for (offset, limit) in [(3, 2), (4, 1), (4, 2), (5, 1)] {
            options.offset = offset;
            options.limit = limit;
            let slice = search(connection, query, &options).unwrap();
            let start = offset as usize;
            let end = (start + limit as usize).min(6);
            assert_eq!(
                slice["results"].as_array().unwrap(),
                &all["results"].as_array().unwrap()[start..end],
                "stem={stem} offset={offset} limit={limit}"
            );
            assert_eq!(slice["has_more"], end < 6);
        }
    }

    #[test]
    fn close_paragraphs_cross_the_page_boundary_within_one_version() {
        let connection = Connection::open_in_memory().unwrap();
        schema(&connection).unwrap();
        let (sha, other) = ("a".repeat(64), "b".repeat(64));
        for hash in [&sha, &other] {
            connection
                .execute("INSERT INTO documents VALUES(?1,1,'[]','[]',?1)", [hash])
                .unwrap();
        }
        // Put another document inside the row range. The final paragraph
        // is one word longer but introduces the query words together.
        let padding = "ordinary ".repeat(120);
        for i in 0..7 {
            let (hash, text) = match i {
                1 => (&other, "cash flow investing".to_owned()),
                6 => (&sha, format!("cash flow investing extra {padding}")),
                _ => (&sha, format!("cash {padding}flow investing")),
            };
            connection.execute(
                "INSERT INTO paragraphs(document_sha256,ordinal,label,pdf_page,needs_review,candidate,text)
                 VALUES(?1,?2,?2,1,0,'{}',?3)", params![hash,i,text]
            ).unwrap();
        }
        finish_tables(&connection, &json!({})).unwrap();
        let query = "cash flow investing";
        for stem in [false, true] {
            let mut options = QueryOptions {
                paragraphs: true,
                stem,
                version: Some(sha.clone()),
                limit: 5,
                ..Default::default()
            };
            let first = search(&connection, query, &options).unwrap();
            assert_eq!(first["results"][4]["ordinal"], 6);
            assert_eq!(first["next_offset"], 5);
            options.offset = 5;
            let next = search(&connection, query, &options).unwrap();
            assert_eq!(next["results"][0]["ordinal"], 5);
            assert_eq!(next["has_more"], false);
            options.offset = 0;
            options.limit = 6;
            let all = search(&connection, query, &options).unwrap();
            assert_eq!(all["results"][4], first["results"][4]);
            assert_eq!(all["results"][5], next["results"][0]);
            let reversed = search(&connection, "investing flow cash", &options).unwrap();
            assert_eq!(reversed["results"][4]["ordinal"], 5);
            assert_shortlist_slices(&connection, &sha, query, stem, &all);
        }
    }

    #[test]
    fn ordered_paragraphs_keep_the_leaders_and_paginate_consistently() {
        let (connection, sha) = ordered_paragraph_fixture();
        let mut options = QueryOptions {
            paragraphs: true,
            stem: true,
            limit: 100,
            ..Default::default()
        };
        let query = "cash flow investing";
        let plain = search(&connection, query, &options).unwrap();
        assert_eq!(plain["results"][3]["ordinal"], 3);
        assert_eq!(plain["results"][19]["ordinal"], 19);
        options.version = Some(sha);
        for stem in [false, true] {
            options.stem = stem;
            options.limit = 100;
            options.offset = 0;
            let ranked = search(&connection, query, &options).unwrap();
            let hits = ranked["results"].as_array().unwrap();
            let ordinals: Vec<_> = hits
                .iter()
                .map(|h| h["ordinal"].as_u64().unwrap())
                .collect();
            let mut expected: Vec<_> = if stem {
                (0..25).collect()
            } else {
                vec![19, 20]
            };
            if stem {
                expected.swap(3, 19);
            }
            assert_eq!(ordinals, expected);
            assert!(hits[0]["snippet"].as_str().unwrap().contains("[cash]"));
            for limit in [1, 2, 3, 4, 19, 20] {
                options.limit = limit;
                for (i, chunk) in hits.chunks(limit as usize).enumerate() {
                    options.offset = i as i64 * i64::from(limit);
                    let page = search(&connection, query, &options).unwrap();
                    assert_eq!(page["results"].as_array().unwrap(), chunk);
                    assert_eq!(page["has_more"], (i + 1) * (limit as usize) < hits.len());
                }
            }
        }
    }

    #[test]
    fn ranked_pages_keep_highlights_and_break_ties_across_documents() {
        let connection = search_fixture();
        let options = QueryOptions {
            limit: 2,
            offset: 2,
            ..Default::default()
        };
        let results = search(&connection, "lease", &options).unwrap();
        let hits = results["results"].as_array().unwrap();
        assert_eq!(hits.len(), 2);
        for (hit, document, page) in [(&hits[0], "a", 3), (&hits[1], "b", 1)] {
            assert_eq!(hit["document_sha256"], document.repeat(64));
            assert_eq!(hit["pdf_page"], page);
            assert!(hit["snippet"].as_str().unwrap().contains("[lease]"));
        }
        assert_eq!(results["next_offset"], 4);
    }

    #[test]
    fn missing_documents_table_is_not_an_empty_catalogue() {
        let connection = Connection::open_in_memory().unwrap();
        let options = QueryOptions {
            version: Some("a".repeat(64)),
            ..Default::default()
        };
        let error = matching_documents(&connection, &options).unwrap_err();
        assert!(error.to_string().contains("no such table: documents"));
    }

    #[test]
    fn standard_and_exact_version_filters_apply_before_pagination() {
        let connection = search_fixture();
        let mut options = QueryOptions {
            standard: Some("aasb16".into()),
            limit: 1,
            ..Default::default()
        };
        let first = search(&connection, "lease", &options).unwrap();
        assert_eq!(first["results"][0]["document_sha256"], "b".repeat(64));
        assert_eq!(
            first["results"][0]["version_metadata"][0]["standard"],
            "AASB 16"
        );
        assert_eq!(first["next_offset"], 1);
        options.version = Some("c".repeat(64));
        assert_eq!(
            catalogue(&connection, &options).unwrap()["total_documents"],
            1
        );
        assert_eq!(
            search(&connection, "lease", &options).unwrap()["results"][0]["document_sha256"],
            "c".repeat(64)
        );
        options.standard = Some("AASB 1".into());
        assert_eq!(
            search(&connection, "lease", &options).unwrap()["results"],
            json!([])
        );
        options.version = Some("d".repeat(64));
        assert!(search(&connection, "lease", &options).is_err());
    }

    #[test]
    fn pagination_visits_every_filtered_result_once_and_signals_the_end() {
        let connection = search_fixture();
        let mut options = QueryOptions {
            standard: Some("AASB 16".into()),
            limit: 2,
            ..Default::default()
        };
        let mut identities = std::collections::BTreeSet::new();
        loop {
            let found = search(&connection, "lease", &options).unwrap();
            for result in found["results"].as_array().unwrap() {
                assert!(identities.insert((
                    result["document_sha256"].as_str().unwrap().to_owned(),
                    result["pdf_page"].as_u64().unwrap()
                )));
            }
            if let Some(next) = found["next_offset"].as_i64() {
                options.offset = next;
            } else {
                assert_eq!(found["has_more"], false);
                break;
            }
        }
        assert_eq!(identities.len(), 6);
        options.offset = 6;
        let end = search(&connection, "lease", &options).unwrap();
        assert_eq!(end["results"], json!([]));
        assert_eq!(end["next_offset"], Value::Null);
        let options = QueryOptions {
            limit: 2,
            ..Default::default()
        };
        assert_eq!(catalogue(&connection, &options).unwrap()["next_offset"], 2);
        store_paragraphs(&connection);
        assert_eq!(
            paragraph(
                Path::new("absent"),
                &connection,
                &"b".repeat(64),
                "35",
                None,
                None,
            )
            .unwrap()["status"],
            "ambiguous"
        );
    }

    #[test]
    fn query_options_reject_invalid_or_ambiguous_arguments() {
        let parse = |args: &[&str]| {
            QueryOptions::parse(&args.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>())
        };
        for args in [
            vec!["--limit", "0"],
            vec!["--limit", "101"],
            vec!["--offset", "-1"],
            vec!["--offset", "9223372036854775807"],
            vec!["--limit"],
            vec!["--version", "bad"],
            vec!["--standard", " "],
            vec!["--unknown", "x"],
            vec!["--limit", "1", "--limit", "2"],
        ] {
            assert!(parse(&args).is_err(), "{args:?}");
        }
        let options = parse(&["--standard", "AASB 16", "--limit", "3", "--offset", "2"]).unwrap();
        assert_eq!(options.limit, 3);
        assert_eq!(options.offset, 2);
        let dated = parse(&["--standard", "AASB 16", "--as-at", "2027-06-01"]).unwrap();
        assert_eq!(dated.as_at.as_deref(), Some("2027-06-01"));
        assert!(parse(&["--as-at", "2026-02-29"]).is_err());
    }

    const SOURCE: &[u8] =
        b"Fabricated source bytes from the Croft Manor library for an index contract test";

    /// The error of a build over `fixture()` after `change` rewrites its files.
    fn build_error(change: impl FnOnce(&Path, &str)) -> String {
        let root = fixture();
        change(&root, &hash(SOURCE));
        let error = build(&root).unwrap_err().to_string();
        assert!(!root.join("index.sqlite3").exists());
        error
    }

    /// Edits the JSON file at `path` and, for the source manifest, keeps the extraction's
    /// record of its digest current.
    fn edit_json(root: &Path, path: &str, change: impl FnOnce(&mut Value)) {
        let mut value: Value = read_json(&root.join(path)).unwrap();
        change(&mut value);
        fs::write(root.join(path), value.to_string()).unwrap();
        if path == "source/manifest.json" {
            let digest = file_hash(&root.join(path)).unwrap();
            let record = root.join("extracted/manifest.json");
            let mut extraction: Value = read_json(&record).unwrap();
            extraction["source_manifest_sha256"] = json!(digest);
            fs::write(record, extraction.to_string()).unwrap();
        }
    }

    #[test]
    fn a_build_names_the_input_that_changed() {
        let zeros = "0".repeat(64);
        assert_eq!(
            build_error(|root, _| edit_json(root, "extracted/manifest.json", |m| {
                m["source_manifest_sha256"] = json!(zeros);
            })),
            "extraction failures or changed source manifest"
        );
        assert_eq!(
            build_error(|root, _| edit_json(root, "extracted/manifest.json", |m| {
                m["documents"] = json!([]);
            })),
            "extraction document coverage differs"
        );
        assert_eq!(
            build_error(|root, _| fs::write(root.join("source/sample.pdf"), b"Changed").unwrap()),
            "source changed: sample.pdf"
        );
        assert_eq!(
            build_error(|root, _| edit_json(root, "source/manifest.json", |m| {
                m["files"][0]["page_count"] = json!(2);
            })),
            "source and extraction page counts differ"
        );
        assert_eq!(
            build_error(|root, _| edit_json(root, "extracted/manifest.json", |m| {
                m["documents"][0]["pages_sha256"] = json!(zeros);
            })),
            "extracted pages changed"
        );
    }

    #[test]
    fn indexing_refuses_pages_that_are_missing_reordered_or_changed_meanwhile() {
        let page = |number: u32| {
            format!(
                "{{\"page\":{number},\"text\":\"x\",\"provenance\":\"native\",\"needs_review\":false}}\n"
            )
        };
        let rewrite = |root: &Path, sha: &str, pages: &str| {
            fs::write(root.join("extracted").join(sha).join("pages.jsonl"), pages).unwrap();
            edit_json(root, "extracted/manifest.json", |m| {
                m["documents"][0]["pages_sha256"] = json!(hash(pages.as_bytes()));
            });
        };
        assert_eq!(
            build_error(|root, sha| rewrite(root, sha, &page(2))),
            "missing, duplicated or reordered page"
        );
        assert_eq!(
            build_error(|root, sha| rewrite(root, sha, &format!("{}{}", page(1), page(2)))),
            "page coverage differs or extraction changed during indexing"
        );
    }

    #[test]
    fn a_damaged_index_fails_the_integrity_check() {
        let root = fixture();
        let path = root.join("scratch.sqlite3");
        let connection = Connection::open(&path).unwrap();
        connection
            .execute_batch(
                "CREATE TABLE t(a,b); CREATE INDEX i ON t(a); INSERT INTO t VALUES (1,2),(3,4);
                PRAGMA writable_schema=ON;
                UPDATE sqlite_master SET sql='CREATE INDEX i ON t(b)' WHERE name='i';",
            )
            .unwrap();
        check_integrity(&connection).unwrap();
        drop(connection);
        let error = check_integrity(&Connection::open(&path).unwrap()).unwrap_err();
        assert!(
            error
                .to_string()
                .starts_with("SQLite integrity check failed: "),
            "{error}"
        );
    }

    #[test]
    fn verify_names_the_stored_digest_or_count_that_differs() {
        for (change, expected) in [
            ("DELETE FROM pages", "indexed page count differs"),
            (
                "UPDATE pages SET text_sha256='0'",
                "indexed text digest differs",
            ),
        ] {
            let root = fixture();
            build(&root).unwrap();
            let writable = Connection::open(root.join("index.sqlite3")).unwrap();
            writable
                .execute_batch(&format!("PRAGMA writable_schema=ON; {change};"))
                .unwrap();
            assert_eq!(
                verify(&root, &writable).unwrap_err().to_string(),
                expected,
                "{change}"
            );
        }
        let root = fixture();
        build(&root).unwrap();
        let connection = open(&root).unwrap();
        let sha = hash(SOURCE);
        fs::write(root.join("extracted").join(&sha).join("pages.jsonl"), "{}").unwrap();
        assert_eq!(
            verify(&root, &connection).unwrap_err().to_string(),
            "extraction digest differs"
        );
    }

    #[test]
    fn an_index_of_an_unknown_schema_is_not_opened() {
        let root = fixture();
        build(&root).unwrap();
        Connection::open(root.join("index.sqlite3"))
            .unwrap()
            .execute_batch("PRAGMA user_version=9")
            .unwrap();
        assert_eq!(
            open(&root).unwrap_err().to_string(),
            "unsupported corpus schema"
        );
    }

    #[test]
    fn a_document_with_no_recorded_source_file_is_reported() {
        let root = fixture();
        let problems = source_problems(&root, &hash(SOURCE), &json!([])).unwrap();
        assert_eq!(
            problems,
            ["No source PDF file is recorded for this document."]
        );
    }

    #[test]
    fn file_hash_streams_files_larger_than_one_chunk() {
        let root = fixture();
        let path = root.join("source/large.bin");
        let bytes: Vec<u8> = (0..200_000u32)
            .map(|i| (i.wrapping_mul(31) & 0xff) as u8)
            .collect();
        fs::write(&path, &bytes).unwrap();
        assert_eq!(file_hash(&path).unwrap(), hash(&bytes));
    }

    /// Reference dense DP matching the original `grade_quote` recurrence and tie-breaking.
    fn dense_longest_run(quote_words: &[&str], page_words: &[&str]) -> (usize, usize) {
        let (mut length, mut end) = (0, 0);
        let mut run = vec![0; quote_words.len() + 1];
        for &word in page_words {
            for j in (1..=quote_words.len()).rev() {
                run[j] = if quote_words[j - 1] == word {
                    run[j - 1] + 1
                } else {
                    0
                };
                if run[j] > length {
                    (length, end) = (run[j], j);
                }
            }
        }
        (length, end)
    }

    #[test]
    fn sparse_dp_matches_dense_dp_across_pages_and_ties() {
        let cases = [
            ("a", "b"),
            ("a a b a a b", "a b"),
            ("x a b c a b c y", "a b c"),
            ("w0 w1 w2 w3 w4 w5", "w3 w4 w5"),
            ("w0 w1 w2 w3 w4 w5", "w0 w1 w2"),
            ("a b a b c d e f", "c d a b a b"),
            (
                "of\u{fb01}ce 40\u{2010}1 rule four five",
                "office 40-1 rule",
            ),
            ("a b c d e a b c d e", "z a b c d x a b c d"),
        ];
        for (quote, page) in cases {
            let norm_q = literal(quote);
            let norm_p = literal(page);
            let q_words: Vec<&str> = norm_q.split_whitespace().collect();
            let prepared = PreparedQuote::new(quote, &norm_q, &q_words).unwrap();
            let p_words: Vec<&str> = norm_p.split_whitespace().collect();
            let mut scratch = QuoteScratch::new(prepared.words.len());
            assert_eq!(
                prepared.longest_run(&p_words, &mut scratch),
                dense_longest_run(prepared.words, &p_words),
                "quote={quote:?} page={page:?}"
            );
            // A second page starting with the tail of 'quote' must not continue the
            // first page's run.
            let next_page = ["w4", "w5"];
            assert_eq!(
                prepared.longest_run(&next_page, &mut scratch),
                dense_longest_run(prepared.words, &next_page),
                "cross-page quote={quote:?}"
            );
        }
        assert!(PreparedQuote::new("  ", "  ", &[]).is_err());
        assert_eq!(grade("one two", "three four"), "none");
    }

    #[test]
    fn sparse_dp_matches_dense_dp_on_random_inputs() {
        let vocab = ["a", "b", "c", "d"];
        let mut seed = 0x1234_5678_9abc_def0u64;
        let mut next_word = || {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            vocab[((seed >> 32) as usize) % vocab.len()]
        };
        for _ in 0..40 {
            let quote = (0..18).map(|_| next_word()).collect::<Vec<_>>().join(" ");
            let norm_q = literal(&quote);
            let q_words: Vec<&str> = norm_q.split_whitespace().collect();
            let prepared = PreparedQuote::new(&quote, &norm_q, &q_words).unwrap();
            let mut scratch = QuoteScratch::new(prepared.words.len());
            for _ in 0..5 {
                let page: Vec<&str> = (0..25).map(|_| next_word()).collect();
                assert_eq!(
                    prepared.longest_run(&page, &mut scratch),
                    dense_longest_run(prepared.words, &page)
                );
            }
        }
    }

    #[test]
    fn build_and_verify_reuse_second_reader_index() {
        let root = fixture();
        let sha = hash(SOURCE);
        let folder = root.join("second-reader");
        fs::create_dir_all(folder.join(&sha)).unwrap();
        let reading = "{\"page\":1,\"text\":\"A fabricated lease liability\"}\n";
        fs::write(folder.join(&sha).join("pages.jsonl"), reading).unwrap();
        let manifest = json!({
            "schema_version": 1,
            "reader": "pypdf",
            "reader_version": "0-test",
            "source_manifest_sha256": file_hash(&root.join("source/manifest.json")).unwrap(),
            "documents": [{
                "sha256": sha,
                "page_count": 1,
                "pages_sha256": hash(reading.as_bytes()),
            }],
            "failures": [],
        });
        fs::write(folder.join("manifest.json"), manifest.to_string()).unwrap();
        build(&root).unwrap();
        let connection = open(&root).unwrap();
        assert_eq!(verify(&root, &connection).unwrap()["verified"], true);
    }

    #[test]
    fn read_bounded_enforces_byte_limit() {
        let root = fixture();
        let path = root.join("bounded.json");
        fs::write(&path, b"12345678").unwrap();
        assert_eq!(read_bounded(&path, 8).unwrap(), b"12345678");
        fs::write(&path, b"123456789").unwrap();
        assert_eq!(
            read_bounded(&path, 8).unwrap_err().to_string(),
            "Download manifest exceeds 8 bytes"
        );
    }
}
