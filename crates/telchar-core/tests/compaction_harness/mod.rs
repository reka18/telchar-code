//! A scripted OpenAI Chat model for the compaction ports: main replies
//! report the prompt sizes a test sets, summary requests can be rejected
//! as too long or held back, and every request body is logged.

#![allow(dead_code)]

use serde_json::{json, Value};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use telchar_core::config::{Config, Loaded};
use telchar_core::permission::{Fixed, Reply};
use telchar_core::session::{Options, Session, Sink};
use telchar_core::title;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Kind {
    Title,
    Summary,
    Main,
    /// A provider compaction (trigger or endpoint).
    Native,
}

/// A main reply: its text, reasoning, and the prompt tokens it reports.
#[derive(Debug, Clone, Default)]
pub struct MainReply {
    pub text: String,
    pub reasoning: String,
    pub prompt_tokens: u64,
    pub cache_read: u64,
    /// A tool call (id, name, input) instead of the text (Chat only).
    pub call: Option<(String, String, Value)>,
    /// More calls in the same step, after `call`.
    pub more: Vec<(String, String, Value)>,
}

/// A main reply calling tool `name` with `input`.
pub fn call_reply(id: &str, name: &str, input: Value, prompt_tokens: u64) -> MainReply {
    MainReply {
        prompt_tokens,
        call: Some((id.into(), name.into(), input)),
        ..Default::default()
    }
}

/// A main reply calling each of `calls` (id, name, input) in one step.
pub fn calls_reply(calls: &[(&str, &str, Value)], prompt_tokens: u64) -> MainReply {
    let mut calls = calls
        .iter()
        .map(|(id, name, input)| (id.to_string(), name.to_string(), input.clone()));
    MainReply {
        prompt_tokens,
        call: calls.next(),
        more: calls.collect(),
        ..Default::default()
    }
}

/// A Chat stream calling each of `calls` (id, name, input).
fn call_stream(calls: &[&(String, String, Value)], prompt: u64) -> String {
    let mut events: Vec<Value> = calls
        .iter()
        .enumerate()
        .map(|(i, (id, name, input))| {
            json!({"choices": [{"delta": {"tool_calls": [{"index": i, "id": id, "type": "function",
                "function": {"name": name, "arguments": input.to_string()}}]}}]})
        })
        .collect();
    events.push(json!({"choices": [{"delta": {}, "finish_reason": "tool_calls"}]}));
    if prompt > 0 {
        events.push(
            json!({"choices": [], "usage": {"prompt_tokens": prompt, "completion_tokens": 1}}),
        );
    }
    let mut body = String::new();
    for e in &events {
        body.push_str(&format!("data: {e}\n\n"));
    }
    body.push_str("data: [DONE]\n\n");
    format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len())
}

pub fn reply(text: &str, prompt_tokens: u64) -> MainReply {
    MainReply {
        text: text.into(),
        prompt_tokens,
        ..Default::default()
    }
}

/// Which summary requests to reject as too long.
pub type Rejector = Box<dyn Fn(&Value) -> bool + Send>;

#[derive(Default)]
pub struct Script {
    pub main: VecDeque<MainReply>,
    pub summaries: VecDeque<String>,
    /// Summary requests this rejects as too long.
    pub reject: Option<Rejector>,
    /// Summary requests wait for a permit here, when set.
    pub hold: Option<Arc<tokio::sync::Semaphore>>,
    /// Summary requests this fails with a server error.
    pub fail_summaries: usize,
    /// Main requests this rejects as too long first.
    pub overflow: usize,
    /// Native compactions this fails (400), rate-limits (429, then
    /// succeeds), or rejects as too long.
    pub native_fail: usize,
    pub native_flaky: usize,
    pub native_overflow: bool,
    /// Native compactions wait for a permit here, when set.
    pub native_hold: Option<Arc<tokio::sync::Semaphore>>,
    /// `/compact` returns the request's user messages, in order, before
    /// its checkpoint (as OpenAI's endpoint does), with these left out,
    /// instead of its fixed "endpoint retained" item.
    pub endpoint_echo: Option<Vec<String>>,
    pub log: Vec<(Kind, Value)>,
}

pub type Shared = Arc<Mutex<Script>>;

/// The user messages of a Responses request's input, as `/compact`
/// returns them, but the first with each text in `left_out`.
fn echoed_users(body: &Value, left_out: &[String]) -> Vec<Value> {
    let mut left_out = left_out.to_vec();
    body["input"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|i| i["role"] == "user")
        .filter_map(|i| {
            let content: Vec<Value> = i["content"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|c| c["text"].as_str())
                .map(|t| json!({"type": "input_text", "text": t}))
                .collect();
            let text: String = content.iter().filter_map(|c| c["text"].as_str()).collect();
            if let Some(i) = left_out.iter().position(|t| *t == text) {
                left_out.remove(i);
                return None;
            }
            (!content.is_empty())
                .then(|| json!({"type": "message", "role": "user", "content": content}))
        })
        .collect()
}

pub fn is_summary(body: &Value) -> bool {
    body.to_string()
        .contains("Do not continue the task or call tools.")
}

/// The protocol a request speaks, from its path.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Wire {
    Chat,
    Responses,
    Anthropic,
}

/// A streamed reply in `wire`'s format: reasoning, text, prompt tokens.
fn stream(wire: Wire, reasoning: &str, text: &str, prompt: u64, cached: u64) -> String {
    let events: Vec<Value> = match wire {
        Wire::Chat => {
            let mut c = Vec::new();
            if !reasoning.is_empty() {
                c.push(json!({"choices": [{"delta": {"reasoning_content": reasoning}}]}));
            }
            c.push(json!({"choices": [{"delta": {"content": text}, "finish_reason": "stop"}]}));
            if prompt > 0 {
                c.push(
                    json!({"choices": [], "usage": {"prompt_tokens": prompt, "completion_tokens": 1,
                    "prompt_tokens_details": {"cached_tokens": cached}}}),
                );
            }
            c
        }
        Wire::Responses => vec![
            json!({"type": "response.output_item.added", "output_index": 0,
                "item": {"type": "message", "id": "m", "role": "assistant", "content": []}}),
            json!({"type": "response.output_text.delta", "item_id": "m", "output_index": 0, "delta": text}),
            json!({"type": "response.completed", "response": {"usage": {"input_tokens": prompt, "output_tokens": 1,
                "input_tokens_details": {"cached_tokens": cached}}}}),
        ],
        Wire::Anthropic => vec![
            json!({"type": "message_start", "message": {"usage": {"input_tokens": prompt}}}),
            json!({"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}}),
            json!({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": text}}),
            json!({"type": "content_block_stop", "index": 0}),
            json!({"type": "message_delta", "delta": {"stop_reason": "end_turn"}, "usage": {"output_tokens": 1}}),
            json!({"type": "message_stop"}),
        ],
    };
    let mut body = String::new();
    for e in &events {
        if let Some(t) = e["type"].as_str().filter(|_| wire == Wire::Anthropic) {
            body.push_str(&format!("event: {t}\n"));
        }
        body.push_str(&format!("data: {e}\n\n"));
    }
    if wire == Wire::Chat {
        body.push_str("data: [DONE]\n\n");
    }
    format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len())
}

async fn read_body(s: &mut tokio::net::TcpStream) -> Option<(String, Value)> {
    let mut buf = Vec::new();
    let mut tmp = [0u8; 65536];
    loop {
        let n = s.read(&mut tmp).await.ok()?;
        if n == 0 {
            return None;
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
                let line = text.lines().next().unwrap_or_default().to_string();
                return Some((line, serde_json::from_slice(&buf[i + 4..i + 4 + len]).ok()?));
            }
        }
    }
}

fn error(status: u16, message: &str) -> String {
    let b = json!({"error": {"message": message, "type": "invalid_request_error"}}).to_string();
    format!("HTTP/1.1 {status} Error\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{b}", b.len())
}

pub async fn model(script: Shared) -> String {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let Ok((mut s, _)) = l.accept().await else {
                return;
            };
            let script = script.clone();
            tokio::spawn(async move {
                let Some((line, body)) = read_body(&mut s).await else {
                    return;
                };
                let wire = if line.contains("/responses") {
                    Wire::Responses
                } else if line.contains("/messages") {
                    Wire::Anthropic
                } else {
                    Wire::Chat
                };
                let system = body["messages"][0]["content"]
                    .as_str()
                    .unwrap_or_default()
                    .to_string();
                let kind = if line.contains("/compact ")
                    || body.to_string().contains("compaction_trigger")
                {
                    Kind::Native
                } else if system == title::SYSTEM {
                    Kind::Title
                } else if is_summary(&body) {
                    Kind::Summary
                } else {
                    Kind::Main
                };
                let hold = {
                    let mut sc = script.lock().unwrap();
                    sc.log.push((kind, body.clone()));
                    match kind {
                        Kind::Summary => sc.hold.clone(),
                        Kind::Native => sc.native_hold.clone(),
                        _ => None,
                    }
                };
                if let Some(h) = hold {
                    let _permit = h.acquire().await.unwrap();
                }
                let resp = {
                    let mut sc = script.lock().unwrap();
                    let natives = sc.log.iter().filter(|(k, _)| *k == Kind::Native).count();
                    match kind {
                        Kind::Native if sc.native_fail > 0 => {
                            sc.native_fail -= 1;
                            error(400, "fixture failure")
                        }
                        Kind::Native if sc.native_flaky > 0 => {
                            sc.native_flaky -= 1;
                            let b = json!({"error": {"message": "fixture rate limit", "type": "rate_limit_error"}}).to_string();
                            format!("HTTP/1.1 429 Error\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{b}", b.len())
                        }
                        Kind::Native if sc.native_overflow => {
                            error(400, "Your input exceeds the context window of this model")
                        }
                        Kind::Native if line.contains("/compact ") => {
                            let users = match &sc.endpoint_echo {
                                Some(left_out) => echoed_users(&body, left_out),
                                None => vec![
                                    json!({"type": "message", "role": "user", "content": [{"type": "input_text", "text": "endpoint retained"}]}),
                                ],
                            };
                            let mut output = users;
                            output.push(json!({"type": "compaction", "id": format!("cmp_{natives}"), "encrypted_content": format!("encrypted_{natives}")}));
                            let b = json!({"id": "compact_endpoint", "object": "response.compaction", "output": output,
                                "usage": {"input_tokens": 20, "output_tokens": 4, "total_tokens": 24}}).to_string();
                            format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{b}", b.len())
                        }
                        Kind::Native => {
                            let e = json!({"type": "response.completed", "response": {"id": format!("resp_{natives}"), "status": "completed",
                                "output": [{"type": "compaction", "id": format!("cmp_{natives}"), "encrypted_content": format!("encrypted_{natives}")}],
                                "usage": {"input_tokens": 20, "output_tokens": 4, "total_tokens": 24}}});
                            let b = format!("data: {e}\n\n");
                            format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{b}", b.len())
                        }
                        Kind::Title => stream(wire, "", "Title", 0, 0),
                        Kind::Summary if sc.reject.as_ref().is_some_and(|r| r(&body)) => {
                            error(400, "This model's maximum context length is 32768 tokens")
                        }
                        Kind::Summary if sc.fail_summaries > 0 => {
                            sc.fail_summaries -= 1;
                            error(401, "summary unavailable")
                        }
                        Kind::Summary => {
                            let text = sc
                                .summaries
                                .pop_front()
                                .unwrap_or_else(|| "## Objective\n- manual summary".into());
                            stream(wire, "", &text, 15, 3)
                        }
                        Kind::Main if sc.overflow > 0 => {
                            sc.overflow -= 1;
                            error(400, "This model's maximum context length is 32768 tokens")
                        }
                        Kind::Main => {
                            let r = sc.main.pop_front().unwrap_or_else(|| reply("ok", 0));
                            match &r.call {
                                Some(first) if wire == Wire::Chat => {
                                    let calls: Vec<_> =
                                        std::iter::once(first).chain(&r.more).collect();
                                    call_stream(&calls, r.prompt_tokens)
                                }
                                _ => stream(
                                    wire,
                                    &r.reasoning,
                                    &r.text,
                                    r.prompt_tokens,
                                    r.cache_read,
                                ),
                            }
                        }
                    }
                };
                let _ = s.write_all(resp.as_bytes()).await;
            });
        }
    });
    format!("http://{addr}/v1")
}

pub struct Quiet;
impl Sink for Quiet {
    fn text(&mut self, _: &str) {}
}

/// A session on the scripted model, with the model's window and output
/// limit, and `extra` merged into the config.
pub async fn session(
    context: u64,
    output: u32,
    extra: Value,
) -> (Session, Shared, tempfile::TempDir) {
    session_on("openai-chat", "m", context, output, extra).await
}

/// [`session`] on another protocol and model id.
pub async fn session_on(
    protocol: &str,
    id: &str,
    context: u64,
    output: u32,
    extra: Value,
) -> (Session, Shared, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let script: Shared = Arc::default();
    let base = model(script.clone()).await;
    let l = loaded(dir.path(), &base, protocol, id, context, output, extra);
    (open(&l, dir.path(), None, None), script, dir)
}

/// The config of a session on the scripted model at `base`.
pub fn loaded(
    dir: &std::path::Path,
    base: &str,
    protocol: &str,
    id: &str,
    context: u64,
    output: u32,
    extra: Value,
) -> Loaded {
    // The scripted model stands in for a hosted provider, as in OpenCode's
    // tests, though it listens on loopback; a local server's timing is
    // tested in `local_server.rs`.
    let mut v = json!({
        "model": format!("fake/{id}"), "snapshots": false,
        "providers": {"fake": {"protocol": protocol, "local": false,
            "settings": {"baseURL": base, "apiKey": "x"},
            "models": {id: {"limit": {"context": context, "output": output}}}}},
    });
    merge(&mut v, &extra);
    Loaded {
        config: serde_json::from_value::<Config>(v).unwrap(),
        files: vec![],
        root: dir.to_path_buf(),
        ..Default::default()
    }
}

/// A session with `l`, stored in `store` (continuing `resume`) when given.
pub fn open(
    l: &Loaded,
    dir: &std::path::Path,
    store: Option<telchar_core::store::Store>,
    resume: Option<String>,
) -> Session {
    let opts = Options {
        agent: None,
        model: None,
        resume,
        title: Some("t".into()),
        parent: None,
        id: None,
        questioner: None,
        mcp: None,
    };
    let mut s = Session::new(
        l,
        dir.to_path_buf(),
        opts,
        Arc::new(Fixed(Reply::Reject(None))),
        store,
    )
    .unwrap();
    s.set_retry_scale(0.0);
    s
}

pub fn requests(script: &Shared, kind: Kind) -> Vec<Value> {
    script
        .lock()
        .unwrap()
        .log
        .iter()
        .filter(|(k, _)| *k == kind)
        .map(|(_, b)| b.clone())
        .collect()
}

pub fn push(script: &Shared, replies: impl IntoIterator<Item = MainReply>) {
    script.lock().unwrap().main.extend(replies);
}

/// Text of `tokens` estimated tokens (four characters each).
pub fn token_text(tokens: u64) -> String {
    "text".repeat(tokens as usize)
}

/// Wait until `done` holds. The limit only stops a broken test from
/// hanging: it is far above what a loaded CI machine needs (five seconds
/// once ran out on one).
pub async fn until(mut done: impl FnMut() -> bool) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while !done() {
        assert!(std::time::Instant::now() < deadline, "timed out");
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
}

/// Wait until `n` summary requests were made and answered.
pub async fn summaries(script: &Shared, n: usize) {
    until(|| requests(script, Kind::Summary).len() >= n).await;
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
}

/// Merge `extra` into `v`, object by object.
fn merge(v: &mut Value, extra: &Value) {
    match (v, extra) {
        (Value::Object(a), Value::Object(b)) => {
            for (k, x) in b {
                merge(a.entry(k.clone()).or_insert(Value::Null), x);
            }
        }
        (v, x) => *v = x.clone(),
    }
}
