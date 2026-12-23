//! `aasb-corpus mcp SNAPSHOT`: the read-only commands as MCP tools over stdio.
//!
//! One JSON-RPC message per line on stdin and stdout, as the MCP stdio transport
//! sets out, using the `initialize` handshake of revisions 2025-11-25,
//! 2025-06-18 and 2024-11-05. The snapshot is fixed at start-up and no tool takes a path, so a
//! call can read only that snapshot; an argument a tool does not declare is
//! refused. Nothing is written to stderr whilst serving, so no page text reaches
//! a log.
use super::{
    QueryOptions, Result, SearchCache, catalogue, checklist, open, page, paragraph,
    paragraph_options, parse_as_at, search_with_cache, snapshot_missing, stats, verify_quote,
};
use aasb_corpus::{MAX_LINE, Next, next_line};
use serde_json::{Map, Value, json};
use std::io::Write;
use std::path::Path;

/// The handshake revisions served, newest first.
/// 2025-03-26 is left out: it requires accepting JSON-RPC batches, which this
/// server refuses.
const VERSIONS: [&str; 3] = ["2025-11-25", "2025-06-18", "2024-11-05"];
const TOOL_NAMES: [&str; 8] = [
    "search_aasb_pages",
    "list_aasb_documents",
    "read_aasb_paragraph",
    "verify_aasb_quote",
    "read_aasb_page",
    "get_aasb_stats",
    "list_aasb_s2_requirements",
    "check_aasb_gap_analysis",
];

fn tools() -> Value {
    let filters = json!({
        "standard": {"type": "string", "description": "Complete principal-standard identifier, such as AASB 16"},
        "version": {"type": "string", "description": "A document_sha256 from list_aasb_documents"},
        "as_at": {"type": "string", "description": "ISO date (YYYY-MM-DD) for evaluating each document's catalogue validity and superseded flag"},
        "limit": {"type": "integer", "minimum": 1, "maximum": 100, "default": 20},
        "offset": {"type": "integer", "minimum": 0, "default": 0}
    });
    let mut search_properties = filters.as_object().cloned().unwrap_or_default();
    search_properties.insert(
        "query".into(),
        json!({"type": "string", "description": "SQLite FTS5 query; words match as written"}),
    );
    search_properties.insert(
        "stem".into(),
        json!({"type": "boolean", "default": false, "description": "Also match other forms of each word"}),
    );
    search_properties.insert(
        "paragraphs".into(),
        json!({"type": "boolean", "default": false, "description": "Rank stored paragraphs, with their labels, instead of pages"}),
    );
    let document =
        json!({"type": "string", "description": "The document_sha256 of one captured PDF"});
    let as_at = filters["as_at"].clone();
    let mut tools = vec![
        json!({"name": "search_aasb_pages",
         "description": "Rank pages or stored paragraphs of captured AASB PDFs for a query, with physical page numbers, optional stemming, version metadata and optional as_at supersession flags.",
         "inputSchema": {"type": "object", "properties": search_properties, "required": ["query"], "additionalProperties": false},
         "annotations": {"readOnlyHint": true, "openWorldHint": false}}),
        json!({"name": "list_aasb_documents",
         "description": "List captured AASB documents with hashes, aliases, version labels and optional as_at supersession flags. Catalogue dates do not determine applicability.",
         "inputSchema": {"type": "object", "properties": filters, "additionalProperties": false},
         "annotations": {"readOnlyHint": true, "openWorldHint": false}}),
        json!({"name": "read_aasb_paragraph",
         "description": "Look up a paragraph label in one captured PDF with optional context and as_at supersession status; only status found is a located source span.",
         "inputSchema": {"type": "object", "properties": {"document_sha256": document, "label": {"type": "string", "description": "Such as 26, B19, Aus25.1 or BC1"},
                         "context": {"type": "integer", "minimum": 1, "maximum": 5, "description": "Neighbouring paragraphs to return on each side"},
                         "as_at": as_at},
                         "required": ["document_sha256", "label"], "additionalProperties": false},
         "annotations": {"readOnlyHint": true, "openWorldHint": false}}),
        json!({"name": "verify_aasb_quote",
         "description": "Grade a case-sensitive quotation against a captured PDF with optional as_at supersession status; verified is true only for an exact match on the named page. A quotation over 2,048 words is refused.",
         "inputSchema": {"type": "object", "properties": {"document_sha256": document, "page": {"type": "integer", "minimum": 1}, "quote": {"type": "string", "maxLength": 16384}, "as_at": as_at},
                         "required": ["document_sha256", "quote"], "additionalProperties": false},
         "annotations": {"readOnlyHint": true, "openWorldHint": false}}),
    ];
    tools.extend(more_tools(&document, &as_at));
    Value::Array(tools)
}

/// The page, stats and AASB S2 tools, which take only a document hash or nothing.
fn more_tools(document: &Value, as_at: &Value) -> Vec<Value> {
    vec![
        json!({"name": "read_aasb_page",
         "description": "Return the indexed text of one physical page of a captured PDF, with provenance, review flag and optional as_at supersession status.",
         "inputSchema": {"type": "object", "properties": {"document_sha256": document, "page": {"type": "integer", "minimum": 1}, "as_at": as_at},
                         "required": ["document_sha256", "page"], "additionalProperties": false},
         "annotations": {"readOnlyHint": true, "openWorldHint": false}}),
        json!({"name": "get_aasb_stats",
         "description": "Count the snapshot's documents, pages, paragraphs and pages needing review.",
         "inputSchema": {"type": "object", "properties": {}, "additionalProperties": false},
         "annotations": {"readOnlyHint": true, "openWorldHint": false}}),
        json!({"name": "list_aasb_s2_requirements",
         "description": "List the disclosure requirements of one AASB S2 PDF from its stored paragraphs, with the gap analysis shape to fill in.",
         "inputSchema": {"type": "object", "properties": {"document_sha256": document},
                         "required": ["document_sha256"], "additionalProperties": false},
         "annotations": {"readOnlyHint": true, "openWorldHint": false}}),
        json!({"name": "check_aasb_gap_analysis",
         "description": "Check that a filled-in gap analysis answers every AASB S2 requirement in the agreed shape; it does not check that a quote is in the report.",
         "inputSchema": {"type": "object", "properties": {"document_sha256": document, "result": {"type": "object", "description": "The gap analysis, shaped as list_aasb_s2_requirements' result_schema"}},
                         "required": ["document_sha256", "result"], "additionalProperties": false},
         "annotations": {"readOnlyHint": true, "openWorldHint": false}}),
    ]
}

/// The tool's arguments, refusing any it does not declare and any of the wrong type.
fn arguments(
    call: &Value,
    strings: &[&str],
    integers: &[&str],
    flags: &[&str],
) -> Result<Map<String, Value>> {
    let arguments = match call.get("arguments") {
        None | Some(Value::Null) => Map::new(),
        Some(Value::Object(arguments)) => arguments.clone(),
        Some(_) => return Err("arguments must be an object".into()),
    };
    for (key, value) in &arguments {
        let fits = if strings.contains(&key.as_str()) {
            value.is_string()
        } else if integers.contains(&key.as_str()) {
            value.is_u64()
        } else if flags.contains(&key.as_str()) {
            value.is_boolean()
        } else {
            return Err(format!("unknown argument: {key}").into());
        };
        if !fits {
            return Err(format!("argument {key} has the wrong type").into());
        }
    }
    Ok(arguments)
}

fn required<'a>(arguments: &'a Map<String, Value>, key: &str) -> Result<&'a str> {
    arguments
        .get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| format!("missing argument: {key}").into())
}

/// Parses the common filter arguments directly, sharing `QueryOptions::validate` with the CLI.
fn options(arguments: &Map<String, Value>) -> Result<QueryOptions> {
    const RANGE: &str = "limit must be 1..100 and offset a non-negative supported integer";
    let mut options = QueryOptions::default();
    if let Some(text) = arguments.get("standard").and_then(Value::as_str) {
        if text.trim().is_empty() {
            return Err("invalid option: --standard".into());
        }
        options.standard = Some(text.to_owned());
    }
    if let Some(text) = arguments.get("version").and_then(Value::as_str) {
        super::valid_sha(text)?;
        options.version = Some(text.to_owned());
    }
    if let Some(text) = arguments.get("as_at").and_then(Value::as_str) {
        options.as_at = Some(parse_as_at(text)?);
    }
    if let Some(n) = arguments.get("limit").and_then(Value::as_u64) {
        options.limit = u32::try_from(n).map_err(|_| RANGE)?;
    }
    if let Some(n) = arguments.get("offset").and_then(Value::as_u64) {
        options.offset = i64::try_from(n).map_err(|_| RANGE)?;
    }
    options.validate()?;
    Ok(options)
}

fn optional_as_at(arguments: &Map<String, Value>) -> Result<Option<String>> {
    match arguments.get("as_at").and_then(Value::as_str) {
        Some(day) => parse_as_at(day).map(Some),
        None => Ok(None),
    }
}

fn read_paragraph(root: &Path, connection: &rusqlite::Connection, call: &Value) -> Result<Value> {
    let a = arguments(
        call,
        &["document_sha256", "label", "as_at"],
        &["context"],
        &[],
    )?;
    let context = match a.get("context") {
        Some(count) => paragraph_options(&["--context".into(), count.to_string()])?.0,
        None => None,
    };
    let as_at = optional_as_at(&a)?;
    paragraph(
        root,
        connection,
        required(&a, "document_sha256")?,
        required(&a, "label")?,
        context,
        as_at.as_deref(),
    )
}

/// `check_aasb_gap_analysis`: the gap analysis arrives as an object argument, not a path.
fn gap_analysis(connection: &rusqlite::Connection, call: &Value) -> Result<Value> {
    let mut call = call.clone();
    let result = call
        .get_mut("arguments")
        .and_then(Value::as_object_mut)
        .and_then(|a| a.remove("result"));
    let a = arguments(&call, &["document_sha256"], &[], &[])?;
    let sha = required(&a, "document_sha256")?;
    match result {
        Some(result @ Value::Object(_)) => checklist::gap_check_value(connection, sha, &result),
        Some(_) => Err("argument result has the wrong type".into()),
        None => Err("missing argument: result".into()),
    }
}

fn call_tool(
    root: &Path,
    connection: &rusqlite::Connection,
    cache: &mut SearchCache,
    name: &str,
    call: &Value,
) -> Result<Value> {
    const PAGING: [&str; 2] = ["limit", "offset"];
    match name {
        "search_aasb_pages" => {
            let a = arguments(
                call,
                &["query", "standard", "version", "as_at"],
                &PAGING,
                &["stem", "paragraphs"],
            )?;
            let mut options = options(&a)?;
            options.stem = a.get("stem").and_then(Value::as_bool).unwrap_or(false);
            options.paragraphs = a
                .get("paragraphs")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            search_with_cache(connection, required(&a, "query")?, &options, Some(cache))
        }
        "list_aasb_documents" => {
            let a = arguments(call, &["standard", "version", "as_at"], &PAGING, &[])?;
            catalogue(connection, &options(&a)?)
        }
        "read_aasb_paragraph" => read_paragraph(root, connection, call),
        "verify_aasb_quote" => {
            let a = arguments(call, &["document_sha256", "quote", "as_at"], &["page"], &[])?;
            let page = match a.get("page").and_then(Value::as_u64) {
                Some(page) => Some(u32::try_from(page).map_err(|_| "page is too large")?),
                None => None,
            };
            let as_at = optional_as_at(&a)?;
            verify_quote(
                root,
                connection,
                required(&a, "document_sha256")?,
                page,
                required(&a, "quote")?,
                as_at.as_deref(),
            )
        }
        _ => other_tool(connection, name, call),
    }
}

/// Calls the page, stats and AASB S2 tools.
fn other_tool(connection: &rusqlite::Connection, name: &str, call: &Value) -> Result<Value> {
    match name {
        "read_aasb_page" => {
            let a = arguments(call, &["document_sha256", "as_at"], &["page"], &[])?;
            let number = a
                .get("page")
                .and_then(Value::as_u64)
                .ok_or("missing argument: page")?;
            let number = u32::try_from(number).map_err(|_| "page is too large")?;
            let as_at = optional_as_at(&a)?;
            page(
                connection,
                required(&a, "document_sha256")?,
                number,
                as_at.as_deref(),
            )
        }
        "get_aasb_stats" => {
            arguments(call, &[], &[], &[])?;
            stats(connection)
        }
        "list_aasb_s2_requirements" => {
            let a = arguments(call, &["document_sha256"], &[], &[])?;
            checklist::checklist(connection, required(&a, "document_sha256")?)
        }
        // `reply` has already refused every name not in `TOOL_NAMES`, so the last tool
        // takes whatever remains.
        _ => gap_analysis(connection, call),
    }
}

/// The reply to one request: `Ok(result)` or `Err((code, message))`.
fn reply(
    root: &Path,
    state: &mut Option<(rusqlite::Connection, SearchCache)>,
    method: &str,
    params: &Value,
) -> std::result::Result<Value, (i64, String)> {
    match method {
        "initialize" => {
            let asked = params.get("protocolVersion").and_then(Value::as_str);
            let version = VERSIONS
                .into_iter()
                .find(|v| Some(*v) == asked)
                .unwrap_or(VERSIONS[0]);
            Ok(
                json!({"protocolVersion": version, "capabilities": {"tools": {}},
                "serverInfo": {"name": "aasb-corpus", "version": env!("CARGO_PKG_VERSION")},
                "instructions": "Read-only search of one local AASB snapshot. Results cite exact PDF hashes and physical pages; pass as_at (YYYY-MM-DD) for dated supersession flags, verify quotations with verify_aasb_quote and check AASB S2 disclosures with list_aasb_s2_requirements and check_aasb_gap_analysis. Nothing here determines accounting applicability."}),
            )
        }
        "ping" => Ok(json!({})),
        "tools/list" => Ok(json!({"tools": tools()})),
        "tools/call" => {
            let name = params.get("name").and_then(Value::as_str).unwrap_or("");
            if !TOOL_NAMES.contains(&name) {
                return Err((-32602, format!("unknown tool: {name}")));
            }
            // A refused or failed call is a tool result, so the model can correct it.
            let outcome = match state {
                Some((connection, cache)) => call_tool(root, connection, cache, name, params),
                // An unbuilt snapshot is opened on the first call after it is built and cached;
                // until then every tool returns the `snapshot_missing` guidance.
                None => open(root).and_then(|opened| {
                    let (conn, cache) = state.insert((opened, SearchCache::default()));
                    call_tool(root, conn, cache, name, params)
                }),
            };
            Ok(match outcome {
                Ok(value) => json!({"content": [{"type": "text", "text": value.to_string()}],
                    "structuredContent": value, "isError": false}),
                Err(error) => {
                    json!({"content": [{"type": "text", "text": error.to_string()}], "isError": true})
                }
            })
        }
        _ => Err((-32601, format!("method not found: {method}"))),
    }
}

/// Parses one JSON-RPC message line and returns its reply, or `None` for a notification.
fn dispatch_line(
    root: &Path,
    state: &mut Option<(rusqlite::Connection, SearchCache)>,
    line: &[u8],
) -> Option<Value> {
    let Ok(message) = serde_json::from_slice::<Value>(line) else {
        return Some(
            json!({"jsonrpc": "2.0", "id": null, "error": {"code": -32700, "message": "parse error"}}),
        );
    };
    let method = message.get("method").and_then(Value::as_str);
    // A request id is a string or an integer, never null.
    let id = message.get("id");
    let valid_id = id.filter(|id| id.is_string() || id.is_i64() || id.is_u64());
    match (id, method) {
        // A notification, initialized included, needs no reply.
        (None, Some(_)) => None,
        (Some(id), Some(method))
            if valid_id.is_some() && message.get("jsonrpc") == Some(&json!("2.0")) =>
        {
            let params = message.get("params").cloned().unwrap_or(Value::Null);
            Some(match reply(root, state, method, &params) {
                Ok(result) => json!({"jsonrpc": "2.0", "id": id, "result": result}),
                Err((code, text)) => {
                    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": text}})
                }
            })
        }
        _ => Some(
            json!({"jsonrpc": "2.0", "id": valid_id.cloned().unwrap_or(Value::Null),
            "error": {"code": -32600, "message": "invalid request"}}),
        ),
    }
}

/// Serve requests from stdin until it closes.
pub fn serve(root: &Path) -> Result<()> {
    let ready = snapshot_missing(root).is_none();
    let mut state = ready
        .then(|| open(root).map(|c| (c, SearchCache::default())))
        .transpose()?;
    let mut stdin = std::io::stdin().lock();
    let mut stdout = std::io::stdout().lock();
    let mut line = Vec::new();
    loop {
        match next_line(&mut stdin, &mut line, MAX_LINE)? {
            Next::End => return Ok(()),
            Next::TooLong => {
                let response = json!({"jsonrpc": "2.0", "id": null, "error": {"code": -32600,
                    "message": "invalid request: a message line over 1 MiB is not read"}});
                writeln!(stdout, "{response}")?;
                stdout.flush()?;
                continue;
            }
            Next::Line => {}
        }
        if line.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        if let Some(response) = dispatch_line(root, &mut state, &line) {
            writeln!(stdout, "{response}")?;
            stdout.flush()?;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tool_names_match_schema_order() {
        let names: Vec<_> = tools()
            .as_array()
            .unwrap()
            .iter()
            .map(|tool| tool["name"].as_str().unwrap().to_owned())
            .collect();
        assert_eq!(names, TOOL_NAMES);
    }

    #[test]
    fn options_parse_directly_and_enforce_bounds() {
        let sha = "a".repeat(64);
        let full: Map<String, Value> = serde_json::from_value(json!({
            "standard": "AASB 16",
            "version": sha,
            "as_at": "2027-06-01",
            "limit": 5,
            "offset": 4
        }))
        .unwrap();
        let parsed = options(&full).unwrap();
        assert_eq!(parsed.standard.as_deref(), Some("AASB 16"));
        assert_eq!(parsed.version.as_deref(), Some(sha.as_str()));
        assert_eq!(parsed.as_at.as_deref(), Some("2027-06-01"));
        assert_eq!((parsed.limit, parsed.offset), (5, 4));

        for (args, needle) in [
            (json!({"standard": " "}), "invalid option: --standard"),
            (json!({"limit": 0}), "limit must be 1..100"),
            (
                json!({"limit": u64::from(u32::MAX) + 1}),
                "limit must be 1..100",
            ),
            (
                json!({"offset": (i64::MAX as u64) + 1}),
                "limit must be 1..100",
            ),
            (json!({"offset": i64::MAX}), "limit must be 1..100"),
        ] {
            let map: Map<String, Value> = serde_json::from_value(args).unwrap();
            assert!(
                options(&map).unwrap_err().to_string().contains(needle),
                "{map:?}"
            );
        }
    }
}
