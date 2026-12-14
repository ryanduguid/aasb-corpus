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
