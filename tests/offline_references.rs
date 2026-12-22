use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const DOCUMENTS: [(&str, &str, &str, &str); 3] = [
    (
        "old",
        "AASB 16",
        "Fabricated older",
        "26 Fabricated amber lease requirement.\n27 Next fabricated paragraph.",
    ),
    (
        "new",
        "AASB 16",
        "Fabricated newer",
        "26 Fabricated cobalt lease requirement.\n27 Next fabricated paragraph.",
    ),
    (
        "decoy",
        "AASB 1",
        "Fabricated decoy",
        "26 Fabricated decoy lease requirement.\n27 Next fabricated paragraph.",
    ),
];

fn hash(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn source(name: &str) -> Vec<u8> {
    // These are deliberately invalid PDF bytes, not accounting evidence.
    format!("Fabricated offline source: {name}").into_bytes()
}

fn write_json(path: &Path, value: Value) -> Vec<u8> {
    let bytes = serde_json::to_vec(&value).unwrap();
    fs::write(path, &bytes).unwrap();
    bytes
}

struct Fixture(PathBuf);

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

impl Fixture {
    fn new() -> Self {
        Self::with(&DOCUMENTS)
    }

    /// A one-page PDF per `(name, standard, version label, page text)`.
    fn with(documents: &[(&str, &str, &str, &str)]) -> Self {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let parent = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/test-data");
        fs::create_dir_all(&parent).unwrap();
        static COUNT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let count = COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let root = parent.join(format!(
            "references-{}-{unique}-{count}",
            std::process::id()
        ));
        fs::create_dir(&root).unwrap();
        let fixture = Self(root);
        fs::create_dir(fixture.0.join("source")).unwrap();
        let mut sources = Vec::new();
        let mut extracted = Vec::new();
        let mut versions = Vec::new();
        for &(name, standard, label, text) in documents {
            let bytes = source(name);
            let sha = hash(&bytes);
            let url = format!("https://example.invalid/{name}.pdf");
            fs::write(fixture.0.join(format!("source/{name}.pdf")), bytes).unwrap();
            sources.push(json!({"filename":format!("{name}.pdf"),"source_url":url,
                "sha256":sha,"page_count":1}));
            versions.push(json!({"standard":standard,"version_label":label,"download_url":url}));
            let folder = fixture.0.join("extracted").join(&sha);
            fs::create_dir_all(&folder).unwrap();
            let pages = format!(
                "{}\n",
                json!({"page":1,"text":text,
                "provenance":"native","needs_review":false})
            );
            fs::write(folder.join("pages.jsonl"), &pages).unwrap();
            extracted.push(json!({"sha256":sha,"page_count":1,
                "pages_sha256":hash(pages.as_bytes())}));
        }
        let manifest = write_json(
            &fixture.0.join("source/manifest.json"),
            json!({"files":sources}),
        );
        write_json(
            &fixture.0.join("extracted/manifest.json"),
            json!({"source_manifest_sha256":hash(&manifest),"documents":extracted,"failures":[]}),
        );
        write_json(
            &fixture.0.join("catalogue.json"),
            json!({"versions":versions,"amendments":[]}),
        );
        fixture
    }

    fn call(&self, command: &str, arguments: &[&str]) -> Value {
        let output = Command::new(env!("CARGO_BIN_EXE_aasb-corpus"))
            .arg(command)
            .arg(&self.0)
            .args(arguments)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        serde_json::from_slice(&output.stdout).unwrap()
    }

    fn add_fabricated_reader_metadata(&self) {
        // This exercises the reader-metadata contract; it does not run pypdf.
        let mut documents = Vec::new();
        for (name, _, _, text) in DOCUMENTS {
            let sha = hash(&source(name));
            let folder = self.0.join("second-reader").join(&sha);
            fs::create_dir_all(&folder).unwrap();
            let pages = format!("{}\n", json!({"page":1,"text":text}));
            fs::write(folder.join("pages.jsonl"), &pages).unwrap();
            documents
                .push(json!({"sha256":sha,"page_count":1,"pages_sha256":hash(pages.as_bytes())}));
        }
        write_json(
            &self.0.join("second-reader/manifest.json"),
            json!({
            "schema_version":1,"reader":"pypdf","reader_version":"0-test",
            "source_manifest_sha256":hash(&fs::read(self.0.join("source/manifest.json")).unwrap()),
            "documents":documents,"failures":[]}),
        );
    }
}

fn identities(result: &Value) -> BTreeSet<String> {
    result["results"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["document_sha256"].as_str().unwrap().to_owned())
        .collect()
}

/// One fabricated document's catalogue row, page and unconfirmed paragraph 26.
fn check_document(fixture: &Fixture, name: &str, standard: &str, label: &str, text: &str) {
    let sha = hash(&source(name));
    let catalogue = fixture.call("catalogue", &["--standard", standard, "--version", &sha]);
    assert_eq!(catalogue["results"].as_array().unwrap().len(), 1);
    assert_eq!(
        catalogue["results"][0]["version_metadata"][0]["version_label"],
        label
    );
    let page = fixture.call("page", &[&sha, "1"]);
    assert_eq!(page["text"], text);
    assert_eq!(page["document_sha256"], sha);
    assert_eq!(page["pdf_page"], 1);
    let paragraph = fixture.call("paragraph", &[&sha, "26"]);
    assert_eq!(paragraph["status"], "found_unconfirmed");
    assert_eq!(paragraph["second_reader"]["status"], "unavailable");
    assert_eq!(paragraph["candidate_count"], 1);
    let candidate = &paragraph["candidates"][0];
    assert_eq!(candidate["next_paragraph"], "27");
    assert_eq!(candidate["fragments"].as_array().unwrap().len(), 1);
    let fragment = &candidate["fragments"][0];
    assert_eq!(fragment["text"], text.lines().next().unwrap());
    assert_eq!(fragment["pdf_page"], 1);
    assert_eq!(fragment["start_line"], 1);
    assert_eq!(fragment["end_line"], 1);
    assert_eq!(fragment["page_text_sha256"], hash(text.as_bytes()));
}

#[test]
fn fabricated_versions_and_near_identifiers_have_exact_references() {
    let fixture = Fixture::new();
    let built = fixture.call("build", &[]);
    assert_eq!(built["documents"], 3);
    assert_eq!(built["pages"], 3);
    let old = hash(&source("old"));
    let new = hash(&source("new"));
    let decoy = hash(&source("decoy"));
    let leases = BTreeSet::from([old.clone(), new.clone()]);
    assert_eq!(
        identities(&fixture.call("catalogue", &["--standard", "AASB 16"])),
        leases
    );
    assert_eq!(
        identities(&fixture.call("catalogue", &["--standard", "AASB 1"])),
        BTreeSet::from([decoy.clone()])
    );
    assert_eq!(
        identities(&fixture.call("search", &["lease", "--standard", "AASB 16"])),
        leases
    );
    assert_eq!(
        identities(&fixture.call("search", &["lease", "--standard", "AASB 1"])),
        BTreeSet::from([decoy])
    );
    for (term, version, expected) in [
        ("amber", old.as_str(), BTreeSet::from([old.clone()])),
        ("cobalt", old.as_str(), BTreeSet::new()),
        ("cobalt", new.as_str(), BTreeSet::from([new.clone()])),
        ("amber", new.as_str(), BTreeSet::new()),
    ] {
        let found = fixture.call(
            "search",
            &[term, "--standard", "AASB 16", "--version", version],
        );
        assert_eq!(identities(&found), expected, "{term} in {version}");
        for row in found["results"].as_array().unwrap() {
            assert_eq!(row["pdf_page"], 1);
        }
    }
    for (name, standard, label, text) in DOCUMENTS {
        check_document(&fixture, name, standard, label, text);
    }
    fixture.add_fabricated_reader_metadata();
    for (name, _, _, _) in DOCUMENTS {
        let paragraph = fixture.call("paragraph", &[&hash(&source(name)), "26"]);
        assert_eq!(paragraph["status"], "found");
        assert_eq!(paragraph["second_reader"]["status"], "confirmed");
    }
}

#[test]
fn stemmed_search_finds_other_word_forms_and_exact_search_does_not() {
    let fixture = Fixture::new();
    fixture.call("build", &[]);
    let exact = fixture.call("search", &["leases"]);
    assert_eq!(exact["results"].as_array().unwrap().len(), 0);
    assert!(exact.get("stemmed").is_none());
    let stemmed = fixture.call("search", &["leases", "--stem"]);
    assert_eq!(stemmed["results"].as_array().unwrap().len(), 3);
    assert_eq!(stemmed["stemmed"], true);
    assert!(
        stemmed["results"][0]["snippet"]
            .as_str()
            .unwrap()
            .contains("[lease]")
    );
    let filtered = fixture.call("search", &["leases", "--standard", "AASB 1", "--stem"]);
    assert_eq!(
        identities(&filtered),
        BTreeSet::from([hash(&source("decoy"))])
    );
    assert_eq!(
        fixture.call("search", &["lease"])["results"],
        fixture.call("search", &["lease", "--stem"])["results"],
    );
}

#[test]
fn an_older_index_keeps_exact_search_and_refuses_stemming() {
    let fixture = Fixture::new();
    fixture.call("build", &[]);
    let index = fixture.0.join("index.sqlite3");
    let connection = rusqlite::Connection::open(&index).unwrap();
    connection
        .execute_batch("DROP TABLE pages_stem; PRAGMA user_version=1;")
        .unwrap();
    drop(connection);
    assert_eq!(
        fixture.call("search", &["lease"])["results"]
            .as_array()
            .unwrap()
            .len(),
        3
    );
    let output = Command::new(env!("CARGO_BIN_EXE_aasb-corpus"))
        .args(["search", fixture.0.to_str().unwrap(), "lease", "--stem"])
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("no stem table"));
}

#[test]
fn stem_is_a_search_flag_with_no_value_and_only_one_use() {
    let fixture = Fixture::new();
    fixture.call("build", &[]);
    let root = fixture.0.to_str().unwrap();
    for arguments in [
        vec!["search", root, "lease", "--stem", "--stem"],
        vec!["search", root, "lease", "--stem", "yes"],
        vec!["catalogue", root, "--stem"],
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_aasb-corpus"))
            .args(&arguments)
            .output()
            .unwrap();
        assert!(!output.status.success(), "{arguments:?}");
    }
}

/// Traces network syscalls and process starts, not signal deliveries: OpenSSL on
/// aarch64 musl probes CPU features by catching SIGILL.
#[cfg(target_os = "linux")]
fn strace(log: &str) -> Command {
    let mut strace = Command::new("strace");
    strace.args([
        "-f",
        "-qq",
        "-e",
        "trace=%network,execve",
        "-e",
        "signal=none",
        "-o",
        log,
    ]);
    strace
}

/// The binary's own execve shows the tracer was attached; any other line is a
/// network syscall or a child process.
#[cfg(target_os = "linux")]
fn only_own_execve(trace: &str) -> bool {
    let calls: Vec<&str> = trace.lines().collect();
    calls.len() == 1 && calls[0].contains("execve(") && calls[0].ends_with("= 0")
}

#[cfg(target_os = "linux")]
fn assert_no_network_commands(log: &str, cases: &[(Vec<&str>, String, Option<usize>)]) {
    for (command, input, mcp_replies) in cases {
        let mut child = strace(log)
            .arg(env!("CARGO_BIN_EXE_aasb-corpus"))
            .args(command)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(input.as_bytes())
            .unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        if let Some(expected) = mcp_replies {
            // Every tool answered, so the trace covers each one.
            let replies: Vec<Value> = String::from_utf8(output.stdout)
                .unwrap()
                .lines()
                .map(|line| serde_json::from_str(line).unwrap())
                .collect();
            assert_eq!(replies.len(), *expected);
            assert!(
                replies
                    .iter()
                    .all(|r| r["result"]["isError"] == json!(false)),
                "{replies:?}"
            );
        }
        let trace = fs::read_to_string(log).unwrap();
        assert!(only_own_execve(&trace), "{}: {trace}", command[0]);
    }
}

#[cfg(target_os = "linux")]
fn check_s2_no_network(log: &str) {
    let (s2, s2_sha) = s2_fixture();
    let s2_root = s2.0.to_str().unwrap();
    let checklist = s2.call("checklist", &[&s2_sha]);
    let answer = gap_answer(&checklist, &s2_sha);
    let answer_file = s2.0.join("answer.json");
    fs::write(&answer_file, answer.to_string()).unwrap();
    let s2_session = mcp_lines(&[
        json!({"jsonrpc":"2.0","id":1,"method":"tools/call",
            "params":{"name":"list_aasb_s2_requirements","arguments":{"document_sha256":s2_sha}}}),
        json!({"jsonrpc":"2.0","id":2,"method":"tools/call",
            "params":{"name":"check_aasb_gap_analysis","arguments":{"document_sha256":s2_sha,"result":answer}}}),
    ]);
    assert_no_network_commands(
        log,
        &[
            (vec!["checklist", s2_root, &s2_sha], String::new(), None),
            (
                vec!["gap-check", s2_root, &s2_sha, answer_file.to_str().unwrap()],
                String::new(),
                None,
            ),
            (vec!["mcp", s2_root], s2_session, Some(2)),
        ],
    );
}

/// README: 'No command uploads documents, calls a model provider or downloads
/// content; only `stale` makes network requests.' `strace -f` sees any network
/// syscall, from any library or child process, on one run of every other command.
/// That proves these runs, not unexercised
/// paths. Without strace the test skips with a message.
#[cfg(target_os = "linux")]
#[test]
fn every_command_makes_no_network_syscall() {
    if Command::new("strace").arg("-V").output().is_err() {
        eprintln!("skipped: strace is not installed");
        return;
    }
    let fixture = Fixture::new();
    let root = fixture.0.to_str().unwrap();
    let sha = hash(&source("new"));
    let log = fixture.0.join("no_network.strace");
    let log = log.to_str().unwrap();
    let session = mcp_lines(&tool_calls(&sha));
    assert_no_network_commands(
        log,
        &[
            (vec!["build", root], String::new(), None),
            (vec!["stats", root], String::new(), None),
            (vec!["catalogue", root], String::new(), None),
            (vec!["search", root, "lease"], String::new(), None),
            (vec!["paragraph", root, &sha, "26"], String::new(), None),
            (vec!["page", root, &sha, "1"], String::new(), None),
            (vec!["verify", root], String::new(), None),
            (
                vec!["verify-quote", root, &sha, "1", "Fabricated cobalt"],
                String::new(),
                None,
            ),
            (vec!["mcp", root], session, Some(6)),
        ],
    );
    check_s2_no_network(log);
}

/// The same trace catches a network syscall: `stale`, the one command that makes
/// network requests, asks a closed local port for the fixture's source.
#[cfg(target_os = "linux")]
#[test]
fn the_no_network_trace_catches_stale() {
    if Command::new("strace").arg("-V").output().is_err() {
        eprintln!("skipped: strace is not installed");
        return;
    }
    let fixture = Fixture::with(&DOCUMENTS[..1]);
    let closed = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    let path = fixture.0.join("source/manifest.json");
    let mut manifest: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    manifest["retrieved_date"] = json!("2026-10-15");
    manifest["files"][0]["source_url"] = json!(format!("http://{closed}/old.pdf"));
    write_json(&path, manifest);
    let log = fixture.0.join("stale.strace");
    let log = log.to_str().unwrap();
    strace(log)
        .arg(env!("CARGO_BIN_EXE_aasb-corpus"))
        .args(["stale", fixture.0.to_str().unwrap()])
        .output()
        .unwrap();
    let trace = fs::read_to_string(log).unwrap();
    assert!(trace.contains("connect("), "{trace}");
    assert!(!only_own_execve(&trace), "{trace}");
}

/// One `tools/call` request per tool, ids 3 to 6, over the fabricated "new" PDF.
fn tool_calls(sha: &str) -> Vec<Value> {
    [
        (
            "search_aasb_pages",
            json!({"query":"cobalt","standard":"AASB 16","limit":5}),
        ),
        ("list_aasb_documents", json!({"standard":"AASB 16"})),
        (
            "read_aasb_paragraph",
            json!({"document_sha256":sha,"label":"26"}),
        ),
        (
            "verify_aasb_quote",
            json!({"document_sha256":sha,"page":1,"quote":"Fabricated cobalt"}),
        ),
        ("read_aasb_page", json!({"document_sha256":sha,"page":1})),
        ("get_aasb_stats", json!({})),
    ]
    .into_iter()
    .zip(3..)
    .map(|((name, arguments), id)| {
        json!({"jsonrpc":"2.0","id":id,"method":"tools/call",
            "params":{"name":name,"arguments":arguments}})
    })
    .collect()
}

fn mcp_lines(requests: &[Value]) -> String {
    requests.iter().map(|r| format!("{r}\n")).collect()
}

#[test]
fn a_missing_quote_returns_json_and_a_nonzero_cli_status() {
    let fixture = Fixture::with(&[("edge", "AASB 99", "example", "1 We derecognise the item.")]);
    fixture.call("build", &[]);
    let sha = hash(&source("edge"));
    for page in [Some("1"), None] {
        let output = Command::new(env!("CARGO_BIN_EXE_aasb-corpus"))
            .arg("verify-quote")
            .arg(&fixture.0)
            .arg(&sha)
            .args(page)
            .arg("recognise")
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1));
        assert!(output.stderr.is_empty());
        let result: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(result["grade"], "none");
        assert_eq!(result["verified"], false);
        assert_eq!(result["matches"], false);
        let mut args = json!({"document_sha256":sha,"quote":"recognise"});
        if page.is_some() {
            args["page"] = json!(1);
        } else {
            assert_eq!(result["located_page_count"], 0);
        }
        let (replies, stderr) = mcp(
            &fixture.0,
            &[
                json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"verify_aasb_quote","arguments":args}}),
            ],
        );
        assert!(stderr.is_empty());
        assert_eq!(replies[0]["result"]["structuredContent"], result);
    }
    let located = fixture.call("verify-quote", &[&sha, "derecognise"]);
    assert_eq!(located["grade"], "exact");
    assert_eq!(located["verified"], false);
    for (quote, grade) in [
        ("We   derecognise", "normalised"),
        ("Now We derecognise the item.", "partial"),
    ] {
        let candidate = fixture.call("verify-quote", &[&sha, "1", quote]);
        assert_eq!(candidate["grade"], grade);
        assert_eq!(candidate["verified"], false);
    }
}

/// Run `mcp ROOT` on `requests` until stdin closes; return its replies and stderr.
fn mcp(root: &Path, requests: &[Value]) -> (Vec<Value>, String) {
    mcp_input(root, &mcp_lines(requests))
}

/// Run `mcp ROOT` on raw `input` lines until stdin closes; return its replies and stderr.
fn mcp_input(root: &Path, input: &str) -> (Vec<Value>, String) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_aasb-corpus"))
        .arg("mcp")
        .arg(root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success());
    let replies = String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    (replies, String::from_utf8(output.stderr).unwrap())
}

fn tool_names(reply: &Value) -> Vec<&str> {
    reply["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect()
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "each tool's reply is compared with its command's output in one table"
)]
fn mcp_tools_answer_as_the_commands_do() {
    let fixture = Fixture::new();
    fixture.add_fabricated_reader_metadata();
    fixture.call("build", &[]);
    let sha = hash(&source("new"));
    let mut requests = vec![
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18",
            "capabilities":{},"clientInfo":{"name":"test","version":"0"}}}),
        json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
        json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}),
    ];
    requests.extend(tool_calls(&sha));
    let (replies, stderr) = mcp(&fixture.0, &requests);
    assert_eq!(stderr, "");
    let ids: Vec<Value> = replies.iter().map(|r| r["id"].clone()).collect();
    assert_eq!(ids, (1..=8).map(|n| json!(n)).collect::<Vec<_>>());
    assert_eq!(replies[0]["result"]["protocolVersion"], "2025-06-18");
    assert_eq!(replies[0]["result"]["capabilities"], json!({"tools":{}}));
    assert_eq!(
        tool_names(&replies[1]),
        [
            "search_aasb_pages",
            "list_aasb_documents",
            "read_aasb_paragraph",
            "verify_aasb_quote",
            "read_aasb_page",
            "get_aasb_stats",
            "list_aasb_s2_requirements",
            "check_aasb_gap_analysis"
        ]
    );
    let commands = [
        fixture.call(
            "search",
            &["cobalt", "--standard", "AASB 16", "--limit", "5"],
        ),
        fixture.call("catalogue", &["--standard", "AASB 16"]),
        fixture.call("paragraph", &[&sha, "26"]),
        fixture.call("verify-quote", &[&sha, "1", "Fabricated cobalt"]),
        fixture.call("page", &[&sha, "1"]),
        fixture.call("stats", &[]),
    ];
    for (reply, command) in replies[2..].iter().zip(commands) {
        let result = &reply["result"];
        assert_eq!(result["isError"], false, "{result}");
        assert_eq!(result["structuredContent"], command);
        let text: Value =
            serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(text, command);
    }
    assert_eq!(replies[4]["result"]["structuredContent"]["status"], "found");
    assert_eq!(replies[5]["result"]["structuredContent"]["verified"], true);
}

#[test]
fn mcp_s2_tools_refuse_another_standard_and_a_result_that_is_not_an_object() {
    let fixture = Fixture::new();
    fixture.call("build", &[]);
    let sha = hash(&source("new"));
    let requests: Vec<Value> = [
        ("list_aasb_s2_requirements", json!({"document_sha256":sha})),
        (
            "check_aasb_gap_analysis",
            json!({"document_sha256":sha,"result":{"results":[]}}),
        ),
        (
            "check_aasb_gap_analysis",
            json!({"document_sha256":sha,"result":"/etc/passwd"}),
        ),
        ("check_aasb_gap_analysis", json!({"document_sha256":sha})),
        ("get_aasb_stats", json!({"path":"/etc"})),
        ("read_aasb_page", json!({"document_sha256":sha})),
    ]
    .into_iter()
    .zip(1..)
    .map(|((name, arguments), id)| {
        json!({"jsonrpc":"2.0","id":id,"method":"tools/call",
            "params":{"name":name,"arguments":arguments}})
    })
    .collect();
    let (replies, stderr) = mcp(&fixture.0, &requests);
    assert_eq!(stderr, "");
    let errors: Vec<_> = replies
        .iter()
        .map(|reply| {
            assert_eq!(reply["result"]["isError"], true, "{reply}");
            reply["result"]["content"][0]["text"].as_str().unwrap()
        })
        .collect();
    assert_eq!(
        errors,
        [
            "the document is not AASB S2",
            "the document is not AASB S2",
            "argument result has the wrong type",
            "missing argument: result",
            "unknown argument: path",
            "missing argument: page"
        ]
    );
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "each request is checked by its reply's index; splitting the table from its checks hides the pairing"
)]
fn mcp_refuses_paths_unknown_tools_and_malformed_requests() {
    let fixture = Fixture::new();
    fixture.call("build", &[]);
    let sha = hash(&source("new"));
    let call = |id: u32, name: &str, arguments: Value| {
        json!({"jsonrpc":"2.0","id":id,"method":"tools/call",
            "params":{"name":name,"arguments":arguments}})
    };
    let requests = [
        call(
            1,
            "verify_aasb_quote",
            json!({"document_sha256":sha,"quote":"Fabricated cobalt","snapshot":"/etc"}),
        ),
        call(
            2,
            "search_aasb_pages",
            json!({"query":"cobalt","limit":"5"}),
        ),
        call(
            3,
            "search_aasb_pages",
            json!({"query":"cobalt","limit":101}),
        ),
        call(4, "read_aasb_paragraph", json!({"label":"26"})),
        call(5, "build", json!({})),
        json!({"jsonrpc":"2.0","id":6,"method":"server/discover"}),
        json!({"id":7,"method":"ping"}),
        json!({"jsonrpc":"2.0","id":8,"method":"initialize","params":{"protocolVersion":"1999-01-01"}}),
        // 2025-03-26 requires accepting batches, which this server refuses.
        json!({"jsonrpc":"2.0","id":9,"method":"initialize","params":{"protocolVersion":"2025-03-26"}}),
        json!([{"jsonrpc":"2.0","id":10,"method":"ping"}]),
        json!({"jsonrpc":"2.0","id":null,"method":"ping"}),
        json!({"jsonrpc":"2.0","id":{"n":1},"method":"ping"}),
        json!({"jsonrpc":"2.0","id":1.5,"method":"ping"}),
        json!({"jsonrpc":"2.0","id":"eleven","method":"ping"}),
    ];
    let mut input = mcp_lines(&requests);
    input.push_str("not json\n");
    let (replies, stderr) = mcp_input(&fixture.0, &input);
    assert_eq!(stderr, "");
    let tool_error = |n: usize| {
        assert_eq!(replies[n]["result"]["isError"], true, "{}", replies[n]);
        replies[n]["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .to_string()
    };
    assert_eq!(tool_error(0), "unknown argument: snapshot");
    assert_eq!(tool_error(1), "argument limit has the wrong type");
    assert!(tool_error(2).starts_with("limit must be 1..100"));
    assert_eq!(tool_error(3), "missing argument: document_sha256");
    assert_eq!(replies[4]["error"]["code"], -32602);
    assert_eq!(replies[5]["error"]["code"], -32601);
    assert_eq!(replies[6]["error"]["code"], -32600);
    assert_eq!(replies[7]["result"]["protocolVersion"], "2025-11-25");
    assert_eq!(replies[8]["result"]["protocolVersion"], "2025-11-25");
    // A batch, and a null, object or fractional id, are invalid requests with no id.
    for reply in &replies[9..13] {
        assert_eq!(
            *reply,
            json!({"jsonrpc":"2.0","id":null,"error":{"code":-32600,"message":"invalid request"}})
        );
    }
    assert_eq!(
        replies[13],
        json!({"jsonrpc":"2.0","id":"eleven","result":{}})
    );
    assert_eq!(
        replies[14],
        json!({"jsonrpc":"2.0","id":null,"error":{"code":-32700,"message":"parse error"}})
    );
    assert_eq!(replies.len(), 15);
}

#[test]
fn mcp_refuses_an_over_long_line_and_serves_the_next() {
    let fixture = Fixture::new();
    fixture.call("build", &[]);
    let long = format!(
        "{{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"ping\",\"pad\":\"{}\"}}\n",
        "x".repeat(3 << 20)
    );
    let input = long + &mcp_lines(&[json!({"jsonrpc":"2.0","id":2,"method":"ping"})]);
    let (replies, stderr) = mcp_input(&fixture.0, &input);
    assert_eq!(stderr, "");
    assert_eq!(replies[0]["id"], Value::Null);
    assert_eq!(replies[0]["error"]["code"], -32600);
    assert_eq!(
        replies[0]["error"]["message"],
        "invalid request: a message line over 1 MiB is not read"
    );
    assert_eq!(replies[1], json!({"jsonrpc":"2.0","id":2,"result":{}}));
    assert_eq!(replies.len(), 2);
}

fn expected_snapshot_missing(root: &Path) -> String {
    let root = root.display();
    format!(
        "snapshot_missing: {root} has no index.sqlite3. Build it with `aasb-corpus build {root}`; \
         if {root} has no extracted/ folder yet, first run `aasb-corpus extract {root}` \
         (built with `--features extract`) and `python -X utf8 tools/second_reader.py {root}` \
         from a Python environment with pypdf (README, 'Rebuild a new snapshot')."
    )
}

#[test]
fn missing_snapshot_commands_return_build_guidance() {
    let fixture = Fixture::new();
    let sha = hash(&source("new"));
    let expected = expected_snapshot_missing(&fixture.0);
    let commands: [(&str, &[&str]); 10] = [
        ("stats", &[]),
        ("catalogue", &[]),
        ("search", &["cobalt"]),
        ("paragraph", &[&sha, "26"]),
        ("page", &[&sha, "1"]),
        ("verify-quote", &[&sha, "Fabricated cobalt"]),
        ("verify-quote", &[&sha, "1", "Fabricated cobalt"]),
        ("verify", &[]),
        ("checklist", &[&sha]),
        ("gap-check", &[&sha, "result.json"]),
    ];
    for (command, arguments) in commands {
        let output = Command::new(env!("CARGO_BIN_EXE_aasb-corpus"))
            .arg(command)
            .arg(&fixture.0)
            .args(arguments)
            .output()
            .unwrap();
        assert!(!output.status.success(), "{command} succeeded unexpectedly");
        assert!(output.stdout.is_empty(), "{command} wrote to stdout");
        assert_eq!(
            String::from_utf8(output.stderr).unwrap().trim(),
            expected,
            "{command} stderr mismatch"
        );
    }
}

#[test]
fn mcp_starts_without_an_index_and_every_tool_returns_snapshot_missing() {
    let fixture = Fixture::new();
    let sha = hash(&source("new"));
    let expected = expected_snapshot_missing(&fixture.0);
    let calls: [(&str, Value); 8] = [
        ("search_aasb_pages", json!({"query": "cobalt"})),
        ("list_aasb_documents", json!({})),
        (
            "read_aasb_paragraph",
            json!({"document_sha256": sha, "label": "26"}),
        ),
        (
            "verify_aasb_quote",
            json!({"document_sha256": sha, "page": 1, "quote": "Fabricated cobalt"}),
        ),
        ("read_aasb_page", json!({"document_sha256": sha, "page": 1})),
        ("get_aasb_stats", json!({})),
        ("list_aasb_s2_requirements", json!({"document_sha256": sha})),
        (
            "check_aasb_gap_analysis",
            json!({"document_sha256": sha, "result": {"results": []}}),
        ),
    ];
    let mut requests = vec![
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"test","version":"0"}}}),
        json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
        json!({"jsonrpc":"2.0","id":2,"method":"ping"}),
        json!({"jsonrpc":"2.0","id":3,"method":"tools/list"}),
    ];
    requests.extend(calls.iter().enumerate().map(|(i, (name, arguments))| {
        json!({"jsonrpc":"2.0","id":i + 4,"method":"tools/call","params":{"name":name,"arguments":arguments}})
    }));
    requests.push(json!({"jsonrpc":"2.0","id":12,"method":"tools/call","params":{"name":"build","arguments":{}}}));
    requests.push(json!({"id":13,"method":"ping"}));

    let (replies, stderr) = mcp(&fixture.0, &requests);
    assert_eq!(stderr, "");
    assert_eq!(replies[0]["result"]["protocolVersion"], "2025-11-25");
    assert_eq!(replies[1]["result"], json!({}));
    assert_eq!(
        tool_names(&replies[2]),
        calls.iter().map(|(name, _)| *name).collect::<Vec<_>>()
    );
    for (reply, (name, _)) in replies[3..11].iter().zip(&calls) {
        assert_eq!(reply["result"]["isError"], true, "{name}: {reply}");
        assert_eq!(reply["result"]["content"][0]["text"], expected, "{name}");
    }
    assert_eq!(replies[11]["error"]["code"], -32602);
    assert_eq!(replies[12]["error"]["code"], -32600);
}

#[test]
fn mcp_opens_the_snapshot_on_the_next_call_after_build() {
    let fixture = Fixture::new();
    let expected = expected_snapshot_missing(&fixture.0);
    let mut child = Command::new(env!("CARGO_BIN_EXE_aasb-corpus"))
        .arg("mcp")
        .arg(&fixture.0)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    let mut send = |request: Value| -> Value {
        writeln!(stdin, "{request}").unwrap();
        stdin.flush().unwrap();
        let mut line = String::new();
        stdout.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap()
    };

    let before = send(json!({"jsonrpc":"2.0","id":1,"method":"tools/call",
        "params":{"name":"get_aasb_stats","arguments":{}}}));
    assert_eq!(before["result"]["isError"], true, "{before}");
    assert_eq!(before["result"]["content"][0]["text"], expected);

    fixture.call("build", &[]);

    let stats_reply = send(json!({"jsonrpc":"2.0","id":2,"method":"tools/call",
        "params":{"name":"get_aasb_stats","arguments":{}}}));
    assert_eq!(stats_reply["result"]["isError"], false, "{stats_reply}");
    assert_eq!(
        stats_reply["result"]["structuredContent"],
        fixture.call("stats", &[])
    );

    let list_reply = send(json!({"jsonrpc":"2.0","id":3,"method":"tools/call",
        "params":{"name":"list_aasb_documents","arguments":{}}}));
    assert_eq!(list_reply["result"]["isError"], false, "{list_reply}");
    assert_eq!(
        list_reply["result"]["structuredContent"],
        fixture.call("catalogue", &[])
    );

    drop(stdin);
    drop(stdout);
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success());
    assert!(output.stderr.is_empty());
}

#[test]
fn mcp_refuses_an_unsupported_schema_at_startup() {
    let fixture = Fixture::new();
    fixture.call("build", &[]);
    rusqlite::Connection::open(fixture.0.join("index.sqlite3"))
        .unwrap()
        .execute_batch("PRAGMA user_version=9")
        .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_aasb-corpus"))
        .arg("mcp")
        .arg(&fixture.0)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    assert_eq!(
        String::from_utf8(output.stderr).unwrap().trim(),
        "unsupported corpus schema"
    );
}

const CONTEXT_DOCUMENTS: [(&str, &str, &str, &str); 2] = [
    (
        "sequence",
        "AASB 16",
        "Fabricated sequence",
        "24 Fabricated opening paragraph.\n25 Fabricated second requirement.\n26 Fabricated amber lease requirement.\n27 Fabricated fourth requirement.\n28 Fabricated closing paragraph.",
    ),
    (
        "repeat",
        "AASB 1",
        "Fabricated repeat",
        "5 Fabricated opening note.\n6 Fabricated violet note.\n5 Fabricated repeated note.\n6 Fabricated violet guidance.",
    ),
];

/// The stderr of a command that must fail.
fn failure(arguments: &[&str]) -> String {
    let output = Command::new(env!("CARGO_BIN_EXE_aasb-corpus"))
        .args(arguments)
        .output()
        .unwrap();
    assert!(!output.status.success(), "{arguments:?}");
    String::from_utf8(output.stderr).unwrap()
}

fn context_labels(candidate: &Value, side: &str) -> Vec<String> {
    candidate["context"][side]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["paragraph"].as_str().unwrap().to_owned())
        .collect()
}

#[test]
fn paragraph_context_returns_neighbouring_paragraphs_from_the_build_time_table() {
    let fixture = Fixture::with(&CONTEXT_DOCUMENTS);
    fixture.call("build", &[]);
    assert_eq!(fixture.call("stats", &[])["paragraphs"], 9);
    let sha = hash(&source("sequence"));
    let plain = fixture.call("paragraph", &[&sha, "26"]);
    assert!(plain["candidates"][0].get("context").is_none());
    let one = fixture.call("paragraph", &[&sha, "26", "--context", "1"]);
    assert_eq!(one["status"], "found_unconfirmed");
    let candidate = &one["candidates"][0];
    assert_eq!(candidate["context"]["ordinal"], 2);
    assert_eq!(context_labels(candidate, "before"), ["25"]);
    assert_eq!(context_labels(candidate, "after"), ["27"]);
    let before = &candidate["context"]["before"][0];
    assert_eq!(
        before["fragments"][0]["text"],
        "25 Fabricated second requirement."
    );
    assert_eq!(before["fragments"][0]["start_line"], 2);
    assert_eq!(before["next_paragraph"], "26");
    assert!(
        one["context_boundary"]
            .as_str()
            .unwrap()
            .contains("second reader")
    );
    // The paragraph itself is unchanged by the context option.
    let mut without = one.clone();
    without["candidates"][0]
        .as_object_mut()
        .unwrap()
        .remove("context");
    without.as_object_mut().unwrap().remove("context_boundary");
    assert_eq!(without, plain);
    // Context stops at the ends of the document.
    let end = fixture.call("paragraph", &[&sha, "27", "--context", "2"]);
    assert_eq!(
        context_labels(&end["candidates"][0], "before"),
        ["25", "26"]
    );
    assert_eq!(context_labels(&end["candidates"][0], "after"), ["28"]);
    let start = fixture.call("paragraph", &[&sha, "24", "--context", "1"]);
    assert!(context_labels(&start["candidates"][0], "before").is_empty());
}

#[test]
fn a_repeated_label_keeps_one_context_per_candidate_and_counts_are_bounded() {
    let fixture = Fixture::with(&CONTEXT_DOCUMENTS);
    fixture.call("build", &[]);
    let sha = hash(&source("sequence"));
    let repeat = hash(&source("repeat"));
    let ambiguous = fixture.call("paragraph", &[&repeat, "5", "--context", "1"]);
    assert_eq!(ambiguous["status"], "ambiguous");
    let candidates = ambiguous["candidates"].as_array().unwrap();
    assert!(context_labels(&candidates[0], "before").is_empty());
    assert_eq!(context_labels(&candidates[0], "after"), ["6"]);
    // The second 5 restarts the series, so the first 6 is not its context.
    assert!(context_labels(&candidates[1], "before").is_empty());
    assert_eq!(context_labels(&candidates[1], "after"), ["6"]);
    let root = fixture.0.to_str().unwrap();
    for bad in ["0", "6", "x"] {
        failure(&["paragraph", root, &sha, "26", "--context", bad]);
    }
    failure(&["paragraph", root, &sha, "26", "--stem", "1"]);
}

#[test]
fn paragraph_search_returns_labelled_paragraphs() {
    let fixture = Fixture::with(&CONTEXT_DOCUMENTS);
    fixture.call("build", &[]);
    let sha = hash(&source("sequence"));
    let found = fixture.call("search", &["amber", "--paragraphs"]);
    let results = found["results"].as_array().unwrap();
    assert_eq!(results.len(), 1);
    assert_eq!(results[0]["document_sha256"], sha);
    assert_eq!(results[0]["paragraph"], "26");
    assert_eq!(results[0]["ordinal"], 2);
    assert_eq!(results[0]["pdf_page"], 1);
    assert!(results[0]["snippet"].as_str().unwrap().contains("[amber]"));
    assert_eq!(found["paragraphs"], true);
    let filtered = fixture.call(
        "search",
        &["violet", "--paragraphs", "--standard", "AASB 16"],
    );
    assert!(filtered["results"].as_array().unwrap().is_empty());
    let stemmed = fixture.call("search", &["requirements", "--paragraphs", "--stem"]);
    let labels: BTreeSet<_> = stemmed["results"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["paragraph"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(
        labels,
        BTreeSet::from(["25".into(), "26".into(), "27".into()])
    );
    let root = fixture.0.to_str().unwrap();
    failure(&["search", root, "amber", "--paragraphs", "--paragraphs"]);
    failure(&["search", root, "amber", "--paragraphs", "yes"]);
}

#[test]
fn an_older_index_answers_paragraphs_from_pages_and_refuses_the_table_options() {
    let fixture = Fixture::with(&CONTEXT_DOCUMENTS);
    fixture.call("build", &[]);
    let sha = hash(&source("sequence"));
    let repeat = hash(&source("repeat"));
    // Schema 2 has no derived facts, so compare the lookup without them.
    let current = [(&sha, "26"), (&repeat, "6")].map(|(document, label)| {
        let mut result = fixture.call("paragraph", &[document, label]);
        for key in ["cited_by", "validity", "reporting_tier", "derived_boundary"] {
            result.as_object_mut().unwrap().remove(key).unwrap();
        }
        result
    });
    let connection = rusqlite::Connection::open(fixture.0.join("index.sqlite3")).unwrap();
    connection
        .execute_batch(
            "DROP TABLE paragraphs_fts; DROP TABLE paragraphs_stem; DROP TABLE paragraphs;
            DROP TABLE citations; DROP TABLE document_facts; PRAGMA user_version=2;",
        )
        .unwrap();
    drop(connection);
    assert_eq!(fixture.call("paragraph", &[&sha, "26"]), current[0]);
    assert_eq!(fixture.call("paragraph", &[&repeat, "6"]), current[1]);
    assert!(fixture.call("stats", &[]).get("paragraphs").is_none());
    let root = fixture.0.to_str().unwrap();
    for arguments in [
        vec!["paragraph", root, &sha, "26", "--context", "1"],
        vec!["search", root, "amber", "--paragraphs"],
    ] {
        assert!(
            failure(&arguments).contains("no paragraph table"),
            "{arguments:?}"
        );
    }
}

#[test]
fn mcp_paragraph_context_and_search_match_the_commands() {
    let fixture = Fixture::with(&CONTEXT_DOCUMENTS);
    fixture.call("build", &[]);
    let sha = hash(&source("sequence"));
    let requests = [
        json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"read_aasb_paragraph",
            "arguments":{"document_sha256":sha,"label":"26","context":1}}}),
        json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"search_aasb_pages",
            "arguments":{"query":"amber","paragraphs":true}}}),
    ];
    let (replies, stderr) = mcp(&fixture.0, &requests);
    assert_eq!(stderr, "");
    let commands = [
        fixture.call("paragraph", &[&sha, "26", "--context", "1"]),
        fixture.call("search", &["amber", "--paragraphs"]),
    ];
    for (reply, command) in replies.iter().zip(commands) {
        assert_eq!(reply["result"]["isError"], false, "{reply}");
        assert_eq!(reply["result"]["structuredContent"], command);
    }
}

const CITING_DOCUMENTS: [(&str, &str, &str, &str); 4] = [
    (
        "leases-old",
        "AASB 16",
        "Fabricated older",
        "26 Fabricated amber lease requirement.\n27 Next fabricated paragraph.",
    ),
    (
        "leases-new",
        "AASB 16",
        "Fabricated newer",
        "26 Fabricated amber lease requirement.\n27 Next fabricated paragraph.",
    ),
    (
        "tier",
        "AASB 1060",
        "Fabricated tier",
        "1 Fabricated note; see paragraph 26 of AASB 16.\n2 Next fabricated note.",
    ),
    (
        "amending",
        "",
        "",
        "5 Paragraphs 26 and 27 of AASB 16 are fabricated.\n6 Next fabricated amendment.",
    ),
];

/// A catalogue that states periods, a tier title and an amending standard, as the
/// captured catalogue does.
fn citing_fixture() -> Fixture {
    let fixture = Fixture::with(&CITING_DOCUMENTS);
    let url = |name: &str| format!("https://example.invalid/{name}.pdf");
    write_json(
        &fixture.0.join("catalogue.json"),
        json!({"retrieved_date":"2026-10-15",
        "listings":[{"standard":"AASB 1060","title":"Fabricated Simplified Disclosures for Tier 2 Entities"}],
        "versions":[
            {"standard":"AASB 16","version_label":"Fabricated older","download_url":url("leases-old"),
             "applies_to_periods_text":"Applies to periods beginning on or after 1 January 2019 but before 1 January 2027"},
            {"standard":"AASB 16","version_label":"Fabricated newer","download_url":url("leases-new"),
             "applies_to_periods_text":"Applies to periods beginning on or after 1 January 2027"},
            {"standard":"AASB 1060","version_label":"Fabricated tier","download_url":url("tier")}],
        "amendments":[{"title":"AASB 2099-1 Amendments to Australian Accounting Standards – Fabricated",
            "download_url":url("amending"),"parent_standards":["AASB 16"]}]}),
    );
    fixture.call("build", &[]);
    fixture
}

fn citing_titles(cited_by: &Value, kind: &str) -> Vec<(String, u64)> {
    cited_by[kind]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| {
            (
                row["title"].as_str().unwrap().to_owned(),
                row["line"].as_u64().unwrap(),
            )
        })
        .collect()
}

#[test]
fn paragraphs_carry_their_citations_validity_and_stated_tier() {
    let fixture = citing_fixture();
    let old = hash(&source("leases-old"));
    let new = hash(&source("leases-new"));
    let found = fixture.call("paragraph", &[&old, "26"]);
    let cited_by = &found["cited_by"];
    assert_eq!(
        citing_titles(cited_by, "standards"),
        [("Fabricated tier".into(), 1)]
    );
    assert_eq!(
        citing_titles(cited_by, "amending_standards"),
        [(
            "AASB 2099-1 Amendments to Australian Accounting Standards – Fabricated".into(),
            1
        )]
    );
    // The snapshot holds no Interpretation or agenda decision, so none is linked.
    assert_eq!(cited_by["interpretations"], json!([]));
    assert_eq!(cited_by["agenda_decisions"], json!([]));
    assert_eq!(cited_by["total"], 2);
    assert_eq!(found["validity"]["status"], "current");
    assert_eq!(found["validity"]["superseded_by"], json!([new]));
    assert_eq!(found["reporting_tier"]["tier"], Value::Null);
    assert!(
        found["derived_boundary"]
            .as_str()
            .unwrap()
            .contains("does not decide")
    );
    let later = fixture.call("paragraph", &[&new, "27"]);
    assert_eq!(later["validity"]["status"], "not_yet_effective");
    assert_eq!(later["validity"]["superseded_by"], json!([]));
    assert_eq!(later["cited_by"]["total"], 1);
    let tier = fixture.call("paragraph", &[&hash(&source("tier")), "1"]);
    assert_eq!(tier["reporting_tier"]["tier"], 2);
    assert_eq!(tier["validity"]["status"], Value::Null);
    let catalogue = fixture.call("catalogue", &["--version", &old]);
    assert_eq!(catalogue["results"][0]["validity"], found["validity"]);
    assert_eq!(
        catalogue["results"][0]["reporting_tier"],
        found["reporting_tier"]
    );
}

fn hit_for(response: &Value, sha: &str) -> Value {
    response["results"]
        .as_array()
        .expect("results array")
        .iter()
        .find(|row| row["document_sha256"] == sha)
        .cloned()
        .expect("matching document hit")
}

fn assert_dated_search_on_fixture(fixture: &Fixture, old: &str, new: &str, silent: &str) -> Value {
    // At 2027-06-01, leases-old is superseded by leases-new, leases-new is current,
    // and tier has no period text so its supersession stays unknown (null).
    let dated = fixture.call("search", &["fabricated", "--as-at", "2027-06-01"]);
    assert_eq!(dated["filters"]["as_at"], "2027-06-01");
    assert!(
        dated["as_at_boundary"]
            .as_str()
            .expect("as_at_boundary string")
            .contains("do not decide")
    );
    let old_hit = hit_for(&dated, old);
    assert_eq!(old_hit["superseded"], true);
    assert_eq!(old_hit["validity"]["status"], "superseded");
    assert_eq!(old_hit["validity"]["as_at"], "2027-06-01");
    assert_eq!(old_hit["validity"]["superseded_by"], json!([new]));

    let new_hit = hit_for(&dated, new);
    assert_eq!(new_hit["superseded"], false);
    assert_eq!(new_hit["validity"]["status"], "current");
    assert_eq!(new_hit["validity"]["as_at"], "2027-06-01");
    assert_eq!(new_hit["validity"]["superseded_by"], json!([]));

    let silent_hit = hit_for(&dated, silent);
    assert_eq!(silent_hit["superseded"], Value::Null);
    assert_eq!(silent_hit["validity"]["status"], Value::Null);
    assert_eq!(silent_hit["validity"]["as_at"], "2027-06-01");
    dated
}

fn assert_earlier_paragraph_and_plain_search(
    fixture: &Fixture,
    old: &str,
    new: &str,
    silent: &str,
) {
    // At 2026-10-15, leases-old is current (superseded: false, static superseded_by kept)
    // and leases-new is not_yet_effective (superseded: false).
    let earlier = fixture.call("search", &["fabricated", "--as-at", "2026-10-15"]);
    let earlier_old = hit_for(&earlier, old);
    assert_eq!(earlier_old["superseded"], false);
    assert_eq!(earlier_old["validity"]["status"], "current");
    assert_eq!(earlier_old["validity"]["superseded_by"], json!([new]));
    let earlier_new = hit_for(&earlier, new);
    assert_eq!(earlier_new["superseded"], false);
    assert_eq!(earlier_new["validity"]["status"], "not_yet_effective");

    // Paragraph mode preserves the dated supersession flags too.
    let dated_paragraphs = fixture.call(
        "search",
        &["fabricated", "--paragraphs", "--as-at", "2027-06-01"],
    );
    assert_eq!(hit_for(&dated_paragraphs, old)["superseded"], true);
    assert_eq!(hit_for(&dated_paragraphs, new)["superseded"], false);
    assert_eq!(
        hit_for(&dated_paragraphs, silent)["superseded"],
        Value::Null
    );

    // Undated search omits the dated supersession fields.
    let plain = fixture.call("search", &["fabricated"]);
    assert!(plain.get("as_at_boundary").is_none());
    assert!(plain["filters"].get("as_at").is_none());
    assert!(plain["results"][0].get("superseded").is_none());
}

fn assert_dated_search_mcp_and_errors(fixture: &Fixture, dated: &Value, dated_catalogue: &Value) {
    // MCP search_aasb_pages and list_aasb_documents match CLI output and reject invalid dates.
    let (replies, stderr) = mcp(
        &fixture.0,
        &[
            json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"search_aasb_pages",
                "arguments":{"query":"fabricated","as_at":"2027-06-01"}}}),
            json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"search_aasb_pages",
                "arguments":{"query":"fabricated","as_at":"2026-02-29"}}}),
            json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"list_aasb_documents",
                "arguments":{"as_at":"2027-06-01"}}}),
            json!({"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"list_aasb_documents",
                "arguments":{"as_at":"2026-02-29"}}}),
        ],
    );
    assert_eq!(stderr, "");
    assert_eq!(replies[0]["result"]["isError"], false);
    assert_eq!(replies[0]["result"]["structuredContent"], *dated);
    assert_eq!(replies[1]["result"]["isError"], true);
    assert_eq!(
        replies[1]["result"]["content"][0]["text"],
        "as_at must be a valid YYYY-MM-DD date"
    );
    assert_eq!(replies[2]["result"]["isError"], false);
    assert_eq!(replies[2]["result"]["structuredContent"], *dated_catalogue);
    assert_eq!(replies[3]["result"]["isError"], true);
    assert_eq!(
        replies[3]["result"]["content"][0]["text"],
        "as_at must be a valid YYYY-MM-DD date"
    );

    // Invalid CLI dates are refused on both search and catalogue.
    let root = fixture.0.to_str().expect("utf-8 fixture root");
    assert!(
        failure(&["search", root, "fabricated", "--as-at", "2026-02-29"])
            .contains("valid YYYY-MM-DD date")
    );
    assert!(
        failure(&["catalogue", root, "--as-at", "2026-02-29"]).contains("valid YYYY-MM-DD date")
    );
}

fn assert_dated_catalogue_on_fixture(
    fixture: &Fixture,
    old: &str,
    new: &str,
    silent: &str,
) -> Value {
    let dated_catalogue = fixture.call("catalogue", &["--as-at", "2027-06-01"]);
    assert_eq!(dated_catalogue["filters"]["as_at"], "2027-06-01");
    assert!(
        dated_catalogue["boundary"]
            .as_str()
            .expect("boundary string")
            .contains("against as_at")
    );
    assert!(dated_catalogue["as_at_boundary"].is_string());
    assert_eq!(hit_for(&dated_catalogue, old)["superseded"], true);
    assert_eq!(
        hit_for(&dated_catalogue, old)["validity"]["superseded_by"],
        json!([new])
    );
    assert_eq!(hit_for(&dated_catalogue, new)["superseded"], false);
    assert_eq!(hit_for(&dated_catalogue, silent)["superseded"], Value::Null);
    let plain_catalogue = fixture.call("catalogue", &[]);
    assert!(
        plain_catalogue["boundary"]
            .as_str()
            .expect("boundary string")
            .contains("retrieval date")
    );
    assert!(plain_catalogue.get("as_at_boundary").is_none());
    assert!(plain_catalogue["results"][0].get("superseded").is_none());
    dated_catalogue
}

#[test]
fn dated_search_flags_current_superseded_and_silent_records() {
    let fixture = citing_fixture();
    let old = hash(&source("leases-old"));
    let new = hash(&source("leases-new"));
    let silent = hash(&source("tier"));

    let dated = assert_dated_search_on_fixture(&fixture, &old, &new, &silent);
    assert_earlier_paragraph_and_plain_search(&fixture, &old, &new, &silent);
    let dated_catalogue = assert_dated_catalogue_on_fixture(&fixture, &old, &new, &silent);
    assert_dated_search_mcp_and_errors(&fixture, &dated, &dated_catalogue);
    assert_dated_paragraph_page_and_quote(&fixture, &old, &new, &silent);

    // Schema 3 (no document_facts table) still evaluates status from stored metadata
    // whilst leaving superseded_by empty on both search and catalogue.
    rusqlite::Connection::open(fixture.0.join("index.sqlite3"))
        .expect("open fixture index")
        .execute_batch("DROP TABLE document_facts; PRAGMA user_version=3;")
        .expect("downgrade fixture to schema 3");
    let legacy = fixture.call("search", &["fabricated", "--as-at", "2027-06-01"]);
    let legacy_old = hit_for(&legacy, &old);
    assert_eq!(legacy_old["superseded"], true);
    assert_eq!(legacy_old["validity"]["superseded_by"], json!([]));
    assert_eq!(hit_for(&legacy, &new)["superseded"], false);
    assert_eq!(hit_for(&legacy, &silent)["superseded"], Value::Null);
    let legacy_catalogue = fixture.call("catalogue", &["--as-at", "2027-06-01"]);
    assert_eq!(hit_for(&legacy_catalogue, &old)["superseded"], true);
    assert_eq!(
        hit_for(&legacy_catalogue, &old)["validity"]["superseded_by"],
        json!([])
    );
    assert_eq!(hit_for(&legacy_catalogue, &new)["superseded"], false);
    assert_eq!(
        hit_for(&legacy_catalogue, &silent)["superseded"],
        Value::Null
    );
    let legacy_page = fixture.call("page", &[&old, "1", "--as-at", "2027-06-01"]);
    assert_eq!(legacy_page["superseded"], true);
    assert_eq!(legacy_page["validity"]["superseded_by"], json!([]));
}

fn assert_dated_paragraph_page_and_quote(fixture: &Fixture, old: &str, new: &str, silent: &str) {
    let para_old = fixture.call("paragraph", &[old, "26", "--as-at", "2027-06-01"]);
    assert_eq!(para_old["superseded"], true);
    assert_eq!(para_old["validity"]["status"], "superseded");
    assert_eq!(para_old["validity"]["as_at"], "2027-06-01");
    assert_eq!(para_old["validity"]["superseded_by"], json!([new]));
    assert!(para_old["as_at_boundary"].is_string());
    assert_eq!(
        fixture.call("paragraph", &[new, "26", "--as-at", "2027-06-01"])["superseded"],
        false
    );
    assert_eq!(
        fixture.call("paragraph", &[silent, "26", "--as-at", "2027-06-01"])["superseded"],
        Value::Null
    );
    for args in [
        [old, "26", "--as-at", "2027-06-01", "--context", "1"],
        [old, "26", "--context", "1", "--as-at", "2027-06-01"],
    ] {
        let para_ctx = fixture.call("paragraph", &args);
        assert_eq!(para_ctx["superseded"], true);
        assert!(para_ctx["candidates"][0].get("context").is_some());
    }
    let para_plain = fixture.call("paragraph", &[old, "26"]);
    assert!(para_plain.get("superseded").is_none());
    assert!(para_plain.get("as_at_boundary").is_none());
    let page_old = assert_dated_page_cases(fixture, old, new, silent);
    let quote_paged = assert_dated_quote_cases(fixture, old, new, silent);
    assert_dated_reader_mcp_and_errors(fixture, old, &para_old, &page_old, &quote_paged);
}

fn assert_dated_page_cases(fixture: &Fixture, old: &str, new: &str, silent: &str) -> Value {
    let page_old = fixture.call("page", &[old, "1", "--as-at", "2027-06-01"]);
    assert_eq!(page_old["superseded"], true);
    assert_eq!(page_old["validity"]["status"], "superseded");
    assert_eq!(page_old["validity"]["superseded_by"], json!([new]));
    assert!(page_old["as_at_boundary"].is_string());
    assert_eq!(
        fixture.call("page", &[new, "1", "--as-at", "2027-06-01"])["superseded"],
        false
    );
    assert_eq!(
        fixture.call("page", &[silent, "1", "--as-at", "2027-06-01"])["superseded"],
        Value::Null
    );
    let page_plain = fixture.call("page", &[old, "1"]);
    assert!(page_plain.get("superseded").is_none());
    assert!(page_plain.get("as_at_boundary").is_none());
    page_old
}

fn assert_dated_quote_cases(fixture: &Fixture, old: &str, new: &str, silent: &str) -> Value {
    let quote_paged = fixture.call(
        "verify-quote",
        &[
            old,
            "1",
            "Fabricated amber lease requirement.",
            "--as-at",
            "2027-06-01",
        ],
    );
    assert_eq!(quote_paged["verified"], true);
    assert_eq!(quote_paged["superseded"], true);
    assert_eq!(quote_paged["validity"]["status"], "superseded");
    assert_eq!(quote_paged["validity"]["superseded_by"], json!([new]));
    assert!(quote_paged["as_at_boundary"].is_string());
    let quote_unpaged = fixture.call(
        "verify-quote",
        &[
            new,
            "Fabricated amber lease requirement.",
            "--as-at",
            "2027-06-01",
        ],
    );
    assert_eq!(quote_unpaged["verified"], false);
    assert_eq!(quote_unpaged["superseded"], false);
    assert_eq!(
        fixture.call(
            "verify-quote",
            &[silent, "1", "Fabricated", "--as-at", "2027-06-01"]
        )["superseded"],
        Value::Null
    );
    let quote_plain = fixture.call(
        "verify-quote",
        &[old, "1", "Fabricated amber lease requirement."],
    );
    assert!(quote_plain.get("superseded").is_none());
    assert!(quote_plain.get("as_at_boundary").is_none());
    quote_paged
}

fn assert_dated_reader_mcp_and_errors(
    fixture: &Fixture,
    old: &str,
    para_old: &Value,
    page_old: &Value,
    quote_paged: &Value,
) {
    let (replies, stderr) = mcp(
        &fixture.0,
        &[
            json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"read_aasb_paragraph",
                "arguments":{"document_sha256":old,"label":"26","as_at":"2027-06-01"}}}),
            json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"read_aasb_page",
                "arguments":{"document_sha256":old,"page":1,"as_at":"2027-06-01"}}}),
            json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"verify_aasb_quote",
                "arguments":{"document_sha256":old,"page":1,"quote":"Fabricated amber lease requirement.","as_at":"2027-06-01"}}}),
            json!({"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"read_aasb_page",
                "arguments":{"document_sha256":old,"page":1,"as_at":"2026-02-29"}}}),
            json!({"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"read_aasb_paragraph",
                "arguments":{"document_sha256":old,"label":"26","as_at":"2026-02-29"}}}),
            json!({"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":"verify_aasb_quote",
                "arguments":{"document_sha256":old,"page":1,"quote":"Fabricated","as_at":20270601}}}),
            json!({"jsonrpc":"2.0","id":7,"method":"tools/list"}),
        ],
    );
    assert_eq!(stderr, "");
    assert_eq!(replies[0]["result"]["isError"], false);
    assert_eq!(replies[0]["result"]["structuredContent"], *para_old);
    assert_eq!(replies[1]["result"]["isError"], false);
    assert_eq!(replies[1]["result"]["structuredContent"], *page_old);
    assert_eq!(replies[2]["result"]["isError"], false);
    assert_eq!(replies[2]["result"]["structuredContent"], *quote_paged);
    assert_eq!(replies[3]["result"]["isError"], true);
    assert_eq!(replies[4]["result"]["isError"], true);
    assert_eq!(replies[5]["result"]["isError"], true);
    let listed = replies[6]["result"]["tools"].as_array().expect("tools");
    for tool_name in ["read_aasb_paragraph", "verify_aasb_quote", "read_aasb_page"] {
        let tool = listed
            .iter()
            .find(|t| t["name"] == tool_name)
            .expect(tool_name);
        assert!(tool["inputSchema"]["properties"].get("as_at").is_some());
    }
    assert_dated_reader_cli_errors(fixture, old);
}

fn assert_dated_reader_cli_errors(fixture: &Fixture, old: &str) {
    let root = fixture.0.to_str().expect("utf-8 fixture root");
    assert!(
        failure(&["paragraph", root, old, "26", "--as-at", "2026-02-29"])
            .contains("valid YYYY-MM-DD date")
    );
    for bad in [
        vec!["--as-at"],
        vec!["--bad", "foo"],
        vec!["--as-at", "2027-06-01", "--as-at", "2027-06-01"],
        vec!["--context", "1", "--context", "2"],
    ] {
        let mut args = vec!["paragraph", root, old, "26"];
        args.extend(bad);
        assert!(failure(&args).contains("invalid paragraph option"));
    }
    assert!(
        failure(&["page", root, old, "1", "--as-at", "2026-02-29"])
            .contains("valid YYYY-MM-DD date")
    );
    assert!(failure(&["page", root, old, "1", "--bad"]).contains("invalid command"));
    assert!(failure(&["page", root, old, "1", "--bad", "2027-06-01"]).contains("invalid command"));
    assert_dated_quote_cli_errors(root, old);
}

fn assert_dated_quote_cli_errors(root: &str, old: &str) {
    for bad_date in [
        vec![
            "verify-quote",
            root,
            old,
            "1",
            "Fabricated AASB 16",
            "--as-at",
            "2026-02-29",
        ],
        vec!["verify-quote", root, old, "q", "--as-at", "2026-02-29"],
    ] {
        assert!(failure(&bad_date).contains("valid YYYY-MM-DD date"));
    }
    assert!(
        failure(&["verify-quote", root, old, "--as-at", "2026-02-29"]).contains("invalid digit")
    );
    for bad_cmd in [
        vec![
            "verify-quote",
            root,
            old,
            "1",
            "q",
            "--as-at",
            "2027-06-01",
            "--as-at",
            "2027-06-01",
        ],
        vec!["verify-quote", root, old, "1", "q", "extra"],
    ] {
        assert!(failure(&bad_cmd).contains("invalid command"));
    }
}

/// The live reference test reads this file; check its shape offline.
#[test]
fn reference_questions_are_well_formed_and_cover_aasb_s2() {
    let questions = include_str!("fixtures/reference-questions.tsv");
    let rows: Vec<Vec<&str>> = questions
        .lines()
        .filter(|line| !line.starts_with('#'))
        .map(|line| line.split('\t').collect())
        .collect();
    for row in &rows {
        assert_eq!(row.len(), 3, "{row:?}");
        assert!(row.iter().all(|field| !field.trim().is_empty()), "{row:?}");
        assert!(row[1].starts_with("AASB "), "{row:?}");
    }
    let s2: BTreeSet<&str> = rows
        .iter()
        .filter(|row| row[1] == "AASB S2")
        .map(|row| row[2])
        .collect();
    assert_eq!(s2, BTreeSet::from(["3", "AusC1.1", "BC88"]));
}

const SERIES_DOCUMENTS: [(&str, &str, &str, &str); 1] = [(
    "series",
    "AASB S2",
    "Fabricated series",
    "104 Fabricated main paragraph.\n105 Fabricated last main paragraph.\nB1 Fabricated appendix paragraph.\nB2 Fabricated second appendix paragraph.\nC5 Fabricated transition paragraph.\nC6 Fabricated last transition paragraph.\nC1 Fabricated reproduced paragraph.\nC2 Fabricated reproduced second paragraph.",
)];

#[test]
fn context_stops_where_the_label_series_changes_or_restarts() {
    let fixture = Fixture::with(&SERIES_DOCUMENTS);
    fixture.call("build", &[]);
    let sha = hash(&source("series"));
    let appendix = fixture.call("paragraph", &[&sha, "B1", "--context", "3"]);
    let candidate = &appendix["candidates"][0];
    assert!(context_labels(candidate, "before").is_empty());
    assert_eq!(context_labels(candidate, "after"), ["B2"]);
    let last = fixture.call("paragraph", &[&sha, "C6", "--context", "3"]);
    assert_eq!(context_labels(&last["candidates"][0], "before"), ["C5"]);
    assert!(context_labels(&last["candidates"][0], "after").is_empty());
    let main = fixture.call("paragraph", &[&sha, "105", "--context", "2"]);
    assert_eq!(context_labels(&main["candidates"][0], "before"), ["104"]);
    assert!(context_labels(&main["candidates"][0], "after").is_empty());
}

/// Each stored row `verify` must re-derive: a change to any of them fails verification.
#[test]
fn verify_rederives_paragraph_columns_citations_and_document_facts() {
    let fixture = citing_fixture();
    let root = fixture.0.to_str().unwrap();
    assert_eq!(fixture.call("verify", &[])["verified"], true);
    for change in [
        "UPDATE paragraphs SET text='altered' WHERE id=(SELECT min(id) FROM paragraphs)",
        "UPDATE paragraphs SET needs_review=1-needs_review WHERE id=(SELECT min(id) FROM paragraphs)",
        "UPDATE paragraphs SET ordinal=ordinal+100 WHERE id=(SELECT max(id) FROM paragraphs)",
        "UPDATE citations SET cited_label='99' WHERE id=(SELECT min(id) FROM citations)",
        "DELETE FROM citations WHERE id=(SELECT min(id) FROM citations)",
        "UPDATE document_facts SET validity=replace(validity,'current','superseded')",
        "UPDATE document_facts SET reporting_tier='{\"tier\":3,\"basis\":null}'",
    ] {
        let path = fixture.0.join("index.sqlite3");
        let original = fs::read(&path).unwrap();
        let connection = rusqlite::Connection::open(&path).unwrap();
        assert!(connection.execute(change, []).unwrap() > 0, "{change}");
        drop(connection);
        let verified = Command::new(env!("CARGO_BIN_EXE_aasb-corpus"))
            .args(["verify", root])
            .output()
            .unwrap();
        assert!(!verified.status.success(), "{change}");
        fs::write(&path, original).unwrap();
    }
    assert_eq!(fixture.call("verify", &[])["verified"], true);
}

/// A built snapshot of one fabricated AASB S2 PDF with 2 paragraphs that state a disclosure.
fn s2_fixture() -> (Fixture, String) {
    let fixture = Fixture::with(&[(
        "s2",
        "AASB S2",
        "Fabricated S2",
        "1 An entity shall disclose fabricated climate information.\n2 An entity shall also disclose fabricated targets.\n3 A fabricated note with no requirement.",
    )]);
    fixture.call("build", &[]);
    let sha = hash(&source("s2"));
    (fixture, sha)
}

/// A gap analysis that answers the first requirement as satisfied and the rest as not.
fn gap_answer(checklist: &Value, sha: &str) -> Value {
    let results: Vec<Value> = checklist["requirements"]
        .as_array()
        .unwrap()
        .iter()
        .enumerate()
        .map(|(n, requirement)| {
            let id = requirement["id"].clone();
            if n == 0 {
                json!({"id":id,"status":"satisfied","quote":"Fabricated words","location":"page 1"})
            } else {
                json!({"id":id,"status":"not_satisfied","missing":"The fabricated element"})
            }
        })
        .collect();
    json!({"document_sha256":sha,"results":results})
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "one S2 fixture answers the command and the tool in sequence"
)]
fn the_gap_check_command_and_tool_accept_a_complete_answer_and_refuse_the_rest() {
    let (fixture, sha) = s2_fixture();
    let root = fixture.0.to_str().unwrap();
    let checklist = fixture.call("checklist", &[&sha]);
    let count = checklist["requirement_count"].as_u64().unwrap();
    assert!(count >= 2, "{checklist}");
    let answer = gap_answer(&checklist, &sha);
    let file = fixture.0.join("answer.json");
    fs::write(&file, answer.to_string()).unwrap();
    let valid = fixture.call("gap-check", &[&sha, file.to_str().unwrap()]);
    assert_eq!(valid["valid"], true);
    assert_eq!(valid["requirement_count"], count);
    assert_eq!(valid["satisfied"], 1);
    assert_eq!(valid["not_satisfied"], count - 1);
    fs::write(
        &file,
        json!({"document_sha256":sha,"results":[]}).to_string(),
    )
    .unwrap();
    let refused = failure(&["gap-check", root, &sha, file.to_str().unwrap()]);
    assert!(
        refused.contains("does not match the checklist"),
        "{refused}"
    );
    failure(&[
        "gap-check",
        root,
        &sha,
        fixture.0.join("absent.json").to_str().unwrap(),
    ]);

    let call = |id: u32, name: &str, arguments: Value| {
        json!({"jsonrpc":"2.0","id":id,"method":"tools/call",
            "params":{"name":name,"arguments":arguments}})
    };
    let requests = [
        json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"get_aasb_stats"}}),
        call(2, "get_aasb_stats", Value::Null),
        call(3, "get_aasb_stats", json!("not an object")),
        call(
            4,
            "verify_aasb_quote",
            json!({"document_sha256":sha,"quote":"Fabricated"}),
        ),
        call(
            5,
            "check_aasb_gap_analysis",
            json!({"document_sha256":sha,"result":answer}),
        ),
        call(
            6,
            "check_aasb_gap_analysis",
            json!({"document_sha256":sha,"result":{"results":[]}}),
        ),
        call(
            7,
            "read_aasb_page",
            json!({"document_sha256":sha,"page":4_294_967_296_u64}),
        ),
        call(
            8,
            "verify_aasb_quote",
            json!({"document_sha256":sha,"quote":"x","page":4_294_967_296_u64}),
        ),
        call(
            9,
            "list_aasb_s2_requirements",
            json!({"document_sha256":sha}),
        ),
    ];
    // A blank line between messages is skipped, not answered.
    let (replies, stderr) = mcp_input(&fixture.0, &format!("  \n{}", mcp_lines(&requests)));
    assert_eq!(stderr, "");
    assert_eq!(replies.len(), 9);
    let text = |n: usize| replies[n]["result"]["content"][0]["text"].as_str().unwrap();
    assert_eq!(text(6), "page is too large");
    assert_eq!(text(7), "page is too large");
    assert_eq!(replies[0]["result"]["isError"], false, "{}", replies[0]);
    assert_eq!(replies[1]["result"]["isError"], false, "{}", replies[1]);
    assert_eq!(replies[2]["result"]["isError"], true);
    assert_eq!(text(2), "arguments must be an object");
    assert_eq!(replies[3]["result"]["isError"], false, "{}", replies[3]);
    assert_eq!(replies[4]["result"]["isError"], false, "{}", replies[4]);
    assert_eq!(replies[4]["result"]["structuredContent"], valid);
    let checked_text: Value = serde_json::from_str(text(4)).unwrap();
    assert_eq!(checked_text, valid);
    assert_eq!(replies[5]["result"]["isError"], true);
    assert!(text(5).starts_with("the gap analysis does not match the checklist ("));
    assert_eq!(replies[8]["result"]["isError"], false, "{}", replies[8]);
    assert_eq!(replies[8]["result"]["structuredContent"], checklist);
    let listed_text: Value = serde_json::from_str(text(8)).unwrap();
    assert_eq!(listed_text, checklist);
}

#[test]
fn the_version_flag_prints_the_package_version() {
    let output = Command::new(env!("CARGO_BIN_EXE_aasb-corpus"))
        .arg("--version")
        .output()
        .unwrap();
    assert!(output.status.success());
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        format!("aasb-corpus {}\n", env!("CARGO_PKG_VERSION"))
    );
}

/// Runs `extract` on `root` with each native library setting set to its value or unset.
fn extract_failure(root: &Path, pdfium: Option<&str>, ort: Option<&str>) -> String {
    let mut command = Command::new(env!("CARGO_BIN_EXE_aasb-corpus"));
    command.arg("extract").arg(root);
    for (name, value) in [("PDFIUM_LIB_PATH", pdfium), ("ORT_DYLIB_PATH", ort)] {
        match value {
            Some(value) => command.env(name, value),
            None => command.env_remove(name),
        };
    }
    let output = command.output().unwrap();
    assert!(!output.status.success(), "{pdfium:?} {ort:?}");
    String::from_utf8(output.stderr).unwrap().trim().into()
}

#[test]
fn extract_needs_its_feature_and_absolute_library_paths() {
    let fixture = Fixture::new();
    let library = Some(env!("CARGO_BIN_EXE_aasb-corpus"));
    if cfg!(feature = "extract") {
        // Each refusal comes before the snapshot is read, whose extracted/ already exists.
        assert_eq!(
            extract_failure(&fixture.0, None, library),
            "PDFIUM_LIB_PATH must be the absolute path of an existing library"
        );
        assert_eq!(
            extract_failure(&fixture.0, library, Some("libonnxruntime.so")),
            "ORT_DYLIB_PATH must be the absolute path of an existing library"
        );
        assert_eq!(
            extract_failure(&fixture.0, library, library),
            "Extraction destination already exists; choose a new snapshot"
        );
    } else {
        assert_eq!(
            extract_failure(&fixture.0, library, library),
            "extract is not in this build; build with `cargo build --release --features extract`"
        );
    }
}

#[test]
fn the_command_line_refuses_missing_and_unknown_commands() {
    let fixture = Fixture::new();
    fixture.call("build", &[]);
    let root = fixture.0.to_str().unwrap();
    assert!(failure(&["build"]).starts_with("usage: aasb-corpus"));
    assert_eq!(
        failure(&["nonsense", root]).trim(),
        "invalid command or arguments"
    );
    assert_eq!(
        failure(&["stale", root, "extra"]).trim(),
        "usage: aasb-corpus stale SNAPSHOT"
    );
    let new = hash(&source("new"));
    let checked = fixture.call("verify-quote", &[&new, "Fabricated cobalt"]);
    assert!(checked["grade"].is_string(), "{checked}");
}

#[test]
fn a_citation_from_another_version_of_the_same_standard_is_not_listed() {
    let fixture = Fixture::with(&[
        (
            "a",
            "AASB 16",
            "Fabricated older",
            "26 Fabricated amber lease requirement.\n27 Next; see paragraph 26 of AASB 16.",
        ),
        (
            "b",
            "AASB 16",
            "Fabricated newer",
            "26 Fabricated cobalt lease requirement.\n27 Next fabricated paragraph.",
        ),
    ]);
    fixture.call("build", &[]);
    let (a, b) = (hash(&source("a")), hash(&source("b")));
    let found = fixture.call("paragraph", &[&b, "26"]);
    assert_eq!(found["candidate_count"], 1, "{found}");
    assert!(!found.to_string().contains(&a), "{found}");
}

#[test]
fn an_index_of_an_older_schema_still_verifies() {
    for version in [3, 2, 1] {
        let fixture = citing_fixture();
        rusqlite::Connection::open(fixture.0.join("index.sqlite3"))
            .unwrap()
            .execute_batch(&format!("PRAGMA user_version={version}"))
            .unwrap();
        assert_eq!(
            fixture.call("verify", &[])["verified"],
            true,
            "schema {version}"
        );
    }
}

#[test]
fn mcp_manifests_match_the_package_version() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let version = env!("CARGO_PKG_VERSION");
    let server: Value =
        serde_json::from_str(&fs::read_to_string(root.join("server.json")).unwrap()).unwrap();
    let glama: Value =
        serde_json::from_str(&fs::read_to_string(root.join("glama.json")).unwrap()).unwrap();
    let version_file = fs::read_to_string(root.join("VERSION")).unwrap();
    assert_eq!(version_file.trim(), version);
    assert_eq!(
        server["$schema"],
        "https://static.modelcontextprotocol.io/schemas/2025-12-11/server.schema.json"
    );
    assert_eq!(server["name"], "io.github.ryanduguid/aasb-corpus");
    assert_eq!(server["version"], version);
    let description = server["description"].as_str().unwrap();
    assert!(!description.is_empty());
    assert!(description.chars().count() <= 100);
    assert_eq!(
        server["websiteUrl"],
        "https://github.com/ryanduguid/aasb-corpus#install-and-connect-an-mcp-client"
    );
    assert_eq!(
        server["repository"],
        json!({"url": "https://github.com/ryanduguid/aasb-corpus", "source": "github"})
    );
    assert!(server.get("packages").is_none());
    assert!(server.get("remotes").is_none());
    assert_eq!(
        glama,
        json!({
            "$schema": "https://glama.ai/mcp/schemas/server.json",
            "maintainers": ["ryanduguid"]
        })
    );
}
