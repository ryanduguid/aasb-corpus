# Repository instructions

aasb-corpus is a Rust command line tool and local MCP server that indexes AASB PDFs the user supplies. [README.md](README.md) covers its commands, the snapshot format and what each lookup status means.

## Boundaries: what not to commit or share

- Never commit an AASB PDF, a catalogue, an extraction or an index, or paste its text into a pull request, unless the maintainer confirms the right to publish it. The licence covers the code only.
- Tests use fabricated text. Fixtures hold only short queries and paragraph labels.
- The live-index check (`tests/local_snapshot.rs`) stays local. Share its counts and statuses, not its text.

## Behaviour to preserve

- Only `stale` makes network requests. No command uploads a document or calls a model provider.
- A lookup reports `found` only when the source supports it. Otherwise it keeps `found_unconfirmed`, `ambiguous`, `needs_review` or `not_found`; do not turn one into a guess.
- The tool locates source text. It does not decide which standard or version applies.
- The `extract` feature is a maintainer step. The default build and the released binaries leave it out.

## Checks

```sh
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
python -X utf8 -m unittest discover -s tools -p 'test_*.py'
```

Rust and Python line coverage stay at 100%, with no excluded line; README.md gives the [coverage commands](README.md#coverage-gate). A change to a parser that reads untrusted bytes also needs its [fuzz target](README.md#fuzzing) run.

## Releases

Pushing a `v*` tag publishes a release, and the tag cannot be moved or deleted afterwards. Push one only when the maintainer asks for a release.
