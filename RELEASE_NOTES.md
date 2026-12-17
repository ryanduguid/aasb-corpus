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
