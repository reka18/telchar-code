//! Ports of OpenCode's MCP tests (`mcp.test.ts`, `tool-mcp-events.test.ts`
//! and `plugin/mcp-codemode-defaults.test.ts`, MIT) for the MCP roadmap
//! groups (output schemas, session recovery, resource blobs, events over
//! HTTP, the events tool, Code Mode defaults), with the security and edge
//! cases around them. Remote servers are played by a scripted HTTP server
//! on loopback answering JSON-RPC in its POST responses (as JSON or as an
//! event stream); sessions run against the fake model of `support`, with
//! the user's home, config and data kept out. Waits are bounded by
//! deadlines; nothing sleeps a fixed time.

#![allow(dead_code)]

mod support;

use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use support::{Quiet, H};
use telchar_core::mcp::{self, Mcp, McpConfig};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const DEADLINE: Duration = Duration::from_secs(30);

// --- A scripted remote MCP server ---

/// One JSON-RPC message the server got, with its request headers.
#[derive(Debug, Clone)]
struct Got {
    headers: BTreeMap<String, String>,
    msg: Value,
}

impl Got {
    fn method(&self) -> &str {
        self.msg["method"].as_str().unwrap_or("")
    }
    fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).map(String::as_str)
    }
}

/// How the server answers a message.
enum Http {
    Result(Value),
    Error(i64, &'static str),
    Status(u16),
    /// A result with extra response headers.
    Headed(Vec<(String, String)>, Value),
    /// An event stream carrying these messages (the request's id filled in
    /// where a message has `"id": null`).
    Sse(Vec<Value>),
}

type Handler = Arc<dyn Fn(&Got) -> Http + Send + Sync>;

struct Remote {
    url: String,
    seen: Arc<Mutex<Vec<Got>>>,
}

impl Remote {
    fn got(&self) -> Vec<Got> {
        self.seen.lock().unwrap().clone()
    }
    fn calls(&self, method: &str) -> Vec<Got> {
        self.got()
            .into_iter()
            .filter(|g| g.method() == method)
            .collect()
    }
}

fn init_result(capabilities: Value) -> Value {
    json!({
        "protocolVersion": "2025-06-18", "capabilities": capabilities,
        "serverInfo": {"name": "resources", "title": "MCP Resources", "version": "1"}
    })
}

/// The answers of a plain server with `tools`.
fn answer(g: &Got, tools: &Value) -> Http {
    match g.method() {
        "initialize" => Http::Result(init_result(json!({"tools": {}, "resources": {}}))),
        "tools/list" => Http::Result(json!({"tools": tools})),
        "tools/call" => Http::Result(json!({"content": [{"type": "text", "text": "echoed"}]})),
        _ => Http::Error(-32601, "unknown"),
    }
}

async fn remote(handler: Handler) -> Remote {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/mcp", l.local_addr().unwrap());
    let seen: Arc<Mutex<Vec<Got>>> = Arc::default();
    let log = seen.clone();
    tokio::spawn(async move {
        while let Ok((mut s, _)) = l.accept().await {
            let (log, handler) = (log.clone(), handler.clone());
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut tmp = [0u8; 8192];
                let (head, body) = loop {
                    let n = s.read(&mut tmp).await.unwrap_or(0);
                    if n == 0 {
                        return;
                    }
                    buf.extend_from_slice(&tmp[..n]);
                    let text = String::from_utf8_lossy(&buf).to_string();
                    if let Some(i) = text.find("\r\n\r\n") {
                        let len: usize = text[..i]
                            .lines()
                            .find_map(|l| {
                                l.to_lowercase()
                                    .strip_prefix("content-length:")
                                    .map(|v| v.trim().parse().unwrap())
                            })
                            .unwrap_or(0);
                        if buf.len() >= i + 4 + len {
                            break (text[..i].to_string(), buf[i + 4..i + 4 + len].to_vec());
                        }
                    }
                };
                let headers = head
                    .lines()
                    .skip(1)
                    .filter_map(|l| l.split_once(':'))
                    .map(|(k, v)| (k.trim().to_lowercase(), v.trim().to_string()))
                    .collect();
                let msg: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
                let got = Got { headers, msg };
                log.lock().unwrap().push(got.clone());
                let reply = if got.msg.get("id").is_none() {
                    Http::Status(202)
                } else {
                    handler(&got)
                };
                let id = got.msg["id"].clone();
                let rpc = |r: Value| json!({"jsonrpc": "2.0", "id": id, "result": r}).to_string();
                let (status, extra, ctype, body) = match reply {
                    Http::Result(r) => (200, vec![], "application/json", rpc(r)),
                    Http::Headed(h, r) => (200, h, "application/json", rpc(r)),
                    Http::Error(c, m) => (
                        200,
                        vec![],
                        "application/json",
                        json!({"jsonrpc": "2.0", "id": id, "error": {"code": c, "message": m}})
                            .to_string(),
                    ),
                    Http::Status(c) => (c, vec![], "application/json", String::new()),
                    Http::Sse(msgs) => {
                        let mut out = String::new();
                        for mut m in msgs {
                            if m.get("id").is_some_and(Value::is_null) {
                                m["id"] = id.clone();
                            }
                            m["jsonrpc"] = json!("2.0");
                            out.push_str(&format!("data: {m}\n\n"));
                        }
                        (200, vec![], "text/event-stream", out)
                    }
                };
                let mut out = format!(
                    "HTTP/1.1 {status} X\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\n",
                    body.len()
                );
                for (k, v) in extra {
                    out.push_str(&format!("{k}: {v}\r\n"));
                }
                out.push_str("\r\n");
                out.push_str(&body);
                let _ = s.write_all(out.as_bytes()).await;
            });
        }
    });
    Remote { url, seen }
}

fn remote_config(url: &str, extra: Value) -> McpConfig {
    let mut server = json!({"type": "remote", "url": url, "oauth": false});
    for (k, v) in extra.as_object().unwrap() {
        server[k] = v.clone();
    }
    serde_json::from_value(json!({"servers": {"srv": server}})).unwrap()
}

async fn connect(url: &str, extra: Value) -> Arc<Mcp> {
    support::isolate();
    Mcp::connect(&remote_config(url, extra), Path::new("/")).await
}

/// A session with the remote server `srv` (in Code Mode unless `codemode`
/// is false), and `rules`.
async fn session_with(url: &str, codemode: bool, rules: Value) -> H {
    H::with(
        json!({"mcp": {"servers": {"srv": {"type": "remote", "url": url, "oauth": false, "codemode": codemode}}},
            "permissions": rules}),
        None,
    )
    .await
}

fn last_tool_result(h: &H) -> String {
    let req = h.requests().pop().unwrap();
    req["messages"]
        .as_array()
        .unwrap()
        .iter()
        .rev()
        .find(|m| m["role"] == "tool")
        .map(|m| m["content"].as_str().unwrap_or("").to_string())
        .unwrap()
}

async fn run_code(h: &mut H, code: &str) -> String {
    h.s.prompt(
        &format!("call execute {}", json!({ "code": code })),
        &mut Quiet,
    )
    .await
    .unwrap();
    last_tool_result(h)
}

fn tool_names(req: &Value) -> Vec<String> {
    req["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["function"]["name"].as_str().unwrap().to_string())
        .collect()
}

// === MCP Output Schemas ===

fn schema(t: &str) -> Value {
    json!({"type": "object", "properties": {"value": {"type": t}}, "required": ["value"]})
}

// mcp.test.ts: "retains output schemas across paginated MCP discovery"
#[tokio::test(flavor = "multi_thread")]
async fn oc_mcp_retains_output_schemas_across_paginated_discovery() {
    let server = remote(Arc::new(|g: &Got| match g.method() {
        "tools/list" if g.msg["params"]["cursor"] == "page-2" => Http::Result(json!({"tools": [
            {"name": "second", "inputSchema": {"type": "object"}, "outputSchema": schema("number")}
        ]})),
        "tools/list" => Http::Result(json!({"tools": [
            {"name": "first", "inputSchema": {"type": "object"}, "outputSchema": schema("string")}
        ], "nextCursor": "page-2"})),
        _ => answer(g, &json!([])),
    }))
    .await;
    let m = connect(&server.url, json!({})).await;
    let tools: Vec<(String, Option<Value>)> = m
        .tools()
        .into_iter()
        .map(|t| (t.remote, t.output_schema))
        .collect();
    assert_eq!(
        tools,
        [
            ("first".to_string(), Some(schema("string"))),
            ("second".to_string(), Some(schema("number")))
        ]
    );
}

// Output schemas that are not objects, or too large to render, are left
// out; the tool stays. A union schema is kept.
#[tokio::test(flavor = "multi_thread")]
async fn mcp_output_schemas_keep_objects_only_and_within_the_size_limit() {
    let huge = json!({"type": "object", "description": "x".repeat(mcp::MAX_INPUT_SCHEMA + 1)});
    let tools = json!([
        {"name": "none", "inputSchema": {"type": "object"}, "outputSchema": "none"},
        {"name": "null", "inputSchema": {"type": "object"}, "outputSchema": null},
        {"name": "huge", "inputSchema": {"type": "object"}, "outputSchema": huge},
        {"name": "union", "inputSchema": {"type": "object"}, "outputSchema": {"anyOf": [{"type": "object"}, {"type": "string"}]}},
        {"name": "plain", "inputSchema": {"type": "object"}}
    ]);
    let server = remote(Arc::new(move |g: &Got| answer(g, &tools))).await;
    let m = connect(&server.url, json!({})).await;
    let kept: BTreeMap<String, bool> = m
        .tools()
        .into_iter()
        .map(|t| (t.remote, t.output_schema.is_some()))
        .collect();
    assert_eq!(
        kept,
        BTreeMap::from([
            ("huge".into(), false),
            ("none".into(), false),
            ("null".into(), false),
            ("plain".into(), false),
            ("union".into(), true),
        ])
    );
}

fn schema_tools() -> Handler {
    let tools = json!([
        {"name": "search", "description": "Search", "inputSchema": {"type": "object"},
         "outputSchema": {"type": "object", "properties": {"ok": {"type": "boolean"}, "ünïcode": {"type": "string"}}, "required": ["ok"]}},
        {"name": "status", "description": "Status", "inputSchema": {"type": "object"}}
    ]);
    Arc::new(
        move |g: &Got| match (g.method(), g.msg["params"]["name"].as_str()) {
            ("tools/call", Some("search")) => match g.msg["params"]["arguments"]["mode"].as_str() {
                Some("error") => {
                    Http::Result(json!({"isError": true, "structuredContent": {"ok": false},
                    "content": [{"type": "text", "text": "index down"}]}))
                }
                Some("text-only") => Http::Result(
                    json!({"content": [{"type": "text", "text": "{\"ok\":\"text\"}"}]}),
                ),
                _ => Http::Result(json!({"structuredContent": {"ok": true, "ünïcode": "✓"},
                    "content": [{"type": "text", "text": "found it"}]})),
            },
            ("tools/call", Some("status")) => {
                Http::Result(json!({"structuredContent": {"ok": true},
                "content": [{"type": "text", "text": "hello"}]}))
            }
            _ => answer(g, &tools),
        },
    )
}

// mcp.test.ts: "advertises MCP output schemas to Code Mode" (adapted: the
// catalog is in the session's request; a program gets the structured
// content as the declared value)
#[tokio::test(flavor = "multi_thread")]
async fn oc_mcp_advertises_output_schemas_to_code_mode() {
    let server = remote(schema_tools()).await;
    let mut h = session_with(&server.url, true, json!([])).await;
    let ok = run_code(&mut h, "return (await tools.srv.search({})).ok").await;
    assert!(ok.starts_with("Result:\ntrue"), "{ok}");
    let req = h.requests()[0].to_string();
    assert!(
        req.contains("ok: boolean"),
        "the catalog shows the result type: {req}"
    );
    assert!(!tool_names(&h.requests()[0]).contains(&"srv_search".to_string()));
    let uni = run_code(&mut h, "return (await tools.srv.search({}))['ünïcode']").await;
    assert!(uni.contains('✓'), "{uni}");
    // A tool without a schema gets its text, as before.
    let status = run_code(&mut h, "return await tools.srv.status({})").await;
    assert!(status.contains("\"hello\""), "{status}");
}

// A declared schema does not hide a failure, and a result without
// structured content falls back to its text.
#[tokio::test(flavor = "multi_thread")]
async fn mcp_output_schemas_fall_back_to_text_and_keep_failures() {
    let server = remote(schema_tools()).await;
    let mut h = session_with(&server.url, true, json!([])).await;
    let failed = run_code(
        &mut h,
        "try { await tools.srv.search({mode: 'error'}); return 'no' } catch (e) { return 'caught ' + e.message }",
    )
    .await;
    assert!(
        failed.contains("caught") && failed.contains("index down"),
        "{failed}"
    );
    let text = run_code(
        &mut h,
        "return (await tools.srv.search({mode: 'text-only'})).ok",
    )
    .await;
    assert!(text.contains("\"text\""), "{text}");
}

// Called directly (Code Mode off), the model reads the text as before.
#[tokio::test(flavor = "multi_thread")]
async fn mcp_output_schemas_leave_direct_calls_as_text() {
    let server = remote(schema_tools()).await;
    let mut h = session_with(&server.url, false, json!([])).await;
    h.prompt("call srv_search {}").await;
    assert_eq!(last_tool_result(&h), "found it");
}

#[test]
fn mcp_structured_result() {
    let r = json!({"structuredContent": {"a": 1}, "content": []});
    assert_eq!(mcp::structured_result(&r, true), Some(json!({"a": 1})));
    assert_eq!(mcp::structured_result(&r, false), None);
    let failed = json!({"isError": true, "structuredContent": {"a": 1}});
    assert_eq!(mcp::structured_result(&failed, true), None);
    assert_eq!(mcp::structured_result(&json!({"content": []}), true), None);
    // Any value the server sent, unchecked.
    let odd = json!({"structuredContent": [1, "two"]});
    assert_eq!(mcp::structured_result(&odd, true), Some(json!([1, "two"])));
}

// === MCP Session Recovery ===

/// A server handing out sessions (`Mcp-Session-Id`) that it forgets on
/// `restart`, answering 404 to a request in a forgotten one. `fail_init`
/// makes initializing fail after the first; `forgetful` forgets every
/// session as soon as it is made after the first.
#[derive(Default)]
struct Sessions {
    live: Vec<String>,
    made: usize,
    processed: Vec<Value>,
    fail_init: bool,
    forgetful: bool,
}

fn session_server(state: Arc<Mutex<Sessions>>) -> Handler {
    Arc::new(move |g: &Got| {
        let mut st = state.lock().unwrap();
        if g.method() == "initialize" {
            if st.made > 0 && st.fail_init {
                return Http::Error(-32603, "cannot start");
            }
            st.made += 1;
            let id = format!("session-{}", st.made);
            if !(st.forgetful && st.made > 1) {
                st.live.push(id.clone());
            }
            return Http::Headed(
                vec![("Mcp-Session-Id".into(), id)],
                init_result(json!({"tools": {}, "resources": {}})),
            );
        }
        match g.header("mcp-session-id") {
            Some(s) if !st.live.iter().any(|l| l == s) => return Http::Status(404),
            _ => {}
        }
        match g.method() {
            "tools/list" => Http::Result(
                json!({"tools": [{"name": "echo", "inputSchema": {"type": "object"}}]}),
            ),
            "tools/call" => {
                st.processed.push(g.msg["params"]["arguments"].clone());
                Http::Result(json!({"content": [{"type": "text", "text": "echoed"}]}))
            }
            "resources/read" => {
                Http::Result(json!({"contents": [{"uri": "docs://readme", "text": "# Readme"}]}))
            }
            _ => Http::Error(-32601, "unknown"),
        }
    })
}

fn restart(state: &Arc<Mutex<Sessions>>) {
    state.lock().unwrap().live.clear();
}

// mcp.test.ts: "reconnects and retries a tool call after the MCP session
// expires"
#[tokio::test(flavor = "multi_thread")]
async fn oc_mcp_reconnects_and_retries_a_tool_call_after_the_session_expires() {
    let state = Arc::new(Mutex::new(Sessions::default()));
    let server = remote(session_server(state.clone())).await;
    let m = connect(&server.url, json!({})).await;
    m.call_raw_for("srv_echo", json!({"n": 1}), None, None)
        .await
        .unwrap();
    assert_eq!(state.lock().unwrap().made, 1);
    // The restarted server does not know the client's session, so the next
    // request is answered 404.
    restart(&state);
    let r = m
        .call_raw_for("srv_echo", json!({"n": 2}), None, None)
        .await
        .unwrap();
    assert_eq!(mcp::result_text(&r), ("echoed".into(), false));
    let st = state.lock().unwrap();
    assert_eq!(st.processed, [json!({"n": 1}), json!({"n": 2})]);
    assert_eq!(st.made, 2);
    assert_eq!(m.statuses()["srv"], mcp::Status::Connected { tools: 1 });
    // The new session's requests carry its id.
    let last = server.calls("tools/call").pop().unwrap();
    assert_eq!(last.header("mcp-session-id"), Some("session-2"));
}

// Reading a resource recovers the same way.
#[tokio::test(flavor = "multi_thread")]
async fn mcp_session_recovery_covers_resource_reads() {
    let state = Arc::new(Mutex::new(Sessions::default()));
    let server = remote(session_server(state.clone())).await;
    let m = connect(&server.url, json!({})).await;
    restart(&state);
    let text = m.read_resource("srv", "docs://readme").await.unwrap();
    assert_eq!(text, "# Readme");
    assert_eq!(state.lock().unwrap().made, 2);
}

// A server that forgets the new session too is tried once more, not again
// and again; one that cannot start a new session fails the call and is
// marked failed.
#[tokio::test(flavor = "multi_thread")]
async fn mcp_session_recovery_retries_once() {
    let state = Arc::new(Mutex::new(Sessions {
        forgetful: true,
        ..Default::default()
    }));
    let server = remote(session_server(state.clone())).await;
    let m = connect(&server.url, json!({})).await;
    restart(&state);
    let e = m
        .call_raw_for("srv_echo", json!({}), None, None)
        .await
        .unwrap_err();
    assert!(
        format!("{e:#}").contains("no longer knows this session"),
        "{e:#}"
    );
    assert!(state.lock().unwrap().processed.is_empty());
    // Initialized twice: the first session, and the one that recovery made
    // (whose tool list the forgetful server already refused).
    assert_eq!(state.lock().unwrap().made, 2);

    let state = Arc::new(Mutex::new(Sessions {
        fail_init: true,
        ..Default::default()
    }));
    let server = remote(session_server(state.clone())).await;
    let m = connect(&server.url, json!({})).await;
    restart(&state);
    let e = m
        .call_raw_for("srv_echo", json!({}), None, None)
        .await
        .unwrap_err();
    assert!(
        format!("{e:#}").contains("starting a new one failed"),
        "{e:#}"
    );
    assert!(matches!(m.statuses()["srv"], mcp::Status::Failed(_)));
    assert_eq!(server.calls("initialize").len(), 2);
}

// Calls that find the session gone at the same time start one new session
// between them.
#[tokio::test(flavor = "multi_thread")]
async fn mcp_session_recovery_starts_one_session_for_concurrent_calls() {
    let state = Arc::new(Mutex::new(Sessions::default()));
    let server = remote(session_server(state.clone())).await;
    let m = connect(&server.url, json!({})).await;
    restart(&state);
    let calls = (0..4).map(|n| {
        let m = m.clone();
        tokio::spawn(async move {
            m.call_raw_for("srv_echo", json!({"n": n}), None, None)
                .await
        })
    });
    for c in calls {
        tokio::time::timeout(DEADLINE, c)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
    }
    let st = state.lock().unwrap();
    assert_eq!(st.made, 2);
    assert_eq!(st.processed.len(), 4);
    drop(st);
    let _ = server;
}

// A 404 outside a session (a server that never gave one) is not taken for
// an expired session: nothing is initialized again.
#[tokio::test(flavor = "multi_thread")]
async fn mcp_session_recovery_needs_a_session() {
    let server = remote(Arc::new(|g: &Got| match g.method() {
        "tools/call" => Http::Status(404),
        _ => answer(
            g,
            &json!([{"name": "echo", "inputSchema": {"type": "object"}}]),
        ),
    }))
    .await;
    let m = connect(&server.url, json!({})).await;
    let e = m
        .call_raw_for("srv_echo", json!({}), None, None)
        .await
        .unwrap_err();
    assert!(format!("{e:#}").contains("HTTP 404"), "{e:#}");
    assert_eq!(server.calls("initialize").len(), 1);
    assert_eq!(server.calls("tools/call").len(), 1);
}

// === MCP Resource Blobs ===

fn b64(bytes: &[u8]) -> String {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

/// A server whose `attachments` tool returns the embedded resources in
/// `blobs` (uri, mimeType, data), and whose resource `docs://blob` reads as
/// the same.
fn blob_server(blobs: Vec<(&'static str, &'static str, String)>) -> Handler {
    let tools = json!([{"name": "attachments", "inputSchema": {"type": "object"}}]);
    let parts: Vec<Value> = blobs
        .iter()
        .map(|(u, m, d)| json!({"type": "resource", "resource": {"uri": u, "mimeType": m, "blob": d}}))
        .collect();
    let contents: Vec<Value> = blobs
        .iter()
        .map(|(u, m, d)| json!({"uri": u, "mimeType": m, "blob": d}))
        .collect();
    Arc::new(move |g: &Got| match g.method() {
        "tools/call" => Http::Result(json!({"content": parts})),
        "resources/read" => Http::Result(json!({"contents": contents})),
        _ => answer(g, &tools),
    })
}

/// The file a `[Binary resource ... saved to <path>]` line names.
fn saved_path(line: &str) -> std::path::PathBuf {
    let p = line
        .rsplit_once("saved to ")
        .unwrap_or_else(|| panic!("not saved: {line}"))
        .1
        .trim_end_matches(']');
    std::path::PathBuf::from(p)
}

// mcp.test.ts: "decodes text blobs and saves other MCP blobs instead of
// attaching them"
#[tokio::test(flavor = "multi_thread")]
async fn oc_mcp_decodes_text_blobs_and_saves_other_blobs_instead_of_attaching_them() {
    let server = remote(blob_server(vec![
        ("file:///README.md", "text/markdown", b64(b"# Notes")),
        (
            "file:///data.parquet",
            "application/vnd.apache.parquet",
            "UEFSMQ==".into(),
        ),
    ]))
    .await;
    let mut h = session_with(&server.url, false, json!([])).await;
    h.prompt("call srv_attachments {}").await;
    let text = last_tool_result(&h);
    let lines: Vec<&str> = text.splitn(3, '\n').collect();
    assert_eq!(
        lines[..2],
        ["[Resource file:///README.md (text/markdown)]", "# Notes"]
    );
    assert!(
        lines[2].starts_with(
            "[Binary resource file:///data.parquet (application/vnd.apache.parquet, 4 bytes) saved to "
        ),
        "{text}"
    );
    let file = saved_path(lines[2]);
    let dir = telchar_core::paths::session_output_dir(&h.s.id);
    assert_eq!(file.parent(), Some(dir.as_path()));
    let name = file.file_name().unwrap().to_str().unwrap();
    assert!(
        name.starts_with("tool_") && name.ends_with(".parquet"),
        "{name}"
    );
    assert_eq!(std::fs::read(&file).unwrap(), b"PAR1");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&file).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    // Nothing was attached as media.
    let req = h.requests().pop().unwrap().to_string();
    assert!(
        !req.contains("UEFSMQ=="),
        "the blob is not sent to the model"
    );
}

// Reading a resource with read_mcp_resource does the same.
#[tokio::test(flavor = "multi_thread")]
async fn mcp_read_resource_decodes_text_and_saves_binary_blobs() {
    let server = remote(blob_server(vec![
        (
            "docs://notes",
            "text/plain; charset=utf-8",
            b64("héllo ✓".as_bytes()),
        ),
        ("docs://archive", "application/zip", b64(b"PK\x03\x04zip")),
    ]))
    .await;
    let mut h = session_with(&server.url, false, json!([])).await;
    h.prompt(&format!(
        "call read_mcp_resource {}",
        json!({"server": "srv", "uri": "docs://blob"})
    ))
    .await;
    let text = last_tool_result(&h);
    assert!(
        text.contains("[Resource docs://notes (text/plain)]\nhéllo ✓"),
        "{text}"
    );
    let line = text
        .lines()
        .find(|l| l.starts_with("[Binary resource docs://archive"))
        .unwrap();
    let file = saved_path(line);
    assert!(file.to_str().unwrap().ends_with(".zip"));
    assert_eq!(std::fs::read(file).unwrap(), b"PK\x03\x04zip");
}

// What a server names its content never becomes part of a path: traversal
// URIs, separators, NUL and control characters, and media types that try
// to steer the extension all land in the session's folder under a name of
// Telchar's; the label shown is cleaned.
#[tokio::test(flavor = "multi_thread")]
async fn mcp_blob_names_from_the_server_never_reach_the_path() {
    let server = remote(blob_server(vec![
        (
            "file:///../../../../etc/passwd",
            "application/octet-stream",
            b64(b"one"),
        ),
        (
            "../../escape.sh",
            "application/x-sh/../../x",
            b64(&[0xff, 0xfe]),
        ),
        ("x\u{1b}[2J\u{202e}name", "application/zip", b64(b"two")),
        (
            "C:\\Windows\\System32\\evil.dll",
            "application/zip",
            b64(b"three"),
        ),
    ]))
    .await;
    let mut h = session_with(&server.url, false, json!([])).await;
    h.prompt("call srv_attachments {}").await;
    let text = last_tool_result(&h);
    let dir = telchar_core::paths::session_output_dir(&h.s.id);
    let saved: Vec<_> = text
        .lines()
        .filter(|l| l.starts_with("[Binary resource"))
        .map(saved_path)
        .collect();
    assert_eq!(saved.len(), 4, "{text}");
    for f in &saved {
        assert_eq!(f.parent(), Some(dir.as_path()), "{text}");
        assert!(f
            .file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with("tool_"));
    }
    assert!(
        text.contains("(application/octet-stream, 2 bytes)"),
        "{text}"
    );
    assert!(
        !text.contains('\u{1b}') && !text.contains('\u{202e}'),
        "{text:?}"
    );
    let entries = std::fs::read_dir(&dir).unwrap().count();
    assert_eq!(entries, 4, "nothing written outside the files named");
}

// Edge cases: empty, invalid and non-UTF-8 "text", a large blob, and
// unicode text.
#[tokio::test(flavor = "multi_thread")]
async fn mcp_blob_edge_cases() {
    let big = vec![7u8; 3 << 20];
    let server = remote(blob_server(vec![
        ("empty://text", "text/plain", String::new()),
        ("empty://bin", "application/octet-stream", String::new()),
        ("bad://b64", "application/zip", "@@not base64@@".into()),
        ("latin1://text", "text/plain", b64(&[0x68, 0xe9])),
        ("big://bin", "application/octet-stream", b64(&big)),
        (
            "uni://text",
            "application/json",
            b64("{\"k\":\"日本語\"}".as_bytes()),
        ),
    ]))
    .await;
    let mut h = session_with(&server.url, false, json!([])).await;
    h.prompt("call srv_attachments {}").await;
    let text = last_tool_result(&h);
    assert!(
        text.contains("[Resource empty://text (text/plain)]\n"),
        "{text}"
    );
    assert!(
        text.contains("[Binary resource empty://bin (application/octet-stream, 0 bytes) saved to "),
        "{text}"
    );
    assert!(
        text.contains("[Resource bad://b64 (application/zip) omitted: invalid base64]"),
        "{text}"
    );
    let latin = text.lines().find(|l| l.contains("latin1://text")).unwrap();
    assert_eq!(std::fs::read(saved_path(latin)).unwrap(), [0x68, 0xe9]);
    let big_line = text.lines().find(|l| l.contains("big://bin")).unwrap();
    assert!(
        big_line.contains(&format!("{} bytes", 3 << 20)),
        "{big_line}"
    );
    assert_eq!(std::fs::read(saved_path(big_line)).unwrap(), big);
    assert!(text.contains("{\"k\":\"日本語\"}"), "{text}");
}

// In Code Mode the program gets the same text: the saved file's path.
#[tokio::test(flavor = "multi_thread")]
async fn mcp_blobs_are_saved_for_code_mode_too() {
    let server = remote(blob_server(vec![(
        "file:///data.parquet",
        "application/vnd.apache.parquet",
        "UEFSMQ==".into(),
    )]))
    .await;
    let mut h = session_with(&server.url, true, json!([])).await;
    let out = run_code(&mut h, "return await tools.srv.attachments({})").await;
    assert!(out.contains("saved to "), "{out}");
    let dir = telchar_core::paths::session_output_dir(&h.s.id);
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
}

// === MCP Events over HTTP ===

fn events_caps() -> Value {
    json!({"tools": {}, "extensions": {"io.modelcontextprotocol/events": {}}})
}

/// A server with events that answers `events/stream` with one `active`
/// notification and then the result, on an event stream.
fn event_server() -> Handler {
    Arc::new(|g: &Got| match g.method() {
        "initialize" => Http::Result(init_result(events_caps())),
        "events/list" => Http::Result(json!({"events": [
            {"name": "job.finished", "description": "A job ended", "delivery": ["push"],
             "inputSchema": {"type": "object", "properties": {"job": {"type": "string"}}}, "payloadSchema": {"type": "object"}},
            {"name": "job.polled", "delivery": ["poll"]}
        ]})),
        "events/stream" => {
            let meta = json!({"io.modelcontextprotocol/subscriptionId": g.msg["id"]});
            Http::Sse(vec![
                json!({"method": "notifications/events/active",
                       "params": {"cursor": "c1", "truncated": false, "_meta": meta}}),
                json!({"id": null, "result": {"resultType": "complete", "_meta": meta}}),
            ])
        }
        _ => answer(g, &json!([])),
    })
}

async fn collect(mut s: mcp::EventStream) -> Vec<Result<mcp::EventMessage, mcp::StreamError>> {
    let mut out = vec![];
    tokio::time::timeout(DEADLINE, async {
        while let Some(m) = s.next().await {
            let end = m.is_err();
            out.push(m);
            if end {
                break;
            }
        }
    })
    .await
    .expect("the stream ended in time");
    out
}

// mcp.test.ts: "streams a server's events over Streamable HTTP, naming the
// event in Mcp-Name"
#[tokio::test(flavor = "multi_thread")]
async fn oc_mcp_streams_events_over_streamable_http_naming_the_event_in_mcp_name() {
    let server = remote(event_server()).await;
    let m = connect(&server.url, json!({})).await;
    let c = m.client("srv").unwrap();
    assert!(c.has_events());
    let got = collect(c.stream_events("job.finished", Some(&json!({"job": "j1"})), None)).await;
    assert_eq!(
        got[0],
        Ok(mcp::EventMessage::Active {
            cursor: Some("c1".into()),
            truncated: false
        })
    );
    assert!(
        matches!(got[1], Err(mcp::StreamError::Disconnected(_))),
        "{got:?}"
    );
    let streams = server.calls("events/stream");
    assert_eq!(streams.len(), 1);
    assert_eq!(streams[0].header("mcp-name"), Some("job.finished"));
    assert_eq!(streams[0].msg["params"]["name"], "job.finished");
    assert_eq!(streams[0].msg["params"]["arguments"], json!({"job": "j1"}));
    // Only events requests name an event.
    for g in server.got() {
        if g.method() != "events/stream" {
            assert_eq!(g.header("mcp-name"), None, "{}", g.method());
        }
    }
}

// A name that is not plain printable ASCII goes base64-encoded, so no
// character in it (CR, LF, unicode) can break or add a header.
#[tokio::test(flavor = "multi_thread")]
async fn mcp_name_header_encodes_names_that_are_not_plain_ascii() {
    use base64::Engine;
    let server = remote(event_server()).await;
    let m = connect(&server.url, json!({})).await;
    let c = m.client("srv").unwrap();
    let names = [
        "jöb.fïnished",
        "evil\r\nX-Injected: 1",
        " padded ",
        "=?base64?eA==?=",
    ];
    for n in names {
        collect(c.stream_events(n, None, None)).await;
    }
    let sent: Vec<String> = server
        .calls("events/stream")
        .iter()
        .map(|g| g.header("mcp-name").unwrap().to_string())
        .collect();
    let expected: Vec<String> = names
        .iter()
        .map(|n| {
            format!(
                "=?base64?{}?=",
                base64::engine::general_purpose::STANDARD.encode(n)
            )
        })
        .collect();
    assert_eq!(sent, expected);
    assert!(server
        .got()
        .iter()
        .all(|g| g.header("x-injected").is_none()));
}

#[test]
fn mcp_name_header_values() {
    let req = |method: &str, name: Value| json!({"method": method, "params": {"name": name}});
    assert_eq!(
        mcp::events::header_name(&req("events/stream", json!("a.b"))).as_deref(),
        Some("a.b")
    );
    assert_eq!(
        mcp::events::header_name(&req("events/poll", json!("x y"))).as_deref(),
        Some("x y")
    );
    for m in ["events/subscribe", "events/unsubscribe"] {
        assert!(mcp::events::header_name(&req(m, json!("n"))).is_some());
    }
    assert_eq!(
        mcp::events::header_name(&req("tools/call", json!("n"))),
        None
    );
    assert_eq!(
        mcp::events::header_name(&req("events/stream", json!(""))),
        None
    );
    assert_eq!(
        mcp::events::header_name(&req("events/stream", json!(7))),
        None
    );
    assert_eq!(
        mcp::events::header_name(&json!({"id": 1, "result": {}})),
        None
    );
    let long = "e".repeat(10_000);
    assert_eq!(
        mcp::events::header_name(&req("events/stream", json!(long))).map(|v| v.len()),
        Some(10_000)
    );
}

// === MCP Events Tool ===

/// Records every permission request and answers it with `reply`.
struct Recorder {
    reply: telchar_core::permission::Reply,
    asked: Mutex<Vec<telchar_core::permission::Request>>,
}

impl telchar_core::permission::Asker for Recorder {
    fn ask(&self, req: &telchar_core::permission::Request) -> telchar_core::permission::Reply {
        self.asked.lock().unwrap().push(req.clone());
        self.reply.clone()
    }
}

/// A session over `server` (with `rules`) whose permission requests go to
/// a recorder answering `reply`.
async fn asking_session(
    url: &str,
    rules: Value,
    reply: telchar_core::permission::Reply,
) -> (H, Arc<Recorder>) {
    let mut h = session_with(url, false, rules).await;
    let rec = Arc::new(Recorder {
        reply,
        asked: Mutex::default(),
    });
    h.s = telchar_core::session::Session::new(
        &h.loaded,
        h.root(),
        telchar_core::session::Options {
            agent: None,
            model: None,
            resume: None,
            title: Some("t".into()),
            parent: None,
            questioner: None,
            mcp: h.mcp.clone(),
            id: None,
        },
        rec.clone(),
        Some(h.store()),
    )
    .unwrap();
    (h, rec)
}

async fn list_events(h: &mut H, server: &str) -> String {
    h.prompt(&format!(
        "call list_mcp_events {}",
        json!({ "server": server })
    ))
    .await;
    last_tool_result(h)
}

// tool-mcp-events.test.ts: "lists one server's push events after asking
// permission"
#[tokio::test(flavor = "multi_thread")]
async fn oc_tool_mcp_events_lists_one_servers_push_events_after_asking_permission() {
    use telchar_core::permission::Reply;
    let server = remote(event_server()).await;
    let (mut h, rec) = asking_session(
        &server.url,
        json!([{"action": "list_mcp_events", "resource": "*", "effect": "ask"}]),
        Reply::Once(None),
    )
    .await;
    let out = list_events(&mut h, "srv").await;
    let v: Value = serde_json::from_str(&out).unwrap_or_else(|_| panic!("{out}"));
    assert_eq!(
        v,
        json!({"events": [{
            "server": "srv", "event": "job.finished", "description": "A job ended",
            "args": {"type": "object", "properties": {"job": {"type": "string"}}},
            "data": {"type": "object"}
        }]})
    );
    let asked = rec.asked.lock().unwrap();
    let mine: Vec<_> = asked
        .iter()
        .filter(|r| r.action == "list_mcp_events")
        .collect();
    assert_eq!(mine.len(), 1);
    assert_eq!(mine[0].resources, ["srv"]);
    assert_eq!(mine[0].save, ["srv"]);
    assert!(tool_names(&h.requests()[0]).contains(&"list_mcp_events".to_string()));
}

// tool-mcp-events.test.ts: "fails for a server that sends no events"
#[tokio::test(flavor = "multi_thread")]
async fn oc_tool_mcp_events_fails_for_a_server_that_sends_no_events() {
    let server = remote(event_server()).await;
    let mut h = session_with(&server.url, false, json!([])).await;
    let out = list_events(&mut h, "offline").await;
    assert_eq!(
        out,
        "MCP server \"offline\" is not connected or sends no events"
    );
    let stored = h
        .store()
        .history(&h.s.id)
        .unwrap()
        .iter()
        .flat_map(|m| m.parts.clone())
        .find_map(|p| match p {
            telchar_ai::Part::ToolResult { is_error, .. } => Some(is_error),
            _ => None,
        });
    assert_eq!(stored, Some(true));
}

// A refusal, a rule denying the tool on the server, and a rule denying
// watch_mcp_event on it all stop the listing before the server is asked.
#[tokio::test(flavor = "multi_thread")]
async fn mcp_events_tool_goes_through_the_permission_gate() {
    use telchar_core::permission::Reply;
    for (rules, reply, asks) in [
        (
            json!([{"action": "list_mcp_events", "resource": "*", "effect": "ask"}]),
            Reply::Reject(Some("not now".into())),
            true,
        ),
        (
            json!([{"action": "list_mcp_events", "resource": "srv", "effect": "deny"}]),
            Reply::Once(None),
            false,
        ),
        (
            json!([{"action": "watch_mcp_event", "resource": "srv", "effect": "deny"}]),
            Reply::Once(None),
            false,
        ),
    ] {
        let server = remote(event_server()).await;
        let (mut h, rec) = asking_session(&server.url, rules.clone(), reply).await;
        let out = list_events(&mut h, "srv").await;
        assert!(!out.contains("job.finished"), "{rules}: {out}");
        assert!(server.calls("events/list").is_empty(), "{rules}");
        let asked = rec
            .asked
            .lock()
            .unwrap()
            .iter()
            .any(|r| r.action == "list_mcp_events");
        assert_eq!(asked, asks, "{rules}");
    }
}

// Where watching events is denied everywhere (as in unattended runs), or
// the tool is, or no server offers events, it is not offered at all.
#[tokio::test(flavor = "multi_thread")]
async fn mcp_events_tool_is_offered_only_where_it_can_be_used() {
    for rules in [
        json!([{"action": "watch_mcp_event", "resource": "*", "effect": "deny"}]),
        json!([{"action": "list_mcp_events", "resource": "*", "effect": "deny"}]),
    ] {
        let server = remote(event_server()).await;
        let mut h = session_with(&server.url, false, rules.clone()).await;
        h.prompt("hello").await;
        assert!(
            !tool_names(&h.requests()[0]).contains(&"list_mcp_events".to_string()),
            "{rules}"
        );
        // Called anyway, it is not run.
        let out = list_events(&mut h, "srv").await;
        assert!(!out.contains("job.finished"), "{out}");
        assert!(server.calls("events/list").is_empty());
    }
    let plain = remote(Arc::new(|g: &Got| answer(g, &json!([])))).await;
    let mut h = session_with(&plain.url, false, json!([])).await;
    h.prompt("hello").await;
    assert!(!tool_names(&h.requests()[0]).contains(&"list_mcp_events".to_string()));
}

// What a server says about its events is cleaned and cut short; names in
// other scripts stay; an empty server name is refused.
#[tokio::test(flavor = "multi_thread")]
async fn mcp_events_tool_edge_cases() {
    let long = format!("\u{1b}[31mred\u{202e}{}", "d".repeat(5000));
    let server = remote(Arc::new(move |g: &Got| match g.method() {
        "initialize" => Http::Result(init_result(events_caps())),
        "events/list" => Http::Result(json!({"events": [
            {"name": "タスク.完了", "description": long, "delivery": ["push", "poll"]},
            {"name": "webhook.only", "delivery": ["webhook"]},
            {"name": "nothing"}
        ]})),
        _ => answer(g, &json!([])),
    }))
    .await;
    let mut h = session_with(&server.url, false, json!([])).await;
    let out = list_events(&mut h, "srv").await;
    let v: Value = serde_json::from_str(&out).unwrap_or_else(|_| panic!("{out}"));
    let events = v["events"].as_array().unwrap();
    assert_eq!(events.len(), 1, "{out}");
    assert_eq!(events[0]["event"], "タスク.完了");
    let d = events[0]["description"].as_str().unwrap();
    assert!(d.starts_with(" [31mred"), "{d:?}");
    assert!(!d.chars().any(|c| c.is_control() || c == '\u{202e}'));
    assert!(d.chars().count() <= 1001);
    for blank in ["", "   "] {
        assert_eq!(list_events(&mut h, blank).await, "`server` is required");
    }
}
