# Mutation score (disclosure checklists)

Measured locally on 2026-12-13 UTC at [b8d940559dd639a2423918825f90f64e41146f71](https://github.com/ryanduguid/aasb-corpus/commit/b8d940559dd639a2423918825f90f64e41146f71) · [src/checklist.rs](https://github.com/ryanduguid/aasb-corpus/blob/b8d940559dd639a2423918825f90f64e41146f71/src/checklist.rs).

**94.8%** from 74 caught, 4 missed and 0 timed out. Excluded for compilation errors in the mutated source · 0.

Selected tests passed in both the clean run and the baseline · 8.

| Mutation | Outcome |
| --- | --- |
| `src/checklist.rs:18:5: replace s2_compilation -> Option<String> with None` | CaughtMutant |
| `src/checklist.rs:18:5: replace s2_compilation -> Option<String> with Some(String::new())` | CaughtMutant |
| `src/checklist.rs:18:5: replace s2_compilation -> Option<String> with Some("xyzzy".into())` | CaughtMutant |
| `src/checklist.rs:21:41: replace == with != in s2_compilation` | CaughtMutant |
| `src/checklist.rs:28:5: replace accompanying -> bool with true` | CaughtMutant |
| `src/checklist.rs:28:5: replace accompanying -> bool with false` | CaughtMutant |
| `src/checklist.rs:39:5: replace disclosures -> usize with 0` | CaughtMutant |
| `src/checklist.rs:39:5: replace disclosures -> usize with 1` | CaughtMutant |
| `src/checklist.rs:45:9: replace disclosures::start -> &str with ""` | CaughtMutant |
| `src/checklist.rs:45:9: replace disclosures::start -> &str with "xyzzy"` | CaughtMutant |
| `src/checklist.rs:45:40: delete ! in disclosures::start` | CaughtMutant |
| `src/checklist.rs:48:9: replace disclosures::end -> &str with ""` | CaughtMutant |
| `src/checklist.rs:48:9: replace disclosures::end -> &str with "xyzzy"` | CaughtMutant |
| `src/checklist.rs:48:38: delete ! in disclosures::end` | CaughtMutant |
| `src/checklist.rs:54:9: replace + with - in disclosures` | CaughtMutant |
| `src/checklist.rs:54:9: replace + with * in disclosures` | CaughtMutant |
| `src/checklist.rs:52:45: replace && with \|\| in disclosures` | CaughtMutant |
| `src/checklist.rs:52:34: replace == with != in disclosures` | CaughtMutant |
| `src/checklist.rs:52:59: replace == with != in disclosures` | CaughtMutant |
| `src/checklist.rs:56:67: replace && with \|\| in disclosures` | CaughtMutant |
| `src/checklist.rs:56:49: replace && with \|\| in disclosures` | CaughtMutant |
| `src/checklist.rs:56:38: replace == with != in disclosures` | CaughtMutant |
| `src/checklist.rs:56:57: replace == with != in disclosures` | CaughtMutant |
| `src/checklist.rs:56:81: replace == with != in disclosures` | CaughtMutant |
| `src/checklist.rs:63:5: replace deleted_ifrs_text -> bool with true` | CaughtMutant |
| `src/checklist.rs:63:5: replace deleted_ifrs_text -> bool with false` | CaughtMutant |
| `src/checklist.rs:66:13: replace \|\| with && in deleted_ifrs_text` | CaughtMutant |
| `src/checklist.rs:66:46: replace && with \|\| in deleted_ifrs_text` | CaughtMutant |
| `src/checklist.rs:72:5: replace listed -> Vec<usize> with vec![]` | CaughtMutant |
| `src/checklist.rs:72:5: replace listed -> Vec<usize> with vec![0]` | CaughtMutant |
| `src/checklist.rs:72:5: replace listed -> Vec<usize> with vec![1]` | CaughtMutant |
| `src/checklist.rs:79:17: replace && with \|\| in listed` | CaughtMutant |
| `src/checklist.rs:78:17: replace && with \|\| in listed` | CaughtMutant |
| `src/checklist.rs:77:17: replace && with \|\| in listed` | CaughtMutant |
| `src/checklist.rs:76:13: delete ! in listed` | CaughtMutant |
| `src/checklist.rs:77:20: delete ! in listed` | CaughtMutant |
| `src/checklist.rs:78:38: replace > with == in listed` | CaughtMutant |
| `src/checklist.rs:78:38: replace > with < in listed` | CaughtMutant |
| `src/checklist.rs:78:38: replace > with >= in listed` | CaughtMutant |
| `src/checklist.rs:86:5: replace requirements -> Vec<Value> with vec![]` | CaughtMutant |
| `src/checklist.rs:86:5: replace requirements -> Vec<Value> with vec![Default::default()]` | CaughtMutant |
| `src/checklist.rs:88:52: replace += with -= in requirements` | CaughtMutant |
| `src/checklist.rs:88:52: replace += with *= in requirements` | CaughtMutant |
| `src/checklist.rs:109:5: replace unlisted_pages -> Vec<u32> with vec![]` | CaughtMutant |
| `src/checklist.rs:109:5: replace unlisted_pages -> Vec<u32> with vec![0]` | CaughtMutant |
| `src/checklist.rs:109:5: replace unlisted_pages -> Vec<u32> with vec![1]` | CaughtMutant |
| `src/checklist.rs:111:32: replace \|\| with && in unlisted_pages` | CaughtMutant |
| `src/checklist.rs:114:52: replace += with -= in unlisted_pages` | CaughtMutant |
| `src/checklist.rs:114:52: replace += with *= in unlisted_pages` | CaughtMutant |
| `src/checklist.rs:124:17: replace && with \|\| in unlisted_pages` | CaughtMutant |
| `src/checklist.rs:123:13: delete ! in unlisted_pages` | CaughtMutant |
| `src/checklist.rs:124:38: replace > with == in unlisted_pages` | CaughtMutant |
| `src/checklist.rs:124:38: replace > with < in unlisted_pages` | CaughtMutant |
| `src/checklist.rs:124:38: replace > with >= in unlisted_pages` | CaughtMutant |
| `src/checklist.rs:136:5: replace check_entry with ()` | CaughtMutant |
| `src/checklist.rs:139:33: delete ! in check_entry` | CaughtMutant |
| `src/checklist.rs:142:8: delete ! in check_entry` | CaughtMutant |
| `src/checklist.rs:145:8: delete ! in check_entry` | CaughtMutant |
| `src/checklist.rs:156:34: replace match guard !filled("missing") with true in check_entry` | CaughtMutant |
| `src/checklist.rs:156:34: replace match guard !filled("missing") with false in check_entry` | CaughtMutant |
| `src/checklist.rs:151:20: delete ! in check_entry` | CaughtMutant |
| `src/checklist.rs:156:34: delete ! in check_entry` | CaughtMutant |
| `src/checklist.rs:166:5: replace problems -> Vec<String> with vec![]` | CaughtMutant |
| `src/checklist.rs:166:5: replace problems -> Vec<String> with vec![String::new()]` | CaughtMutant |
| `src/checklist.rs:166:5: replace problems -> Vec<String> with vec!["xyzzy".into()]` | CaughtMutant |
| `src/checklist.rs:167:34: replace != with == in problems` | CaughtMutant |
| `src/checklist.rs:193:5: replace stored_rows -> Result<Vec<Row>> with Ok(vec![])` | CaughtMutant |
| `src/checklist.rs:193:5: replace stored_rows -> Result<Vec<Row>> with Ok(vec![Default::default()])` | CaughtMutant |
| `src/checklist.rs:216:5: replace stored_pages -> Result<Vec<(u32, String)>> with Ok(vec![])` | CaughtMutant |
| `src/checklist.rs:216:5: replace stored_pages -> Result<Vec<(u32, String)>> with Ok(vec![(0, String::new())])` | CaughtMutant |
| `src/checklist.rs:216:5: replace stored_pages -> Result<Vec<(u32, String)>> with Ok(vec![(0, "xyzzy".into())])` | CaughtMutant |
| `src/checklist.rs:216:5: replace stored_pages -> Result<Vec<(u32, String)>> with Ok(vec![(1, String::new())])` | CaughtMutant |
| `src/checklist.rs:216:5: replace stored_pages -> Result<Vec<(u32, String)>> with Ok(vec![(1, "xyzzy".into())])` | CaughtMutant |
| `src/checklist.rs:226:5: replace checklist -> Result<Value> with Ok(Default::default())` | CaughtMutant |
| `src/checklist.rs:253:5: replace gap_check -> Result<Value> with Ok(Default::default())` | MissedMutant |
| `src/checklist.rs:259:5: replace gap_check_value -> Result<Value> with Ok(Default::default())` | MissedMutant |
| `src/checklist.rs:261:8: delete ! in gap_check_value` | MissedMutant |
| `src/checklist.rs:274:41: replace == with != in gap_check_value` | MissedMutant |

Rust mutation score v1 uses 100 × caught / (caught + missed + timed out), rounded down to one decimal place. No viable mutants gives N/A. Only the named production file is in scope. No extra exclusions.

## Reproduce the measurement

Use a disposable checkout of the measured commit on Linux x86-64 with Rust 1.100.1 and cargo-mutants 27.1.0. The run used default features and offline dependencies. The command temporarily changes the selected source file.

~~~sh
export CARGO_PROFILE_TEST_DEBUG=0 CARGO_TERM_COLOR=never RUST_TEST_THREADS=1
cargo test --locked -p aasb-corpus --bin=aasb-corpus checklist::tests::
cargo mutants --no-config --no-shuffle --package aasb-corpus --file src/checklist.rs --cargo-arg=--locked --cargo-arg=--bin=aasb-corpus --cargo-test-arg=checklist::tests:: --in-place --timeout 90
~~~

## Updates

This is the last verified result for the scope above. To refresh it, run the manual mutation workflow on the default branch, check the evidence and submit the report and badge together for review. A failed run leaves the last verified result in place.
