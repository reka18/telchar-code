//! A provider that never answers, or whose stream goes silent (#522,
//! D130), end to end through a session and a scripted model, with
//! millisecond limits: the request is sent again once while nothing of the
//! answer has come, never after text or a tool call, never to a local
//! server; a note says it's waiting, and the error says what to change.

mod scripted;

use scripted::*;
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use telchar_ai::{Part, Role};
use telchar_core::config::Loaded;
use telchar_core::permission::{Fixed, Reply};
use telchar_core::session::{Options, Session};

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
    fn requests(&self) -> usize {
        self.script.lock().unwrap().log.len()
    }
    async fn prompt(&mut self, text: &str) -> anyhow::Result<()> {
        let mut sink = Rec(self.seen.clone());
        self.s.prompt(text, &mut sink).await
    }
    fn notices(&self) -> Vec<String> {
        self.seen.lock().unwrap().notices.clone()
    }
    fn waits(&self) -> Vec<Option<String>> {
        self.seen.lock().unwrap().waits.clone()
    }
    fn retries(&self) -> usize {
        self.seen.lock().unwrap().retries.len()
    }
    /// The text of the last assistant message in the history.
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

/// A session on the scripted model, as provider `fake` with `settings`
/// added to its own; hosted unless `local`.
async fn world(settings: Value, local: bool) -> W {
    isolate();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let script: Shared = Arc::default();
    let base = model(script.clone()).await;
    let mut s = json!({"baseURL": base, "apiKey": "x"});
    for (k, v) in settings.as_object().unwrap() {
        s[k] = v.clone();
    }
    let config = serde_json::from_value(json!({
        "model": "fake/m", "snapshots": false,
        "providers": {"fake": {"protocol": "openai-chat", "local": local, "settings": s, "models": {}}},
    }))
    .unwrap();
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
        parent: None,
        id: None,
        questioner: None,
        mcp: None,
    };
    let mut s = Session::new(
        &loaded,
        root,
        opts,
        Arc::new(Fixed(Reply::Once(None))),
        None,
    )
    .unwrap();
    s.set_retry_scale(0.0001);
    W {
        s,
        script,
        seen: Arc::default(),
        dir,
    }
}

/// Limits short enough for a test: a note after 200ms, the end at 400ms.
fn short() -> Value {
    json!({"headerTimeout": 400, "chunkTimeout": 400})
}

/// A reply that never sends its headers.
fn never() -> String {
    HOLD.into()
}

fn reasoning(t: &str) -> Value {
    json!({"choices": [{"delta": {"reasoning_content": t}}]})
}

fn content(t: &str) -> Value {
    json!({"choices": [{"delta": {"content": t}}]})
}

#[tokio::test(flavor = "multi_thread")]
async fn no_headers_is_sent_again_once_and_the_resend_can_answer() {
    let mut w = world(short(), false).await;
    w.push([never(), text("here at last")]);
    w.prompt("hi").await.unwrap();
    assert_eq!(w.requests(), 2);
    assert_eq!(w.retries(), 1);
    assert_eq!(w.last_reply(), "here at last");
    // A passing status, cleared when the attempt failed; never a notice.
    let waits = w.waits();
    assert!(
        waits[0]
            .as_deref()
            .is_some_and(|n| n.starts_with("Waiting for fake · nothing for 200ms")),
        "{waits:?}"
    );
    assert_eq!(waits.last(), Some(&None), "{waits:?}");
    assert!(w.notices().iter().all(|n| !n.starts_with("Waiting")));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_wait_in_the_middle_of_a_reply_is_one_status_cleared_by_what_comes_next() {
    let mut w = world(json!({"headerTimeout": 0, "chunkTimeout": 2000}), false).await;
    // Headers and half a reply, then a pause past the note (1s, halfway
    // to the 2s limit), then the rest.
    w.push([held(
        &[content("```rust\nfn a")],
        &[json!({"choices": [{"delta": {"content": "() {}\n```"}, "finish_reason": "stop"}]})],
    )]);
    let gate = w.script.lock().unwrap().gate.clone();
    let (r, _) = tokio::join!(w.prompt("hi"), async {
        tokio::time::sleep(Duration::from_millis(1500)).await;
        gate.add_permits(1);
    });
    r.unwrap();
    assert_eq!(w.requests(), 1);
    assert_eq!(w.last_reply(), "```rust\nfn a() {}\n```");
    let waits = w.waits();
    assert_eq!(
        waits.len(),
        2,
        "one status for the wait, then cleared: {waits:?}"
    );
    assert!(waits[0].is_some());
    assert_eq!(waits[1], None);
    assert!(w.notices().iter().all(|n| !n.starts_with("Waiting")));
}

#[tokio::test(flavor = "multi_thread")]
async fn no_headers_twice_ends_the_turn_with_what_to_change() {
    let mut w = world(short(), false).await;
    w.push([never(), never(), text("never asked for")]);
    let e = w.prompt("hi").await.unwrap_err().to_string();
    assert_eq!(w.requests(), 2, "sent again once, not ten times");
    assert!(e.contains("fake didn't answer."), "{e}");
    assert!(e.contains("settings.headerTimeout"), "{e}");
    assert!(
        e.contains("No response from the provider (waited 400ms)."),
        "{e}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stream_that_stalls_while_thinking_is_sent_again_once() {
    let mut w = world(short(), false).await;
    w.push([held(&[reasoning("hmm")], &[]), text("thought it over")]);
    w.prompt("hi").await.unwrap();
    assert_eq!(w.requests(), 2);
    assert_eq!(w.last_reply(), "thought it over");
    // Twice: the turn ends, saying so.
    let mut w = world(short(), false).await;
    w.push([held(&[], &[]), held(&[reasoning("hmm")], &[]), text("no")]);
    let e = w.prompt("hi").await.unwrap_err().to_string();
    assert_eq!(w.requests(), 2);
    assert!(e.contains("fake went quiet."), "{e}");
    assert!(e.contains("settings.chunkTimeout"), "{e}");
    assert!(
        e.contains("The response stalled before a response was produced (nothing new for 400ms)."),
        "{e}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stream_that_stalls_after_text_keeps_it_and_is_never_sent_again() {
    let mut w = world(short(), false).await;
    w.push([
        held(&[content("Half an ans")], &[]),
        text("a second answer"),
    ]);
    let e = w.prompt("hi").await.unwrap_err().to_string();
    assert_eq!(w.requests(), 1);
    assert!(e.contains("The response above may be incomplete."), "{e}");
    assert_eq!(w.last_reply(), "Half an ans");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_tool_call_from_a_stalled_stream_never_runs_and_is_never_sent_again() {
    let mut w = world(short(), false).await;
    std::fs::write(w.dir.path().join("x.txt"), "secret").unwrap();
    let call = json!({"choices": [{"delta": {"tool_calls": [{"index": 0, "id": "c1", "type": "function",
        "function": {"name": "read", "arguments": "{\"filePath\":\"x.txt\"}"}}]}}]});
    w.push([held(&[call], &[]), text("again")]);
    let e = w.prompt("hi").await.unwrap_err().to_string();
    assert_eq!(w.requests(), 1);
    assert!(e.contains("stopped arriving"), "{e}");
    assert!(
        w.seen.lock().unwrap().tools.is_empty(),
        "the call never ran"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_local_server_is_never_sent_the_prompt_again() {
    let mut w = world(short(), true).await;
    w.push([never(), text("too late")]);
    let e = w.prompt("hi").await.unwrap_err().to_string();
    assert_eq!(w.requests(), 1);
    assert_eq!(w.retries(), 0);
    assert!(
        e.contains("A local server can take many minutes to read a long prompt."),
        "{e}"
    );
    let mut w = world(short(), true).await;
    w.push([held(&[], &[])]);
    w.prompt("hi").await.unwrap_err();
    assert_eq!(w.requests(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn zero_waits_without_a_limit() {
    let mut w = world(json!({"headerTimeout": 0, "chunkTimeout": 0}), false).await;
    // Headers and a first word, then a pause of a second (past the
    // limits above), then the rest.
    w.push([held(
        &[content("slow ")],
        &[json!({"choices": [{"delta": {"content": "but sure"}, "finish_reason": "stop"}]})],
    )]);
    let gate = w.script.lock().unwrap().gate.clone();
    let (r, _) = tokio::join!(w.prompt("hi"), async {
        tokio::time::sleep(Duration::from_secs(1)).await;
        gate.add_permits(1);
    });
    r.unwrap();
    assert_eq!(w.requests(), 1);
    assert_eq!(w.last_reply(), "slow but sure");
}

#[tokio::test(flavor = "multi_thread")]
async fn stopping_the_turn_ends_the_wait_at_once_and_the_session_goes_on() {
    let mut w = world(json!({"headerTimeout": 0}), false).await;
    w.push([never()]);
    // Esc or Ctrl-C drops the turn's future.
    let start = std::time::Instant::now();
    let r = tokio::time::timeout(Duration::from_millis(100), w.prompt("hi")).await;
    assert!(r.is_err());
    assert!(start.elapsed() < Duration::from_secs(5));
    w.push([text("next")]);
    w.prompt("again").await.unwrap();
    assert_eq!(w.last_reply(), "next");
}
