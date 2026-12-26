<p align="center">
  <picture>
    <source media="(max-width: 600px) and (prefers-color-scheme: light)" srcset=".github/assets/banner-phone-light.svg">
    <source media="(max-width: 600px)" srcset=".github/assets/banner-phone.svg">
    <source media="(prefers-color-scheme: light)" srcset=".github/assets/banner-light.svg">
    <img src=".github/assets/banner.svg" width="100%" alt="AASB Corpus. Australian accounting standards, indexed offline. Pixel art of an open standards book with a crimson bookmark beside the AASB Corpus wordmark in slab-serif block letters.">
  </picture>
</p>

<div align="center">

[![tests](https://github.com/ryanduguid/aasb-corpus/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/ryanduguid/aasb-corpus/actions/workflows/ci.yml) [![Codecov](https://codecov.io/gh/ryanduguid/aasb-corpus/graph/badge.svg)](https://codecov.io/gh/ryanduguid/aasb-corpus) [![Mutation score (disclosure checklists)](https://img.shields.io/endpoint?url=https%3A%2F%2Fraw.githubusercontent.com%2Fryanduguid%2Faasb-corpus%2Fmain%2F.github%2Fmutation-score%2Fbadge.json)](.github/mutation-score/report.md) [![CodeQL](https://github.com/ryanduguid/aasb-corpus/actions/workflows/codeql.yml/badge.svg?branch=main)](https://github.com/ryanduguid/aasb-corpus/actions/workflows/codeql.yml) [![SonarCloud](https://sonarcloud.io/api/project_badges/measure?project=ryanduguid_aasb-corpus&metric=alert_status)](https://sonarcloud.io/summary/new_code?id=ryanduguid_aasb-corpus) [![Codacy code quality](https://app.codacy.com/project/badge/Grade/1a02545eced4435eaf4f5464e6765f6b)](https://app.codacy.com/gh/ryanduguid/aasb-corpus/dashboard)<br>
[![OpenSSF Scorecard](https://raw.githubusercontent.com/ryanduguid/.github/badges/ryanduguid/aasb-corpus.svg)](https://scorecard.dev/viewer/?uri=github.com/ryanduguid/aasb-corpus) [![OpenSSF Best Practices](https://www.bestpractices.dev/projects/17187/badge)](https://www.bestpractices.dev/projects/17187) [![dependency status](https://deps.rs/repo/github/ryanduguid/aasb-corpus/status.svg)](https://deps.rs/repo/github/ryanduguid/aasb-corpus) [![MCP Registry](https://img.shields.io/badge/dynamic/json?url=https%3A%2F%2Fregistry.modelcontextprotocol.io%2Fv0.1%2Fservers%2Fio.github.ryanduguid%252Faasb-corpus%2Fversions%2Flatest&query=%24.server.version&label=MCP%20Registry&prefix=v)](https://registry.modelcontextprotocol.io/v0.1/servers?search=io.github.ryanduguid%2Faasb-corpus&version=latest) [![aasb-corpus MCP server on Glama](https://glama.ai/mcp/servers/ryanduguid/aasb-corpus/badges/score.svg)](https://glama.ai/mcp/servers/ryanduguid/aasb-corpus)<br>
[![release](https://img.shields.io/github/v/release/ryanduguid/aasb-corpus?filter=v*&label=release&color=66023C&labelColor=000000&style=flat)](https://github.com/ryanduguid/aasb-corpus/releases) [![licence: Apache-2.0](.github/assets/badges/licence.svg)](LICENSE) [![listed on | Rustyard](.github/assets/badges/rustyard.svg)](https://rustyard.store/apps/aasb-corpus/)

[Install](#install-and-connect-an-mcp-client) · [Current local snapshot](#current-local-snapshot) · [Run](#run) · [Rebuild a new snapshot](#rebuild-a-new-snapshot) · [Checks](#checks) · [Reuse and licence](#reuse-and-licence)

</div>

Extract local AASB PDFs into page records and search them through a Rust CLI and SQLite FTS5 index. Results retain the source PDF hash, physical PDF page number, original URL and catalogue version metadata. The corpus is a finding aid; selecting an applicable reporting framework or version remains a separate review. Under Schedule 1 Parts 1 and 3 of the *Treasury Laws Amendment (Financial Reporting System Reform) Act 2026* (`C2026A00061`, commenced 1 December 2026), External Reporting Australia replaces the AASB, AUASB and FRC whilst existing AASB standards continue in force under section 362 of the *Australian Securities and Investments Commission Act 2001* and section 1737 of the *Corporations Act 2001*.

`extract` reads the PDFs with the pdf-inspector crate and runs its offline OCR only on the pages it flags. It is a maintainer step: the released binaries and a default build leave it out (see [Rebuild a new snapshot](#rebuild-a-new-snapshot)). `tools/second_reader.py` reads the same PDFs with pypdf, a Python parser independent of pdf-inspector, to confirm paragraph lookups. Extraction, indexing, search, page lookup, quotation checks, verification and the staleness check are Rust. No command uploads documents, calls a model provider or downloads content; only `stale` makes network requests, one HEAD request for each source URL.

## Install and connect an MCP client

Each [release](https://github.com/ryanduguid/aasb-corpus/releases/latest) attaches a prebuilt `aasb-corpus` executable for 6 targets, with `SHA256SUMS`, SBOMs and signed build provenance. Each archive holds the executable at its top level beside `LICENSE`, `NOTICE` and `README.md`. Whichever route installs it, the snapshot it searches is built locally from PDFs you supply. A first snapshot also needs a source build with `extract`, which the released executables leave out (see [Rebuild a new snapshot](#rebuild-a-new-snapshot)).

| Platform | Archive |
| --- | --- |
| Linux x86_64 | `aasb-corpus-<version>-x86_64-unknown-linux-musl.tar.gz` |
| Linux arm64 | `aasb-corpus-<version>-aarch64-unknown-linux-musl.tar.gz` |
| macOS Intel | `aasb-corpus-<version>-x86_64-apple-darwin.tar.gz` |
| macOS Apple silicon | `aasb-corpus-<version>-aarch64-apple-darwin.tar.gz` |
| Windows x86_64 | `aasb-corpus-<version>-x86_64-pc-windows-msvc.zip` |
| Windows arm64 | `aasb-corpus-<version>-aarch64-pc-windows-msvc.zip` |

### Download a release binary

With the [GitHub CLI](https://cli.github.com/) in a shell with GNU `sha256sum` (Linux, WSL or Git Bash), download and verify the archive for your platform. These commands install v0.4.4 on Linux x86_64.

```sh
gh release download v0.4.4 --repo ryanduguid/aasb-corpus \
  --pattern 'aasb-corpus-0.4.4-x86_64-unknown-linux-musl.tar.gz' --pattern SHA256SUMS
sha256sum --check --ignore-missing SHA256SUMS
gh attestation verify aasb-corpus-0.4.4-x86_64-unknown-linux-musl.tar.gz \
  --repo ryanduguid/aasb-corpus --signer-repo ryanduguid/release-policy
tar -xzf aasb-corpus-0.4.4-x86_64-unknown-linux-musl.tar.gz aasb-corpus
```

The provenance is signed by a release workflow in `ryanduguid/release-policy`, so `--repo` alone fails; `--signer-repo` names it. Windows archives are `.zip` files holding `aasb-corpus.exe`. Move the executable to a directory on your `PATH`.

### Install with cargo-binstall

```sh
cargo binstall --git https://github.com/ryanduguid/aasb-corpus aasb-corpus
```

[cargo-binstall](https://github.com/cargo-bins/cargo-binstall) reads the release metadata in `Cargo.toml` on `main` and installs the archive for the running target from the release of that version, without compiling. The crate is not on crates.io, hence `--git`.

### Build from source

```sh
cargo install --git https://github.com/ryanduguid/aasb-corpus --locked aasb-corpus
```

This needs Rust 1.99 or later (and `libssl-dev` or `openssl-devel` on Linux). It installs the `aasb-corpus` executable.

### Connect an MCP client

Point an MCP client at the snapshot directory:

```json
{
  "mcpServers": {
    "aasb-corpus": {
      "command": "aasb-corpus",
      "args": ["mcp", "/path/to/snapshot"]
    }
  }
}
```

`mcp SNAPSHOT` is the command's real form; see [Serve an MCP client](#serve-an-mcp-client) for its 8 read-only tools.

## Current local snapshot

To apply the paragraph fixes in v0.4.2, copy `source/`, `extracted/`,
`catalogue.json` and any `second-reader/` folder to a new snapshot directory.
Run `aasb-corpus build <new-directory>`, then `aasb-corpus verify <new-directory>`.
Keep the earlier index with its citations. Rebuilding from an existing
extraction preserves that extraction’s page text and source hashes.
Paragraphs can start or end at different positions.

The 23 December 2026 review checked text order and amendment marks against
the PDF positions on 1,782 pages. The reviewed extraction gives 34,257
paragraphs from 190 documents and 7,643 pages. Its `index_sha256` is
`bcfa1d30de21676aa9f8e3c2b1160931a7d197e59f0db3fc9a6544e4b2f64334`.
Reproducing this hash requires the reviewed extraction, including the page edits.
The earlier v0.4.1 index had 33,786 paragraphs and the hash
`2f48ed4c51753a587499b11d9215f8e7031b36d79f755ddfdb5b2c5d8ecbee0b`.
It uses the same 15 October sources and 21 November catalogue as the
22 December index. The rebuild date does not extend the capture.

In the September 2024 AASB S2, paragraph 22 on page 11 ends before the
deletion marker for 23. The label also occurs on page 32. Paragraph 29 on
pages 13 and 14 still needs review.

In the December 2025 compilation, use pages 22 to 24 for B20 to B31.
B26 to B28 exclude the following headings and B31 continues onto page 24.
Appendix D repeats the labels on pages 39 to 41. The tool returns
`ambiguous` for all 12 labels so you can select the passage by page.

Regenerate S2 checklists before checking a gap analysis against this index.
The September 2024 edition lists 39 entries and the December 2025 compilation
lists 41. Both flag 23 for review. Read page 39 of the first edition and
page 41 of the second for disclosure wording outside those entries.

### Earlier v0.4.0 index and search results

The 22 December 2026 rebuild used v0.4.0, the 15 October sources and second
reading, and the corrected 21 November catalogue. It passed `verify` with
190 documents, 7,643 pages, 3 pages flagged for review, no empty pages and
31,175 paragraphs. Its `index_sha256` is
`189ff1acfadf98f1346e93b8dece4cdec0f39253370a21fa21c3cab77b0b2084`.
The rebuild date describes the index. It does not extend the source capture.

All 14 previously missing AASB S2 labels returned candidates in v0.4.0.
In the September 2024 original, paragraph 22 was `ambiguous` and 29 was
`needs_review`. In the December 2025 compilation, B20 to B30 were
`needs_review` and B31 was `ambiguous`. Check the PDF before relying on
any of these candidates.

The 31 reference questions located all 87 paragraph versions. Of these,
66 were `found`, 15 were `needs_review` and 6 were `ambiguous`.

| Search | Top 5 of 87 | Top 20 of 87 |
| --- | ---: | ---: |
| Pages, exact | 57 | 67 |
| Pages, stemmed | 81 | 85 |
| Paragraphs, exact | 49 | 52 |
| Paragraphs, stemmed | 68 | 79 |

Example snapshot: `<snapshot-dir>` (for example, `2026-10-15-metadata-2026-11-21-schema-4`, built from the 15 October 2026 sources with the 21 November catalogue correction at schema 4 on 24 November 2026). Earlier indexes stay in `2026-10-15` and `2026-10-15-metadata-2026-11-21` so citations keep their digests; `2026-10-15-schema-4` rebuilds the original catalogue.

The snapshot preserves `source/`, its download manifest and `catalogue.json`. Extraction produces `extracted/<PDF SHA-256>/pages.jsonl` and `document.md`, plus an extraction manifest. Exact duplicate source files share one extraction; all original filename and URL aliases remain in the index. All source pages, including copyright notices and compilation information, remain in the extracted documents.

The index holds whole PDF pages and, from schema 3, a paragraph table built from them. Citations use physical PDF page numbers, which can differ from printed page labels. Paragraph lookup identifies line anchors in one exact captured PDF and retains source spans and review flags. Amendments are not compiled into another version.

## Run

From this code directory, build the executable:

```powershell
cargo build --locked --release
```

Search locally:

```powershell
& .\target\release\aasb-corpus.exe search '<snapshot-dir>' '"lease liability"'
& .\target\release\aasb-corpus.exe stats '<snapshot-dir>'
& .\target\release\aasb-corpus.exe verify '<snapshot-dir>'
```

`verify` also prints `index_sha256`, the digest of `index.sqlite3` to retain with any citation.

`search` accepts SQLite FTS5 query syntax and matches the words as written; `--stem` also matches other forms of each word, so `leases` finds `leased`. It returns 20 ranked results by default. `--limit` accepts 1 to 100 and `--offset` starts at zero. Results include `has_more` and `next_offset`; continue with that offset and the same query, filters and unchanged snapshot. Ordering is by search rank, document hash and physical page.

A stemmed search finds candidates; its results carry `stemmed` and `stem_boundary`, and any quotation still goes through `verify-quote`. `--stem` needs an index built with the stem table. An older index keeps working for exact search and stops `--stem` with an error. To add the table, move `index.sqlite3` out of the snapshot, run `build`, run `verify` and keep the new `index_sha256`: citations made against the old index keep the old digest, so keep that file too.

`--paragraphs` ranks stored paragraphs instead of pages, with or without `--stem`. Each result names its `paragraph` label, its reading-order `ordinal` in the PDF and the physical page of its anchor; look the label up with `paragraph` before relying on it. Every query word must fall within one paragraph, so a page search can find a requirement whose words span 2 paragraphs where a paragraph search does not. `--paragraphs` needs an index with the paragraph table (schema 3); rebuild an older index as above to add it.

With `--paragraphs --version`, a query of 3 to 8 distinct words made up of ASCII letters also considers wording. The first 3 results keep their BM25 rank. With `--stem`, search considers the first 20 results and prefers the highest ranked paragraph that introduces the words in query order, then one that contains them in any order. It can swap that paragraph with the first earlier result after the top 3 that needed stemming. If no such swap occurs, exact and stemmed searches compare results 5 and 6 when both contain all the typed words. Result 6 moves to fifth if its score trails by at most 0.5% and it introduces the words in query order across fewer words than result 5's first occurrences (in any order). Equal scores retain source order. Matching ignores case. Phrases, operators and prefix queries keep their BM25 order. Pagination follows the same order for every page size.

`--as-at YYYY-MM-DD` (and MCP `as_at` on `search_aasb_pages`, `list_aasb_documents`, `read_aasb_paragraph`, `verify_aasb_quote` and `read_aasb_page`) evaluates the document's catalogue period metadata against that fixed date and attaches `superseded` (`true` when `status` is `superseded`, `false` for `current` or `not_yet_effective` and `null` when the source states no readable period or rows disagree) alongside `validity` (carrying static `superseded_by` links at `applies_before` on schema 4 indexes regardless of `as_at`) and `as_at_boundary`. It restates catalogue period text and preserves uncertainty where the source is silent; it does not decide reporting-period applicability.

### Choose a standard and PDF version

```powershell
$snapshot = '<snapshot-dir>'
& .\target\release\aasb-corpus.exe catalogue $snapshot --standard 'AASB 16'
& .\target\release\aasb-corpus.exe search $snapshot '"lease liability"' --standard 'AASB 16' --limit 5 --offset 0
```

`catalogue` lists document hashes, aliases, version labels and raw period metadata. It supports the same filters (including `--as-at YYYY-MM-DD` for dated supersession flags) and pagination, ordered by document hash. `--standard` matches a complete principal-standard identifier, ignoring case and whitespace: `AASB 1` cannot match `AASB 16`. Related amendment documents remain separate; list them in the unfiltered catalogue or select their exact hash.

`--version` is the full `document_sha256` from the catalogue, which identifies exact PDF bytes even when version labels repeat. Choose the compilation using its metadata and the reporting framework and period. Then set `$version` to that hash:

```powershell
& .\target\release\aasb-corpus.exe search $snapshot '"lease liability"' --standard 'AASB 16' --version $version --limit 5
```

Filters apply before ranking and pagination. Combining a standard with a different standard's version returns no matches; an unknown version is an error. No command determines accounting applicability from catalogue dates. From schema 4 each catalogue result also carries the `validity` and `reporting_tier` described under 'Facts derived at build'.

### Look up a paragraph

```powershell
& .\target\release\aasb-corpus.exe paragraph $snapshot $version '26'
```

Supply an exact PDF hash and the printed label, such as `35`, `B19`, `Aus25.1`, `BC1`, `39AA` or `AusCFAus136.1`. For a lettered clause such as `35(a)`, request `35`. The parent paragraph includes its conditions.

The result retains document metadata and candidate fragments with physical PDF pages, one-based inclusive line spans, page-text hashes, native/OCR provenance and review flags. Each fragment is an unchanged slice of the indexed page. Continuations can span multiple pages; recognised page footers are excluded. Recognised `Corresponding AASB Standard` footnotes are returned separately from the paragraph text.

- `found` means one candidate has native text and an ending confirmed by an adjacent paragraph label, and a second reader confirms it (below).
- `found_unconfirmed` meets the other `found` conditions, but the snapshot has no `second-reader/` folder, pypdf's failure on the selected PDF is recorded, or a source file recorded for the PDF is missing, unreadable or replaced.
- `ambiguous` preserves repeated occurrences for review, including possible examples or amendments.
- `needs_review` identifies uncertain endings, headings that interrupt unanchored content, page gaps, tables or OCR/review flags.
- `not_found` means no supported extracted line anchor was found. It does not establish that the PDF lacks the paragraph.

The second reader is pypdf, a Python PDF parser independent of pdf-inspector. `tools/second_reader.py` stores its text for every page in `second-reader/`, with per-document digests. Before reporting `found`, lookup checks that each fragment's words appear contiguously in pypdf's text of the same physical page, starting and ending on pypdf word boundaries. Punctuation, markup and spacing are ignored and case is kept. pypdf may split one word into adjacent pieces, as it does at some kerning gaps, but no pypdf word may be skipped, matched in part or joined across fragment words. A mismatch, or a fragment without words, reports `needs_review` with a review reason. Lookup first rehashes every source file recorded for the PDF and confirms nothing if any is missing or changed. `second_reader` records `confirmed`, `mismatch` (with `unconfirmed_pages`), `unavailable`, `source_changed` (with one entry in `reasons` per missing, unreadable or replaced file) or `not_checked`, plus the reader and its version.

Once `second-reader/` exists, its manifest must have the supported schema and reader, the digest of the current source manifest, and exactly one document or recorded failure for each source PDF; each reading must match its digest and cover every page. Anything else, including a missing manifest, is an error rather than `found_unconfirmed`. So is a found result without fragment text or physical pages.

Only treat `found` as a located source span; the accounting conclusion remains separate. Lookup excludes recognised contents and copyright notice pages, whose numbered clauses are not paragraphs, and numbered footnotes at a page foot: a bare number that follows neither of the last 2 anchored labels and is below any plain number amongst them, after a paragraph anchored on the same page and not after a heading, with only wrapped text, higher footnote numbers, footers and running headers after it on the page. An underlined label after it, as an amending standard inserts, means it is a paragraph. It bounds output to 20 candidates and withholds candidate text above 64 KiB whilst preserving page references; `search --paragraphs` still matches that text. Unsupported layouts require reading the cited PDF pages. No general PDF-layout accuracy is claimed.

An inline paragraph can start after a deletion or omission marker, or after a sentence when the next label follows in sequence. The fragment records a one-based `start_column` or inclusive `end_column` in characters where a line splits. A deleted range ends the previous paragraph without creating separate entries for the endpoints. A compilation number before a compilation date does not start a paragraph.

An inline label normally needs a unique start in the PDF. If an appendix repeats it, an explicit deletion or a single line in the second reading with the same label and first 6 words on that page can still locate it. Repeated labels remain ambiguous. Footnote numbers at the page foot do not count. A label after closing bold or a footnote marker must also be unique across table rows unless the second reading or deletion confirms it. A table row can start a paragraph if its first cell contains the next label, the next cell starts with a capital or a deletion marker and the label has no other start. Rows containing only a label and its text count as paragraphs. Other tables need review.

Extraction can lose a margin number or place a column of numbers above their paragraphs. If the second reading shows a unique opening for a missing label, `build` looks for its first 6 words on the same page. For a repeated opening it tries 12 words and then 24, allowing for spaces inserted within words. It rejects unresolved ties and competing labels at the same position.

Recovery normally follows the numbering within 2 places or starts a lettered series at 1. A gap needs further evidence, such as a printed deletion range, an amendment instruction or a pair of detached numbers in the same order as their text. A lettered example can restart at 1 when both 1 and 2 have matching openings. **Always check a recovered label against the PDF.**

An entry that consists of a repeal or deletion marker ends there. Amendments can quote other paragraphs and repeat a number later in the same PDF. Check the edition, page and surrounding instructions before using a passage.

Bold or italic headings can share a line with the previous sentence. The index excludes an inline title only if it occupies separate lines and appears once on that page in the second reading. A running section name can also split an unfinished sentence across pages. Check the cited pages whenever the layout leaves a boundary uncertain.

`paragraph SNAPSHOT SHA256 LABEL [--context N] [--as-at YYYY-MM-DD]` supports optional `--context N` (returning up to N, 1 to 5, neighbouring paragraphs on each side of every candidate in reading order under the candidate's `context`: `before`, `after` and its own `ordinal`) and optional `--as-at YYYY-MM-DD` (attaching dated supersession fields `superseded`, `validity` and `as_at_boundary`). Each side stops where the label series changes or restarts, so context does not run from the main text into an appendix or into reproduced text later in the PDF. Neighbours carry the same spans, hashes and review flags as a lookup, but the second reader does not check them: look one up to confirm it. A condition in an adjacent paragraph then arrives with the paragraph that depends on it.

`build` stores every anchored paragraph with the candidate lookup reports for it, so lookups read the table instead of re-scanning pages. `verify` re-derives every document's paragraphs from its indexed pages and fails if any stored column differs; an index built before the current anchoring fails and needs a rebuild. An index without the table (schema 1 or 2) still answers `paragraph` from its pages and refuses `--context`. On the `2026-10-15` sources the table holds 26,405 paragraphs. When it was added it held 26,051 and the index grew from 43 MB to 125 MB; 1,950 sampled labels returned identical output from the table and from the pages.

### Facts derived at build

From schema 4, `build` also records 3 facts from the snapshot's own sources, and `paragraph` returns them. Where a source does not state a fact, it stays empty; nothing is inferred.

- `cited_by`: pages of other standards' documents whose text cites this paragraph as `paragraph 26 of AASB 16`, `paragraphs 26, 27 and Aus27.1 of AASB 16` or `paragraphs B19–B21 of AASB 3`, grouped by the citing document's kind from its catalogue rows: `interpretations`, `agenda_decisions`, `amending_standards`, `standards` and `other`, with a `total` and at most 20 of each kind. A range cites only its endpoints and `35(a)` cites `35`. A citation names a standard, not a version, so it links to the label in every captured version; check the numbering in the version you cite. Versions of the same standard are left out. The `2026-10-15` snapshot holds no Interpretation or agenda decision document, so those 2 lists are empty there; a snapshot that adds them fills them on rebuild.
- `reporting_tier`: the tier a catalogue title states (`Tier 2 Entities` or a closing `Tier 2 Disclosures`, and likewise Tier 3), with that title as `basis`. Titles that state no tier, or a mixed one such as `Tier 2 and Other`, leave it null. The standards' appendices on simplified disclosures hold almost no numbered paragraphs, so the tier is recorded per document, not per paragraph.
- `validity`: the mandatory periods the catalogue's `applies_to_periods_text` states (`applies_from`, `applies_before`, `periods_ending_before`, `periods_ending_on_or_after`) and a `status` at the catalogue's `retrieved_date` (`as_at`): `not_yet_effective` when no period may yet begin, `superseded` once a period beginning that day is no longer covered, otherwise `current`. A 'but before' bounds the clause it follows, so after 'that end on or after' it sets `periods_ending_before`. An early-application sentence is not read. The status is null when a row states a date in a form not read, or when rows for one PDF give different statuses; the dates are null when those rows state different periods. `superseded_by` lists versions of the same standard whose periods begin on this version's `applies_before`. It restates catalogue text; it does not decide which version applies to a reporting period.

On the `2026-10-15` snapshot with the 21 November catalogue correction, the build found 4,285 citations of 56 standards (3,920 from standards, 361 from amending standards and 4 from other documents). Of the 190 documents, 71 were `current`, 103 `superseded`, 11 `not_yet_effective` and 5 without a status. 8 AASB 1060 documents state Tier 2 and 1 AASB 1061 document states Tier 3.

An index before schema 4 omits these fields. From schema 4, `verify` also re-derives the citations from the indexed pages and the facts from `catalogue.json`, and fails if either differs.

`page SNAPSHOT SHA256 PAGE [--as-at YYYY-MM-DD]` returns a full extracted page, with optional dated supersession fields.

### AASB S2 disclosure checklist

`checklist SNAPSHOT SHA256` lists the disclosure requirements of one AASB S2 PDF from its stored paragraphs. A requirement is a paragraph outside the Basis for Conclusions, illustrative examples and implementation guidance (labels `BC`, `IE`, `IG`) and the deleted IFRS S2 text, which is not part of AASB S2, whose text says an entity 'shall disclose' or 'shall also disclose', ignoring case, emphasis and line breaks. Each carries an `id` (`AASB S2|<compilation>|<label>`), the compilation's version label, the paragraph label and its PDF page, never the standard's text. It needs review when its stored paragraph does or when its label is stored more than once. The rule keys a requirement to its paragraph: lettered clauses stay inside it, and a requirement worded otherwise is not listed. `unlisted_pages` names each page outside the deleted text where those words occur more often than in the listed requirements and `BC`, `IE` and `IG` paragraphs there, as when extraction loses a label or an appendix repeats one: read those pages, as their requirements are not listed. On the schema 4 snapshot with the 21 November catalogue, the September 2024 version lists 34 requirements (17 need review) with unlisted pages 10, 11, 13, 14, 33, 34 and 39, and the December 2025 compilation 31 (11) with unlisted pages 23, 24, 26, 35 and 36.

`gap-check SNAPSHOT SHA256 RESULT` checks a filled-in gap analysis, shaped as the checklist's `result_schema`: the same `document_sha256` and one result for each requirement `id`. A `satisfied` result carries the exact `quote` from the report and its `location` (page or section); a `not_satisfied` one carries the `missing` element. Any other shape, a missing or repeated `id`, or an `id` not in the checklist is an error. Its result repeats the checklist's `unlisted_pages`, whose requirements it does not check. Neither command reads or judges a report: whether a quote is in the report and meets the requirement stays with the reader.

### Check a quotation

```powershell
& .\target\release\aasb-corpus.exe verify-quote $snapshot $version 12 'quoted words'
& .\target\release\aasb-corpus.exe verify-quote $snapshot $version 'quoted words'
```

`verify-quote SNAPSHOT SHA256 [PAGE] QUOTE [--as-at YYYY-MM-DD]` grades a case-sensitive quotation of up to 16,384 characters and 2,048 words against the indexed page text (with optional dated supersession fields); a longer one is refused before any page is read. An indexed page over 4,096 words (the 2026-10-15 snapshot's longest has 1,071) is refused rather than graded:

- `exact`: the quotation's bytes appear unchanged in the page text.
- `normalised`: it matches only under the tax corpus's Unicode compatibility rules or after collapsing whitespace.
- `partial`: at least 4 consecutive quotation words match. `matched_words`, `quote_words` and the one-based `first_matched_word` describe the longest run.
- `none`: no grade above applies.

At each end of an exact or normalised quotation, a word must match in full.
Letters, numbers, combining marks and underscores belong to the word.
For example, `recognise` cannot match inside `derecognise`.

The command prints JSON and exits 1 for `none` and 0 for a located passage.
Check `verified` before using the passage as a quotation.

`verified` is true only for an `exact` grade on the named physical page of the selected PDF, where that page is native text without review flags and every source file recorded for the PDF still has its hash. The result binds it to `document_sha256`, `pdf_page`, `page_text_sha256` and `version_metadata`; the page text is rehashed against the index first. `unverified_reasons` lists each unmet condition, including each missing or replaced source PDF file by name. `matches` repeats `verified` for existing callers; before graded checking it also accepted normalised matches.

Without PAGE the command searches every page of the selected PDF and lists up to 20 pages with the strongest grade under `pages`, but `verified` stays false: run it again with a listed page to verify. Normalised and partial grades, OCR or review pages and searches without a page locate candidates for review. A verified match establishes textual fidelity, not accounting applicability.

### Serve an MCP client

```powershell
& .\target\release\aasb-corpus.exe mcp $snapshot
```

`mcp SNAPSHOT` serves 8 read-only tools over stdio, one JSON-RPC message a line: `search_aasb_pages`, `list_aasb_documents`, `read_aasb_paragraph`, `verify_aasb_quote`, `read_aasb_page`, `get_aasb_stats`, `list_aasb_s2_requirements` (the `checklist` command) and `check_aasb_gap_analysis` (`gap-check`, which takes the gap analysis as a `result` object instead of a file path). `build` and `verify` stay command-line only. It accepts the `initialize` handshake of MCP revisions 2025-11-25, 2025-06-18 and 2024-11-05, and refuses JSON-RPC batches, so it does not offer 2025-03-26, which requires them. Each takes the matching command's arguments by name (`document_sha256` for the PDF hash, `context` for `--context`, `as_at` for `--as-at` plus `stem` and `paragraphs` as booleans) and returns the JSON that command prints, so the statuses and grades above apply unchanged. The snapshot is fixed at start-up and no tool takes a path; an argument a tool does not declare is refused. A message line over 1 MiB is refused with an `invalid request` error: the server keeps no more than 1 MiB of it, reads and discards the rest up to the line end, then serves the next line. Once serving, the server writes nothing to stderr; a start-up failure, such as an index of an unsupported schema, is reported there before it exits. A snapshot with no `index.sqlite3` is not a start-up failure: each tool call returns the `snapshot_missing` message every command gives, naming the commands that build the index, and the server opens the index at the first call after it is built. It makes no network request, but the MCP host sends tool results, page text included, to its model.

Other repositories can invoke this executable or read the SQLite database directly. Search connections are read-only. No consumer repository changes are needed to use the shared snapshot.

### Check whether the snapshot is behind the publisher

```powershell
& .\target\release\aasb-corpus.exe stale '<snapshot-dir>'
```

The AASB's site is always current; a snapshot is a copy made on one day. `stale SNAPSHOT` sends one HEAD request to each `source_url` in `source/manifest.json`, following redirects, 4 at a time, with 20 seconds for each and 3 minutes for the whole run, and downloads no content. It needs no index. Each source gets a `status`, a `cause` and a `reason`, with its catalogue `versions` (standard and version label). If the publisher answered, it also gets the final `http_status`, the `last_modified` and `etag` sent with it, and a `final_url` when a redirect ended elsewhere:

- `may_be_stale`: the publisher answers HTTP 404 or 410 for the URL, after any redirect (when the redirect ended at another path, the reason names it), its strong `ETag` differs from a strong `etag` the manifest records for the file, or, with no such pair to compare, its `Last-Modified` falls after the manifest's `retrieved_date` has ended in `Australia/Sydney` (from 13:00 UTC that day in AEDT or 14:00 UTC in AEST, using the post-2008 DST rule).
- `current`: the strong `ETag` pair matches, or `Last-Modified` falls before the retrieval date began in `Australia/Sydney` (13:00 UTC the day before in AEDT or 14:00 UTC in AEST, using the post-2008 DST rule). A weak `ETag` (`W/"…"`) can match changed bytes, so it never decides.
- `unchecked`: the answer does not show whether the file changed. The `cause` says why.

`causes` counts the sources with each cause:

| `cause` | `status` | What happened |
| --- | --- | --- |
| `unchanged` | `current` | The `ETag` or date shows no change. |
| `changed` | `may_be_stale` | The `ETag` differs or the date is later. |
| `removed` | `may_be_stale` | HTTP 404 or 410. |
| `server_error` | `unchecked` | HTTP 500 or above: the publisher's server is failing. |
| `refused` | `unchecked` | Any other HTTP status outside 200 to 299, such as 403, 405 or 429. |
| `redirected` | `unchecked` | A redirect to a path whose last segment differs (case-sensitively, ignoring any query or fragment) from the source URL's, such as a site's home page. Its headers describe another page. |
| `web_page` | `unchecked` | The URL answers with a `text/` content type, such as an HTML notice in the PDF's place. |
| `undecided` | `unchecked` | `Last-Modified` falls on the retrieval date itself (the manifest records no time, so whether the change came before or after the download is not known), or there is no valid `Last-Modified` and no strong `ETag` pair to compare. |
| `request_failed` | `unchecked` | No HTTP answer within the time, or the connection failed. `offline` is true when no source answered; a manifest with no files is not offline. |
| `not_requested` | `unchecked` | The 3 minutes ended first. |

**During a publisher outage** a source that answers with an error, a redirect elsewhere or a web page is not reported as `current`. Many sources on one host with `server_error`, `redirected` or `web_page` point to an outage rather than a change to the files. An outage that answers HTTP 404 reads as `removed`. On 25 December 2026 the `2026-10-15` manifest gave 33 `unchanged` and 158 `redirected`, all of the 158 from `aasb.gov.au` to `https://www.era.gov.au/`, and exited 3. A redirect to a home page looks the same for a file that was removed, so run the check again once the publisher restores its links and follow up any URL that still redirects. [Get the source PDFs](#get-the-source-pdfs) covers where to find a copy meanwhile. A snapshot already built stays searchable offline.

`stale` cannot check a PDF address on the Federal Register of Legislation. On 25 December 2026 the Register answered HEAD requests with HTTP 405 (`refused`), even for an address with no PDF, or for a recently downloaded PDF with HTTP 200 and no `Last-Modified` or `ETag` (`undecided`). Check the title's compilations on the Register instead.

The command exits 2 when any source may be stale, 3 when none may be but some are unchecked (including a run the 3-minute limit cut short), 1 on an error such as a manifest without `retrieved_date`, and 0 when every source is current. A manifest may record each file's `etag` from its download; the `2026-10-15` manifest records none, so its sources are compared by date. A source URL names one compilation, so the check finds a file the publisher changed or removed at that URL; a later compilation published at a new URL is not found, so check the catalogue's version listings too. Windows and macOS use the system's TLS and certificate store.

## Rebuild a new snapshot

Copy the authorised PDFs, download manifest and catalogue into a new snapshot with the same layout ([Get the source PDFs](#get-the-source-pdfs) shows a first one), then run extraction, the second reader (from a Python environment with pypdf) and the build. Extraction refuses an existing output directory.

Extraction is a maintainer step and is not in the released binaries. Build it with `cargo build --locked --release --features extract` on Windows, macOS or glibc Linux; a static musl build cannot load the native libraries. It needs the pinned PDFium and ONNX Runtime libraries, named by absolute path in `PDFIUM_LIB_PATH` and `ORT_DYLIB_PATH`; it refuses to start when either is unset, relative or missing, so neither loads from the working directory. The PP-OCRv6 Small models come from pdf-inspector's model cache (`PDF_INSPECTOR_MODEL_CACHE`); extraction never downloads a model. The CI step 'Fetch the OCR runtime by digest' lists the pinned versions and SHA-256 digests:

```powershell
& .\target\release\aasb-corpus.exe extract '<new-snapshot>'
python -X utf8 tools/second_reader.py '<new-snapshot>'
& .\target\release\aasb-corpus.exe build '<new-snapshot>'
```

The extractor verifies each source hash before and after reading it, checks every page index, uses offline OCR only where pdf-inspector requests it and retains review flags. It stages extraction in `extracted.partial/` and renames it only when every document succeeded; a failed document is listed under `failures` in the staged manifest. Indexing checks input hashes and complete document/page coverage, builds and checks FTS5 in one transaction, then promotes a new index. Failed stages are retained for inspection and never replace a completed snapshot.

`tools/second_reader.py` stages its output and adds `second-reader/` to a snapshot; it refuses an existing output folder. Run it before `build`: the build places labels from it, so adding or changing it afterwards makes `verify` ask for a rebuild. A missing, unreadable or changed source file, a `page_count` in the source manifest that is not a positive integer or differs between entries with one SHA-256, or a source manifest that changes during the run, stops it with nothing promoted. Only a PDF whose verified bytes pypdf cannot read, or reads with a different page count, is listed under `failures` with its hash; its paragraphs report `found_unconfirmed`.

### Get the source PDFs

No command downloads a PDF. Get each one from the [AASB standards portal](https://standards.aasb.gov.au/). On 25 December 2026 the portal said that PDFs linked to the AASB website were unavailable because of security issues, that the links would be restored and that PDFs issued since the start of 2025 remained available at `standards.aasb.gov.au`.

If a standard's PDF link is down, use the copy on the [Federal Register of Legislation](https://www.legislation.gov.au/) (FRL). It covers registered standards only.

1. Search the Register in 'Name' for the standard, such as `AASB 116`, and open the title.
2. Choose the compilation by its start date, which is often the day before the date the AASB says the version applies from. This held for 95 of the 104 compilations checked on 25 December 2026. Do not take the latest one without checking that it is the version you need.
3. Download its PDF. The address repeats the start date: `https://www.legislation.gov.au/<title ID>/<start date>/<start date>/text/original/pdf`. An address with `latest` in place of the dates returned a web page to a command line download.
4. Record the file in `source/manifest.json` with the address you used, its SHA-256 and its number of PDF pages.

The Register's PDF can be the same file as the AASB's. On 25 December 2026, 134 of the 158 `aasb.gov.au` files in the `2026-10-15` snapshot had a Register PDF of the same size and page count. All 12 downloaded to compare had the same SHA-256. The other 24 had no such match. Compare the hash with any earlier record: a different SHA-256 is a different document to this tool, so earlier citations, page numbers and quotation checks do not carry over to it.

A first snapshot starts with 3 files. This example uses the AASB 116 compilation that starts on 31 December 2022, saved as `source/AASB116-F2023C00192.pdf`. `source/manifest.json` describes the PDF, and `stale` needs its `retrieved_date`:

```json
{
  "retrieved_date": "2026-12-25",
  "files": [
    {
      "filename": "AASB116-F2023C00192.pdf",
      "source_url": "https://www.legislation.gov.au/F2015L01572/2022-12-31/2022-12-31/text/original/pdf",
      "sha256": "0646458b6cfaba125fbadc1cd9b27c72067d0d82e2ff580aa2f48a31dcee3183",
      "page_count": 23
    }
  ]
}
```

`catalogue.json` names the standard and version. Its `download_url` must equal the manifest's `source_url`, or the PDF is indexed without them:

```json
{
  "retrieved_date": "2026-12-25",
  "versions": [
    {
      "standard": "AASB 116",
      "version_label": "AASB 116 compilation 6, 31 December 2022",
      "download_url": "https://www.legislation.gov.au/F2015L01572/2022-12-31/2022-12-31/text/original/pdf"
    }
  ]
}
```

Add `applies_to_periods_text` to a version only with the wording the portal gives for it, here `Applies to periods beginning on or after 1 January 2023 but before 1 January 2027`. Without it, `validity` and `superseded` stay empty. Then run the 3 commands above.

## Checks

```powershell
cargo fmt --check
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
python -X utf8 -m unittest discover -s tools -p 'test_*.py'
```

### Coverage gate

The repository holds 100% line coverage for the Rust and the Python it keeps, with no excluded line. Run both commands before a change merges; each fails if one line goes unrun. Install [cargo-llvm-cov](https://github.com/taiki-e/cargo-llvm-cov) and `coverage` once.

```powershell
cargo llvm-cov --locked --lcov --output-path lcov.info
if (Select-String -Path lcov.info -Pattern '^DA:\d+,0$' -Quiet) { throw 'Rust lines are uncovered' }
python -X utf8 -m coverage run --branch --source=tools -m unittest discover -s tools -p 'test_*.py'
python -X utf8 -m coverage report --fail-under=100 -m
```

On Linux, `! grep -E '^DA:[0-9]+,0$' lcov.info` replaces the `Select-String` line. The Python tests need only `pypdf` besides `coverage`. On Linux x64 one Rust test runs the real extraction adapter, OCR of a generated image-only page included, so the coverage run there needs the 3 OCR runtime variables set as CI sets them; other platforms skip that test. `lcov.info` counts a line as unrun when no test reaches it; `cargo llvm-cov`'s own percentage also counts each closure that never runs on an otherwise covered line, so it can read a little under 100%.

### Fuzzing

`fuzz/` holds 2 [cargo-fuzz](https://github.com/rust-fuzz/cargo-fuzz) targets over the parsers that read untrusted bytes: `pages_line` (a `pages.jsonl` line, which must parse back to the same page once serialised) and `mcp_line` (the MCP server's stdin, where a line over the 1 MiB limit must be refused before anything parses it). CI runs each for 60 seconds on every pull request and weekly. To run one locally on Linux with a nightly toolchain:

```sh
cp Cargo.lock fuzz/Cargo.lock
mkdir -p fuzz/corpus/mcp_line
cargo +nightly fuzz run mcp_line fuzz/corpus/mcp_line fuzz/seeds/mcp_line -- -max_total_time=60
```

The optional live-index check traverses filtered results and checks actual paragraph fragments against indexed page slices. On Linux, set `AASB_TEST_SNAPSHOT` to the local snapshot and run:

```sh
AASB_TEST_SNAPSHOT=/path/to/snapshot cargo test --locked --test local_snapshot -- --ignored --nocapture
```

Ordinary tests use fabricated text. The live check stays local and prints counts and statuses only.

The same command also runs the reference questions in `tests/fixtures/reference-questions.tsv`: for each question it looks up the expected paragraph in every version of the standard, then counts how often exact and stemmed search put that paragraph's page in the top 5 and top 20, and how often paragraph search returns its label there. An index without the stem table counts exact page search only; one without the paragraph table skips paragraph search. The counts measure this question set, not general recall, and the file holds only short queries and paragraph labels.

On 13 November 2026 the `2026-10-15` snapshot (`index_sha256` `114641a50b25524d217fcbd143b6b36bd03472f80d5b6d29f321b152965f88dc`) gave these counts for the 28 questions. The 81 paragraph lookups, one for each version of each question's standard, were 46 `found`, 6 `ambiguous`, 22 `needs_review` and 7 `not_found`. 74 of them located a page, and exact search put that page in the top 5 for 46 and in the top 20 for 56. Stemmed search was not counted: that index predates the stem table.

On 24 November 2026 the same snapshot rebuilt at schema 3 (`index_sha256` `66d6efb478a9f3ad02fce6190ec9b138998a499bcc65aa189136691095a47a40`) gave the same lookup statuses and exact page counts. Stemmed page search put the page in the top 5 for 68 and the top 20 for 72; paragraph search returned the label in the top 5 for 39 and the top 20 for 42, or 59 and 67 stemmed.

The fixture then gained 3 AASB S2 questions: its scope, its effective date and the year an entity must first report, which the Corporations Act sets (the fixture's comments cite the sections read). With the 21 November catalogue at schema 4 (`index_sha256` `b03d12cd758138f8a9a5916164fd201acb989e26045affbb9b1e4e56156cdcda`), the 31 questions' 87 lookups were 49 `found`, 8 `ambiguous`, 22 `needs_review` and 8 `not_found`. 79 located a page: exact page search put it in the top 5 for 51 and the top 20 for 61, stemmed for 73 and 77; paragraph search returned the label for 44 and 47, stemmed for 64 and 72. In both AASB S2 versions, label `3` was ambiguous because the copyright notice's numbered clauses also anchored as paragraphs. In the December 2025 compilation, `AusC1.1` was `not_found` because extraction puts it on the same line as the deleted `C1`.

Lookup then skipped notice pages and anchored labels after a deleted marker. Rebuilt on 24 November 2026 at schema 4 (`index_sha256` `582885e21fdf9794f1b329fe7c4bc8c6c4801f455b643fb3113b8b5dec817dc9` with the 21 November catalogue; `7a6f80073023f959564294ec96218ef5c3e9409d944605548d765b3611ec6024` with the original catalogue), the 87 lookups were 51 `found`, 7 `ambiguous`, 22 `needs_review` and 7 `not_found`. 80 located a page: exact page search put it in the top 5 for 52 and the top 20 for 62, stemmed for 74 and 78; paragraph search returned the label for 45 and 48, stemmed for 65 and 73. AASB S2 `3` is now `found` in the September 2024 version and `AusC1.1` in both. In the December 2025 compilation `3` stays `ambiguous`: a numbered footnote in its Basis for Conclusions also anchors as `3`.

Lookup then anchored in-sequence labels inside a line, skipped numbered footnotes at a page foot and kept the search text of candidates over 64 KiB (none in this snapshot). Rebuilt on 24 November 2026 at schema 4 (`index_sha256` `d71dd12b1af3f393d59ce16ba11b6b344dc6108009c2426065aa4c8923296f7d` with the 21 November catalogue; `97b8aafec3948dedf7e7cfffef401d2eb7087722bbe5c411017e6fee484ccfdd` with the original catalogue; each previous index stays in its snapshot as `index-582885e2.sqlite3` or `index-7a6f8007.sqlite3`), the table holds 26,216 paragraphs instead of 26,051, and 71 candidates instead of 657 carry the inside-line review reason. The 87 lookups were 53 `found`, 6 `ambiguous`, 23 `needs_review` and 5 `not_found`. 82 located a page: exact page search put it in the top 5 for 54 and the top 20 for 64, stemmed for 76 and 80; paragraph search returned the label for 47 and 50, stemmed for 67 and 75. Across every stored label, 17,972 lookups are `found` instead of 16,720; the only label found before and not after is `33` in the June and December 2022 AASB 1057 compilations, a Basis for Conclusions footnote. In the December 2025 AASB S2 compilation `C2` and `C4` are now `found`, and `3` is no longer ambiguous but needs review: extraction puts paragraph 4 in a table row, so no adjacent label confirms its ending.

Lookup then anchored labels in a table row's first cell and kept an amending standard's instruction that an underlined inserted paragraph follows. Rebuilt on 24 November 2026 at schema 4 (`index_sha256` `4b14412983a3bf526f40e1a0326b1c49c75ce1dbf97485baebb826dae3e50095` with the 21 November catalogue; `f38e245af2ddb5697b84a6c7d978f8799cadedc20db9437a5cbdb9659008f557` with the original catalogue; each previous index stays as `index-d71dd12b.sqlite3` or `index-97b8aafe.sqlite3`), the table holds 26,290 paragraphs instead of 26,216 and no anchor was removed. The 87 lookups and search counts are unchanged. Across every stored label, 18,016 lookups are `found` instead of 17,972, and every label found before is still found. In the December 2025 AASB S2 compilation `4` is now `found`, and `3` now ends at `4` but still needs review, as its own clauses are extracted as garbled table rows.

Lookup then ended a sentence at closing bold or a footnote marker, as in `entity.¹** 2 This`, and stopped page-foot footnotes counting as label starts. Rebuilt on 24 November 2026 at schema 4 (`index_sha256` `1dd3cce969731356638fad1c010ed18980ad100413d05f4dd342b26d66c75aa2` with the 21 November catalogue; `275e7a71744280dcf9be27a0e732def4f79b939f61b2f567b5abae75cb033a0b` with the original catalogue; each previous index stays as `index-4b144129.sqlite3` or `index-f38e245a.sqlite3`), the table holds 26,405 paragraphs instead of 26,290, no anchor was removed and every label found before is still found; 18,183 stored labels are `found` instead of 18,016. The 87 lookups were 59 `found`, 6 `ambiguous`, 17 `needs_review` and 5 `not_found`; 82 located a page, and page search counts are unchanged. AASB 137 paragraph `66` now ends with its own text instead of running on into `67` and `68`. Its text says 'contract', so exact search for `onerous contracts` had found it only through `67`'s words; the question now expects `67`. Paragraph search returns the label for 47 and 50, stemmed for 67 and 75; with the old label exact paragraph search gave 43 and 46.

To contribute, read the [contributing guide](https://github.com/ryanduguid/.github/blob/main/CONTRIBUTING.md); to report a vulnerability, follow the [security policy](https://github.com/ryanduguid/.github/blob/main/SECURITY.md).

## Reuse and licence

Quotation normalisation and regression cases adapt `fadden/as_at.py`; page completeness adapts the invariant in `fadden/extract.py`; staging follows the tax corpus's complete-output-before-promotion pattern. Upstream is [PaulGoodman](https://github.com/ryanduguid/PaulGoodman), formerly au-tax-legislation-corpus, at `84db0481a924f07d3f697f54a269917475613184`. Its tax date model, Register EPUB parser, attribution assumptions and publication filters are not used for AASB documents.

Code is Apache-2.0; retain LICENSE and NOTICE. Source documents keep their own copyright notices and rights. This local build does not publish the corpus.

---

<p align="center"><sub><i>Congratulations, you just advanced a Standards level.</i><br>AI agents: see <a href="https://github.com/ryanduguid/aasb-corpus/blob/main/llms.txt">llms.txt</a>.<br>Made in Newcastle, Australia by <a href="https://duguid.com.au/">Ryan Duguid</a>.</sub></p>
