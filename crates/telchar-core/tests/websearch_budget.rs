//! D89: a turn runs at most `websearch.maxPerTurn` web searches (5 by
//! default), the provider's and the `websearch` tool's together, shared
//! with the turn's subagents. Past the budget the local tool refuses unrun,
//! the provider's search leaves the request, and the model is told to
//! answer with what it found; the user's next message starts afresh. The
//! provider is a scripted Anthropic Messages endpoint, and the SearXNG
//! backend a local one on the same server.

mod media_harness;

use media_harness::*;
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use telchar_core::config::{Config, Loaded};
use telchar_core::permission::{Fixed, Reply};
use telchar_core::session::{Options, Session, Sink};

struct Quiet;
impl Sink for Quiet {
    fn text(&mut self, _: &str) {}
}

const LIMIT: &str = "Web search limit reached";

fn sse(events: &[Value]) -> Vec<u8> {
    events
        .iter()
        .map(|e| format!("event: {}\ndata: {e}\n\n", e["type"].as_str().unwrap()))
        .collect::<String>()
        .into_bytes()
}

fn start() -> Value {
    json!({"type": "message_start", "message": {"id": "msg_1", "type": "message", "role": "assistant",
        "content": [], "model": "m", "usage": {"input_tokens": 1, "output_tokens": 1}}})
}

fn stop(reason: &str) -> Vec<Value> {
    vec![
        json!({"type": "message_delta", "delta": {"stop_reason": reason}, "usage": {"output_tokens": 5}}),
        json!({"type": "message_stop"}),
    ]
}

/// A provider-run web search at block `i` (call), `i + 1` (result).
fn hosted_search(i: usize, id: &str) -> Vec<Value> {
    vec![
        json!({"type": "content_block_start", "index": i, "content_block": {"type": "server_tool_use", "id": id, "name": "web_search", "input": {}}}),
        json!({"type": "content_block_delta", "index": i, "delta": {"type": "input_json_delta", "partial_json": "{\"query\": \"q\"}"}}),
        json!({"type": "content_block_stop", "index": i}),
        json!({"type": "content_block_start", "index": i + 1, "content_block": {"type": "web_search_tool_result", "tool_use_id": id,
            "content": [{"type": "web_search_result", "title": "T", "url": "https://example.com", "encrypted_content": "enc"}]}}),
        json!({"type": "content_block_stop", "index": i + 1}),
    ]
}

/// A client tool call at block `i`.
fn tool_use(i: usize, id: &str, name: &str, input: Value) -> Vec<Value> {
    vec![
        json!({"type": "content_block_start", "index": i, "content_block": {"type": "tool_use", "id": id, "name": name, "input": {}}}),
        json!({"type": "content_block_delta", "index": i, "delta": {"type": "input_json_delta", "partial_json": input.to_string()}}),
        json!({"type": "content_block_stop", "index": i}),
    ]
}

fn reply(blocks: Vec<Vec<Value>>, reason: &str) -> Vec<u8> {
    let mut e = vec![start()];
    e.extend(blocks.into_iter().flatten());
    e.extend(stop(reason));
    sse(&e)
}

fn text_reply() -> Vec<u8> {
    reply(
        vec![vec![
            json!({"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}}),
            json!({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": "done"}}),
            json!({"type": "content_block_stop", "index": 0}),
        ]],
        "end_turn",
    )
}

struct H {
    s: Session,
    /// The model requests, in order.
    log: Arc<Mutex<Vec<Value>>>,
    /// Searches the local SearXNG answered.
    searx: Arc<AtomicUsize>,
    _dir: tempfile::TempDir,
}

/// A session over an Anthropic model whose `hostedTools` is `hosted`, with
/// `websearch` set to `websearch` (its `url`, when given as `"SEARX"`,
/// points at the local SearXNG); each model request gets the next of
/// `replies`, then plain text.
async fn harness(replies: Vec<Vec<u8>>, hosted: Value, mut websearch: Value) -> H {
    isolate();
    let queue = Arc::new(Mutex::new(VecDeque::from(replies)));
    let log = Arc::new(Mutex::new(Vec::new()));
    let searx = Arc::new(AtomicUsize::new(0));
    let (l2, s2) = (log.clone(), searx.clone());
    let server = serve(Arc::new(move |s: &Seen| {
        if s.path.starts_with("/search") {
            s2.fetch_add(1, Ordering::SeqCst);
            return json_reply(json!({"results": [
                {"url": "https://example.com/a", "title": "A", "content": "found"}
            ]}));
        }
        l2.lock().unwrap().push(s.json());
        let body = queue.lock().unwrap().pop_front().unwrap_or_else(text_reply);
        (200, "text/event-stream", body)
    }))
    .await;
    if websearch["url"] == "SEARX" {
        websearch["url"] = json!(server.url);
    }
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let config: Config = serde_json::from_value(json!({
        "model": "fake/claude-sonnet-4-5", "snapshots": false,
        "websearch": websearch,
        "providers": {"fake": {"protocol": "anthropic-messages",
            "settings": {"baseURL": format!("{}/v1", server.url), "apiKey": "x"},
            "models": {"claude-sonnet-4-5": {"options": {"hostedTools": hosted}}}}},
    }))
    .unwrap();
    let loaded = Loaded {
        config,
        files: vec![],
        root: root.clone(),
        ..Default::default()
    };
    let mut s = Session::new(
        &loaded,
        root,
        Options {
            agent: None,
            model: None,
            resume: None,
            title: Some("t".into()),
            parent: None,
            id: None,
            questioner: None,
            mcp: None,
        },
        Arc::new(Fixed(Reply::Once(None))),
        None,
    )
    .unwrap();
    s.set_retry_scale(0.0001);
    H {
        s,
        log,
        searx,
        _dir: dir,
    }
}

/// The hosted web search declaration request `i` carried, if any.
fn search_tool(h: &H, i: usize) -> Option<Value> {
    h.log.lock().unwrap()[i]["tools"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|t| t["name"] == "web_search")
        .cloned()
}

/// Whether request `i` told the model the budget is spent: the note as
/// text in its last message (a system update joins the user's), or in the
/// system prompt. A refused call's result, a `tool_result`, isn't it.
fn told_spent(h: &H, i: usize) -> bool {
    let req = &h.log.lock().unwrap()[i];
    let last = req["messages"].as_array().and_then(|m| m.last()).cloned();
    let in_last = last
        .as_ref()
        .and_then(|m| m["content"].as_array())
        .into_iter()
        .flatten()
        .any(|b| b["type"] == "text" && b["text"].as_str().is_some_and(|t| t.contains(LIMIT)));
    in_last || req["system"].to_string().contains(LIMIT)
}

/// The tool results request `i` carried, by call id.
fn results(h: &H, i: usize) -> Vec<(String, String)> {
    let req = &h.log.lock().unwrap()[i];
    let mut out = vec![];
    for m in req["messages"].as_array().into_iter().flatten() {
        for b in m["content"].as_array().into_iter().flatten() {
            if b["type"] == "tool_result" {
                let text = match &b["content"] {
                    Value::String(s) => s.clone(),
                    v => v.to_string(),
                };
                out.push((b["tool_use_id"].as_str().unwrap_or("").to_string(), text));
            }
        }
    }
    out
}

fn result(h: &H, i: usize, id: &str) -> String {
    results(h, i)
        .into_iter()
        .find(|(k, _)| k == id)
        .unwrap_or_else(|| panic!("no result for {id} in request {i}"))
        .1
}

#[tokio::test(flavor = "multi_thread")]
async fn provider_searches_past_the_budget_leave_the_request_until_the_next_message() {
    // Two searches in the first response use up a budget of 2; a client
    // call keeps the turn going.
    let first = reply(
        vec![
            hosted_search(0, "srvtoolu_1"),
            hosted_search(2, "srvtoolu_2"),
            tool_use(4, "toolu_1", "todowrite", json!({"todos": []})),
        ],
        "tool_use",
    );
    let mut h = harness(
        vec![first],
        json!(["web_search"]),
        json!({"mode": "provider", "maxPerTurn": 2}),
    )
    .await;
    h.s.prompt("find it", &mut Quiet).await.unwrap();
    assert_eq!(h.log.lock().unwrap().len(), 2);
    // The cap Anthropic enforces within a response is the whole budget.
    assert_eq!(search_tool(&h, 0).unwrap()["max_uses"], 2);
    assert!(!told_spent(&h, 0));
    // Spent: no search tool, and the model is told why.
    assert_eq!(search_tool(&h, 1), None);
    assert!(told_spent(&h, 1));

    // The next message searches afresh, and the note is gone (it was never
    // stored).
    h.s.prompt("search more", &mut Quiet).await.unwrap();
    assert_eq!(h.log.lock().unwrap().len(), 3);
    assert_eq!(search_tool(&h, 2).unwrap()["max_uses"], 2);
    assert!(!told_spent(&h, 2));
}

#[tokio::test(flavor = "multi_thread")]
async fn under_the_budget_nothing_changes_but_the_cap() {
    let first = reply(
        vec![
            hosted_search(0, "srvtoolu_1"),
            tool_use(2, "toolu_1", "todowrite", json!({"todos": []})),
        ],
        "tool_use",
    );
    // The user's own smaller cap is kept; maxUses in camelCase is accepted.
    let mut h = harness(
        vec![first],
        json!([{"type": "web_search_20250305", "name": "web_search", "maxUses": 1}]),
        json!({"mode": "provider"}),
    )
    .await;
    h.s.prompt("find it", &mut Quiet).await.unwrap();
    let t = search_tool(&h, 0).unwrap();
    assert_eq!(t["max_uses"], 1);
    assert!(t.get("maxUses").is_none());
    // One of the default five used: still offered, nothing said.
    assert_eq!(search_tool(&h, 1).unwrap()["max_uses"], 1);
    assert!(!told_spent(&h, 1));
}

#[tokio::test(flavor = "multi_thread")]
async fn no_limit_when_max_per_turn_is_zero() {
    let blocks: Vec<Vec<Value>> = (0..7)
        .map(|i| hosted_search(i * 2, &format!("srvtoolu_{i}")))
        .chain([tool_use(14, "toolu_1", "todowrite", json!({"todos": []}))])
        .collect();
    let mut h = harness(
        vec![reply(blocks, "tool_use")],
        json!(["web_search"]),
        json!({"mode": "provider", "maxPerTurn": 0}),
    )
    .await;
    h.s.prompt("find it", &mut Quiet).await.unwrap();
    // The shorthand goes out as written: no cap added.
    assert_eq!(h.log.lock().unwrap().len(), 2);
    let t = search_tool(&h, 1).unwrap();
    assert!(t.get("max_uses").is_none(), "{t}");
    assert!(!told_spent(&h, 1));
}

#[tokio::test(flavor = "multi_thread")]
async fn the_local_tool_refuses_unrun_past_the_budget() {
    // Three websearch calls in one response against a budget of 2.
    let calls: Vec<Vec<Value>> = (0..3)
        .map(|i| {
            tool_use(
                i,
                &format!("toolu_{i}"),
                "websearch",
                json!({"query": format!("q{i}")}),
            )
        })
        .collect();
    let mut h = harness(
        vec![reply(calls, "tool_use")],
        json!([]),
        json!({"mode": "searxng", "url": "SEARX", "maxPerTurn": 2}),
    )
    .await;
    h.s.prompt("find it", &mut Quiet).await.unwrap();
    assert_eq!(h.searx.load(Ordering::SeqCst), 2, "the third ran");
    let refused: Vec<_> = results(&h, 1)
        .into_iter()
        .filter(|(_, t)| t.contains(LIMIT))
        .collect();
    assert_eq!(refused.len(), 1, "{:?}", results(&h, 1));
    assert!(refused[0].1.contains("ask you to search further"));
    assert!(told_spent(&h, 1));
    // The tool stays offered (the cached prefix doesn't change); it refuses.
    let offered = h.log.lock().unwrap()[1]["tools"].to_string();
    assert!(offered.contains("\"websearch\""));

    // A fresh budget on the next message.
    h.s.prompt("search more", &mut Quiet).await.unwrap();
    assert!(!told_spent(&h, 2));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_subagent_draws_on_its_parents_budget() {
    let replies = vec![
        // The parent searches once, then starts a subagent.
        reply(
            vec![tool_use(
                0,
                "toolu_p1",
                "websearch",
                json!({"query": "parent"}),
            )],
            "tool_use",
        ),
        reply(
            vec![tool_use(
                0,
                "toolu_p2",
                "subagent",
                json!({"agent": "general", "description": "look", "prompt": "search"}),
            )],
            "tool_use",
        ),
        // The subagent's search uses the last of the budget of 2; its
        // second is refused.
        reply(
            vec![tool_use(
                0,
                "toolu_c1",
                "websearch",
                json!({"query": "child"}),
            )],
            "tool_use",
        ),
        reply(
            vec![tool_use(
                0,
                "toolu_c2",
                "websearch",
                json!({"query": "child again"}),
            )],
            "tool_use",
        ),
        text_reply(),
        // Back in the parent: refused too.
        reply(
            vec![tool_use(
                0,
                "toolu_p3",
                "websearch",
                json!({"query": "parent again"}),
            )],
            "tool_use",
        ),
    ];
    let mut h = harness(
        replies,
        json!([]),
        json!({"mode": "searxng", "url": "SEARX", "maxPerTurn": 2}),
    )
    .await;
    h.s.prompt("find it", &mut Quiet).await.unwrap();
    assert_eq!(h.searx.load(Ordering::SeqCst), 2);
    assert!(result(&h, 4, "toolu_c2").contains(LIMIT));
    assert!(result(&h, 6, "toolu_p3").contains(LIMIT));
}
