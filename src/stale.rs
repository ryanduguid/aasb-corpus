//! `stale SNAPSHOT`: one HEAD request for each source PDF asks the publisher whether its copy
//! changed after the snapshot recorded it. No content is downloaded and nothing is written.
use super::{Result, Source, Sources, metadata_for, read_json};
use crate::derived::days_in_month;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};
use ureq::ResponseExt;
use ureq::tls::{RootCerts, TlsConfig, TlsProvider};

/// Each request's whole budget, redirects included.
pub(crate) const TIMEOUT: Duration = Duration::from_secs(20);
/// The whole run's budget; a source not yet requested when it ends is `unchecked`.
pub(crate) const DEADLINE: Duration = Duration::from_secs(180);
/// Requests in flight at once, few enough to stay polite to the publisher.
const WORKERS: usize = 4;

/// What the publisher's HEAD response says about one URL.
struct Head {
    status: u16,
    last_modified: Option<String>,
    etag: Option<String>,
    content_type: Option<String>,
    url: String,
}

/// `part` as a number of exactly `len` digits.
fn digits(part: &str, len: usize) -> Option<u32> {
    (part.len() == len && part.bytes().all(|b| b.is_ascii_digit()))
        .then(|| part.parse().ok())
        .flatten()
}

/// True when `year`, `month` (1 to 12) and `day` name a day of the Gregorian calendar.
fn calendar(year: &str, month: usize, day: &str) -> bool {
    let (Some(year), Some(day)) = (digits(year, 4), digits(day, 2)) else {
        return false;
    };
    (1..=12).contains(&month) && (1..=days_in_month(year, month)).contains(&day)
}

/// An IMF-fixdate such as `Mon, 13 Sep 2021 02:54:11 GMT` as `2021-09-13T02:54:11Z`, which
/// sorts as it orders in time.
fn http_date(text: &str) -> Option<String> {
    let [_, day, month, year, time, "GMT"] = text.split_whitespace().collect::<Vec<_>>()[..] else {
        return None;
    };
    let month = crate::derived::MONTHS
        .iter()
        .position(|m| &m[..3] == month)?
        + 1;
    let clock: Vec<_> = time.split(':').map(|part| digits(part, 2)).collect();
    // Second 60 is only a leap second, inserted at 23:59:60 UTC on a month's last day.
    let valid_clock = match clock[..] {
        [Some(0..=23), Some(0..=59), Some(0..=59)] => true,
        [Some(23), Some(59), Some(60)] => digits(year, 4)
            .zip(digits(day, 2))
            .is_some_and(|(year, day)| day == days_in_month(year, month)),
        _ => false,
    };
    (calendar(year, month, day) && valid_clock).then(|| format!("{year}-{month:02}-{day}T{time}Z"))
}

/// The day before a valid `YYYY-MM-DD` date, in the same form.
fn day_before(date: &str) -> String {
    let [year, month, day] = [&date[..4], &date[5..7], &date[8..]].map(|n| digits(n, n.len()));
    let (year, month, day) = match (year.unwrap_or(0), month.unwrap_or(1), day.unwrap_or(1)) {
        (year, 1, 1) => (year - 1, 12, 31),
        (year, month, 1) => (year, month - 1, days_in_month(year, month as usize - 1)),
        (year, month, day) => (year, month, day - 1),
    };
    format!("{year:04}-{month:02}-{day:02}")
}

/// The day of month (1 to 7) of the first Sunday in April (`4`) or October (`10`).
fn first_sunday(year: u32, month: u32) -> u32 {
    // Tomohiko Sakamoto's weekday offset for the 1st of April (5) and October (6).
    let offset = if month == 4 { 5 } else { 6 };
    let weekday = (year + year / 4 - year / 100 + year / 400 + offset + 1) % 7;
    1 + (7 - weekday) % 7
}

/// The UTC `(start, end)` bounds of `date` (`YYYY-MM-DD`) in `Australia/Sydney`
/// (rule in force from 2008). Under NSW daylight saving time, clocks fall back to
/// AEST (UTC+10) on the first Sunday in April at 03:00 AEDT and spring forward to
/// AEDT (UTC+11) on the first Sunday in October at 02:00 AEST, so midnight is
/// 13:00 UTC in AEDT and 14:00 UTC in AEST on the prior day.
fn sydney_day_utc(date: &str) -> (String, String) {
    let year = digits(&date[..4], 4).unwrap_or(0);
    let month = digits(&date[5..7], 2).unwrap_or(1);
    let day = digits(&date[8..], 2).unwrap_or(1);
    let (april_sunday, october_sunday) = (first_sunday(year, 4), first_sunday(year, 10));
    let hour = |end: bool| {
        let shift = u32::from(!end);
        let aest = (5..=9).contains(&month)
            || (month == 4 && day >= april_sunday + shift)
            || (month == 10 && day < october_sunday + shift);
        if aest { 14 } else { 13 }
    };
    (
        format!("{}T{}:00:00Z", day_before(date), hour(false)),
        format!("{date}T{}:00:00Z", hour(true)),
    )
}

/// The last path segment of `url`, without any query or fragment.
fn file_name(url: &str) -> &str {
    let path = url.split(['?', '#']).next().unwrap_or(url);
    path.rsplit('/').next().unwrap_or(path)
}

/// Why a 404 or 410 answer may mean a stale source, naming the path a redirect reached when
/// it is not the source's.
fn removed(source: &Source, head: &Head) -> String {
    let status = head.status;
    if file_name(&head.url) == file_name(&source.source_url) {
        format!("the publisher no longer serves this URL (HTTP {status})")
    } else {
        let url = &head.url;
        format!("redirected to {url}, which the publisher no longer serves (HTTP {status})")
    }
}

/// The `text/*` media type when a `Content-Type` header names text rather than a PDF.
fn text_media_type(content_type: Option<&str>) -> Option<&str> {
    let media = content_type?.split(';').next()?.trim();
    media
        .get(..5)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("text/"))
        .then_some(media)
}

/// A source's `status`, `cause` and `reason`.
type Verdict = (&'static str, &'static str, String);

/// The verdict on an answer that does not deliver the file, or `None` when it does. A 404 or
/// 410 means the source URL no longer leads to the file, even when it is reached after a
/// redirect, so it may be stale. Any other such answer, as during a publisher's outage, says
/// nothing about the file and is `unchecked`: a failing server (5xx), a refused request, a
/// redirect to a path that no longer ends in the source URL's file name (case-sensitive), or
/// a web page in the PDF's place. The headers of those last 2 describe some other page.
fn undelivered(source: &Source, head: &Head) -> Option<Verdict> {
    let (cause, reason) = match head.status {
        404 | 410 => return Some(("may_be_stale", "removed", removed(source, head))),
        status @ 500.. => ("server_error", format!("HTTP {status}")),
        status if !(200..300).contains(&status) => ("refused", format!("HTTP {status}")),
        _ if file_name(&head.url) != file_name(&source.source_url) => (
            "redirected",
            format!("redirected to {}, which is not this file", head.url),
        ),
        _ => {
            let media = text_media_type(head.content_type.as_deref())?.to_ascii_lowercase();
            (
                "web_page",
                format!("expected a PDF, got Content-Type {media}"),
            )
        }
    };
    Some(("unchecked", cause, reason))
}

/// The verdict on one source. An answer that does not deliver the file is `undelivered`'s. A
/// recorded strong ETag decides when the publisher sends a strong one; otherwise a
/// `Last-Modified` after the retrieval date ends in `Australia/Sydney` (from 13:00 UTC that
/// day in AEDT or 14:00 UTC in AEST) marks the source as possibly stale. One on the retrieval
/// date itself is `unchecked`: the manifest records no time, so whether the change came before
/// or after the download is not known. A weak ETag (`W/`) can match changed bytes, so it never
/// decides.
fn judge(source: &Source, retrieved: &str, head: &Head) -> Verdict {
    if let Some(verdict) = undelivered(source, head) {
        return verdict;
    }
    if let (Some(recorded), Some(current)) = (&source.etag, &head.etag)
        && !recorded.starts_with("W/")
        && !current.starts_with("W/")
    {
        return if recorded == current {
            ("current", "unchanged", "ETag unchanged".into())
        } else {
            let reason = format!("ETag {current} differs from {recorded}");
            ("may_be_stale", "changed", reason)
        };
    }
    let Some(text) = &head.last_modified else {
        let reason = "no Last-Modified or recorded ETag".into();
        return ("unchecked", "undecided", reason);
    };
    let (start, end) = sydney_day_utc(retrieved);
    match http_date(text) {
        Some(modified) if modified >= end => (
            "may_be_stale",
            "changed",
            format!("modified {text}, after the {retrieved} retrieval"),
        ),
        Some(modified) if modified >= start => (
            "unchecked",
            "undecided",
            format!(
                "modified {text}, on the {retrieved} retrieval date: before or after the download is not known"
            ),
        ),
        Some(_) => (
            "current",
            "unchanged",
            format!("not modified since {retrieved}"),
        ),
        None => (
            "unchecked",
            "undecided",
            format!("Last-Modified not read: {text}"),
        ),
    }
}

fn head(
    agent: &ureq::Agent,
    url: &str,
    timeout: Duration,
) -> std::result::Result<Head, ureq::Error> {
    let response = agent
        .head(url)
        .config()
        .timeout_global(Some(timeout))
        .build()
        .call()?;
    let header = |name| {
        let value = response.headers().get(name)?;
        value.to_str().ok().map(str::to_owned)
    };
    Ok(Head {
        status: response.status().as_u16(),
        last_modified: header("last-modified"),
        etag: header("etag"),
        content_type: header("content-type"),
        url: response.get_uri().to_string(),
    })
}

/// One source's result within `timeout`, and whether the publisher answered at all. A zero
/// `timeout` sends no request.
fn source_result(
    agent: &ureq::Agent,
    catalogue: &Value,
    source: &Source,
    retrieved: &str,
    timeout: Duration,
) -> (Value, bool) {
    let versions: Vec<Value> = metadata_for(catalogue, &[source])
        .iter()
        .map(|row| json!({"standard":row["standard"],"version_label":row["version_label"]}))
        .collect();
    let mut result = json!({"filename":source.filename,"source_url":source.source_url,
        "sha256":source.sha256,"versions":versions});
    if timeout.is_zero() {
        result["status"] = json!("unchecked");
        result["cause"] = json!("not_requested");
        result["reason"] = json!("not requested: the run's deadline had passed");
        return (result, false);
    }
    let head = match head(agent, &source.source_url, timeout) {
        Ok(head) => head,
        Err(error) => {
            result["status"] = json!("unchecked");
            result["cause"] = json!("request_failed");
            result["reason"] = json!(error.to_string());
            return (result, false);
        }
    };
    let (status, cause, reason) = judge(source, retrieved, &head);
    result["status"] = json!(status);
    result["cause"] = json!(cause);
    result["http_status"] = json!(head.status);
    result["reason"] = json!(reason);
    result["last_modified"] = json!(head.last_modified);
    result["etag"] = json!(head.etag);
    if head.url != source.source_url {
        result["final_url"] = json!(head.url);
    }
    (result, true)
}

/// An agent on the system's TLS and certificate store that returns every HTTP status.
fn agent() -> ureq::Agent {
    let tls = TlsConfig::builder()
        .provider(TlsProvider::NativeTls)
        .root_certs(RootCerts::PlatformVerifier)
        .build();
    ureq::Agent::config_builder()
        .http_status_as_error(false)
        .tls_config(tls)
        .build()
        .into()
}

/// `stale SNAPSHOT`, which takes no further arguments.
pub(crate) fn command(root: &Path, extra: &[String]) -> Result<Value> {
    if !extra.is_empty() {
        return Err("usage: aasb-corpus stale SNAPSHOT".into());
    }
    check(root, TIMEOUT, DEADLINE)
}

/// How many sources have each cause.
fn causes(results: &[Value]) -> BTreeMap<&str, usize> {
    let mut causes = BTreeMap::new();
    for cause in results.iter().filter_map(|result| result["cause"].as_str()) {
        *causes.entry(cause).or_insert(0) += 1;
    }
    causes
}

/// Checks every source URL in the snapshot's manifest, `WORKERS` at a time, each within
/// `timeout` and all within `deadline`. Results keep the manifest's order.
pub(crate) fn check(root: &Path, timeout: Duration, deadline: Duration) -> Result<Value> {
    let sources: Sources = read_json(&root.join("source/manifest.json"))?;
    let retrieved = sources
        .retrieved_date
        .as_deref()
        .filter(|date| match date.split('-').collect::<Vec<_>>()[..] {
            [year, month, day] => {
                digits(month, 2).is_some_and(|month| calendar(year, month as usize, day))
            }
            _ => false,
        })
        .ok_or("the source manifest records no retrieved_date as YYYY-MM-DD")?;
    let catalogue: Value = read_json(&root.join("catalogue.json"))?;
    let agent = agent();
    let (next, deadline) = (AtomicUsize::new(0), Instant::now() + deadline);
    let worker = || {
        let mut done = Vec::new();
        loop {
            let index = next.fetch_add(1, Ordering::Relaxed);
            let Some(source) = sources.files.get(index) else {
                return done;
            };
            let left = deadline.saturating_duration_since(Instant::now());
            let timeout = timeout.min(left);
            done.push((
                index,
                source_result(&agent, &catalogue, source, retrieved, timeout),
            ));
        }
    };
    let mut done: Vec<_> = std::thread::scope(|scope| {
        let workers: Vec<_> = (0..WORKERS).map(|_| scope.spawn(worker)).collect();
        workers
            .into_iter()
            .flat_map(|w| w.join().unwrap())
            .collect()
    });
    done.sort_unstable_by_key(|(index, _)| *index);
    let (results, answers): (Vec<Value>, Vec<bool>) = done.into_iter().map(|(_, r)| r).unzip();
    let answered = answers.contains(&true);
    let count = |status: &str| results.iter().filter(|r| r["status"] == status).count();
    Ok(
        json!({"retrieved_date":retrieved,"offline":!answered && !results.is_empty(),
        "documents":results.len(),"may_be_stale":count("may_be_stale"),
        "unchecked":count("unchecked"),"causes":causes(&results),"sources":results}),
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
            "/moved.pdf" => format!("301 Moved Permanently\r\nLocation: {base}/folder/moved.pdf"),
            "/elsewhere.pdf" => format!("301 Moved Permanently\r\nLocation: {base}/home"),
            "/case.pdf" => format!("301 Moved Permanently\r\nLocation: {base}/CASE.pdf"),
            "/query.pdf" => format!("301 Moved Permanently\r\nLocation: {base}/query.pdf?v=2#top"),
            "/folder/moved.pdf" | "/home" | "/CASE.pdf" | "/query.pdf?v=2" => {
                "200 OK\r\nLast-Modified: Mon, 13 Sep 2021 02:54:11 GMT".into()
            }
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
        let catalogue = json!({"versions":[{"standard":"AASB 101","version_label":"Fabricated","download_url":files.first().map(|f| &f["source_url"])}]});
        std::fs::write(root.join("catalogue.json"), catalogue.to_string()).unwrap();
        root
    }

    #[test]
    fn http_dates_read_only_the_imf_fixdate() {
        assert_eq!(
            http_date("Mon, 13 Sep 2021 02:54:11 GMT").as_deref(),
            Some("2021-09-13T02:54:11Z")
        );
        assert_eq!(
            http_date("Wed, 31 Dec 2025 23:59:60 GMT").as_deref(),
            Some("2025-12-31T23:59:60Z")
        );
        for text in [
            "Mon, 13 Sep 2021 02:54:11 UTC",
            "Mon, 13 Sept 2021 02:54:11 GMT",
            "Mon, 3 Sep 2021 02:54:11 GMT",
            "Mon, 13 Sep 21 02:54:11 GMT",
            "Mon, 13 Sep 2021 02:54 GMT",
            "Mon, 13 Sep 2021 2:54:11 GMT",
            "Monday, 13-Sep-21 02:54:11 GMT",
            "Mon, 00 Oct 2026 13:00:01 GMT",
            "Mon, 29 Feb 2027 02:54:11 GMT",
            "Mon, 13 Sep 2021 24:00:00 GMT",
            "Mon, 13 Sep 2021 02:60:11 GMT",
            "Mon, 13 Sep 2021 02:54:60 GMT",
            "Fri, 16 Oct 2026 23:59:60 GMT",
            "Tue, 30 Dec 2025 23:59:60 GMT",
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
        let result = check(&root, Duration::from_secs(5), Duration::from_secs(60)).unwrap();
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
        assert_eq!(
            sources[2]["final_url"],
            json!(format!("{base}/folder/moved.pdf"))
        );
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
        let result = check(&root, Duration::from_secs(5), Duration::from_secs(60)).unwrap();
        // The publisher sends no ETag for old.pdf, so its date decides.
        assert_eq!(
            result["sources"][0]["reason"],
            "not modified since 2026-10-15"
        );
        assert_eq!(result["sources"][1]["reason"], "ETag unchanged");
        assert_eq!(result["causes"], json!({"unchanged":2}));
        assert_eq!(exit_code(&result), 0);
    }

    #[test]
    fn a_redirect_to_another_file_name_is_unchecked_but_a_kept_name_is_judged() {
        let (base, _) = serve(publisher);
        let urls: Vec<String> = ["elsewhere", "case", "query"]
            .iter()
            .map(|name| format!("{base}/{name}.pdf"))
            .collect();
        let files: Vec<(&str, Option<&str>)> = urls.iter().map(|u| (u.as_str(), None)).collect();
        let root = snapshot(&files, Some("2026-10-15"));
        let result = check(&root, Duration::from_secs(5), Duration::from_secs(60)).unwrap();
        let sources = result["sources"].as_array().unwrap();
        assert_eq!(
            sources[0]["reason"],
            json!(format!("redirected to {base}/home, which is not this file"))
        );
        assert_eq!(sources[2]["reason"], "not modified since 2026-10-15");
        let [elsewhere, case] = [0, 1].map(|i| sources[i]["status"].clone());
        assert_eq!([elsewhere, case], ["unchecked", "unchecked"]);
        assert_eq!(result["unchecked"], 2);
        assert_eq!(exit_code(&result), 3);
    }

    #[test]
    fn an_outage_is_unchecked_and_never_hides_a_removed_url() {
        // Every date but the removed URL's would read as current.
        let (base, _) = serve(|base, path| {
            let date = "Last-Modified: Mon, 13 Sep 2021 02:54:11 GMT";
            match path {
                "/" => format!("200 OK\r\n{date}"),
                "/busy.pdf" => format!("503 Service Unavailable\r\n{date}"),
                "/head.pdf" => format!("405 Method Not Allowed\r\n{date}"),
                "/notice.pdf" => format!("200 OK\r\nContent-Type: text/html\r\n{date}"),
                "/gone.pdf" => "410 Gone".into(),
                _ => format!("302 Found\r\nLocation: {base}/"),
            }
        });
        let urls = ["home", "busy", "head", "notice", "gone"].map(|n| format!("{base}/{n}.pdf"));
        let files = urls.each_ref().map(|url| (url.as_str(), None));
        let run = |files| {
            let root = snapshot(files, Some("2026-10-15"));
            check(&root, Duration::from_secs(5), Duration::from_secs(60)).unwrap()
        };
        let outage = run(&files[..4]);
        let sources = outage["sources"].as_array().unwrap();
        let told = sources
            .iter()
            .map(|s| json!([s["status"], s["cause"], s["http_status"], s["reason"]]));
        let home = format!("redirected to {base}/, which is not this file");
        assert_eq!(
            Value::Array(told.collect()),
            json!([
                ["unchecked", "redirected", 200, home],
                ["unchecked", "server_error", 503, "HTTP 503"],
                ["unchecked", "refused", 405, "HTTP 405"],
                [
                    "unchecked",
                    "web_page",
                    200,
                    "expected a PDF, got Content-Type text/html"
                ],
            ])
        );
        assert_eq!(outage["offline"], false);
        assert_eq!(exit_code(&outage), 3);
        let mixed = run(&files);
        assert_eq!(
            mixed["causes"],
            json!({"redirected":1,"refused":1,"removed":1,"server_error":1,"web_page":1})
        );
        assert_eq!(exit_code(&mixed), 2);
    }

    #[test]
    fn a_status_without_the_file_is_never_current() {
        // The date alone would read as current.
        let at = |status| {
            let head = dated("Mon, 13 Sep 2021 02:54:11 GMT", status);
            let (status, cause, _) = judge(&bare_source(), "2026-10-15", &head);
            (status, cause)
        };
        for status in [200, 206, 299] {
            assert_eq!(at(status), ("current", "unchanged"), "{status}");
        }
        for status in [404, 410] {
            assert_eq!(at(status), ("may_be_stale", "removed"), "{status}");
        }
        for status in [500, 502, 503, 504, 522, 530] {
            assert_eq!(at(status), ("unchecked", "server_error"), "{status}");
        }
        for status in [199, 300, 304, 401, 403, 405, 408, 429, 451, 499] {
            assert_eq!(at(status), ("unchecked", "refused"), "{status}");
        }
    }

    #[test]
    fn a_text_answer_is_a_web_page_whatever_its_date_or_etag() {
        let source = Source {
            etag: Some("\"a\"".into()),
            ..bare_source()
        };
        let at = |kind: Option<&str>| {
            let head = Head {
                etag: Some("\"a\"".into()),
                content_type: kind.map(str::to_owned),
                ..dated("Mon, 13 Sep 2021 02:54:11 GMT", 200)
            };
            let (status, cause, _) = judge(&source, "2026-10-15", &head);
            (status, cause)
        };
        for kind in ["text/html", "Text/HTML; charset=utf-8", "text/plain"] {
            assert_eq!(at(Some(kind)), ("unchecked", "web_page"), "{kind}");
        }
        for kind in [
            None,
            Some("application/pdf"),
            Some("application/octet-stream"),
        ] {
            assert_eq!(at(kind), ("current", "unchanged"), "{kind:?}");
        }
    }

    #[test]
    fn judge_ignores_query_and_fragment_and_a_scheme_or_folder_change() {
        let source = Source {
            source_url: "http://a.test/x/f.pdf?v=1".into(),
            ..bare_source()
        };
        let at = |url: &str| {
            let head = Head {
                url: url.into(),
                ..dated("Mon, 13 Sep 2021 02:54:11 GMT", 200)
            };
            judge(&source, "2026-10-15", &head).0
        };
        assert_eq!(at("https://a.test/y/f.pdf#p=2"), "current");
        assert_eq!(at("https://a.test/"), "unchecked");
        assert_eq!(at("https://a.test/x/F.pdf"), "unchecked");
    }

    fn bare_source() -> Source {
        serde_json::from_value(
            json!({"filename":"a.pdf","source_url":"u","sha256":"0","page_count":1}),
        )
        .unwrap()
    }

    fn dated(date: &str, status: u16) -> Head {
        Head {
            status,
            last_modified: Some(date.into()),
            etag: None,
            content_type: None,
            url: "u".into(),
        }
    }

    #[test]
    fn a_change_on_the_retrieval_date_is_unchecked() {
        let (source, head) = (bare_source(), dated);
        let at = |retrieved, date| judge(&source, retrieved, &head(date, 200));
        // In Australia/Sydney the retrieval date runs between local midnights (13:00 UTC in
        // AEDT and 14:00 UTC in AEST on the prior day); the manifest records no time, so a
        // change within it may follow the download.
        for (retrieved, date, status) in [
            ("2026-10-15", "Wed, 14 Oct 2026 12:59:59 GMT", "current"),
            ("2026-10-15", "Wed, 14 Oct 2026 13:00:00 GMT", "unchecked"),
            ("2026-10-15", "Thu, 15 Oct 2026 12:59:59 GMT", "unchecked"),
            (
                "2026-10-15",
                "Thu, 15 Oct 2026 13:00:00 GMT",
                "may_be_stale",
            ),
            ("2026-03-01", "Sat, 28 Feb 2026 12:59:59 GMT", "current"),
            ("2026-03-01", "Sat, 28 Feb 2026 13:00:00 GMT", "unchecked"),
            ("2027-01-01", "Thu, 31 Dec 2026 12:59:59 GMT", "current"),
            ("2027-01-01", "Thu, 31 Dec 2026 13:00:00 GMT", "unchecked"),
        ] {
            assert_eq!(at(retrieved, date).0, status, "{date} for {retrieved}");
        }
        assert_eq!(
            at("2026-10-15", "Thu, 15 Oct 2026 04:00:00 GMT").2,
            concat!(
                "modified Thu, 15 Oct 2026 04:00:00 GMT, on the 2026-10-15 retrieval date: ",
                "before or after the download is not known"
            )
        );
    }

    #[test]
    fn sydney_dst_transitions_set_the_utc_day_bounds() {
        let source = bare_source();
        let at = |retrieved, date| judge(&source, retrieved, &dated(date, 200)).0;
        for (retrieved, date, status) in [
            // Summer (AEDT, UTC+11): 2026-01-14T13:00Z .. 2026-01-15T13:00Z.
            ("2026-01-15", "Wed, 14 Jan 2026 12:59:59 GMT", "current"),
            ("2026-01-15", "Wed, 14 Jan 2026 13:00:00 GMT", "unchecked"),
            ("2026-01-15", "Thu, 15 Jan 2026 12:59:59 GMT", "unchecked"),
            (
                "2026-01-15",
                "Thu, 15 Jan 2026 13:00:00 GMT",
                "may_be_stale",
            ),
            // Winter (AEST, UTC+10): 2026-06-30T14:00Z .. 2026-07-01T14:00Z.
            ("2026-07-01", "Tue, 30 Jun 2026 13:59:59 GMT", "current"),
            ("2026-07-01", "Tue, 30 Jun 2026 14:00:00 GMT", "unchecked"),
            ("2026-07-01", "Wed, 01 Jul 2026 13:00:00 GMT", "unchecked"),
            ("2026-07-01", "Wed, 01 Jul 2026 13:59:59 GMT", "unchecked"),
            (
                "2026-07-01",
                "Wed, 01 Jul 2026 14:00:00 GMT",
                "may_be_stale",
            ),
            // First Sunday in April (25-hour day): starts AEDT, ends AEST.
            ("2026-04-05", "Sat, 04 Apr 2026 12:59:59 GMT", "current"),
            ("2026-04-05", "Sat, 04 Apr 2026 13:00:00 GMT", "unchecked"),
            ("2026-04-05", "Sun, 05 Apr 2026 13:00:00 GMT", "unchecked"),
            ("2026-04-05", "Sun, 05 Apr 2026 13:59:59 GMT", "unchecked"),
            (
                "2026-04-05",
                "Sun, 05 Apr 2026 14:00:00 GMT",
                "may_be_stale",
            ),
            // First Sunday in October (23-hour day): starts AEST, ends AEDT.
            ("2026-10-04", "Sat, 03 Oct 2026 13:00:00 GMT", "current"),
            ("2026-10-04", "Sat, 03 Oct 2026 13:59:59 GMT", "current"),
            ("2026-10-04", "Sat, 03 Oct 2026 14:00:00 GMT", "unchecked"),
            ("2026-10-04", "Sun, 04 Oct 2026 12:59:59 GMT", "unchecked"),
            (
                "2026-10-04",
                "Sun, 04 Oct 2026 13:00:00 GMT",
                "may_be_stale",
            ),
            // First Sunday on the 1st of the month (weekday == 0) keeps day 1.
            ("2029-04-01", "Sun, 01 Apr 2029 13:59:59 GMT", "unchecked"),
            // Month boundaries (May and September are AEST; April 6 stays AEST; Nov 1 is AEDT).
            ("2026-04-06", "Mon, 06 Apr 2026 13:59:59 GMT", "unchecked"),
            ("2026-05-01", "Thu, 30 Apr 2026 13:59:59 GMT", "current"),
            ("2026-09-30", "Wed, 30 Sep 2026 13:59:59 GMT", "unchecked"),
            ("2026-11-01", "Sat, 31 Oct 2026 13:00:00 GMT", "unchecked"),
        ] {
            assert_eq!(at(retrieved, date), status, "{date} for {retrieved}");
        }
    }

    #[test]
    fn an_unread_date_or_no_date_is_unchecked_and_a_removed_url_may_be_stale() {
        let (source, head) = (bare_source(), dated);
        let at = |date| judge(&source, "2026-10-15", &head(date, 200)).0;
        assert_eq!(at("15 Oct 2026"), "unchecked");
        // An impossible date would sort before the retrieval date; it is not read.
        assert_eq!(at("Mon, 00 Oct 2026 13:00:01 GMT"), "unchecked");
        assert_eq!(
            judge(&source, "2026-10-15", &head("x", 410)).0,
            "may_be_stale"
        );
        let moved = Head {
            url: "https://a.test/home".into(),
            ..head("x", 404)
        };
        assert_eq!(
            judge(&source, "2026-10-15", &moved),
            (
                "may_be_stale",
                "removed",
                "redirected to https://a.test/home, which the publisher no longer serves (HTTP 404)"
                    .into()
            )
        );
        let silent = Head {
            last_modified: None,
            ..head("x", 200)
        };
        assert_eq!(
            judge(&source, "2026-10-15", &silent),
            (
                "unchecked",
                "undecided",
                "no Last-Modified or recorded ETag".into()
            )
        );
    }

    #[test]
    fn outage_status_codes_and_redirects_are_unchecked() {
        let url = "https://www.aasb.gov.au/admin/file/AASB16.pdf";
        let source = Source {
            source_url: url.into(),
            ..bare_source()
        };
        for status in [403, 429, 500, 502, 503, 504, 526] {
            let head = dated("Fri, 25 Dec 2026 01:00:00 GMT", status);
            let (told, _, reason) = judge(&source, "2026-10-15", &head);
            assert_eq!((told, reason), ("unchecked", format!("HTTP {status}")));
        }
        let redirect = Head {
            url: "https://www.era.gov.au/".into(),
            content_type: Some("text/html; charset=utf-8".into()),
            ..dated("Thu, 24 Dec 2026 03:16:40 GMT", 200)
        };
        assert_eq!(
            judge(&source, "2026-10-15", &redirect),
            (
                "unchecked",
                "redirected",
                "redirected to https://www.era.gov.au/, which is not this file".into()
            )
        );
    }

    #[test]
    fn html_interstitials_are_unchecked_even_with_matching_etag() {
        let url = "https://www.aasb.gov.au/admin/file/AASB16.pdf";
        let source = Source {
            source_url: url.into(),
            etag: Some("\"same\"".into()),
            ..bare_source()
        };
        let want = (
            "unchecked",
            "web_page",
            "expected a PDF, got Content-Type text/html".into(),
        );
        let new_html = Head {
            url: url.into(),
            content_type: Some("TEXT/HTML; charset=utf-8".into()),
            ..dated("Fri, 25 Dec 2026 01:00:00 GMT", 200)
        };
        assert_eq!(judge(&source, "2026-10-15", &new_html), want);
        let old_html = Head {
            url: url.into(),
            etag: Some("\"same\"".into()),
            content_type: Some("text/html; charset=utf-8".into()),
            ..dated("Mon, 13 Sep 2021 02:54:11 GMT", 200)
        };
        assert_eq!(judge(&source, "2026-10-15", &old_html), want);
        let pdf = Head {
            url: url.into(),
            content_type: Some("application/pdf".into()),
            ..dated("Mon, 13 Sep 2021 02:54:11 GMT", 200)
        };
        assert_eq!(judge(&source, "2026-10-15", &pdf).0, "current");
    }

    #[test]
    fn http_head_extracts_content_type_for_outage_pages() {
        let (base, _) = serve(|_, path| {
            match path {
            "/outage.pdf" => {
                "200 OK\r\nContent-Type: text/html; charset=utf-8\r\nLast-Modified: Fri, 25 Dec 2026 01:00:00 GMT".into()
            }
            _ => "200 OK\r\nContent-Type: application/pdf\r\nLast-Modified: Mon, 13 Sep 2021 02:54:11 GMT".into(),
        }
        });
        let outage_url = format!("{base}/outage.pdf");
        let ok_url = format!("{base}/ok.pdf");
        let root = snapshot(&[(&outage_url, None), (&ok_url, None)], Some("2026-10-15"));
        let result = check(&root, Duration::from_secs(5), Duration::from_secs(60)).unwrap();
        assert_eq!(result["sources"][0]["status"], "unchecked");
        assert_eq!(
            result["sources"][0]["reason"],
            "expected a PDF, got Content-Type text/html"
        );
        assert_eq!(result["sources"][1]["status"], "current");
        assert_eq!(exit_code(&result), 3);
    }

    #[test]
    fn a_weak_etag_on_either_side_leaves_the_date_to_decide() {
        // A weak ETag can match changed bytes, so the later date decides.
        let source = |etag: &str| Source {
            etag: Some(etag.into()),
            ..bare_source()
        };
        let head = |etag: &str| Head {
            etag: Some(etag.into()),
            ..dated("Fri, 16 Oct 2026 01:00:00 GMT", 200)
        };
        for (recorded, served) in [
            ("W/\"x\"", "W/\"x\""),
            ("W/\"x\"", "\"x\""),
            ("\"x\"", "W/\"x\""),
        ] {
            let (status, cause, reason) = judge(&source(recorded), "2026-10-15", &head(served));
            assert_eq!((status, cause), ("may_be_stale", "changed"));
            assert!(reason.starts_with("modified"), "{recorded} then {served}");
        }
        assert_eq!(
            judge(&source("\"y\""), "2026-10-15", &head("\"x\"")),
            (
                "may_be_stale",
                "changed",
                "ETag \"x\" differs from \"y\"".into()
            )
        );
    }

    #[test]
    fn an_unreachable_publisher_is_offline_and_a_slow_one_times_out() {
        let closed = TcpListener::bind("127.0.0.1:0").unwrap();
        let refused = format!("http://{}/a.pdf", closed.local_addr().unwrap());
        drop(closed);
        let root = snapshot(&[(&refused, None)], Some("2026-10-15"));
        let result = check(&root, Duration::from_secs(5), Duration::from_secs(60)).unwrap();
        assert_eq!(result["sources"][0]["status"], "unchecked");
        assert_eq!(result["offline"], true);
        assert_eq!(result["causes"], json!({"request_failed":1}));
        assert!(result["sources"][0].get("http_status").is_none());
        assert_eq!(exit_code(&result), 3);

        let silent = TcpListener::bind("127.0.0.1:0").unwrap();
        let slow = format!("http://{}/a.pdf", silent.local_addr().unwrap());
        let root = snapshot(&[(&slow, None)], Some("2026-10-15"));
        let started = std::time::Instant::now();
        let result = check(&root, Duration::from_millis(300), Duration::from_secs(60)).unwrap();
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
    fn slow_answers_overlap_at_most_4_at_a_time_and_keep_the_manifest_order() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let (open, most) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
        let (open_seen, most_seen) = (Arc::clone(&open), Arc::clone(&most));
        std::thread::spawn(move || {
            for mut stream in listener.incoming().map_while(std::result::Result::ok) {
                let (open, most) = (Arc::clone(&open_seen), Arc::clone(&most_seen));
                std::thread::spawn(move || {
                    let request = BufReader::new(&stream).lines().next().unwrap().unwrap();
                    most.fetch_max(open.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
                    // A later source answers sooner, so answers arrive out of order.
                    let index: u64 = request[6..7].parse().unwrap();
                    std::thread::sleep(Duration::from_millis(600 - 50 * index));
                    open.fetch_sub(1, Ordering::SeqCst);
                    let _ = write!(
                        stream,
                        "HTTP/1.1 200 OK\r\nLast-Modified: Mon, 13 Sep 2021 02:54:11 GMT\r\n\
                         Content-Length: 0\r\nConnection: close\r\n\r\n"
                    );
                });
            }
        });
        let urls: Vec<String> = (0..8).map(|i| format!("{base}/{i}.pdf")).collect();
        let files: Vec<_> = urls.iter().map(|u| (u.as_str(), None)).collect();
        let root = snapshot(&files, Some("2026-10-15"));
        let started = Instant::now();
        let result = check(&root, Duration::from_secs(5), Duration::from_secs(60)).unwrap();
        // One at a time the 8 answers take over 3.4 s; 4 at a time about 1 s.
        assert!(started.elapsed() < Duration::from_secs(2), "{result}");
        assert_eq!(most.load(Ordering::SeqCst), WORKERS);
        let order: Vec<Value> = result["sources"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s["source_url"].clone())
            .collect();
        assert_eq!(order, urls.iter().map(|u| json!(u)).collect::<Vec<_>>());
        assert_eq!(exit_code(&result), 0, "{result}");
    }

    #[test]
    fn the_deadline_bounds_the_run_and_leaves_the_rest_unrequested() {
        let silent = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/a.pdf", silent.local_addr().unwrap());
        let root = snapshot(&[(url.as_str(), None); 10], Some("2026-10-15"));
        let started = Instant::now();
        // Each request may take 20 s, but the run may take 0.5 s.
        let result = check(&root, TIMEOUT, Duration::from_millis(500)).unwrap();
        assert!(started.elapsed() < Duration::from_secs(2), "{result}");
        let sources = result["sources"].as_array().unwrap();
        assert!(
            sources.iter().all(|s| s["status"] == "unchecked"),
            "{result}"
        );
        assert!(
            sources[0]["reason"].as_str().unwrap().contains("timeout"),
            "{result}"
        );
        assert_eq!(
            sources[9]["reason"],
            "not requested: the run's deadline had passed"
        );
        assert_eq!(sources[9]["cause"], "not_requested");
        assert_eq!(result["offline"], true);
        assert_eq!(exit_code(&result), 3);
        drop(silent);
    }

    #[test]
    fn an_empty_manifest_is_neither_offline_nor_stale() {
        let result = check(
            &snapshot(&[], Some("2026-10-15")),
            Duration::from_secs(1),
            Duration::from_secs(1),
        )
        .unwrap();
        assert_eq!(
            (&result["documents"], &result["offline"]),
            (&json!(0), &json!(false))
        );
        assert_eq!(exit_code(&result), 0);
    }

    #[test]
    fn a_manifest_without_a_retrieval_date_is_refused() {
        for date in [
            None,
            Some("15 October 2026"),
            Some("2026-10-1"),
            Some("2026-13-01"),
            Some("2026-02-29"),
            Some("2026-1x-01"),
        ] {
            let root = snapshot(&[("http://127.0.0.1:9/a.pdf", None)], date);
            let error = check(&root, Duration::from_secs(1), Duration::from_secs(60)).unwrap_err();
            assert_eq!(
                error.to_string(),
                "the source manifest records no retrieved_date as YYYY-MM-DD"
            );
        }
    }
}
