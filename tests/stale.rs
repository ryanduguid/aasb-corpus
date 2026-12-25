//! `stale` through the binary: its exit code says whether any source may be stale.
use serde_json::{Value, json};
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::Command;

fn snapshot(name: &str, url: &str) -> PathBuf {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!(
        "target/test-data/stale-cli-{name}-{}",
        std::process::id()
    ));
    fs::create_dir_all(root.join("source")).unwrap();
    let manifest = json!({"retrieved_date":"2026-10-15","files":[
        {"filename":"a.pdf","source_url":url,"sha256":"0".repeat(64),"page_count":1}]});
    fs::write(root.join("source/manifest.json"), manifest.to_string()).unwrap();
    fs::write(root.join("catalogue.json"), "{}").unwrap();
    root
}

fn stale(root: &Path) -> (Option<i32>, Value) {
    let output = Command::new(env!("CARGO_BIN_EXE_aasb-corpus"))
        .args(["stale".as_ref(), root.as_os_str()])
        .output()
        .unwrap();
    (
        output.status.code(),
        serde_json::from_slice(&output.stdout).unwrap(),
    )
}

#[test]
fn a_removed_source_exits_2_and_an_unreachable_one_exits_3() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/a.pdf", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for mut stream in listener.incoming().map_while(Result::ok) {
            let lines = BufReader::new(&stream).lines().map_while(Result::ok);
            lines.take_while(|line| !line.is_empty()).for_each(drop);
            let _ = write!(
                stream,
                "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            );
        }
    });
    let (code, result) = stale(&snapshot("gone", &url));
    assert_eq!(code, Some(2), "{result}");
    assert_eq!(result["sources"][0]["status"], "may_be_stale");
    assert_eq!(result["causes"], json!({"removed":1}));

    let closed = TcpListener::bind("127.0.0.1:0").unwrap();
    let refused = format!("http://{}/a.pdf", closed.local_addr().unwrap());
    drop(closed);
    let (code, result) = stale(&snapshot("offline", &refused));
    assert_eq!(code, Some(3), "{result}");
    assert_eq!(result["offline"], true);
    assert_eq!(result["causes"], json!({"request_failed":1}));
}
