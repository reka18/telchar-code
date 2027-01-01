//! A response stream that breaks part way (#525), end to end through a
//! session and a scripted model, as Claude Code: after a finished tool
//! call the call runs and the turn carries on from its result, never
//! sending the request again; a call still arriving never runs; text alone
//! ends the turn with the error where a person reads it and is continued
//! where nobody does; a provider that keeps breaking can't loop.

mod scripted;

use scripted::*;
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use telchar_ai::{Part, Role};
use telchar_core::config::Loaded;
use telchar_core::permission::{Fixed, Reply};
use telchar_core::session::{Options, Session};

const INCOMPLETE: &str = "The response above may be incomplete.";

struct W {
    s: Session,
    script: Shared,
    seen: Arc<Mutex<Seen>>,
    dir: tempfile::TempDir,
}

impl W {
    fn push(&self, replies: impl IntoIterator<Item = String>) {
        self.script.lock().unwrap().replies.extend(replies);
    }
    fn requests(&self) -> Vec<Value> {
        self.script.lock().unwrap().log.clone()
    }
    async fn prompt(&mut self, text: &str) -> anyhow::Result<()> {
        let mut sink = Rec(self.seen.clone());
        self.s.prompt(text, &mut sink).await
    }
    fn notices(&self) -> Vec<String> {
        self.seen.lock().unwrap().notices.clone()
    }
    fn retries(&self) -> usize {
        self.seen.lock().unwrap().retries.len()
    }
    /// The tools that ran, by name.
    fn ran(&self) -> Vec<String> {
        self.seen
            .lock()
            .unwrap()
            .tools
            .iter()
            .map(|t| t.0.clone())
            .collect()
    }
    fn last_reply(&self) -> String {
        self.s
            .messages
            .iter()
            .rev()
            .find(|m| m.role == Role::Assistant)
            .map(|m| {
                m.parts
                    .iter()
                    .filter_map(|p| match p {
                        Part::Text(t) => Some(t.text.as_str()),
                        _ => None,
                    })
                    .collect()
            })
            .unwrap_or_default()
    }
}

struct How {
    protocol: &'static str,
    settings: Value,
    reply: Reply,
    parent: Option<String>,
    /// Top-level config added.
    extra: Value,
}

impl Default for How {
    fn default() -> Self {
        How {
            protocol: "anthropic-messages",
            settings: json!({}),
            reply: Reply::Once(None),
            parent: None,
            extra: json!({}),
        }
    }
}

async fn world(how: How) -> W {
    isolate();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    std::fs::write(root.join("a.txt"), "alpha").unwrap();
    std::fs::write(root.join("b.txt"), "beta").unwrap();
    let script: Shared = Arc::default();
    let base = model(script.clone()).await;
    let mut s = json!({"baseURL": base, "apiKey": "x"});
    for (k, v) in how.settings.as_object().unwrap() {
        s[k] = v.clone();
    }
    let mut config = json!({
        "model": "fake/m", "snapshots": false,
        "providers": {"fake": {"protocol": how.protocol, "local": false, "settings": s, "models": {}}},
    });
    for (k, v) in how.extra.as_object().unwrap() {
        config[k] = v.clone();
    }
    let config = serde_json::from_value(config).unwrap();
    let loaded = Loaded {
        config,
        files: vec![],
        root: root.clone(),
        ..Default::default()
    };
    let opts = Options {
        agent: None,
        model: None,
        resume: None,
        title: Some("Test".into()),
        parent: how.parent,
        id: None,
        questioner: None,
        mcp: None,
    };
    let mut s = Session::new(&loaded, root, opts, Arc::new(Fixed(how.reply)), None).unwrap();
    s.set_retry_scale(0.0001);
    W {
        s,
        script,
        seen: Arc::default(),
        dir,
    }
}

// ---- Replies -------------------------------------------------------------------

fn events(events: &[Value]) -> String {
    events.iter().map(|e| format!("data: {e}\n\n")).collect()
}

/// A stream that sends `body` and then drops the connection.
fn dropped(body: &str) -> String {
    format!(
        "HTTP/1.1 200 X\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len() + 4096
    )
}

/// A stream that sends `body` and then goes silent.
fn stalled(body: &str) -> String {
    format!(
        "HTTP/1.1 200 X\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}{HOLD}",
        body.len() + 4096
    )
}

fn whole(body: &str) -> String {
    http(200, "text/event-stream", body)
}

// Anthropic Messages.

fn start() -> Value {
    json!({"type": "message_start", "message": {"id": "msg", "usage": {"input_tokens": 3, "output_tokens": 0}}})
}

fn a_text(i: u64, t: &str, stop: bool) -> Vec<Value> {
    let mut v = vec![
        json!({"type": "content_block_start", "index": i, "content_block": {"type": "text", "text": ""}}),
        json!({"type": "content_block_delta", "index": i, "delta": {"type": "text_delta", "text": t}}),
    ];
    if stop {
        v.push(json!({"type": "content_block_stop", "index": i}));
    }
    v
}

fn a_read(i: u64, id: &str, path: &str, stop: bool) -> Vec<Value> {
    let mut v = vec![
        json!({"type": "content_block_start", "index": i, "content_block": {"type": "tool_use", "id": id, "name": "read", "input": {}}}),
        json!({"type": "content_block_delta", "index": i, "delta": {"type": "input_json_delta", "partial_json": json!({"path": path}).to_string()}}),
    ];
    if stop {
        v.push(json!({"type": "content_block_stop", "index": i}));
    }
    v
}

fn a_thinking(i: u64, t: &str, signature: Option<&str>) -> Vec<Value> {
    let mut v = vec![
        json!({"type": "content_block_start", "index": i, "content_block": {"type": "thinking", "thinking": ""}}),
        json!({"type": "content_block_delta", "index": i, "delta": {"type": "thinking_delta", "thinking": t}}),
    ];
    if let Some(s) = signature {
        v.push(json!({"type": "content_block_delta", "index": i, "delta": {"type": "signature_delta", "signature": s}}));
        v.push(json!({"type": "content_block_stop", "index": i}));
    }
    v
}

/// A whole Anthropic reply of `t`, with 7 output tokens.
fn a_answer(t: &str) -> String {
    let mut v = vec![start()];
    v.extend(a_text(0, t, true));
    v.push(json!({"type": "message_delta", "delta": {"stop_reason": "end_turn"}, "usage": {"output_tokens": 7}}));
    v.push(json!({"type": "message_stop"}));
    whole(&events(&v))
}

fn cat(parts: Vec<Vec<Value>>) -> String {
    let mut v = vec![start()];
    for p in parts {
        v.extend(p);
    }
    events(&v)
}

/// The blocks of the request's assistant and user messages after the
/// prompt: `(role, [(type, id)])`.
fn anthropic_turns(body: &Value) -> Vec<(String, Vec<(String, String)>)> {
    body["messages"].as_array().unwrap()[1..]
        .iter()
        .map(|m| {
            let blocks = m["content"]
                .as_array()
                .map(|c| {
                    c.iter()
                        .map(|b| {
                            let id = b["id"]
                                .as_str()
                                .or(b["tool_use_id"].as_str())
                                .or(b["signature"].as_str())
                                .unwrap_or("")
                                .to_string();
                            (b["type"].as_str().unwrap_or("").to_string(), id)
                        })
                        .collect()
                })
                .unwrap_or_default();
            (m["role"].as_str().unwrap().to_string(), blocks)
        })
        .collect()
}

fn pair(kind: &str, id: &str) -> (String, String) {
    (kind.to_string(), id.to_string())
}

// ---- Anthropic -----------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn a_drop_after_a_finished_call_runs_it_and_carries_on_from_its_result() {
    let mut w = world(How::default()).await;
    w.push([
        dropped(&cat(vec![
            a_text(0, "Reading.", true),
            a_read(1, "t1", "a.txt", true),
        ])),
        a_answer("a says alpha"),
    ]);
    w.prompt("read a").await.unwrap();
    let reqs = w.requests();
    assert_eq!(reqs.len(), 2, "never sent again, then the next step");
    assert_eq!(w.retries(), 0);
    assert_eq!(w.ran(), ["read"], "ran once");
    assert_eq!(w.last_reply(), "a says alpha");
    let n = w.notices();
    assert!(
        n.iter()
            .any(|n| n.starts_with("Connection lost mid-response") && n.ends_with(INCOMPLETE)),
        "{n:?}"
    );
    // The next request carries the kept call and its result.
    assert_eq!(
        anthropic_turns(&reqs[1]),
        [
            (
                "assistant".to_string(),
                vec![pair("text", ""), pair("tool_use", "t1")]
            ),
            ("user".to_string(), vec![pair("tool_result", "t1")]),
        ]
    );
    let result = &reqs[1]["messages"][2]["content"][0]["content"];
    assert!(result.to_string().contains("alpha"), "{result}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stall_after_a_finished_call_runs_it_and_carries_on() {
    let mut w = world(How {
        settings: json!({"chunkTimeout": 400}),
        ..Default::default()
    })
    .await;
    w.push([
        stalled(&cat(vec![a_read(0, "t1", "a.txt", true)])),
        a_answer("done"),
    ]);
    w.prompt("read a").await.unwrap();
    assert_eq!(w.requests().len(), 2);
    assert_eq!(w.ran(), ["read"]);
    let n = w.notices();
    assert!(
        n.iter().any(|n| n.contains("The response stopped arriving (nothing new for 400ms). The response above may be incomplete.")
            && n.contains("settings.chunkTimeout")),
        "{n:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn of_parallel_calls_only_the_finished_ones_run() {
    let mut w = world(How::default()).await;
    // The second call's arguments are whole JSON, but its block never
    // stopped.
    w.push([
        dropped(&cat(vec![
            a_read(0, "t1", "a.txt", true),
            a_read(1, "t2", "b.txt", false),
        ])),
        a_answer("one of two"),
    ]);
    w.prompt("read both").await.unwrap();
    assert_eq!(w.ran(), ["read"]);
    let reqs = w.requests();
    assert_eq!(
        anthropic_turns(&reqs[1]),
        [
            ("assistant".to_string(), vec![pair("tool_use", "t1")]),
            ("user".to_string(), vec![pair("tool_result", "t1")]),
        ],
        "no call without its result, none that never finished"
    );
    assert!(!reqs[1].to_string().contains("b.txt"));
}

#[tokio::test(flavor = "multi_thread")]
async fn thinking_cut_off_after_a_call_is_left_out_of_the_next_request() {
    let mut w = world(How::default()).await;
    w.push([
        dropped(&cat(vec![
            a_thinking(0, "first", Some("sig1")),
            a_read(1, "t1", "a.txt", true),
            a_thinking(2, "second, cut", None),
        ])),
        a_answer("ok"),
    ]);
    w.prompt("read a").await.unwrap();
    let reqs = w.requests();
    assert_eq!(
        anthropic_turns(&reqs[1]),
        [
            (
                "assistant".to_string(),
                vec![pair("thinking", "sig1"), pair("tool_use", "t1")]
            ),
            ("user".to_string(), vec![pair("tool_result", "t1")]),
        ]
    );
    assert!(!reqs[1].to_string().contains("second, cut"));
}

#[tokio::test(flavor = "multi_thread")]
async fn text_alone_ends_the_turn_with_the_error_where_a_person_reads_it() {
    let mut w = world(How::default()).await;
    w.push([
        dropped(&cat(vec![a_text(0, "The answer is 4", true)])),
        a_answer("never asked for"),
    ]);
    let e = w.prompt("2+2").await.unwrap_err().to_string();
    assert_eq!(w.requests().len(), 1, "never sent again");
    assert!(e.starts_with("Connection lost mid-response"), "{e}");
    assert!(e.ends_with(INCOMPLETE), "{e}");
    assert_eq!(w.last_reply(), "The answer is 4");
    // Not continued where a person reads it.
    let next = w.requests();
    assert!(next.iter().all(|r| !r
        .to_string()
        .contains(telchar_core::runner::CONTINUE_AFTER_CUT_OFF)));
}

#[tokio::test(flavor = "multi_thread")]
async fn text_alone_is_continued_where_nobody_reads_the_turn() {
    let mut w = world(How::default()).await;
    w.s.set_non_interactive(true);
    w.push([
        dropped(&cat(vec![a_text(0, "The answer", true)])),
        a_answer(" is 4"),
    ]);
    w.prompt("2+2").await.unwrap();
    let reqs = w.requests();
    assert_eq!(reqs.len(), 2);
    let last = reqs[1]["messages"]
        .as_array()
        .unwrap()
        .last()
        .unwrap()
        .clone();
    assert_eq!(last["role"], "user");
    assert!(
        last.to_string()
            .contains(telchar_core::runner::CONTINUE_AFTER_CUT_OFF),
        "{last}"
    );
    // The notice is for when the continuations are used up.
    assert!(w.notices().iter().all(|n| !n.contains(INCOMPLETE)));
    // The continuation is the engine's, not the user's.
    let hidden =
        w.s.messages
            .iter()
            .find(|m| telchar_core::runner::is_engine(m));
    assert!(hidden.is_some());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_subagent_continues_text_alone_in_any_session() {
    let mut w = world(How {
        parent: Some("parent".into()),
        ..Default::default()
    })
    .await;
    w.push([
        dropped(&cat(vec![a_text(0, "Found it", true)])),
        a_answer(" in a.txt"),
    ]);
    w.prompt("find it").await.unwrap();
    assert_eq!(w.requests().len(), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_provider_that_always_breaks_after_text_ends_after_three_continuations() {
    let mut w = world(How::default()).await;
    w.s.set_non_interactive(true);
    let broken = || dropped(&cat(vec![a_text(0, "again", true)]));
    w.push((0..6).map(|_| broken()));
    let e = w.prompt("go").await.unwrap_err().to_string();
    assert_eq!(w.requests().len(), 4, "three continuations, then the error");
    assert!(e.ends_with(INCOMPLETE), "{e}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_provider_that_always_breaks_after_a_call_ends_the_turn_and_never_loops() {
    let mut w = world(How::default()).await;
    let broken = || dropped(&cat(vec![a_read(0, "t1", "a.txt", true)]));
    w.push((0..6).map(|_| broken()));
    let e = w.prompt("go").await.unwrap_err().to_string();
    assert_eq!(w.requests().len(), 4);
    assert!(e.ends_with(INCOMPLETE), "{e}");
    // The first three responses' calls ran; the fourth's never did, and
    // the history still has a result for it.
    assert_eq!(w.ran().len(), 3);
    let calls =
        w.s.messages
            .iter()
            .flat_map(|m| m.parts.iter())
            .filter(|p| matches!(p, Part::ToolCall { .. }))
            .count();
    let results = results(&w.s);
    assert_eq!(calls, results.len(), "every call has its result");
    assert_eq!(
        results.last().unwrap().1,
        telchar_core::runner::TOOLS_INTERRUPTED
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_break_before_anything_completed_is_sent_again_from_the_prompt() {
    let mut w = world(How::default()).await;
    // Text started, nothing completed, no thinking: as Claude Code, the
    // request goes again; a call still arriving never ran.
    w.push([
        dropped(&cat(vec![a_text(0, "Half", false)])),
        dropped(&cat(vec![a_read(0, "t1", "a.txt", false)])),
        a_answer("whole"),
    ]);
    w.prompt("hi").await.unwrap();
    assert_eq!(w.requests().len(), 3);
    assert_eq!(w.retries(), 2);
    assert!(w.ran().is_empty());
    assert_eq!(w.last_reply(), "whole");
    assert_eq!(texts(&w.s), ["whole"], "the partial text was dropped");
}

#[tokio::test(flavor = "multi_thread")]
async fn text_started_after_finished_thinking_is_kept_and_never_sent_again() {
    let mut w = world(How::default()).await;
    w.push([
        dropped(&cat(vec![
            a_thinking(0, "plan", Some("sig1")),
            a_text(1, "The ans", false),
        ])),
        a_answer("never asked for"),
    ]);
    let e = w.prompt("hi").await.unwrap_err().to_string();
    assert_eq!(w.requests().len(), 1);
    assert!(e.ends_with(INCOMPLETE), "{e}");
    assert_eq!(w.last_reply(), "The ans");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_kept_call_still_asks_for_permission() {
    let mut w = world(How {
        reply: Reply::Reject(None),
        extra: json!({"permissions": [{"action": "shell", "resource": "*", "effect": "ask"}]}),
        ..Default::default()
    })
    .await;
    let shell = cat(vec![vec![
        json!({"type": "content_block_start", "index": 0, "content_block": {"type": "tool_use", "id": "t1", "name": "shell", "input": {}}}),
        json!({"type": "content_block_delta", "index": 0, "delta": {"type": "input_json_delta", "partial_json": "{\"command\":\"touch made\"}"}}),
        json!({"type": "content_block_stop", "index": 0}),
    ]]);
    w.push([dropped(&shell), a_answer("it was refused")]);
    let _ = w.prompt("make it").await;
    assert!(!w.dir.path().join("made").exists(), "refused, never run");
    let r = results(&w.s);
    assert_eq!(r.len(), 1);
    assert!(r[0].2, "a refusal: {r:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cut_off_response_counts_the_usage_reported_before_the_break() {
    let mut w = world(How::default()).await;
    w.push([
        dropped(&cat(vec![a_read(0, "t1", "a.txt", true)])),
        a_answer("done"),
    ]);
    w.prompt("read a").await.unwrap();
    // message_start's 3 input tokens, billed though the response broke,
    // and the finished response's 3 and 7.
    assert_eq!(w.s.usage.input, 6);
    assert_eq!(w.s.usage.output, 7);
}

/// An Anthropic response that gave its stop reason and then broke before
/// `message_stop`: dropped, or silent past a 400ms limit.
fn stopped_then(reason: &str, blocks: Vec<Vec<Value>>, stall: bool) -> String {
    let mut v = vec![start()];
    for b in blocks {
        v.extend(b);
    }
    v.push(json!({"type": "message_delta", "delta": {"stop_reason": reason}, "usage": {"output_tokens": 5}}));
    if stall {
        stalled(&events(&v))
    } else {
        dropped(&events(&v))
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_break_after_the_stop_reason_is_a_finished_response() {
    for stall in [false, true] {
        let how = || How {
            settings: json!({"chunkTimeout": 400}),
            ..Default::default()
        };
        // A normal stop: the answer, no error, no notice, no continuation.
        let mut w = world(how()).await;
        w.s.set_non_interactive(true);
        w.push([stopped_then(
            "end_turn",
            vec![a_text(0, "All of it.", true)],
            stall,
        )]);
        w.prompt("hi").await.unwrap();
        assert_eq!(w.requests().len(), 1, "stall={stall}");
        assert!(w.notices().iter().all(|n| !n.contains(INCOMPLETE)));
        assert_eq!(w.last_reply(), "All of it.");
        assert_eq!(w.s.usage.output, 5);

        // A tool-call stop: the call runs, with no error.
        let mut w = world(how()).await;
        w.push([
            stopped_then("tool_use", vec![a_read(0, "t1", "a.txt", true)], stall),
            a_answer("alpha"),
        ]);
        w.prompt("read a").await.unwrap();
        assert_eq!(w.ran(), ["read"]);
        assert!(w.notices().iter().all(|n| !n.contains(INCOMPLETE)));

        // A refusal: its calls never run, as on a proper end.
        let mut w = world(how()).await;
        w.push([stopped_then(
            "refusal",
            vec![a_read(0, "t1", "a.txt", true)],
            stall,
        )]);
        let e = w.prompt("read a").await.unwrap_err().to_string();
        assert!(w.ran().is_empty(), "stall={stall}");
        assert!(!e.contains(INCOMPLETE), "{e}");
        assert_eq!(w.requests().len(), 1);

        // A length stop gets the output limit's own continuation.
        let mut w = world(how()).await;
        w.push([
            stopped_then("max_tokens", vec![a_text(0, "Part one", true)], stall),
            a_answer("part two"),
        ]);
        w.prompt("write").await.unwrap();
        let reqs = w.requests();
        assert_eq!(reqs.len(), 2);
        assert!(reqs[1]
            .to_string()
            .contains(telchar_core::runner::CONTINUE_AFTER_OUTPUT_LIMIT));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn cut_off_text_is_not_continued_past_the_step_limit() {
    let mut w = world(How::default()).await;
    w.s.set_non_interactive(true);
    // The one step allowed is the last: it answers in text, and isn't
    // continued when it breaks.
    w.s.set_max_steps(Some(1));
    w.push([
        dropped(&cat(vec![a_text(0, "Summary so f", true)])),
        a_answer("never asked for"),
    ]);
    let e = w.prompt("go").await.unwrap_err().to_string();
    assert_eq!(w.requests().len(), 1);
    assert!(e.ends_with(INCOMPLETE), "{e}");
}

// ---- OpenAI Chat Completions -------------------------------------------------

fn chat_call(i: u64, id: &str, path: &str) -> Value {
    json!({"choices": [{"delta": {"tool_calls": [{"index": i, "id": id, "type": "function", "function": {"name": "read", "arguments": json!({"path": path}).to_string()}}]}}]})
}

#[tokio::test(flavor = "multi_thread")]
async fn chat_calls_run_once_the_finish_reason_came_though_the_stream_then_dropped() {
    let mut w = world(How {
        protocol: "openai-chat",
        ..Default::default()
    })
    .await;
    w.push([
        dropped(&events(&[
            chat_call(0, "c1", "a.txt"),
            json!({"choices": [{"delta": {}, "finish_reason": "tool_calls"}]}),
        ])),
        text("alpha"),
    ]);
    w.prompt("read a").await.unwrap();
    assert_eq!(w.requests().len(), 2);
    assert_eq!(w.ran(), ["read"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn chat_calls_before_the_finish_reason_never_run_even_when_they_parse() {
    let mut w = world(How {
        protocol: "openai-chat",
        ..Default::default()
    })
    .await;
    w.push([
        dropped(&events(&[chat_call(0, "c1", "a.txt")])),
        text("fine"),
    ]);
    w.prompt("read a").await.unwrap();
    assert!(w.ran().is_empty());
    // Nothing of it was kept or run: sent again, as before.
    assert_eq!(w.requests().len(), 2);
    assert_eq!(w.retries(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn chat_arguments_after_the_finish_reason_never_run() {
    let mut w = world(How {
        protocol: "openai-chat",
        ..Default::default()
    })
    .await;
    let cut = json!({"choices": [{"delta": {"tool_calls": [{"index": 0, "id": "c1", "type": "function", "function": {"name": "read", "arguments": "{\"path\":"}}]}}]});
    let late = json!({"choices": [{"delta": {"tool_calls": [{"index": 0, "function": {"arguments": "\"a.txt\"}"}}]}}]});
    w.push([
        whole(&events(&[
            cut,
            json!({"choices": [{"delta": {}, "finish_reason": "tool_calls"}]}),
            late,
        ])),
        text("never asked for"),
    ]);
    let e = w.prompt("read a").await.unwrap_err().to_string();
    assert!(w.ran().is_empty());
    assert_eq!(
        w.requests().len(),
        1,
        "not a broken connection, not retried"
    );
    assert!(e.contains("after the finish reason"), "{e}");
    assert!(!e.contains(INCOMPLETE), "{e}");
    assert!(w
        .s
        .messages
        .iter()
        .all(|m| !m.parts.iter().any(|p| matches!(p, Part::ToolCall { .. }))));
}

// ---- OpenAI Responses --------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn responses_a_done_call_runs_and_one_still_arriving_never_does() {
    let mut w = world(How {
        protocol: "openai-responses",
        ..Default::default()
    })
    .await;
    let call = |index: u64, item: &str, call: &str, path: &str, done: bool| {
        let args = json!({"path": path}).to_string();
        let mut v = vec![
            json!({"type": "response.output_item.added", "output_index": index, "item": {"type": "function_call", "id": item, "call_id": call, "name": "read", "arguments": ""}}),
            json!({"type": "response.function_call_arguments.delta", "output_index": index, "item_id": item, "delta": args}),
        ];
        if done {
            v.push(json!({"type": "response.output_item.done", "output_index": index, "item": {"type": "function_call", "id": item, "call_id": call, "name": "read", "arguments": args}}));
        }
        v
    };
    let mut first = vec![json!({"type": "response.created", "response": {"id": "resp_1"}})];
    first.extend(call(0, "fc_1", "c1", "a.txt", true));
    first.extend(call(1, "fc_2", "c2", "b.txt", false));
    let answer = events(&[
        json!({"type": "response.created", "response": {"id": "resp_2"}}),
        json!({"type": "response.output_item.added", "output_index": 0, "item": {"type": "message", "id": "msg_1"}}),
        json!({"type": "response.output_text.delta", "output_index": 0, "item_id": "msg_1", "delta": "alpha"}),
        json!({"type": "response.completed", "response": {"id": "resp_2", "usage": {"input_tokens": 1, "output_tokens": 1}}}),
    ]);
    w.push([dropped(&events(&first)), whole(&answer)]);
    w.prompt("read both").await.unwrap();
    assert_eq!(w.ran(), ["read"]);
    let reqs = w.requests();
    assert_eq!(reqs.len(), 2);
    let input = reqs[1]["input"].to_string();
    assert!(input.contains("\"c1\""), "{input}");
    assert!(!input.contains("\"c2\""), "{input}");
    assert!(input.contains("function_call_output"), "{input}");
}

// ---- Google Gemini -----------------------------------------------------------

fn gem(part: Value) -> Value {
    json!({"candidates": [{"content": {"role": "model", "parts": [part]}}]})
}

fn gem_answer(t: &str) -> String {
    whole(&events(&[
        json!({"candidates": [{"content": {"role": "model", "parts": [{"text": t}]}, "finishReason": "STOP"}]}),
    ]))
}

#[tokio::test(flavor = "multi_thread")]
async fn gemini_a_function_call_then_a_drop_runs_it() {
    let mut w = world(How {
        protocol: "google-gemini",
        ..Default::default()
    })
    .await;
    w.push([
        dropped(&events(&[gem(
            json!({"functionCall": {"name": "read", "args": {"path": "a.txt"}}}),
        )])),
        gem_answer("alpha"),
    ]);
    w.prompt("read a").await.unwrap();
    assert_eq!(w.requests().len(), 2);
    assert_eq!(w.ran(), ["read"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn gemini_calls_a_failing_finish_rejected_never_run() {
    let mut w = world(How {
        protocol: "google-gemini",
        ..Default::default()
    })
    .await;
    w.push([
        whole(&events(&[
            gem(json!({"functionCall": {"name": "read", "args": {"path": "a.txt"}}})),
            json!({"candidates": [{"content": {"role": "model", "parts": []}, "finishReason": "TOO_MANY_TOOL_CALLS"}]}),
        ])),
        gem_answer("fine"),
    ]);
    let _ = w.prompt("read a").await;
    assert!(w.ran().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_subagent_that_keeps_breaking_reports_what_it_said_marked_incomplete() {
    let mut w = world(How::default()).await;
    let spawn = {
        let mut v = vec![start()];
        v.extend([
            json!({"type": "content_block_start", "index": 0, "content_block": {"type": "tool_use", "id": "s1", "name": "subagent", "input": {}}}),
            json!({"type": "content_block_delta", "index": 0, "delta": {"type": "input_json_delta", "partial_json": json!({"agent": "general", "description": "Look", "prompt": "look around"}).to_string()}}),
            json!({"type": "content_block_stop", "index": 0}),
            json!({"type": "message_delta", "delta": {"stop_reason": "tool_use"}, "usage": {"output_tokens": 3}}),
            json!({"type": "message_stop"}),
        ]);
        whole(&events(&v))
    };
    let broken = || dropped(&cat(vec![a_text(0, "Found half", true)]));
    w.push([spawn, broken(), broken(), broken(), broken()]);
    w.push([a_answer("parent done")]);
    w.prompt("delegate").await.unwrap();
    // The child: its first response and three continuations.
    assert_eq!(w.requests().len(), 6);
    let r = results(&w.s);
    let (_, out, is_error) = r.iter().find(|(id, _, _)| id == "s1").unwrap();
    // Returned, not failed, as Claude Code's Agent tool returns a
    // foreground subagent's partial output.
    assert!(!*is_error, "{out}");
    assert!(
        out.contains(telchar_core::tool::subagent::CUT_OFF_LINE),
        "{out}"
    );
    assert!(out.contains("Found half"), "{out}");
    assert!(out.contains(INCOMPLETE), "{out}");
    assert_eq!(w.last_reply(), "parent done");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_headless_agents_session_continues_text_alone_too() {
    let mut w = world(How::default()).await;
    w.s.set_unattended(true);
    w.push([
        dropped(&cat(vec![a_text(0, "Half", true)])),
        a_answer(" and the rest"),
    ]);
    w.prompt("go").await.unwrap();
    assert_eq!(w.requests().len(), 2);
    assert_eq!(w.last_reply(), " and the rest");
}
