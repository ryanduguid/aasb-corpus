//! `stale SNAPSHOT`: one HEAD request for each source PDF asks the publisher whether its copy
//! changed after the snapshot recorded it. No content is downloaded and nothing is written.
use super::{Result, Source, Sources, metadata_for, read_json};
use serde_json::{Value, json};
use std::path::Path;
use std::time::Duration;
use ureq::ResponseExt;
use ureq::tls::{RootCerts, TlsConfig, TlsProvider};

/// Each request's whole budget, redirects included.
pub(crate) const TIMEOUT: Duration = Duration::from_secs(20);

const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// What the publisher's HEAD response says about one URL.
struct Head {
    status: u16,
    last_modified: Option<String>,
    etag: Option<String>,
    url: String,
}

fn digits(part: &str, len: usize) -> bool {
    part.len() == len && part.bytes().all(|b| b.is_ascii_digit())
}

/// An IMF-fixdate such as `Mon, 13 Sep 2021 02:54:11 GMT` as `2021-09-13T02:54:11Z`, which
/// sorts as it orders in time.
fn http_date(text: &str) -> Option<String> {
    let [_, day, month, year, time, "GMT"] = text.split_whitespace().collect::<Vec<_>>()[..] else {
        return None;
    };
    let month = MONTHS.iter().position(|m| *m == month)? + 1;
    let clock: Vec<_> = time.split(':').collect();
    (digits(day, 2) && digits(year, 4) && clock.len() == 3 && clock.iter().all(|p| digits(p, 2)))
        .then(|| format!("{year}-{month:02}-{day}T{time}Z"))
}

/// The status and reason for one source. A recorded ETag decides when the publisher sends
/// one; otherwise a `Last-Modified` after the end of the retrieval date in Australian
/// Eastern Daylight Time (13:00 UTC that day) marks the source as possibly stale.
fn judge(source: &Source, retrieved: &str, head: &Head) -> (&'static str, String) {
    if matches!(head.status, 404 | 410) {
        let reason = format!(
            "the publisher no longer serves this URL (HTTP {})",
            head.status
        );
        return ("may_be_stale", reason);
    }
    if !(200..300).contains(&head.status) {
        return ("unchecked", format!("HTTP {}", head.status));
    }
    if let (Some(recorded), Some(current)) = (&source.etag, &head.etag) {
        return if recorded == current {
            ("current", "ETag unchanged".into())
        } else {
            (
                "may_be_stale",
                format!("ETag {current} differs from {recorded}"),
            )
        };
    }
    let Some(text) = &head.last_modified else {
        return ("unchecked", "no Last-Modified or recorded ETag".into());
    };
    match http_date(text) {
        Some(modified) if modified > format!("{retrieved}T13:00:00Z") => (
            "may_be_stale",
            format!("modified {text}, after the {retrieved} retrieval"),
        ),
        Some(_) => ("current", format!("not modified since {retrieved}")),
        None => ("unchecked", format!("Last-Modified not read: {text}")),
    }
}

fn head(agent: &ureq::Agent, url: &str) -> std::result::Result<Head, ureq::Error> {
    let response = agent.head(url).call()?;
    let header = |name| {
        let value = response.headers().get(name)?;
        value.to_str().ok().map(str::to_owned)
    };
    Ok(Head {
        status: response.status().as_u16(),
        last_modified: header("last-modified"),
        etag: header("etag"),
        url: response.get_uri().to_string(),
    })
}

/// One source's result, and whether the publisher answered at all.
fn source_result(
    agent: &ureq::Agent,
    catalogue: &Value,
    source: &Source,
    retrieved: &str,
) -> (Value, bool) {
    let versions: Vec<Value> = metadata_for(catalogue, &[source])
        .iter()
        .map(|row| json!({"standard":row["standard"],"version_label":row["version_label"]}))
        .collect();
    let mut result = json!({"filename":source.filename,"source_url":source.source_url,
        "sha256":source.sha256,"versions":versions});
    let head = match head(agent, &source.source_url) {
        Ok(head) => head,
        Err(error) => {
            result["status"] = json!("unchecked");
            result["reason"] = json!(error.to_string());
            return (result, false);
        }
    };
    let (status, reason) = judge(source, retrieved, &head);
    result["status"] = json!(status);
    result["reason"] = json!(reason);
    result["last_modified"] = json!(head.last_modified);
    result["etag"] = json!(head.etag);
    if head.url != source.source_url {
        result["final_url"] = json!(head.url);
    }
    (result, true)
}

/// Checks every source URL in the snapshot's manifest, each within `timeout`.
pub(crate) fn check(root: &Path, timeout: Duration) -> Result<Value> {
    let sources: Sources = read_json(&root.join("source/manifest.json"))?;
    let retrieved = sources
        .retrieved_date
        .as_deref()
        .filter(|date| {
            let parts: Vec<_> = date.split('-').collect();
            parts.len() == 3 && digits(parts[0], 4) && digits(parts[1], 2) && digits(parts[2], 2)
        })
        .ok_or("the source manifest records no retrieved_date as YYYY-MM-DD")?;
    let catalogue: Value = read_json(&root.join("catalogue.json"))?;
    let tls = TlsConfig::builder()
        .provider(TlsProvider::NativeTls)
        .root_certs(RootCerts::PlatformVerifier)
        .build();
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(timeout))
        .http_status_as_error(false)
        .tls_config(tls)
        .build()
        .into();
    let (results, answers): (Vec<Value>, Vec<bool>) = sources
        .files
        .iter()
        .map(|source| source_result(&agent, &catalogue, source, retrieved))
        .unzip();
    let answered = answers.contains(&true);
    let count = |status: &str| results.iter().filter(|r| r["status"] == status).count();
    Ok(
        json!({"retrieved_date":retrieved,"offline":!answered && !results.is_empty(),
        "documents":results.len(),"may_be_stale":count("may_be_stale"),
        "unchecked":count("unchecked"),"sources":results}),
    )
}

/// 2 when any source may be stale, 3 when none may be but some could not be checked, else 0.
pub(crate) fn exit_code(result: &Value) -> i32 {
    if result["may_be_stale"] != 0 {
        2
    } else if result["unchecked"] != 0 {
        3
    } else {
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};

    /// Answers each request on a local port with `reply(base, path)`, a status line and
    /// headers, and records each request line. A long `Content-Length` with no body shows
    /// that the client never reads one.
    fn serve(reply: fn(&str, &str) -> String) -> (String, Arc<Mutex<Vec<String>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let requests = Arc::new(Mutex::new(Vec::new()));
        let (seen, origin) = (Arc::clone(&requests), base.clone());
        std::thread::spawn(move || {
            for mut stream in listener.incoming().map_while(std::result::Result::ok) {
                let mut lines = BufReader::new(&stream)
                    .lines()
                    .map_while(std::result::Result::ok);
                let request = lines.next().unwrap_or_default();
                lines.take_while(|line| !line.is_empty()).for_each(drop);
                let path = request.split(' ').nth(1).unwrap_or_default().to_owned();
                seen.lock().unwrap().push(request);
                let head = reply(&origin, &path);
                let _ = write!(
                    stream,
                    "HTTP/1.1 {head}\r\nContent-Length: 1142680\r\nConnection: close\r\n\r\n"
                );
            }
        });
        (base, requests)
    }

    fn publisher(base: &str, path: &str) -> String {
        match path {
            "/old.pdf" => "200 OK\r\nLast-Modified: Mon, 13 Sep 2021 02:54:11 GMT".into(),
            "/new.pdf" => "200 OK\r\nLast-Modified: Thu, 15 Oct 2026 13:00:01 GMT".into(),
            "/moved.pdf" => format!("301 Moved Permanently\r\nLocation: {base}/old.pdf"),
            "/tagged.pdf" => {
                "200 OK\r\nETag: \"b\"\r\nLast-Modified: Mon, 13 Sep 2021 02:54:11 GMT".into()
            }
            "/busy.pdf" => "503 Service Unavailable".into(),
            _ => "404 Not Found".into(),
        }
    }

    fn snapshot(files: &[(&str, Option<&str>)], retrieved: Option<&str>) -> std::path::PathBuf {
        static COUNT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!(
            "target/test-data/stale-{}-{}",
            std::process::id(),
            COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        std::fs::create_dir_all(root.join("source")).unwrap();
        let files: Vec<Value> = files
            .iter()
            .map(|(url, etag)| {
                let mut file = json!({"filename":"a.pdf","source_url":url,"sha256":"0".repeat(64),"page_count":1});
                if let Some(etag) = etag {
                    file["etag"] = json!(etag);
                }
                file
            })
            .collect();
        let manifest = json!({"retrieved_date":retrieved,"files":files});
        std::fs::write(root.join("source/manifest.json"), manifest.to_string()).unwrap();
        let catalogue = json!({"versions":[{"standard":"AASB 101","version_label":"Fabricated","download_url":files[0]["source_url"]}]});
        std::fs::write(root.join("catalogue.json"), catalogue.to_string()).unwrap();
        root
    }

    #[test]
    fn http_dates_read_only_the_imf_fixdate() {
        assert_eq!(
            http_date("Mon, 13 Sep 2021 02:54:11 GMT").as_deref(),
            Some("2021-09-13T02:54:11Z")
        );
        for text in [
            "Mon, 13 Sep 2021 02:54:11 UTC",
            "Mon, 13 Sept 2021 02:54:11 GMT",
            "Mon, 3 Sep 2021 02:54:11 GMT",
            "Mon, 13 Sep 21 02:54:11 GMT",
            "Mon, 13 Sep 2021 02:54 GMT",
            "Mon, 13 Sep 2021 2:54:11 GMT",
            "Monday, 13-Sep-21 02:54:11 GMT",
        ] {
            assert_eq!(http_date(text), None, "{text}");
        }
    }

    #[test]
    fn each_response_gets_a_status_and_only_head_is_sent() {
        let (base, requests) = serve(publisher);
        let urls: Vec<String> = ["old", "new", "moved", "tagged", "gone", "busy"]
            .iter()
            .map(|name| format!("{base}/{name}.pdf"))
            .collect();
        let mut files: Vec<(&str, Option<&str>)> =
            urls.iter().map(|u| (u.as_str(), None)).collect();
        files[3].1 = Some("\"a\"");
        let root = snapshot(&files, Some("2026-10-15"));
        let result = check(&root, Duration::from_secs(5)).unwrap();
        let sources = result["sources"].as_array().unwrap();
        let statuses = sources.iter().map(|s| json!([s["status"], s["reason"]]));
        assert_eq!(
            Value::Array(statuses.collect()),
            json!([
                ["current", "not modified since 2026-10-15"],
                [
                    "may_be_stale",
                    "modified Thu, 15 Oct 2026 13:00:01 GMT, after the 2026-10-15 retrieval"
                ],
                ["current", "not modified since 2026-10-15"],
                ["may_be_stale", "ETag \"b\" differs from \"a\""],
                [
                    "may_be_stale",
                    "the publisher no longer serves this URL (HTTP 404)"
                ],
                ["unchecked", "HTTP 503"],
            ])
        );
        assert_eq!(
            sources[0]["versions"],
            json!([{"standard":"AASB 101","version_label":"Fabricated"}])
        );
        assert_eq!(sources[1]["versions"], json!([]));
        assert_eq!(sources[2]["final_url"], json!(urls[0]));
        assert!(sources[0].get("final_url").is_none());
        assert_eq!(sources[3]["etag"], "\"b\"");
        assert_eq!(result["may_be_stale"], 3);
        assert_eq!(result["unchecked"], 1);
        assert_eq!(result["offline"], false);
        assert_eq!(exit_code(&result), 2);
        let requests = requests.lock().unwrap();
        assert_eq!(requests.len(), 7, "{requests:?}");
        assert!(
            requests.iter().all(|r| r.starts_with("HEAD ")),
            "{requests:?}"
        );
    }

    #[test]
    fn a_matching_etag_or_an_earlier_date_is_current() {
        let (base, _) = serve(publisher);
        let (old, tagged) = (format!("{base}/old.pdf"), format!("{base}/tagged.pdf"));
        let root = snapshot(
            &[(&old, Some("\"z\"")), (&tagged, Some("\"b\""))],
            Some("2026-10-15"),
        );
        let result = check(&root, Duration::from_secs(5)).unwrap();
        // The publisher sends no ETag for old.pdf, so its date decides.
        assert_eq!(
            result["sources"][0]["reason"],
            "not modified since 2026-10-15"
        );
        assert_eq!(result["sources"][1]["reason"], "ETag unchanged");
        assert_eq!(exit_code(&result), 0);
    }

    #[test]
    fn a_retrieval_day_change_before_13_00_utc_is_current() {
        let source: Source = serde_json::from_value(
            json!({"filename":"a.pdf","source_url":"u","sha256":"0","page_count":1}),
        )
        .unwrap();
        let head = |date: &str, status| Head {
            status,
            last_modified: Some(date.into()),
            etag: None,
            url: "u".into(),
        };
        let at = |date| judge(&source, "2026-10-15", &head(date, 200)).0;
        assert_eq!(at("Thu, 15 Oct 2026 13:00:00 GMT"), "current");
        assert_eq!(at("Thu, 15 Oct 2026 13:00:01 GMT"), "may_be_stale");
        assert_eq!(at("15 Oct 2026"), "unchecked");
        assert_eq!(
            judge(&source, "2026-10-15", &head("x", 410)).0,
            "may_be_stale"
        );
        let silent = Head {
            last_modified: None,
            ..head("x", 200)
        };
        assert_eq!(
            judge(&source, "2026-10-15", &silent),
            ("unchecked", "no Last-Modified or recorded ETag".into())
        );
    }

    #[test]
    fn an_unreachable_publisher_is_offline_and_a_slow_one_times_out() {
        let closed = TcpListener::bind("127.0.0.1:0").unwrap();
        let refused = format!("http://{}/a.pdf", closed.local_addr().unwrap());
        drop(closed);
        let root = snapshot(&[(&refused, None)], Some("2026-10-15"));
        let result = check(&root, Duration::from_secs(5)).unwrap();
        assert_eq!(result["sources"][0]["status"], "unchecked");
        assert_eq!(result["offline"], true);
        assert_eq!(exit_code(&result), 3);

        let silent = TcpListener::bind("127.0.0.1:0").unwrap();
        let slow = format!("http://{}/a.pdf", silent.local_addr().unwrap());
        let root = snapshot(&[(&slow, None)], Some("2026-10-15"));
        let started = std::time::Instant::now();
        let result = check(&root, Duration::from_millis(300)).unwrap();
        assert!(started.elapsed() < Duration::from_secs(5));
        assert_eq!(result["sources"][0]["status"], "unchecked");
        assert!(
            result["sources"][0]["reason"]
                .as_str()
                .unwrap()
                .contains("timeout"),
            "{result}"
        );
        drop(silent);
    }

    #[test]
    fn a_manifest_without_a_retrieval_date_is_refused() {
        for date in [None, Some("15 October 2026"), Some("2026-10-1")] {
            let root = snapshot(&[("http://127.0.0.1:9/a.pdf", None)], date);
            let error = check(&root, Duration::from_secs(1)).unwrap_err();
            assert_eq!(
                error.to_string(),
                "the source manifest records no retrieved_date as YYYY-MM-DD"
            );
        }
    }
}
