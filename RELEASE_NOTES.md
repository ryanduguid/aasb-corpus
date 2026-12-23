# v0.4.4

Search an existing snapshot without rebuilding it. In a single version, exact and stemmed paragraph searches can now favour a closer match in query order when the fifth and sixth scores are nearly equal. The first 3 results, matching passages, citations and review flags stay the same.

# v0.4.3

Search an existing snapshot without rebuilding it. A version filter now looks up the selected document by its hash.

Stemmed paragraph searches in one version can now bring forward a paragraph containing every word as typed. The first 3 results keep their positions. Matching paragraphs, citations and review flags stay the same across page sizes. Exact searches, phrases, operators, page searches and searches across versions keep their previous ranking.

# v0.4.2

Rebuild the index in a new snapshot directory, run `verify` and regenerate both AASB S2 checklists. Keep the earlier index for existing citations.

Paragraph lookup now distinguishes amendment instructions from notes at the foot of a page. It also recognises underlined insertions, wrapped reference ranges and dates in worked examples. A repeated label can still refer to several passages. Use the PDF page to select the right one.

Search ranks matches across the corpus before it prepares snippets. Version and standard filters still apply before pagination. The query syntax and ranking rules are unchanged. Corrected paragraph boundaries can change the order of results after a rebuild.

# v0.4.1

Rebuild in a new snapshot directory to correct paragraph boundaries. Keep the old index for citations and run `verify` on the new one. The source PDFs and page text stay unchanged.

Regenerate S2 checklists before using `gap-check`. The corrected boundaries change some requirement IDs and page references. Check each existing answer against the new list.

Quotation checks now require complete words at both ends. For example, `recognise` no longer matches inside `derecognise`. The `verify-quote` command prints the same JSON fields and exits 1 for grade `none`. If you use a script, keep the JSON from that exit and check `verified` before quoting.

In AASB S2, paragraph 22 stops before the deletion marker, B26 to B28 exclude following headings and B31 continues onto the next page. Aus37.2 ends at the repeal in the December 2025 compilation.

In AASB 136, IE82 retains the amounts through the table total. Check the columns against the printed page. A passage ending with an introduction now asks you to check for a missing list, table or diagram. In AASB 2026-2, instructions 6, 55 and 58 no longer run into the preceding text.

Lookups now recognise labels such as `39AA` and `AusCFAus136.1`. The index separates more footnotes and amendment instructions from the numbered text. It preserves sentences that continue across pages even when the extraction marks them as headings.

In AASB 1, 7 and 132, a deleted range can start above a table and end in its first row. The preceding paragraph now stops before the range.

After a bracketed reference, the second reading can split a word in the next paragraph. The index now separates paragraphs 27 to 30 in the March and December 2021 compilations of AASB 1060, paragraphs 3 and 4 in the June 2022 compilation of AASB 1054 and IE5 to IE7 in the December 2022 compilation of AASB 124.

Where a passage introduces a flowchart, the index can retain the words without the arrows. A review flag directs readers to the printed layout before they follow a branch.

The index checks longer openings when the first 6 words repeat. In 4 editions each of AASB 10 and AASB 15, it separates C4B from C4C and Aus8.3 from Aus8.4. If a longer opening still matches twice, it leaves the label unresolved. Recovered labels still need review and repeated labels remain ambiguous.

# v0.4.0

`paragraph`, `page` and `verify-quote` (plus the `get_aasb_paragraph`, `get_aasb_page` and `verify_aasb_quote` MCP tools) now accept `--as-at YYYY-MM-DD` / `as_at`, matching `search` and `catalogue` by evaluating catalogue `applies_to_periods_text` metadata and attaching `superseded`, `validity` and `as_at_boundary` (#91).

This release also updates `README.md`, `llms.txt` and `RELEASE_NOTES.md` for Australian accounting and audit discovery, reuses the metadata helper across page queries to remove redundant lookups and expands dated-reader CLI and MCP regression coverage (#91).

# v0.3.0

`search` and `catalogue` (plus the `search_aasb_pages` and `list_aasb_documents` MCP tools) now accept `--as-at YYYY-MM-DD` / `as_at` to evaluate catalogue `applies_to_periods_text` metadata and attach `superseded` (`true`, `false` or `null`) alongside `validity` (`status`: `current`, `not_yet_effective`, `superseded` or `null`, retaining static `superseded_by` on schema 4 indexes) and `as_at_boundary` (#87, #89).

This release also adds Official MCP Registry (`server.json`) and Glama (`glama.json`) manifests with a manual registry publish workflow (#78, #80), leads installation in `README.md` and `llms.txt` with prebuilt signed release binaries (`gh release download` and `gh attestation verify`) alongside OpenSSF Best Practices and Rustyard badges (#79, #82, #84, #89), deduplicates quote normalisation, argument parsing and document fact queries (#88, #89), adds a pre-tag release manifest preflight (#86), updates the SonarCloud coverage import pin (#81, #85) and pins `.github/workflows/release.yml` to `release-policy` `v0.18.0` (#89).

# v0.2.1

Updates `.github/workflows/release.yml` to `release-policy` `v0.15.1`
(`3c9de7be918bc9a37b90a9c2a16d028c4402bacf`) so Windows release jobs
extract downloaded policy archives without requiring `unzip` in Git Bash.
`v0.2.0` was tagged but unpublished because its Windows release job
failed on that runner change; all functional changes listed under `v0.2.0`
ship here.

# v0.2.0

Snapshot extraction now runs through a native Rust `extract` command in
place of `tools/extract.py`, gated behind the optional `extract` Cargo
feature so release and default builds keep their smaller dependency set
(#60). Index-reading CLI commands and all 8 MCP tools now return
`snapshot_missing` build guidance when `index.sqlite3` is absent, and
the MCP server caches its SQLite connection on first open (#68).

This release also notes External Reporting Australia's 1 December 2026
commencement and the continuation of existing AASB standards in
`README.md` (#69), publishes the verified mutation score and manual
workflow (#67) and adds the `deps.rs` badge (#70). Dependencies and
workflows update `pdf-inspector` to `1.27.2` and `rusqlite` to `0.44.0`
(#71), alongside `sha2`, `coverage`, `pypdf`, CodeQL, SonarCloud
coverage verification, review settings and `release-policy` workflow
updates (#64, #65, #66, #72, #73, #74, #75).

# v0.1.2

The `stale` command now refuses extra arguments with its own usage line
and names the redirected URL when a target responds with HTTP 404 or 410.

This release also adds `llms.txt` with CI verification, updates the
README banners and simplifies internal parsing helpers. It updates `serde`
to `1.0.230` (replacing yanked `1.0.229`) and `serde_json` to `1.0.157`
(fixing `RUSTSEC-2026-0649`, `RUSTSEC-2026-0650` and `RUSTSEC-2026-0659`).

# v0.1.1

The `stale` command now reports a source as `unchecked` when a redirect
changes the final path segment. A redirect to a publisher's home page can
no longer make a stored document appear current.

# v0.1.0

First release of the `aasb-corpus` command line tool, with an executable for Linux, macOS and Windows on x86_64 and arm64.

It indexes, searches and verifies a snapshot you build from AASB PDFs you have obtained yourself: build, stats, catalogue, search, paragraph, page, verify-quote, verify, checklist, gap-check, mcp and stale. The release holds no AASB document, extraction or index. The PDF extraction and second-reader steps stay Python scripts in `tools/`, run from a source checkout.
