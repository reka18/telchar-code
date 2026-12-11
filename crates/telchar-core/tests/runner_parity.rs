//! The agent loop pinned to OpenCode's session runner: ports of
//! `packages/core/test/session-runner*.test.ts`, `session-revert.test.ts`,
//! `tool-subagent.test.ts` and the subagent report tests, run against a
//! scripted OpenAI-compatible (or Anthropic) model on a raw TCP socket.
//!
//! The pure rules (retry classification and schedule, history repair, the
//! texts the model sees) are tested in `retry.rs`, `runner.rs` and
//! `tool/subagent.rs`; their module headers list the deliberate differences.

use serde_json::{json, Value};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex, Once};
use std::time::Duration;
use telchar_ai::{Message, Part, Role, Usage};
use telchar_core::config::{Config, Loaded};
use telchar_core::permission::{Fixed, Reply};
use telchar_core::session::{self, Options, RepeatGuard, Session, Sink};
use telchar_core::store::{self, Info, Record, Store};
use telchar_core::{runner, snapshot::Snapshots};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

// --- The scripted model ---

/// Replies in order (raw HTTP responses); then a plain "ok".
#[derive(Default)]
struct Script {
    replies: VecDeque<String>,
    /// Every request body except title requests.
    log: Vec<Value>,
}

type Shared = Arc<Mutex<Script>>;

async fn read_body(s: &mut tokio::net::TcpStream) -> Value {
    let mut buf = Vec::new();
    let mut tmp = [0u8; 8192];
    loop {
        let n = s.read(&mut tmp).await.unwrap();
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
                return serde_json::from_slice(&buf[i + 4..i + 4 + len]).unwrap();
            }
        }
    }
}

async fn model(script: Shared) -> String {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let (mut s, _) = l.accept().await.unwrap();
            let script = script.clone();
            tokio::spawn(async move {
                let body = read_body(&mut s).await;
                let resp = {
                    let mut sc = script.lock().unwrap();
                    sc.log.push(body);
                    sc.replies.pop_front().unwrap_or_else(|| text("ok"))
                };
                if resp == HANG {
                    // Never answer, as a model still thinking; the socket
                    // stays open until the test ends.
                    std::future::pending::<()>().await;
                }
                let _ = s.write_all(resp.as_bytes()).await;
            });
        }
    });
    format!("http://{addr}/v1")
}

/// A reply the scripted model never sends.
const HANG: &str = "HANG";

fn http(status: u16, content_type: &str, body: &str) -> String {
    format!("HTTP/1.1 {status} X\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len())
}

/// An OpenAI chat stream of these chunks.
fn sse(chunks: &[Value]) -> String {
    let mut body: String = chunks.iter().map(|c| format!("data: {c}\n\n")).collect();
    body.push_str("data: [DONE]\n\n");
    http(200, "text/event-stream", &body)
}

fn finish(reason: &str, content: &str) -> String {
    sse(&[json!({"choices": [{"delta": {"content": content}, "finish_reason": reason}]})])
}

fn text(t: &str) -> String {
    finish("stop", t)
}

/// Tool calls as (id, name, raw JSON arguments).
fn calls_with(reason: &str, calls: &[(&str, &str, &str)]) -> String {
    let tc: Vec<Value> = calls
        .iter()
        .enumerate()
        .map(|(i, (id, name, args))| json!({"index": i, "id": id, "type": "function", "function": {"name": name, "arguments": args}}))
        .collect();
    sse(&[json!({"choices": [{"delta": {"tool_calls": tc}, "finish_reason": reason}]})])
}

fn calls(calls: &[(&str, &str, &str)]) -> String {
    calls_with("tool_calls", calls)
}

fn call(id: &str, name: &str, args: Value) -> String {
    calls(&[(id, name, &args.to_string())])
}

fn status(code: u16, body: Value) -> String {
    http(code, "application/json", &body.to_string())
}

// --- Sessions ---

#[derive(Default)]
struct Seen {
    retries: Vec<(u32, String)>,
    notices: Vec<String>,
    tools: Vec<(String, String, bool)>,
    text: String,
    /// Tool lifecycle: `input id name`, `formed id call`, `dropped id`,
    /// `start id`.
    lifecycle: Vec<String>,
    /// `tool_progress` and `tool_output` reports: (call id, what).
    progress: Vec<(String, String)>,
}

struct Rec(Arc<Mutex<Seen>>);
impl Sink for Rec {
    fn text(&mut self, d: &str) {
        self.0.lock().unwrap().text.push_str(d);
    }
    fn retry(&mut self, attempt: u32, error: &str, _: Duration) {
        self.0.lock().unwrap().retries.push((attempt, error.into()));
    }
    fn notice(&mut self, m: &str) {
        self.0.lock().unwrap().notices.push(m.into());
    }
    fn tool_input(&mut self, id: &str, name: &str) {
        let mut s = self.0.lock().unwrap();
        s.lifecycle.push(format!("input {id} {name}"));
    }
    fn tool_input_end(&mut self, id: &str, call: Option<&str>) {
        let mut s = self.0.lock().unwrap();
        s.lifecycle.push(match call {
            Some(c) => format!("formed {id} {c}"),
            None => format!("dropped {id}"),
        });
    }
    fn tool_start(&mut self, id: &str, _: &str, _: &Value) {
        let mut s = self.0.lock().unwrap();
        s.lifecycle.push(format!("start {id}"));
    }
    fn tool_end(&mut self, _: &str, name: &str, output: &str, is_error: bool) {
        self.0
            .lock()
            .unwrap()
            .tools
            .push((name.into(), output.into(), is_error));
    }
    fn tool_progress(&mut self, id: &str, metadata: &Value) {
        let mut s = self.0.lock().unwrap();
        s.progress.push((id.into(), metadata.to_string()));
    }
    fn tool_output(&mut self, id: &str, delta: &str) {
        let mut s = self.0.lock().unwrap();
        s.progress.push((id.into(), delta.into()));
    }
}

/// Snapshots live under the data dir; keep them out of the real one.
fn isolate() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        // A new folder with a random name, created exclusively (0700),
        // not a predictable one another local user could create first.
        let dir = tempfile::Builder::new()
            .prefix("telchar-runner-parity-")
            .tempdir()
            .unwrap()
            .keep();
        std::env::set_var("XDG_DATA_HOME", dir);
    });
}

struct T {
    s: Session,
    script: Shared,
    seen: Arc<Mutex<Seen>>,
    dir: tempfile::TempDir,
    /// The session store lives outside the project, as it does for real.
    data: tempfile::TempDir,
}

impl T {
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
    fn path(&self, p: &str) -> std::path::PathBuf {
        self.dir.path().join(p)
    }
    fn store(&self) -> Store {
        Store::open(&self.data.path().join("sessions.db")).unwrap()
    }
}

fn config(base: &str, extra: Value) -> Config {
    config_with(base, "openai-chat", json!({}), extra)
}

fn config_with(base: &str, protocol: &str, models: Value, extra: Value) -> Config {
    let mut v = json!({
        "model": "fake/m", "snapshots": false,
        // A hosted provider, as in OpenCode, though it listens on loopback.
        "providers": {"fake": {"protocol": protocol, "local": false, "settings": {"baseURL": base, "apiKey": "x"}, "models": models}},
    });
    for (k, val) in extra.as_object().unwrap() {
        v[k] = val.clone();
    }
    serde_json::from_value(v).unwrap()
}

struct Setup {
    extra: Value,
    protocol: &'static str,
    models: Value,
    reply: Reply,
    store: bool,
    agent: Option<&'static str>,
    questioner: Option<Arc<dyn telchar_core::question::Questioner>>,
    /// Asks instead of answering every request with `reply`.
    asker: Option<Arc<dyn telchar_core::permission::Asker>>,
}

impl Default for Setup {
    fn default() -> Self {
        Setup {
            extra: json!({}),
            protocol: "openai-chat",
            models: json!({}),
            reply: Reply::Once(None),
            store: false,
            agent: None,
            questioner: None,
            asker: None,
        }
    }
}

async fn start(setup: Setup) -> T {
    isolate();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let script: Shared = Arc::default();
    let base = model(script.clone()).await;
    let loaded = Loaded {
        config: config_with(&base, setup.protocol, setup.models, setup.extra),
        files: vec![],
        root: root.clone(),
        ..Default::default()
    };
    let data = tempfile::tempdir().unwrap();
    let store = setup
        .store
        .then(|| Store::open(&data.path().join("sessions.db")).unwrap());
    let opts = Options {
        agent: setup.agent.map(String::from),
        model: None,
        resume: None,
        title: Some("Test".into()),
        parent: None,
        id: None,
        questioner: setup.questioner,
        mcp: None,
    };
    let asker = setup.asker.unwrap_or_else(|| Arc::new(Fixed(setup.reply)));
    let mut s = Session::new(&loaded, root, opts, asker, store).unwrap();
    s.set_retry_scale(0.0001);
    T {
        s,
        script,
        seen: Arc::default(),
        dir,
        data,
    }
}

async fn plain() -> T {
    start(Setup::default()).await
}

fn roles(body: &Value) -> Vec<String> {
    body["messages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["role"].as_str().unwrap().to_string())
        .collect()
}

fn last_message(body: &Value) -> &Value {
    body["messages"].as_array().unwrap().last().unwrap()
}

fn tool_names(body: &Value) -> Vec<String> {
    body["tools"]
        .as_array()
        .map(|a| {
            a.iter()
                .map(|t| t["function"]["name"].as_str().unwrap().to_string())
                .collect()
        })
        .unwrap_or_default()
}

/// Every tool result in the session history, in order.
fn results(s: &Session) -> Vec<(String, String, bool)> {
    s.messages
        .iter()
        .flat_map(|m| m.parts.iter())
        .filter_map(|p| match p {
            Part::ToolResult {
                id,
                content,
                is_error,
                ..
            } => Some((id.clone(), content.clone(), *is_error)),
            _ => None,
        })
        .collect()
}

fn texts(s: &Session) -> Vec<String> {
    s.messages
        .iter()
        .filter(|m| m.role == Role::Assistant)
        .flat_map(|m| m.parts.iter())
        .filter_map(|p| match p {
            Part::Text(t) => Some(t.to_string()),
            _ => None,
        })
        .collect()
}

// --- Tool failures and permissions (session-runner.test.ts) ---

#[tokio::test(flavor = "multi_thread")]
async fn oc_session_durably_settles_local_tool_failures_before_continuing() {
    let mut t = plain().await;
    t.push([
        call("call-missing", "missing", json!({})),
        text("Recovered"),
    ]);
    t.prompt("Call missing").await.unwrap();
    assert_eq!(t.requests().len(), 2);
    assert_eq!(
        results(&t.s),
        [(
            "call-missing".into(),
            "No tool named \"missing\" is currently available. Please use a tool from the available tool list.".into(),
            true
        )]
    );
    assert_eq!(roles(&t.requests()[1])[1..], ["user", "assistant", "tool"]);
    assert_eq!(texts(&t.s), ["Recovered"]);
}

/// Fixed: a tool the agent was not offered used to run anyway.
#[tokio::test(flavor = "multi_thread")]
async fn oc_session_tools_the_agent_was_not_offered_are_unavailable() {
    // Explore has no writing tools (plan writes plan files).
    let mut t = start(Setup {
        agent: Some("explore"),
        ..Default::default()
    })
    .await;
    t.push([
        call(
            "c1",
            "write",
            json!({"filePath": "out.txt", "content": "nope"}),
        ),
        text("ok"),
    ]);
    t.prompt("Write a file").await.unwrap();
    assert!(!tool_names(&t.requests()[0]).contains(&"write".to_string()));
    assert!(!t.path("out.txt").exists());
    assert_eq!(results(&t.s)[0].1, runner::unavailable("write"));
}

#[tokio::test(flavor = "multi_thread")]
async fn oc_session_returns_permission_corrections_to_the_model_and_continues() {
    let mut t = start(Setup {
        extra: json!({"permissions": [{"action": "glob", "resource": "*", "effect": "ask"}]}),
        reply: Reply::Reject(Some("Use another tool".into())),
        ..Default::default()
    })
    .await;
    t.push([
        call("call-corrected", "glob", json!({"pattern": "*"})),
        text("done"),
    ]);
    t.prompt("Call corrected").await.unwrap();
    assert_eq!(t.requests().len(), 2);
    let r = &results(&t.s)[0];
    assert!(r.2 && r.1.contains("Use another tool"), "{r:?}");
    assert!(t.s.stopped().is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn oc_session_returns_configured_permission_denials_to_the_model_and_continues() {
    let mut t = start(Setup {
        extra: json!({"permissions": [{"action": "shell", "resource": "rm *", "effect": "deny"}]}),
        ..Default::default()
    })
    .await;
    t.push([
        call(
            "call-permission",
            "shell",
            json!({"command": "rm -rf build", "description": "clean"}),
        ),
        text("done"),
    ]);
    t.prompt("Reject permission").await.unwrap();
    assert_eq!(t.requests().len(), 2);
    let r = &results(&t.s)[0];
    assert!(r.2 && r.1.contains("Permission denied"), "{r:?}");
    assert!(t.s.stopped().is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn oc_session_interrupts_runner_continuation_on_a_decline_after_settling_an_ordinary_tool_error(
) {
    let mut t = start(Setup {
        extra: json!({"permissions": [{"action": "glob", "resource": "*", "effect": "ask"}]}),
        reply: Reply::Reject(None),
        ..Default::default()
    })
    .await;
    t.push([calls(&[
        ("call-failed", "missing", "{}"),
        ("call-declined", "glob", r#"{"pattern":"*"}"#),
        ("call-after", "glob", r#"{"pattern":"*.rs"}"#),
    ])]);
    t.prompt("Call declined").await.unwrap();
    assert_eq!(t.requests().len(), 1, "a decline ends the turn");
    let r = results(&t.s);
    assert_eq!(r[0].1, runner::unavailable("missing"));
    assert_eq!((r[1].1.as_str(), r[1].2), (runner::DECLINED, true));
    assert_eq!((r[2].1.as_str(), r[2].2), (runner::TOOLS_INTERRUPTED, true));
    assert!(t.s.stopped().is_some());
    assert!(t
        .seen
        .lock()
        .unwrap()
        .notices
        .iter()
        .any(|n| n.contains("declined")));
    // The next prompt continues normally with every call answered.
    t.push([text("again")]);
    t.prompt("Next").await.unwrap();
    assert!(t.s.stopped().is_none());
    assert_eq!(
        roles(&t.requests()[1])[1..],
        ["user", "assistant", "tool", "tool", "tool", "user"]
    );
}

struct Dismiss;
impl telchar_core::question::Questioner for Dismiss {
    fn ask(&self, _: &[telchar_core::question::Prompt]) -> Option<Vec<Vec<String>>> {
        None
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn oc_session_interrupts_runner_continuation_when_a_question_is_cancelled() {
    let mut t = start(Setup {
        questioner: Some(Arc::new(Dismiss)),
        ..Default::default()
    })
    .await;
    t.push([call(
        "call-question",
        "question",
        json!({"questions": [{"question": "Pick", "header": "Pick", "options": [{"label": "A", "description": "a"}]}]}),
    )]);
    t.prompt("Ask").await.unwrap();
    assert_eq!(t.requests().len(), 1);
    assert_eq!(
        results(&t.s)[0],
        (
            "call-question".into(),
            runner::QUESTION_DISMISSED.into(),
            true
        )
    );
    assert!(t.s.stopped().is_some());
}

// --- Step limits ---

#[tokio::test(flavor = "multi_thread")]
async fn oc_session_forces_a_text_response_on_an_agents_configured_final_step() {
    let mut t = start(Setup {
        extra: json!({"agents": {"build": {"steps": 2}}}),
        ..Default::default()
    })
    .await;
    t.push([
        call("call-terminal", "glob", json!({"pattern": "*"})),
        call("call-forbidden", "glob", json!({"pattern": "*.rs"})),
    ]);
    t.prompt("Finish at the limit").await.unwrap();
    let reqs = t.requests();
    assert_eq!(reqs.len(), 2);
    assert!(reqs[0].get("tool_choice").is_none());
    assert_eq!(reqs[1]["tool_choice"], "none");
    // Definitions stay for prompt caching.
    assert!(tool_names(&reqs[1]).contains(&"glob".to_string()));
    let last = last_message(&reqs[1]);
    assert!(last["content"]
        .to_string()
        .contains("MAXIMUM STEPS REACHED"));
    let r = results(&t.s);
    assert!(!r[0].2);
    assert_eq!(
        r[1],
        ("call-forbidden".into(), runner::TOOLS_DISABLED.into(), true)
    );
    // The final-step instruction is not stored.
    assert!(!t.s.messages.iter().any(|m| m
        .parts
        .contains(&Part::Text(runner::MAX_STEPS_PROMPT.into()))));
}

/// The step limit asks (D120): what each ask was, whether the loop marked
/// it as its own, and the answers given in turn (`Once` when they run out).
#[derive(Default)]
struct LimitAsks {
    asked: Mutex<Vec<(String, String, bool)>>,
    answers: Mutex<VecDeque<Reply>>,
}

impl telchar_core::permission::Asker for LimitAsks {
    fn ask(&self, req: &telchar_core::permission::Request) -> Reply {
        self.asked.lock().unwrap().push((
            req.action.clone(),
            req.title.clone(),
            telchar_core::permission::step_limit_asked(),
        ));
        self.answers
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or(Reply::Once(None))
    }
}

/// A session with `steps` set and `asks` answering, asking at the limit as
/// the terminal does (D120).
async fn watched(steps: u32, answers: &[Reply]) -> (T, Arc<LimitAsks>) {
    let asks = Arc::new(LimitAsks::default());
    asks.answers.lock().unwrap().extend(answers.iter().cloned());
    let mut t = start(Setup {
        extra: json!({"agents": {"build": {"steps": steps}}}),
        asker: Some(asks.clone()),
        ..Default::default()
    })
    .await;
    t.s.ask_at_step_limit();
    (t, asks)
}

/// D120: with no `steps`, there's no limit: no forced last step however
/// long the turn, as in Claude Code. A `steps` of 0 is none too.
#[tokio::test(flavor = "multi_thread")]
async fn no_step_limit_unless_one_is_set() {
    for extra in [json!({}), json!({"agents": {"build": {"steps": 0}}})] {
        let mut t = start(Setup {
            extra: extra.clone(),
            ..Default::default()
        })
        .await;
        assert_eq!(t.s.opted_step_limit(), None, "{extra}");
        t.push((0..5).map(|i| {
            call(
                &format!("c{i}"),
                "glob",
                json!({"pattern": format!("{i}*")}),
            )
        }));
        t.push([text("Done")]);
        t.prompt("Go").await.unwrap();
        let reqs = t.requests();
        assert_eq!(reqs.len(), 6, "{extra}");
        assert!(
            reqs.iter().all(|r| r.get("tool_choice").is_none()),
            "{extra}"
        );
        assert_eq!(t.s.stopped_at_step_limit(), None);
    }
}

/// D120: an opt-in limit, the agent's `steps` (an existing config's still
/// applies) or `telchar run --max-steps` over it; `0` lifts it.
#[tokio::test(flavor = "multi_thread")]
async fn a_limit_is_opt_in() {
    let mut t = start(Setup {
        extra: json!({"agents": {"build": {"steps": 3}}}),
        ..Default::default()
    })
    .await;
    assert_eq!(t.s.opted_step_limit(), Some(3));
    t.s.set_max_steps(Some(7));
    assert_eq!(t.s.opted_step_limit(), Some(7));
    t.s.set_max_steps(Some(0));
    assert_eq!(t.s.opted_step_limit(), None);
    t.s.set_max_steps(None);
    // Unasked (`telchar run`, serve, ACP, automations): the summary step
    // runs and the stop is recorded.
    t.push([
        call("c1", "glob", json!({"pattern": "a*"})),
        call("c2", "glob", json!({"pattern": "b*"})),
        text("Summary"),
    ]);
    t.prompt("Go").await.unwrap();
    let reqs = t.requests();
    assert_eq!(reqs.len(), 3);
    assert_eq!(reqs[2]["tool_choice"], "none");
    assert_eq!(t.s.stopped_at_step_limit(), Some(3));
    // The next turn starts afresh.
    t.push([text("Hi")]);
    t.prompt("Again").await.unwrap();
    assert_eq!(t.s.stopped_at_step_limit(), None);
}

/// D117 regression under D120: a headless agent keeps its limit, `steps`
/// or 200, whatever the default elsewhere.
#[tokio::test(flavor = "multi_thread")]
async fn a_headless_agent_keeps_its_limit() {
    let mut t = plain().await;
    t.s.set_unattended(true);
    assert_eq!(t.s.opted_step_limit(), Some(session::DEFAULT_MAX_STEPS));
    let mut t = start(Setup {
        extra: json!({"agents": {"build": {"steps": 2}}}),
        ..Default::default()
    })
    .await;
    t.s.set_unattended(true);
    // A flag meant for `telchar run` never lifts it.
    t.s.set_max_steps(Some(0));
    assert_eq!(t.s.opted_step_limit(), Some(2));
    t.push([
        call("c1", "glob", json!({"pattern": "a*"})),
        text("Summary"),
    ]);
    t.prompt("Go").await.unwrap();
    assert_eq!(t.requests()[1]["tool_choice"], "none");
    assert_eq!(t.s.stopped_at_step_limit(), Some(2));
}

/// D120: where a person watches, the limit asks "Keep going?" once the
/// model wants another round; Yes goes on in the same turn, nothing added
/// to the history, the count started over, and asks again a block later.
#[tokio::test(flavor = "multi_thread")]
async fn at_the_limit_yes_keeps_going() {
    let (mut t, asks) = watched(2, &[Reply::Once(None), Reply::Once(None)]).await;
    t.push([
        call("c1", "glob", json!({"pattern": "a*"})),
        call("c2", "glob", json!({"pattern": "b*"})),
        call("c3", "glob", json!({"pattern": "c*"})),
        text("All done"),
    ]);
    t.prompt("Go").await.unwrap();
    let asked = asks.asked.lock().unwrap().clone();
    let ask = (
        "step_limit".to_string(),
        "Reached the step limit (2 steps). Keep going?".to_string(),
        true,
    );
    assert_eq!(asked, vec![ask.clone(), ask.clone(), ask]);
    let reqs = t.requests();
    assert_eq!(reqs.len(), 4);
    assert!(reqs.iter().all(|r| r.get("tool_choice").is_none()));
    // The model is never told: no limit text anywhere in what it got.
    assert!(!reqs.iter().any(|r| r.to_string().contains("MAXIMUM STEPS")));
    assert!(!reqs.iter().any(|r| r.to_string().contains("step limit")));
    assert_eq!(texts(&t.s), ["All done"]);
    assert_eq!(t.s.stopped_at_step_limit(), None);
    assert_eq!(
        roles(&reqs[3]),
        [
            "system",
            "user",
            "assistant",
            "tool",
            "assistant",
            "tool",
            "assistant",
            "tool"
        ]
    );
}

/// D120: No runs today's summary step, with tools off, and the turn ends
/// with its summary; the stop is recorded.
#[tokio::test(flavor = "multi_thread")]
async fn at_the_limit_no_summarizes() {
    let (mut t, asks) = watched(2, &[Reply::Reject(None)]).await;
    t.push([
        call("c1", "glob", json!({"pattern": "a*"})),
        text("Summary"),
    ]);
    t.prompt("Go").await.unwrap();
    assert_eq!(asks.asked.lock().unwrap().len(), 1);
    let reqs = t.requests();
    assert_eq!(reqs.len(), 2);
    assert_eq!(reqs[1]["tool_choice"], "none");
    assert!(last_message(&reqs[1])["content"]
        .to_string()
        .contains("MAXIMUM STEPS REACHED"));
    assert_eq!(texts(&t.s), ["Summary"]);
    assert_eq!(t.s.stopped_at_step_limit(), Some(2));
}

/// D120: the first step of a turn never asks (the model hasn't asked for
/// a round yet), and with no limit set nothing ever does.
#[tokio::test(flavor = "multi_thread")]
async fn only_a_set_limit_asks() {
    let (mut t, asks) = watched(1, &[]).await;
    t.push([text("Short")]);
    t.prompt("Go").await.unwrap();
    assert!(asks.asked.lock().unwrap().is_empty());
    let asks = Arc::new(LimitAsks::default());
    let mut t = start(Setup {
        asker: Some(asks.clone()),
        ..Default::default()
    })
    .await;
    t.s.ask_at_step_limit();
    t.push((0..4).map(|i| {
        call(
            &format!("c{i}"),
            "glob",
            json!({"pattern": format!("{i}*")}),
        )
    }));
    t.push([text("Done")]);
    t.prompt("Go").await.unwrap();
    assert!(asks.asked.lock().unwrap().is_empty());
}

/// Asks the step limit ask as a terminal being stopped does (Esc, an
/// abort): the stop is said before the refusal (D120).
struct StopAsks(Mutex<usize>);

impl telchar_core::permission::Asker for StopAsks {
    fn ask(&self, _: &telchar_core::permission::Request) -> Reply {
        *self.0.lock().unwrap() += 1;
        telchar_core::permission::stop_at_step_limit();
        Reply::Reject(None)
    }
}

/// D120 (fixed): a stop while the step limit ask is open (Esc, an abort)
/// ends the turn there: the summary step was sent before the abort
/// landed, and the stop was taken for a No.
#[tokio::test(flavor = "multi_thread")]
async fn a_stop_at_the_limit_ask_sends_no_summary_step() {
    let asks = Arc::new(StopAsks(Mutex::new(0)));
    let mut t = start(Setup {
        extra: json!({"agents": {"build": {"steps": 2}}}),
        asker: Some(asks.clone()),
        ..Default::default()
    })
    .await;
    t.s.ask_at_step_limit();
    t.push([
        call("c1", "glob", json!({"pattern": "a*"})),
        text("Summary"),
    ]);
    t.prompt("Go").await.unwrap();
    assert_eq!(*asks.0.lock().unwrap(), 1);
    assert_eq!(t.requests().len(), 1, "no summary step was sent");
    assert!(texts(&t.s).is_empty());
    assert_eq!(t.s.stopped_at_step_limit(), None);
}

/// D120 (fixed): the ask comes only when the model asked for another tool
/// round, not after a continuation it didn't ask for (here an output
/// token limit's); then the summary step runs unasked.
#[tokio::test(flavor = "multi_thread")]
async fn the_limit_asks_only_after_a_tool_round() {
    let (mut t, asks) = watched(2, &[]).await;
    t.push([finish("length", "Partial"), text("Summary")]);
    t.prompt("Go").await.unwrap();
    assert!(asks.asked.lock().unwrap().is_empty());
    let reqs = t.requests();
    assert_eq!(reqs.len(), 2);
    assert_eq!(reqs[1]["tool_choice"], "none");
    assert_eq!(t.s.stopped_at_step_limit(), Some(2));
}

/// D120 (fixed): after a No, the turn never asks again, even when its
/// summary step overflows the context and is compacted and sent again.
#[tokio::test(flavor = "multi_thread")]
async fn after_no_the_limit_never_asks_again_in_the_turn() {
    let (mut t, asks) = watched(2, &[Reply::Reject(None), Reply::Once(None)]).await;
    t.push([
        call("c1", "glob", json!({"pattern": "a*"})),
        status(
            400,
            json!({"error": {"code": "context_length_exceeded", "message": "This model's maximum context length is 32768 tokens"}}),
        ),
        text("## Objective\n- Find the files"),
        text("Summary"),
    ]);
    t.prompt("Go").await.unwrap();
    assert_eq!(asks.asked.lock().unwrap().len(), 1, "asked once");
    let reqs = t.requests();
    assert_eq!(reqs.len(), 4);
    assert_eq!(reqs[3]["tool_choice"], "none");
    assert_eq!(texts(&t.s).last().unwrap(), "Summary");
    assert_eq!(t.s.stopped_at_step_limit(), Some(2));
}

/// D120 (fixed): a stop at the limit stays the turn's while a one-shot
/// caller (`telchar run`, an automation, a subagent) settles its
/// background commands: their continuation cleared it, and the run
/// exited 0.
#[tokio::test(flavor = "multi_thread")]
async fn a_stop_at_the_limit_outlasts_its_background_commands() {
    let mut t = start(Setup {
        extra: json!({"agents": {"build": {"steps": 2}}}),
        ..Default::default()
    })
    .await;
    t.push([
        call(
            "c1",
            "shell",
            json!({"command": "sleep 0.3; echo one", "description": "a", "background": true}),
        ),
        text("Summary."),
        text("Done: one."),
    ]);
    t.prompt("start it").await.unwrap();
    assert_eq!(t.s.stopped_at_step_limit(), Some(2));
    let mut sink = Rec(t.seen.clone());
    t.s.settle_background(&mut sink).await.unwrap();
    assert_eq!(texts(&t.s), ["Summary.", "Done: one."]);
    assert_eq!(t.s.stopped_at_step_limit(), Some(2));
    // A front end's own resume is a turn of its own.
    t.s.resume_background(&mut sink).await.unwrap();
    assert_eq!(t.s.stopped_at_step_limit(), None);
}

#[tokio::test(flavor = "multi_thread")]
async fn oc_session_final_step_answer_ends_the_turn() {
    let mut t = start(Setup {
        extra: json!({"agents": {"build": {"steps": 1}}}),
        ..Default::default()
    })
    .await;
    t.push([text("Summary of the work")]);
    t.prompt("Go").await.unwrap();
    assert_eq!(t.requests()[0]["tool_choice"], "none");
    assert_eq!(texts(&t.s), ["Summary of the work"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn oc_session_does_not_continue_malformed_tool_input_past_the_agent_step_limit() {
    let mut t = start(Setup {
        extra: json!({"agents": {"build": {"steps": 2}}}),
        ..Default::default()
    })
    .await;
    t.push([
        calls(&[("call-first", "glob", r#"{"pattern":"partial"#)]),
        calls(&[("call-at-limit", "glob", r#"{"pattern":"partial"#)]),
    ]);
    t.prompt("Stop malformed tools at the step limit")
        .await
        .unwrap();
    let reqs = t.requests();
    assert_eq!(reqs.len(), 2);
    assert!(reqs[0].get("tool_choice").is_none());
    assert_eq!(reqs[1]["tool_choice"], "none");
    assert_eq!(results(&t.s).iter().filter(|r| r.2).count(), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn oc_session_continues_after_repeated_malformed_tool_input() {
    let mut t = plain().await;
    t.push([
        calls(&[("call-first", "glob", r#"{"pattern":"partial"#)]),
        call("call-valid-between", "glob", json!({"pattern": "*"})),
        calls(&[("call-second", "glob", r#"{"pattern":"partial"#)]),
        text("done"),
    ]);
    t.prompt("Keep producing malformed tools").await.unwrap();
    assert_eq!(t.requests().len(), 4);
    let r = results(&t.s);
    assert_eq!(
        r[0].1,
        "The tool input could not be parsed as JSON, so the call was not executed. Reissue the call with valid JSON arguments.\n\nInput excerpt (first 19 of 19 characters):\n{\"pattern\":\"partial"
    );
    assert!(!r[1].2);
    assert!(r[2].2);
}

#[tokio::test(flavor = "multi_thread")]
async fn oc_session_settles_unfinished_tool_input_after_an_output_limit() {
    let mut t = plain().await;
    t.push([
        calls_with(
            "length",
            &[("call-incomplete", "glob", r#"{"pattern":"partial"#)],
        ),
        text("done"),
    ]);
    t.prompt("Big call").await.unwrap();
    // Difference from OpenCode: Telchar's provider layer drops a tool call
    // cut off by the output limit (as OpenCode's own provider tests expect),
    // so the session never sees it and continues with the output-limit nudge
    // instead of recording a failed call. Either way the model is told it hit
    // the limit and nothing half-formed runs.
    assert!(results(&t.s).is_empty(), "the truncated call never ran");
    assert_eq!(t.requests().len(), 2);
    assert_eq!(
        last_message(&t.requests()[1])["content"],
        telchar_core::runner::CONTINUE_AFTER_OUTPUT_LIMIT
    );
}

/// A tool call is shown while its arguments stream, and paired with the call
/// it forms by order even when the call's id differs (Gemini via Chat
/// appends its signature); a call cut off by the output limit is dropped.
#[tokio::test(flavor = "multi_thread")]
async fn tool_inputs_pair_with_the_calls_they_form() {
    let mut t = plain().await;
    t.push([
        sse(&[
            json!({"choices": [{"delta": {"tool_calls": [{"index": 0, "id": "call_a", "type": "function",
                "function": {"name": "glob", "arguments": "{\"pattern\":"},
                "extra_content": {"google": {"thought_signature": "SIG"}}}]}}]}),
            json!({"choices": [{"delta": {"tool_calls": [{"index": 0, "function": {"arguments": "\"*.rs\"}"}}]}, "finish_reason": "tool_calls"}]}),
        ]),
        calls_with("length", &[("call_b", "glob", r#"{"pattern":"par"#)]),
        text("done"),
    ]);
    t.prompt("Find files").await.unwrap();
    assert_eq!(
        t.seen.lock().unwrap().lifecycle,
        [
            "input call_a glob",
            "formed call_a call_a~SIG",
            "start call_a~SIG",
            "input call_b glob",
            "dropped call_b",
        ]
    );
}

// --- Output limits and filtered responses ---

#[tokio::test(flavor = "multi_thread")]
async fn oc_session_continues_text_after_an_output_token_limit() {
    let mut t = plain().await;
    t.push([finish("length", "Partial"), text("Finished")]);
    t.prompt("Complete the response").await.unwrap();
    let reqs = t.requests();
    assert_eq!(reqs.len(), 2);
    let msgs = reqs[1]["messages"].as_array().unwrap();
    assert_eq!(msgs[msgs.len() - 2]["role"], "assistant");
    assert_eq!(msgs[msgs.len() - 2]["content"], "Partial");
    assert_eq!(msgs[msgs.len() - 1]["role"], "user");
    assert_eq!(
        msgs[msgs.len() - 1]["content"],
        runner::CONTINUE_AFTER_OUTPUT_LIMIT
    );
    assert_eq!(texts(&t.s), ["Partial", "Finished"]);
    assert!(t.seen.lock().unwrap().retries.is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn oc_session_caps_output_token_limit_continuations_and_resets_for_new_input() {
    let mut t = plain().await;
    t.push((0..3).map(|_| finish("length", "Partial")));
    let err = t.prompt("Keep going").await.unwrap_err();
    assert_eq!(err.to_string(), runner::OUTPUT_LIMIT_EXHAUSTED);
    assert_eq!(t.requests().len(), 3);
    let nudges = |s: &Session| {
        s.messages
            .iter()
            .filter(|m| m.parts == [Part::Text(runner::CONTINUE_AFTER_OUTPUT_LIMIT.into())])
            .count()
    };
    assert_eq!(nudges(&t.s), 2);
    t.push([finish("length", "Partial"), text("Finished")]);
    t.prompt("Try a new response").await.unwrap();
    assert_eq!(t.requests().len(), 5);
    assert_eq!(nudges(&t.s), 3);
}

#[tokio::test(flavor = "multi_thread")]
async fn oc_session_compacts_when_the_provider_cuts_an_oversized_prompt_to_its_window_and_replies_with_nothing(
) {
    let mut t = start(Setup {
        models: json!({"m": {"limit": {"context": 200000, "output": 8000}}}),
        ..Default::default()
    })
    .await;
    t.push([
        sse(&[
            json!({"choices": [{"delta": {}, "finish_reason": "length"}]}),
            json!({"choices": [], "usage": {"prompt_tokens": 199994, "completion_tokens": 0}}),
        ]),
        text("## Objective\n- summary"),
        text("Done"),
    ]);
    t.prompt("Large prompt").await.unwrap();
    let reqs = t.requests();
    assert_eq!(reqs.len(), 3);
    assert!(reqs[1]["messages"]
        .to_string()
        .contains("Do not continue the task or call tools."));
    assert_eq!(texts(&t.s).last().unwrap(), "Done");
}

#[tokio::test(flavor = "multi_thread")]
async fn oc_session_projects_content_filter_finishes_as_visible_terminal_failures() {
    let mut t = plain().await;
    t.push([sse(&[
        json!({"choices": [{"delta": {"content": "Partial"}, "finish_reason": "content_filter"}]}),
        json!({"choices": [], "usage": {"prompt_tokens": 8, "completion_tokens": 3}}),
    ])]);
    let err = t.prompt("Blocked response").await.unwrap_err();
    assert_eq!(err.to_string(), "Provider blocked the response");
    assert_eq!(texts(&t.s), ["Partial"]);
    assert_eq!(
        t.s.usage,
        Usage {
            input: 8,
            output: 3,
            total: Some(11),
            ..Default::default()
        }
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn oc_session_message_omits_empty_assistant_turns() {
    let mut t = plain().await;
    // The first turn's empty response gets the no-reply nudge (D90), and
    // its empty answer ends the turn.
    t.push([text(""), text(""), text("second")]);
    t.prompt("First").await.unwrap();
    t.prompt("Second").await.unwrap();
    assert_eq!(roles(&t.requests()[2])[1..], ["user", "user", "user"]);
}

// --- No reply (D90) ---

/// How many no-reply nudges the session holds.
fn nudges(s: &Session) -> usize {
    s.messages
        .iter()
        .filter(|m| m.parts == [Part::Text(runner::NO_REPLY_NUDGE.into())])
        .count()
}

/// A local model's failed fetches ended the turn with no text at all; the
/// user saw nothing. The model is asked once, hidden, and its answer ends
/// the turn.
#[tokio::test(flavor = "multi_thread")]
async fn a_turn_ending_with_no_reply_is_nudged_once() {
    let mut t = start(Setup {
        store: true,
        ..Default::default()
    })
    .await;
    t.push([
        call("call-1", "glob", json!({"pattern": "*.nothing"})),
        text(""),
        text("I found no matching files."),
    ]);
    t.prompt("Find the files").await.unwrap();
    let reqs = t.requests();
    assert_eq!(reqs.len(), 3);
    let last = last_message(&reqs[2]);
    assert_eq!(last["role"], "user");
    assert_eq!(last["content"], runner::NO_REPLY_NUDGE);
    assert_eq!(texts(&t.s).last().unwrap(), "I found no matching files.");
    assert!(t
        .seen
        .lock()
        .unwrap()
        .text
        .contains("I found no matching files."));
    // Stored, but as the engine's: never shown or counted as a prompt.
    assert_eq!(nudges(&t.s), 1);
    let nudge =
        t.s.messages
            .iter()
            .find(|m| m.parts == [Part::Text(runner::NO_REPLY_NUDGE.into())])
            .unwrap();
    assert!(runner::is_engine(nudge));
    assert!(t.s.stopped().is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn the_no_reply_nudge_is_never_sent_twice_in_a_turn() {
    let mut t = plain().await;
    // Whitespace is no reply either.
    t.push([text(""), text("  \n\t ")]);
    t.prompt("Hello").await.unwrap();
    assert_eq!(t.requests().len(), 2, "one nudge, then the turn ends");
    assert_eq!(nudges(&t.s), 1);
    // Each turn gets its own.
    t.push([text(""), text("Here it is.")]);
    t.prompt("Again").await.unwrap();
    assert_eq!(t.requests().len(), 4);
    assert_eq!(nudges(&t.s), 2);
    assert_eq!(texts(&t.s).last().unwrap(), "Here it is.");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_turn_with_a_reply_is_not_nudged() {
    let mut t = plain().await;
    t.push([
        call("call-1", "glob", json!({"pattern": "*"})),
        text("Done."),
    ]);
    t.prompt("Go").await.unwrap();
    assert_eq!(t.requests().len(), 2);
    // Text before the calls and none after is still no reply at the end.
    t.push([
        sse(&[
            json!({"choices": [{"delta": {"content": "Let me look."}}]}),
            json!({"choices": [{"delta": {"tool_calls": [{"index": 0, "id": "call-2", "type": "function", "function": {"name": "glob", "arguments": "{\"pattern\":\"*\"}"}}]}, "finish_reason": "tool_calls"}]}),
        ]),
        text(""),
        text("Nothing there."),
    ]);
    t.prompt("Look").await.unwrap();
    assert_eq!(t.requests().len(), 5);
    assert_eq!(nudges(&t.s), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stopped_turn_is_not_nudged() {
    let mut t = plain().await;
    // The user stops the turn while the model is still responding.
    t.push([HANG.to_string()]);
    let stopped = tokio::time::timeout(Duration::from_millis(300), t.prompt("Go")).await;
    assert!(stopped.is_err(), "the turn was stopped, not finished");
    assert_eq!(t.requests().len(), 1);
    assert_eq!(nudges(&t.s), 0);
    // A declined call stops the turn too: nothing more is sent.
    let mut t = start(Setup {
        extra: json!({"permissions": [{"action": "glob", "resource": "*", "effect": "ask"}]}),
        reply: Reply::Reject(None),
        ..Default::default()
    })
    .await;
    t.push([call("call-1", "glob", json!({"pattern": "*"}))]);
    t.prompt("Go").await.unwrap();
    assert!(t.s.stopped().is_some());
    assert_eq!(t.requests().len(), 1);
    assert_eq!(nudges(&t.s), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_forced_final_step_or_an_error_is_not_nudged() {
    // The final step is forced to text: an empty one still ends the turn.
    let mut t = start(Setup {
        extra: json!({"agents": {"build": {"steps": 2}}}),
        ..Default::default()
    })
    .await;
    t.push([call("call-1", "glob", json!({"pattern": "*"})), text("")]);
    t.prompt("Go").await.unwrap();
    assert_eq!(t.requests().len(), 2);
    assert_eq!(nudges(&t.s), 0);
    // A response the provider's filter stopped is an error, not silence.
    let mut t = plain().await;
    t.push([finish("content_filter", "")]);
    t.prompt("Go").await.unwrap_err();
    assert_eq!(t.requests().len(), 1);
    assert_eq!(nudges(&t.s), 0);
    // A response cut off by the output limit gets its own continuation.
    let mut t = plain().await;
    t.push([finish("length", ""), text("The rest.")]);
    t.prompt("Go").await.unwrap();
    assert_eq!(t.requests().len(), 2);
    assert_eq!(
        last_message(&t.requests()[1])["content"],
        runner::CONTINUE_AFTER_OUTPUT_LIMIT
    );
    assert_eq!(nudges(&t.s), 0);
}

// --- Retries ---

#[tokio::test(flavor = "multi_thread")]
async fn oc_session_retries_a_model_call_without_consuming_the_logical_agent_step() {
    let mut t = start(Setup {
        extra: json!({"agents": {"build": {"steps": 2}}}),
        ..Default::default()
    })
    .await;
    t.push([
        status(500, json!({"error": {"message": "internal"}})),
        call("c1", "glob", json!({"pattern": "*"})),
        status(503, json!({"error": {"message": "overloaded"}})),
        text("Recovered"),
    ]);
    t.prompt("Retry").await.unwrap();
    let reqs = t.requests();
    assert_eq!(reqs.len(), 4);
    assert!(
        reqs[1].get("tool_choice").is_none(),
        "the retry was not a step"
    );
    assert_eq!(reqs[3]["tool_choice"], "none");
    let attempts: Vec<u32> = t.seen.lock().unwrap().retries.iter().map(|r| r.0).collect();
    assert_eq!(attempts, [1, 1]);
    assert_eq!(texts(&t.s), ["Recovered"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn oc_session_does_not_retry_non_eligible_provider_failures() {
    let mut t = plain().await;
    t.push([status(
        400,
        json!({"error": {"message": "bad request", "type": "invalid_request_error"}}),
    )]);
    assert!(t.prompt("Fail").await.is_err());
    assert_eq!(t.requests().len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn oc_session_records_a_usage_limit_429_without_retrying() {
    let mut t = plain().await;
    t.push([status(
        429,
        json!({"error": {"message": "You exceeded your current quota", "type": "insufficient_quota", "code": "insufficient_quota"}}),
    )]);
    let err = t.prompt("Fail").await.unwrap_err();
    assert!(err.to_string().contains("quota"));
    assert_eq!(t.requests().len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn oc_session_stops_once_the_retry_allowance_is_spent() {
    let mut t = plain().await;
    t.push((0..12).map(|_| status(503, json!({"error": {"message": "unavailable"}}))));
    assert!(t.prompt("Fail").await.is_err());
    assert_eq!(t.requests().len(), 11, "one attempt and ten retries");
}

#[tokio::test(flavor = "multi_thread")]
async fn oc_session_retries_after_a_mid_stream_failure_without_partial_text() {
    let mut t = plain().await;
    let broken = {
        let body = format!(
            "data: {}\n\ndata: {}\n\n",
            json!({"choices": [{"delta": {"content": "Partial"}}]}),
            json!({"error": {"type": "server_error", "message": "The server had an error"}})
        );
        http(200, "text/event-stream", &body)
    };
    t.push([broken, text("Recovered")]);
    t.prompt("Retry mid-stream").await.unwrap();
    let reqs = t.requests();
    assert_eq!(reqs.len(), 2);
    assert!(!reqs[1].to_string().contains("Partial"));
    assert_eq!(texts(&t.s), ["Recovered"]);
    assert_eq!(t.seen.lock().unwrap().retries.len(), 1);
}

/// A Chat stream that sends `chunks`, then fails with a request error the
/// session does not retry.
fn fails_after(chunks: &[Value]) -> String {
    let mut body: String = chunks.iter().map(|c| format!("data: {c}\n\n")).collect();
    body.push_str(&format!(
        "data: {}\n\n",
        json!({"error": {"type": "invalid_request_error", "message": "Invalid request"}})
    ));
    http(200, "text/event-stream", &body)
}

#[tokio::test(flavor = "multi_thread")]
async fn oc_session_durably_closes_partial_text_when_the_provider_stream_fails() {
    let mut t = plain().await;
    t.push([fails_after(&[
        json!({"choices": [{"delta": {"content": "Partial"}}]}),
    ])]);
    let err = t.prompt("Fail after text").await.unwrap_err();
    assert!(err.to_string().contains("Invalid request"), "{err}");
    assert_eq!(t.requests().len(), 1);
    assert_eq!(texts(&t.s), ["Partial"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn oc_session_durably_closes_partial_reasoning_when_the_provider_stream_fails() {
    let mut t = plain().await;
    t.push([fails_after(&[
        json!({"choices": [{"delta": {"reasoning_content": "Partial"}}]}),
    ])]);
    assert!(t.prompt("Fail after reasoning").await.is_err());
    let last = t.s.messages.last().unwrap();
    assert_eq!(last.role, Role::Assistant);
    assert!(matches!(&last.parts[..], [Part::Reasoning(r)] if r.text == "Partial"));
}

#[tokio::test(flavor = "multi_thread")]
async fn oc_session_durably_closes_partial_tool_input_when_the_provider_stream_fails() {
    // The call never completed, so it is not kept (OpenCode keeps it as a
    // failed tool); nothing else streamed, so no message is added.
    let mut t = plain().await;
    t.push([fails_after(&[
        json!({"choices": [{"delta": {"tool_calls": [
            {"index": 0, "id": "call-partial", "function": {"name": "echo", "arguments": "{\"va"}}
        ]}}]}),
    ])]);
    assert!(t.prompt("Fail after tool input").await.is_err());
    assert_eq!(t.s.messages.last().unwrap().role, Role::User);
}

#[tokio::test(flavor = "multi_thread")]
async fn oc_error_partial_loop_reports_only_the_failed_step_as_partial() {
    let mut t = plain().await;
    t.push([
        call("call-1", "glob", json!({"pattern": "*.none"})),
        fails_after(&[json!({"choices": [{"delta": {"content": "Partial answer"}}]})]),
    ]);
    assert!(t.prompt("Glob, then answer.").await.is_err());
    let last = t.s.messages.last().unwrap();
    assert_eq!(last.role, Role::Assistant);
    assert_eq!(last.parts, [Part::Text("Partial answer".into())]);
}

#[tokio::test(flavor = "multi_thread")]
async fn oc_session_retries_an_incomplete_stream_before_output() {
    let mut t = start(Setup {
        protocol: "anthropic-messages",
        ..Default::default()
    })
    .await;
    let ev = |kind: &str, v: Value| format!("event: {kind}\ndata: {v}\n\n");
    let start = ev(
        "message_start",
        json!({"type": "message_start", "message": {"usage": {"input_tokens": 1}}}),
    );
    let cut = http(200, "text/event-stream", &start);
    let full = http(
        200,
        "text/event-stream",
        &format!(
            "{start}{}{}{}{}",
            ev(
                "content_block_start",
                json!({"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}})
            ),
            ev(
                "content_block_delta",
                json!({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": "Recovered"}})
            ),
            ev(
                "message_delta",
                json!({"type": "message_delta", "delta": {"stop_reason": "end_turn"}, "usage": {"output_tokens": 1}})
            ),
            ev("message_stop", json!({"type": "message_stop"})),
        ),
    );
    t.push([cut, full]);
    t.prompt("Retry incomplete stream").await.unwrap();
    assert_eq!(t.requests().len(), 2);
    assert_eq!(texts(&t.s), ["Recovered"]);
}

/// A tool the provider runs (OpenCode's `providerExecuted`) shows as a
/// settled tool row, never runs here, does not continue the turn, and is
/// replayed to the provider in its own blocks.
#[tokio::test(flavor = "multi_thread")]
async fn hosted_tool_calls_settle_without_running_or_continuing() {
    let mut t = start(Setup {
        protocol: "anthropic-messages",
        models: json!({"m": {"options": {"hostedTools": ["web_search"]}}}),
        ..Default::default()
    })
    .await;
    let ev = |v: Value| format!("event: {}\ndata: {v}\n\n", v["type"].as_str().unwrap());
    let found =
        json!([{"type": "web_search_result", "url": "https://example.com", "title": "Example"}]);
    let stream: String = [
        json!({"type": "message_start", "message": {"usage": {"input_tokens": 1}}}),
        json!({"type": "content_block_start", "index": 0, "content_block": {"type": "server_tool_use", "id": "srvtoolu_1", "name": "web_search"}}),
        json!({"type": "content_block_delta", "index": 0, "delta": {"type": "input_json_delta", "partial_json": "{\"query\":\"rust\"}"}}),
        json!({"type": "content_block_stop", "index": 0}),
        json!({"type": "content_block_start", "index": 1, "content_block": {"type": "web_search_tool_result", "tool_use_id": "srvtoolu_1", "content": found}}),
        json!({"type": "content_block_stop", "index": 1}),
        json!({"type": "content_block_start", "index": 2, "content_block": {"type": "text", "text": "Found it."}}),
        json!({"type": "content_block_stop", "index": 2}),
        json!({"type": "message_delta", "delta": {"stop_reason": "end_turn"}, "usage": {"output_tokens": 1}}),
        json!({"type": "message_stop"}),
    ]
    .into_iter()
    .map(ev)
    .collect();
    t.push([http(200, "text/event-stream", &stream)]);
    t.prompt("Search").await.unwrap();
    assert_eq!(
        t.requests().len(),
        1,
        "a hosted call does not continue the turn"
    );
    assert!(t.requests()[0]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .any(|t| t["type"] == "web_search_20250305" && t["name"] == "web_search"));
    {
        let seen = t.seen.lock().unwrap();
        assert!(seen.lifecycle.contains(&"start srvtoolu_1".to_string()));
        assert_eq!(
            seen.tools,
            [("web_search".to_string(), "1 result".to_string(), false)]
        );
    }
    assert!(results(&t.s).is_empty());
    assert_eq!(texts(&t.s), ["Found it."]);

    t.push([http(
        200,
        "text/event-stream",
        &[
            json!({"type": "message_start", "message": {"usage": {"input_tokens": 1}}}),
            json!({"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": "ok"}}),
            json!({"type": "content_block_stop", "index": 0}),
            json!({"type": "message_delta", "delta": {"stop_reason": "end_turn"}, "usage": {"output_tokens": 1}}),
            json!({"type": "message_stop"}),
        ]
        .into_iter()
        .map(ev)
        .collect::<String>(),
    )]);
    t.prompt("More").await.unwrap();
    let replayed = &t.requests()[1]["messages"][1];
    assert_eq!(replayed["role"], "assistant");
    let blocks: Vec<&str> = replayed["content"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| b["type"].as_str().unwrap())
        .collect();
    assert_eq!(
        blocks,
        ["server_tool_use", "web_search_tool_result", "text"]
    );
    assert_eq!(replayed["content"][1]["content"], found);
}

/// Which search tools a request offers (D86): the local `websearch` for a
/// model with no provider search (a local or gateway Anthropic-format
/// server here), never both it and a hosted search, nothing when web search
/// is off, and the user's `hostedTools` always as written.
#[tokio::test(flavor = "multi_thread")]
async fn web_search_offers_one_search_tool_per_request() {
    let done: String = [
        json!({"type": "message_start", "message": {"usage": {"input_tokens": 1}}}),
        json!({"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": "ok"}}),
        json!({"type": "content_block_stop", "index": 0}),
        json!({"type": "message_delta", "delta": {"stop_reason": "end_turn"}, "usage": {"output_tokens": 1}}),
        json!({"type": "message_stop"}),
    ]
    .into_iter()
    .map(|v| format!("event: {}\ndata: {v}\n\n", v["type"].as_str().unwrap()))
    .collect();
    // (models, extra config) -> (local websearch offered, hosted search sent)
    let cases = [
        // The regression: a model whose server runs no search still gets one.
        (json!({}), json!({}), true, false),
        // A hosted search the user asked for is the only search tool.
        (
            json!({"m": {"options": {"hostedTools": ["web_search"]}}}),
            json!({}),
            false,
            true,
        ),
        // An empty list turns the provider's search off; the local one stays.
        (
            json!({"m": {"options": {"hostedTools": []}}}),
            json!({}),
            true,
            false,
        ),
        // Off: neither (the user's own hostedTools would still go out).
        (json!({}), json!({"websearch": false}), false, false),
        (
            json!({}),
            json!({"websearch": {"enabled": false}}),
            false,
            false,
        ),
        (
            json!({"m": {"options": {"hostedTools": ["web_search"]}}}),
            json!({"websearch": {"mode": "off"}}),
            false,
            true,
        ),
        // A backend chosen by name is offered; explicit hostedTools still win.
        (
            json!({}),
            json!({"websearch": {"mode": "duckduckgo"}}),
            true,
            false,
        ),
        (
            json!({"m": {"options": {"hostedTools": ["web_search"]}}}),
            json!({"websearch": {"mode": "exa"}}),
            true,
            true,
        ),
    ];
    for (models, extra, local, hosted) in cases {
        let mut t = start(Setup {
            protocol: "anthropic-messages",
            models: models.clone(),
            extra: extra.clone(),
            ..Default::default()
        })
        .await;
        t.push([http(200, "text/event-stream", &done)]);
        t.prompt("hi").await.unwrap();
        let req = &t.requests()[0];
        let tools = req["tools"].as_array().cloned().unwrap_or_default();
        let has_local = tools.iter().any(|t| t["name"] == "websearch");
        let has_hosted = tools.iter().any(|t| t["type"] == "web_search_20250305");
        assert_eq!(
            (has_local, has_hosted),
            (local, hosted),
            "{models} {extra}: {tools:?}"
        );
    }
}

/// A finished answer, "ok", in `protocol`'s stream format.
fn done_stream(protocol: &str) -> String {
    let sse = |evs: Vec<Value>, named: bool| -> String {
        evs.into_iter()
            .map(|v| {
                if named {
                    format!("event: {}\ndata: {v}\n\n", v["type"].as_str().unwrap())
                } else {
                    format!("data: {v}\n\n")
                }
            })
            .collect()
    };
    let body = match protocol {
        "anthropic-messages" => sse(
            vec![
                json!({"type": "message_start", "message": {"usage": {"input_tokens": 1}}}),
                json!({"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": "ok"}}),
                json!({"type": "content_block_stop", "index": 0}),
                json!({"type": "message_delta", "delta": {"stop_reason": "end_turn"}, "usage": {"output_tokens": 1}}),
                json!({"type": "message_stop"}),
            ],
            true,
        ),
        "openai-responses" => sse(
            vec![
                json!({"type": "response.created", "response": {"id": "resp_1"}}),
                json!({"type": "response.output_item.added", "item": {"type": "message", "id": "m1"}}),
                json!({"type": "response.output_text.delta", "item_id": "m1", "delta": "ok"}),
                json!({"type": "response.completed", "response": {"id": "resp_1", "status": "completed"}}),
            ],
            true,
        ),
        _ => sse(
            vec![
                json!({"candidates": [{"content": {"role": "model", "parts": [{"text": "ok"}]}, "finishReason": "STOP"}],
                "usageMetadata": {"promptTokenCount": 1, "candidatesTokenCount": 1}}),
            ],
            false,
        ),
    };
    http(200, "text/event-stream", &body)
}

/// Whether a request carried the hosted search, and the local `websearch`.
fn search_tools(req: &Value) -> (bool, bool) {
    let tools = req["tools"].to_string();
    let hosted = tools.contains("\"web_search_20250305\"")
        || tools.contains("\"type\":\"web_search\"")
        || tools.contains("\"googleSearch\"");
    (hosted, tools.contains("\"websearch\""))
}

/// Refusal shapes of the default search tool (D86), per protocol: the
/// provider's 400 body (Anthropic's disabled-organization and unsupported
/// model errors, OpenAI's hosted-tool error, Gemini's grounding and
/// function-calling errors).
const REFUSALS: &[(&str, &str, &str)] = &[
    (
        "anthropic-messages",
        "web_search",
        r#"{"type":"error","error":{"type":"invalid_request_error","message":"Web search is not enabled for this organization. An admin can turn it on in the Console."}}"#,
    ),
    (
        "anthropic-messages",
        "web_search",
        r#"{"type":"error","error":{"type":"invalid_request_error","message":"tools.0: 'web_search_20250305' is not supported on this model"}}"#,
    ),
    (
        "openai-responses",
        "web_search",
        r#"{"error":{"message":"Hosted tool 'web_search' is not supported with this model.","type":"invalid_request_error","param":"tools","code":null}}"#,
    ),
    (
        "google-gemini",
        "google_search",
        r#"{"error":{"code":400,"message":"Search Grounding is not supported.","status":"INVALID_ARGUMENT"}}"#,
    ),
    (
        "google-gemini",
        "google_search",
        r#"{"error":{"code":400,"message":"Tool use with function calling is unsupported","status":"INVALID_ARGUMENT"}}"#,
    ),
];

async fn first_party(protocol: &'static str, tool: &'static str, models: Value) -> T {
    let mut t = start(Setup {
        protocol,
        models,
        ..Default::default()
    })
    .await;
    t.s.set_provider_search(Some(tool));
    t
}

/// A provider that refuses the search tool Telchar added gets the request
/// once more without it; the model then uses the built-in `websearch` for
/// the rest of the session, and the user is told once.
#[tokio::test(flavor = "multi_thread")]
async fn a_refused_default_search_is_retried_without_it_and_the_session_switches() {
    for (protocol, tool, body) in REFUSALS {
        let mut t = first_party(protocol, tool, json!({})).await;
        t.push([
            http(400, "application/json", body),
            done_stream(protocol),
            done_stream(protocol),
        ]);
        t.prompt("search something")
            .await
            .unwrap_or_else(|e| panic!("{protocol}: {e:#}"));
        let reqs = t.requests();
        assert_eq!(reqs.len(), 2, "{protocol}: {body}");
        assert_eq!(search_tools(&reqs[0]), (true, false), "{protocol}");
        assert_eq!(search_tools(&reqs[1]), (false, true), "{protocol}");
        let notices = t.seen.lock().unwrap().notices.clone();
        assert_eq!(
            notices
                .iter()
                .filter(|n| n.starts_with(
                    "Web search isn't available for this model at fake; using the built-in search."
                ))
                .count(),
            1,
            "{protocol}: {notices:?}"
        );
        // The next request in the session uses the local tool.
        t.prompt("again").await.unwrap();
        let reqs = t.requests();
        assert_eq!(reqs.len(), 3);
        assert_eq!(search_tools(&reqs[2]), (false, true), "{protocol}");
    }
}

/// Other 400s surface as before, an explicit `hostedTools` is never
/// retried, and a retry that fails too is not retried again.
#[tokio::test(flavor = "multi_thread")]
async fn only_a_refusal_of_the_default_search_is_retried_and_only_once() {
    let (protocol, tool, refusal) = REFUSALS[0];
    // A 400 about something else, even one naming the tool.
    for other in [
        r#"{"type":"error","error":{"type":"invalid_request_error","message":"max_tokens: must be at most 8192"}}"#,
        r#"{"type":"error","error":{"type":"invalid_request_error","message":"tools.0.max_uses: must be greater than 0 (web_search)"}}"#,
    ] {
        let mut t = first_party(protocol, tool, json!({})).await;
        t.push([http(400, "application/json", other), done_stream(protocol)]);
        assert!(t.prompt("hi").await.is_err());
        assert_eq!(t.requests().len(), 1, "{other}");
        assert!(t
            .seen
            .lock()
            .unwrap()
            .notices
            .iter()
            .all(|n| !n.contains("Web search")));
    }
    // The same refusal on a 500 is the ordinary retry path, not this one.
    let mut t = first_party(protocol, tool, json!({})).await;
    t.push([
        http(500, "application/json", refusal),
        done_stream(protocol),
    ]);
    t.prompt("hi").await.unwrap();
    assert_eq!(search_tools(&t.requests()[1]), (true, false));
    // The user's own hostedTools: the error stands.
    let mut t = first_party(
        protocol,
        tool,
        json!({"m": {"options": {"hostedTools": ["web_search"]}}}),
    )
    .await;
    t.push([
        http(400, "application/json", refusal),
        done_stream(protocol),
    ]);
    let err = t.prompt("hi").await.unwrap_err();
    assert!(format!("{err:#}").contains("not enabled"), "{err:#}");
    assert_eq!(t.requests().len(), 1);
    // The retry refused too: no loop.
    let mut t = first_party(protocol, tool, json!({})).await;
    t.push([
        http(400, "application/json", refusal),
        http(400, "application/json", refusal),
        done_stream(protocol),
    ]);
    assert!(t.prompt("hi").await.is_err());
    assert_eq!(t.requests().len(), 2);
}

// --- Interrupted turns ---

#[tokio::test(flavor = "multi_thread")]
async fn oc_session_durably_fails_local_tools_left_running_by_a_prior_process_before_continuing() {
    isolate();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let db = root.join("sessions.db");
    let st = Store::open(&db).unwrap();
    st.create(&Info {
        id: "ses_interrupted".into(),
        directory: root.display().to_string(),
        title: Some("t".into()),
        agent: "build".into(),
        model: "fake/m".into(),
        parent_id: None,
        created: store::now(),
        updated: store::now(),
        usage: Usage::default(),
    })
    .unwrap();
    for message in [
        Message::user("Recover interrupted tool"),
        Message {
            role: Role::Assistant,
            parts: vec![Part::ToolCall {
                id: "call-interrupted".into(),
                name: "glob".into(),
                input: json!({"pattern": "stale"}),
                meta: None,
            }],
        },
    ] {
        st.append("ses_interrupted", &Record::Message { message })
            .unwrap();
    }
    let script: Shared = Arc::default();
    let base = model(script.clone()).await;
    let loaded = Loaded {
        config: config(&base, json!({})),
        files: vec![],
        root: root.clone(),
        ..Default::default()
    };
    let opts = Options {
        agent: None,
        model: None,
        resume: Some("ses_interrupted".into()),
        title: None,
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
        Some(Store::open(&db).unwrap()),
    )
    .unwrap();
    let mut sink = Rec(Arc::default());
    s.prompt("Continue", &mut sink).await.unwrap();
    let body = script.lock().unwrap().log[0].clone();
    assert_eq!(roles(&body)[1..], ["user", "assistant", "tool", "user"]);
    let tool = &body["messages"][3];
    assert_eq!(tool["content"], "Tool execution interrupted: glob");
    // Recorded, so a reload sees the same history.
    let hist = st.history("ses_interrupted").unwrap();
    assert!(
        matches!(&hist[2].parts[0], Part::ToolResult { is_error: true, content, .. } if content == "Tool execution interrupted: glob")
    );
}

// --- Subagents (tool-subagent.test.ts, subagent-report.test.ts) ---

fn reviewer(extra: Value) -> Setup {
    let mut cfg = json!({"agents": {"reviewer": {"description": "Reviews", "mode": "subagent", "system": "You review code."}}});
    for (k, v) in extra.as_object().unwrap() {
        cfg[k] = v.clone();
    }
    Setup {
        extra: cfg,
        store: true,
        ..Default::default()
    }
}

fn subagent(id: &str, input: Value) -> String {
    call(id, "subagent", input)
}

#[tokio::test(flavor = "multi_thread")]
async fn oc_subagent_starts_a_child_session_and_returns_its_report() {
    let mut t = start(reviewer(json!({}))).await;
    t.push([
        subagent(
            "call-subagent",
            json!({"agent": "reviewer", "description": "review", "prompt": "review this", "model": "", "sessionID": ""}),
        ),
        text("Looks fine."),
        text("Parent done"),
    ]);
    t.prompt("Delegate").await.unwrap();
    let reqs = t.requests();
    assert_eq!(reqs.len(), 3);
    let child_prompt = last_message(&reqs[1])["content"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(
        child_prompt,
        "You are a subagent spawned by another session.\nreview this"
    );
    let r = &results(&t.s)[0];
    assert!(!r.2);
    let re = regex::Regex::new(r#"^<subagent sessionID="(ses_[0-9a-f]+)" state="completed" description="review">\nLooks fine.\n</subagent>$"#).unwrap();
    let child = re.captures(&r.1).unwrap_or_else(|| panic!("{}", r.1))[1].to_string();
    let st = t.store();
    let info = st.get(&child).unwrap().unwrap();
    assert_eq!(info.parent_id.as_deref(), Some(t.s.id.as_str()));
    assert_eq!(info.agent, "reviewer");
    assert_eq!(info.title.as_deref(), Some("review"));
}

/// D120: a subagent with a `steps` never asks: its summary step runs and
/// its report says `state="step_limit"`, to continue with its sessionID.
/// Without one it has no limit.
#[tokio::test(flavor = "multi_thread")]
async fn a_subagent_at_its_limit_reports_step_limit() {
    let asks = Arc::new(LimitAsks::default());
    let mut setup = reviewer(json!({}));
    setup.extra["agents"]["reviewer"]["steps"] = json!(2);
    setup.asker = Some(asks.clone());
    let mut t = start(setup).await;
    // The parent is watched; its child still never asks.
    t.s.ask_at_step_limit();
    t.push([
        subagent(
            "call-subagent",
            json!({"agent": "reviewer", "description": "review", "prompt": "review this"}),
        ),
        call("child-1", "glob", json!({"pattern": "a*"})),
        text("Partial review."),
        text("Parent done"),
    ]);
    t.prompt("Delegate").await.unwrap();
    assert!(
        asks.asked
            .lock()
            .unwrap()
            .iter()
            .all(|a| a.0 != "step_limit"),
        "{:?}",
        asks.asked.lock().unwrap()
    );
    let reqs = t.requests();
    assert_eq!(reqs[2]["tool_choice"], "none");
    let r = &results(&t.s)[0];
    assert!(!r.2, "{}", r.1);
    let re = regex::Regex::new(r#"^<subagent sessionID="ses_[0-9a-f]+" state="step_limit" description="review">\nStopped at the step limit\. Pass this sessionID to continue\.\n\nPartial review\.\n</subagent>$"#).unwrap();
    assert!(re.is_match(&r.1), "{}", r.1);
}

/// D117 regression under D120 (fixed): a headless agent's subagent is
/// unattended too, so one with no `steps` keeps the 200-step limit and
/// gets the summary step there; it ran without bound.
#[tokio::test(flavor = "multi_thread")]
async fn a_headless_agents_subagent_keeps_the_limit() {
    let mut t = start(reviewer(json!({}))).await;
    t.s.set_unattended(true);
    let n = session::DEFAULT_MAX_STEPS as usize;
    t.push([subagent(
        "call-subagent",
        json!({"agent": "reviewer", "description": "review", "prompt": "review this"}),
    )]);
    t.push((1..n).map(|i| {
        call(
            &format!("child-{i}"),
            "glob",
            json!({"pattern": format!("{i}*")}),
        )
    }));
    t.push([text("Partial review."), text("Parent done")]);
    t.prompt("Delegate").await.unwrap();
    let reqs = t.requests();
    assert_eq!(reqs.len(), n + 2);
    assert_eq!(reqs[n]["tool_choice"], "none");
    let r = &results(&t.s)[0];
    assert!(r.1.contains(r#"state="step_limit""#), "{}", r.1);
}

#[tokio::test(flavor = "multi_thread")]
async fn oc_subagent_continues_an_existing_child_session() {
    let mut t = start(reviewer(json!({}))).await;
    t.push([
        subagent(
            "c1",
            json!({"agent": "reviewer", "description": "review", "prompt": "review this"}),
        ),
        text("First report"),
        text("ok"),
    ]);
    t.prompt("Delegate").await.unwrap();
    let child = regex::Regex::new(r#"sessionID="([^"]+)""#)
        .unwrap()
        .captures(&results(&t.s)[0].1)
        .unwrap()[1]
        .to_string();
    t.push([
        subagent(
            "c2",
            json!({"agent": "reviewer", "description": "follow up", "prompt": "continue this", "sessionID": child}),
        ),
        text("Second report"),
        text("ok"),
    ]);
    t.prompt("Follow up").await.unwrap();
    let reqs = t.requests();
    let child_req = &reqs[4];
    let users: Vec<String> = child_req["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|m| m["role"] == "user")
        .map(|m| m["content"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(
        users,
        [
            "You are a subagent spawned by another session.\nreview this",
            "continue this"
        ]
    );
    assert!(results(&t.s)[1]
        .1
        .contains(&format!("sessionID=\"{child}\"")));
    assert!(results(&t.s)[1].1.contains("Second report"));
}

#[tokio::test(flavor = "multi_thread")]
async fn oc_subagent_rejects_unrelated_children() {
    let mut t = start(reviewer(json!({}))).await;
    let me = t.s.id.clone();
    t.push([
        calls(&[
            ("c-missing", "subagent", &json!({"agent": "reviewer", "description": "follow up", "prompt": "continue", "sessionID": "ses_missing"}).to_string()),
            ("c-parent", "subagent", &json!({"agent": "reviewer", "description": "follow up", "prompt": "continue", "sessionID": me}).to_string()),
        ]),
        text("ok"),
    ]);
    t.prompt("Continue the wrong ones").await.unwrap();
    let r = results(&t.s);
    assert_eq!(r[0].1, "Subagent session not found: ses_missing");
    assert_eq!(
        r[1].1,
        format!("Session {me} is not a child of the current session")
    );
    assert!(r[0].2 && r[1].2);
    assert_eq!(t.requests().len(), 2, "no child ran");
}

#[tokio::test(flavor = "multi_thread")]
async fn oc_subagent_prevents_subagents_from_launching_subagents_by_default() {
    let mut t = start(reviewer(json!({}))).await;
    t.push([
        subagent(
            "c1",
            json!({"agent": "reviewer", "description": "outer", "prompt": "go"}),
        ),
        subagent(
            "c2",
            json!({"agent": "reviewer", "description": "nested", "prompt": "should fail"}),
        ),
        text("child done"),
        text("parent done"),
    ]);
    t.prompt("Nest").await.unwrap();
    assert_eq!(t.requests().len(), 4);
    let nested = last_message(&t.requests()[2]).clone();
    assert!(nested["content"]
        .as_str()
        .unwrap()
        .starts_with("Subagent depth limit reached (1)."));
}

#[tokio::test(flavor = "multi_thread")]
async fn oc_subagent_allows_nested_subagents_up_to_the_configured_depth() {
    let mut t = start(reviewer(json!({"subagent_depth": 2}))).await;
    t.push([
        subagent(
            "c1",
            json!({"agent": "reviewer", "description": "outer", "prompt": "go"}),
        ),
        subagent(
            "c2",
            json!({"agent": "reviewer", "description": "nested", "prompt": "should run"}),
        ),
        text("grandchild done"),
        text("child done"),
        text("parent done"),
    ]);
    t.prompt("Nest").await.unwrap();
    assert_eq!(t.requests().len(), 5);
    let nested = last_message(&t.requests()[3]).clone();
    assert!(nested["content"]
        .as_str()
        .unwrap()
        .contains("state=\"completed\" description=\"nested\""));
}

#[tokio::test(flavor = "multi_thread")]
async fn oc_subagent_reports_failures() {
    let mut t = start(reviewer(json!({}))).await;
    t.push([
        subagent(
            "c1",
            json!({"agent": "reviewer", "description": "review", "prompt": "go"}),
        ),
        status(
            400,
            json!({"error": {"message": "Disconnected", "type": "invalid_request_error"}}),
        ),
        text("parent saw it"),
    ]);
    t.prompt("Delegate").await.unwrap();
    let r = &results(&t.s)[0];
    assert!(r.2);
    assert!(
        r.1.contains("state=\"error\" description=\"review\""),
        "{}",
        r.1
    );
    assert!(r.1.contains("Disconnected"));
}

#[tokio::test(flavor = "multi_thread")]
async fn oc_subagent_reports_a_cancelled_child() {
    let mut cfg = reviewer(json!({}));
    cfg.extra["agents"]["reviewer"]["permissions"] =
        json!([{"action": "glob", "resource": "*", "effect": "ask"}]);
    cfg.reply = Reply::Reject(None);
    // The parent may start the subagent without asking.
    cfg.extra["permissions"] = json!([{"action": "subagent", "resource": "*", "effect": "allow"}]);
    let mut t = start(cfg).await;
    t.push([
        subagent(
            "c1",
            json!({"agent": "reviewer", "description": "review", "prompt": "go"}),
        ),
        call("g1", "glob", json!({"pattern": "*"})),
        text("parent continues"),
    ]);
    t.prompt("Delegate").await.unwrap();
    let r = &results(&t.s);
    let report = &r.iter().find(|r| r.0 == "c1").unwrap().1;
    assert!(report.contains("state=\"cancelled\""), "{report}");
    assert!(report.contains("Subagent cancelled"));
    assert!(t.s.stopped().is_none(), "the parent keeps going");
    assert_eq!(texts(&t.s), ["parent continues"]);
}

// --- Revert (session-revert.test.ts) ---

// `session-revert.test.ts`: a rename the turn's patch tool made is undone
// and redone without losing either path. Adapted: the rename is a patch
// move, since undo tracks only what Telchar's tools change (D111).
#[tokio::test(flavor = "multi_thread")]
async fn oc_session_revert_undoes_and_restores_a_file_rename_without_losing_either_path() {
    let mut t = start(Setup {
        extra: json!({"snapshots": true, "model": "fake/gpt-5"}),
        store: true,
        ..Default::default()
    })
    .await;
    let root = t.dir.path().canonicalize().unwrap();
    std::fs::write(root.join("old name.txt"), "Preserve this content.\n").unwrap();
    t.push([
        call(
            "c1",
            "patch",
            json!({"patchText": "*** Begin Patch\n*** Update File: old name.txt\n*** Move to: new name.txt\n@@\n-Preserve this content.\n+Preserve this content.\n*** End Patch"}),
        ),
        text("Renamed"),
    ]);
    t.prompt("Rename the file").await.unwrap();
    assert!(root.join("new name.txt").exists(), "{:?}", results(&t.s));
    assert!(!root.join("old name.txt").exists());
    let db = t.store();
    let snaps = Snapshots::for_project(&root).unwrap();
    let mut changes = session::undo(&db, &t.s.id, &snaps).unwrap().unwrap();
    changes.changes.sort_by(|a, b| a.path.cmp(&b.path));
    assert_eq!(
        changes
            .iter()
            .map(|c| (c.path.as_str(), c.status))
            .collect::<Vec<_>>(),
        [("new name.txt", 'A'), ("old name.txt", 'D')]
    );
    assert!(!root.join("new name.txt").exists());
    assert_eq!(
        std::fs::read_to_string(root.join("old name.txt")).unwrap(),
        "Preserve this content.\n"
    );
    session::redo(&db, &t.s.id, &snaps).unwrap().unwrap();
    assert!(!root.join("old name.txt").exists());
    assert_eq!(
        std::fs::read_to_string(root.join("new name.txt")).unwrap(),
        "Preserve this content.\n"
    );
}

// Undo restores what Telchar's own tools changed (D111): a file written
// or edited goes back, a shell command's rename stays (as in Claude Code),
// and an edit made after the turn is kept.
#[tokio::test(flavor = "multi_thread")]
async fn undo_restores_the_files_the_turns_tools_changed_and_redo_reapplies_them() {
    let mut t = start(Setup {
        extra: json!({"snapshots": true}),
        store: true,
        ..Default::default()
    })
    .await;
    let root = t.dir.path().canonicalize().unwrap();
    std::fs::write(root.join("old name.txt"), "Preserve this content.\n").unwrap();
    std::fs::write(root.join("edited.txt"), "before\n").unwrap();
    std::fs::write(root.join("unrelated.txt"), "Unrelated content.\n").unwrap();
    t.push([
        call(
            "c1",
            "shell",
            json!({"command": "mv 'old name.txt' 'new name.txt'", "description": "rename"}),
        ),
        call(
            "c2",
            "write",
            json!({"path": "made.txt", "content": "made\n"}),
        ),
        call(
            "c3",
            "edit",
            json!({"path": "edited.txt", "oldString": "before", "newString": "after"}),
        ),
        text("Done"),
    ]);
    t.prompt("Change the files").await.unwrap();
    assert!(root.join("new name.txt").exists());
    assert_eq!(
        std::fs::read_to_string(root.join("edited.txt")).unwrap(),
        "after\n"
    );
    // An edit made after the turn is not the turn's to undo.
    std::fs::write(root.join("unrelated.txt"), "Keep this later edit.\n").unwrap();
    let db = t.store();
    let snaps = Snapshots::for_project(&root).unwrap();
    let mut changes = session::undo(&db, &t.s.id, &snaps).unwrap().unwrap();
    assert_eq!(changes.note(), None);
    changes.changes.sort_by(|a, b| a.path.cmp(&b.path));
    assert_eq!(
        changes
            .iter()
            .map(|c| (c.path.as_str(), c.status))
            .collect::<Vec<_>>(),
        [("edited.txt", 'M'), ("made.txt", 'A')]
    );
    assert!(!root.join("made.txt").exists());
    assert_eq!(
        std::fs::read_to_string(root.join("edited.txt")).unwrap(),
        "before\n"
    );
    // The shell's rename isn't tracked, so it stays.
    assert!(root.join("new name.txt").exists());
    assert!(!root.join("old name.txt").exists());
    assert_eq!(
        std::fs::read_to_string(root.join("unrelated.txt")).unwrap(),
        "Keep this later edit.\n"
    );
    let redone = session::redo(&db, &t.s.id, &snaps).unwrap().unwrap();
    assert_eq!(redone.len(), 2);
    assert_eq!(
        std::fs::read_to_string(root.join("made.txt")).unwrap(),
        "made\n"
    );
    assert_eq!(
        std::fs::read_to_string(root.join("edited.txt")).unwrap(),
        "after\n"
    );
    assert_eq!(
        std::fs::read_to_string(root.join("unrelated.txt")).unwrap(),
        "Keep this later edit.\n"
    );
}

// --- Engine fixes found in review (not OpenCode ports) ---

/// An OpenAI chat stream that answers `t` and reports token usage.
fn text_with_usage(t: &str, input: u64, output: u64) -> String {
    sse(&[
        json!({"choices": [{"delta": {"content": t}, "finish_reason": "stop"}]}),
        json!({"choices": [], "usage": {"prompt_tokens": input, "completion_tokens": output}}),
    ])
}

/// Fixed: a reloaded session's spending came from its stored total, taken
/// as all billed when any step was billed, so a session mixing billed and
/// unbilled steps lost the unbilled ones' cost (the TUI's status after a
/// reload). The unbilled part is now stored beside the total.
#[tokio::test(flavor = "multi_thread")]
async fn spending_of_mixed_billed_and_unbilled_steps_survives_a_reload() {
    let mut t = start(Setup {
        store: true,
        ..Default::default()
    })
    .await;
    t.push([sse(&[
        json!({"choices": [{"delta": {"content": "billed"}, "finish_reason": "stop"}]}),
        json!({"choices": [], "usage": {"prompt_tokens": 10, "completion_tokens": 1, "cost": 0.5}}),
    ])]);
    t.prompt("one").await.unwrap();
    t.push([text_with_usage("unbilled", 1000, 100)]);
    t.prompt("two").await.unwrap();
    let spend = t.s.spend();
    assert_eq!(spend.billed, Some(0.5));
    assert_eq!((spend.unbilled.input, spend.unbilled.output), (1000, 100));

    let loaded = Loaded {
        config: config("http://127.0.0.1:9/v1", json!({})),
        files: vec![],
        root: t.dir.path().canonicalize().unwrap(),
        ..Default::default()
    };
    let opts = Options {
        agent: None,
        model: None,
        resume: Some(t.s.id.clone()),
        title: None,
        parent: None,
        id: None,
        questioner: None,
        mcp: None,
    };
    let root = loaded.root.clone();
    let again = Session::new(
        &loaded,
        root,
        opts,
        Arc::new(Fixed(Reply::Once(None))),
        Some(t.store()),
    )
    .unwrap();
    assert_eq!(again.usage, t.s.usage);
    assert_eq!(again.spend(), spend);
    let price = telchar_core::config::Cost {
        input: 1.0,
        output: 10.0,
        cache_read: 0.0,
        cache_write: 0.0,
    };
    // $0.50 billed, plus 1000 input and 100 output tokens at $1 and $10 per million.
    let cost = again.spend().cost(Some(&price)).unwrap();
    assert!((cost - 0.502).abs() < 1e-9, "{cost}");
}

/// Fixed: a turn whose model answered while a background command still ran
/// waited for the command, so the TUI and server stayed busy (and `run`
/// hung) until it ended. As in OpenCode, the turn now ends; the command is
/// reported when it finishes.
#[tokio::test(flavor = "multi_thread")]
async fn a_turn_ends_while_its_background_command_runs_and_resumes_when_it_finishes() {
    let mut t = plain().await;
    // The command runs until the test lets it go, so a turn that waited for
    // it would not return in time, however slow the machine.
    let gate = t.path("go");
    let command = format!(
        "i=0; while [ ! -f '{}' ] && [ $i -lt 1200 ]; do sleep 0.05; i=$((i+1)); done; echo bg-finished",
        gate.display()
    );
    t.push([
        call(
            "c1",
            "shell",
            json!({"command": command, "description": "slow", "background": true}),
        ),
        text("Started it."),
    ]);
    tokio::time::timeout(Duration::from_secs(30), t.prompt("start it"))
        .await
        .expect("the turn waited")
        .unwrap();
    assert_eq!(t.s.background_running(), 1);
    assert_eq!(texts(&t.s), ["Started it."]);

    // Nothing finished yet: resuming does nothing.
    let mut sink = Rec(t.seen.clone());
    t.s.resume_background(&mut sink).await.unwrap();
    assert_eq!(t.requests().len(), 2);

    std::fs::write(&gate, "").unwrap();
    t.s.wait_background().await;
    assert_eq!(t.s.background_finished(), 1);
    t.push([text("It printed bg-finished.")]);
    t.s.resume_background(&mut sink).await.unwrap();
    let reqs = t.requests();
    assert_eq!(reqs.len(), 3);
    let note = last_message(&reqs[2]);
    assert_eq!(note["role"], "user");
    let note = note["content"].to_string();
    assert!(
        note.contains("<shell id=\\\"shell_1\\\"") && note.contains("bg-finished"),
        "{note}"
    );
    assert_eq!(texts(&t.s), ["Started it.", "It printed bg-finished."]);
    assert_eq!(t.s.background_finished(), 0);
}

/// The user moves a running foreground command to the background (as
/// OpenCode's `Session.background` does): the call returns at once, the
/// model is told before its next step, and the call's shell ID reached the
/// sink while it ran.
#[tokio::test(flavor = "multi_thread")]
async fn a_foreground_command_the_user_backgrounds_is_told_to_the_model() {
    let mut t = plain().await;
    t.push([
        call(
            "c1",
            "shell",
            json!({"command": "echo started; sleep 30", "description": "slow"}),
        ),
        text("Moved on."),
    ]);
    let jobs = t.s.jobs();
    let mover = tokio::spawn(async move {
        loop {
            if !jobs.background_all().is_empty() {
                return jobs;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    });
    let started = std::time::Instant::now();
    t.prompt("run it").await.unwrap();
    assert!(
        started.elapsed() < Duration::from_secs(20),
        "the call waited"
    );
    let jobs = mover.await.unwrap();
    assert_eq!(t.s.background_running(), 1);
    let reqs = t.requests();
    let msgs = reqs[1]["messages"].as_array().unwrap();
    let n = msgs.len();
    assert!(
        msgs[n - 2]["content"]
            .to_string()
            .contains("Command moved to the background (shell ID: shell_1)."),
        "{msgs:?}"
    );
    let note = msgs[n - 1]["content"].to_string();
    assert!(
        note.contains("User requested that active blocking work be moved to the background.")
            && note.contains("- shell: echo started; sleep 30"),
        "{note}"
    );
    let first = t.seen.lock().unwrap().progress[0].clone();
    assert_eq!(first, ("c1".into(), r#"{"shellID":"shell_1"}"#.into()));
    jobs.stop_all().await;
}

/// Fixed: rebuilding a session (a cancel, undo, or a mode or model switch)
/// stopped its background commands with the old session. A front end now
/// keeps the jobs and hands them to the rebuilt session, which reports them.
#[tokio::test(flavor = "multi_thread")]
async fn adopted_jobs_outlive_the_old_session_and_are_reported_by_the_new_one() {
    let mut t = plain().await;
    t.push([
        call(
            "c1",
            "shell",
            json!({"command": "sleep 1; echo survived", "description": "slow", "background": true}),
        ),
        text("Started it."),
    ]);
    t.prompt("start it").await.unwrap();
    let jobs = t.s.jobs();
    let mut u = plain().await;
    drop(t);
    u.s.adopt_jobs(jobs);
    assert_eq!(u.s.background_running(), 1);
    u.s.wait_background().await;
    assert_eq!(u.s.background_finished(), 1);
    u.push([text("Saw it.")]);
    let mut sink = Rec(u.seen.clone());
    u.s.resume_background(&mut sink).await.unwrap();
    let note = last_message(&u.requests()[0])["content"].to_string();
    assert!(
        note.contains("<shell id=\\\"shell_1\\\"") && note.contains("survived"),
        "{note}"
    );
}

/// Fixed: a resume that failed before reporting its finished commands (the
/// store failing, another process holding the turn) left them unreported,
/// so a front end waking the session for them resumed again at once: a
/// tight error loop. Resumes now back off after a failure.
#[tokio::test(flavor = "multi_thread")]
async fn a_resume_that_fails_before_reporting_backs_off() {
    let mut t = start(Setup {
        store: true,
        ..Default::default()
    })
    .await;
    // The command waits for `go`, so it cannot finish (and be reported)
    // within the turn that starts it, however the steps are scheduled.
    let go = t.data.path().join("go");
    t.push([
        call(
            "c1",
            "shell",
            json!({"command": format!("until [ -e '{}' ]; do sleep 0.02; done; echo bg-done", go.display()), "description": "quick", "background": true}),
        ),
        text("Started it."),
    ]);
    t.prompt("start it").await.unwrap();
    assert_eq!(t.s.background_finished(), 0, "still running");
    std::fs::write(&go, "").unwrap();
    t.s.wait_background().await;
    assert_eq!(t.s.background_finished(), 1);
    assert_eq!(t.s.resume_due(), None);

    // Another process holds the turn, and this session does not wait for it.
    let path = t.data.path().join("sessions.db");
    let other = store::TurnLease::acquire(&path, &t.s.id, "other", false, || {})
        .await
        .unwrap();
    t.s.set_wait_for_turn(false);
    t.s.set_retry_scale(1.0);
    let mut sink = Rec(t.seen.clone());
    let before = std::time::Instant::now();
    assert!(t.s.resume_background(&mut sink).await.is_err());
    assert_eq!(t.s.background_finished(), 1, "still unreported");
    let due = t.s.resume_due().expect("backing off");
    assert!(
        due >= before + Duration::from_millis(900),
        "{:?}",
        due - before
    );
    // A front end waits until then; held after an interrupt, not at all.
    assert_eq!(t.s.idle_wake(&mut None), session::IdleWake::At(due));
    let mut held = Some(1);
    assert_eq!(t.s.idle_wake(&mut held), session::IdleWake::Idle);
    assert_eq!(held, Some(1));

    // Called again early, the resume waits out the backoff first.
    t.s.set_retry_scale(0.0001);
    let again = std::time::Instant::now();
    assert!(t.s.resume_background(&mut sink).await.is_err());
    assert!(std::time::Instant::now() >= due, "{:?}", again.elapsed());
    assert_eq!(t.requests().len(), 2, "no model call while failing");

    // Once it can run, it reports the command and the backoff is over.
    drop(other);
    tokio::time::sleep(Duration::from_millis(5)).await;
    t.push([text("Saw it.")]);
    t.s.resume_background(&mut sink).await.unwrap();
    assert_eq!(t.s.background_finished(), 0);
    assert_eq!(t.s.resume_due(), None);
    let note = last_message(&t.requests()[2])["content"].to_string();
    assert!(note.contains("bg-done"), "{note}");
}

/// A command that finished after its turn ended is reported at the next
/// prompt, before the user's message.
#[tokio::test(flavor = "multi_thread")]
async fn a_finished_background_command_is_reported_with_the_next_prompt() {
    let mut t = plain().await;
    t.push([
        call(
            "c1",
            "shell",
            json!({"command": "sleep 0.3; echo quick", "description": "quick", "background": true}),
        ),
        text("Started."),
    ]);
    t.prompt("start it").await.unwrap();
    t.s.wait_background().await;
    t.push([text("Saw it.")]);
    t.prompt("anything new?").await.unwrap();
    let reqs = t.requests();
    let msgs = reqs.last().unwrap()["messages"].as_array().unwrap().clone();
    let n = msgs.len();
    assert!(
        msgs[n - 2]["content"].to_string().contains("quick"),
        "{msgs:?}"
    );
    assert_eq!(msgs[n - 1]["content"], "anything new?");
}

/// What a one-shot caller (`telchar run`, a subagent, an automation)
/// does: wait for the commands and let the model act on each result.
#[tokio::test(flavor = "multi_thread")]
async fn settling_waits_for_background_commands_and_resumes_the_model() {
    let mut t = plain().await;
    t.push([
        call(
            "c1",
            "shell",
            json!({"command": "sleep 0.3; echo one", "description": "a", "background": true}),
        ),
        text("Started."),
        text("Done: one."),
    ]);
    t.prompt("start it").await.unwrap();
    let mut sink = Rec(t.seen.clone());
    t.s.settle_background(&mut sink).await.unwrap();
    assert_eq!(texts(&t.s), ["Started.", "Done: one."]);
    assert_eq!(t.s.background_running() + t.s.background_finished(), 0);
    let notices = t.seen.lock().unwrap().notices.clone();
    assert!(
        notices
            .iter()
            .any(|n| n == "waiting for 1 background command: shell_1 (sleep 0.3; echo one)"),
        "{notices:?}"
    );
}

/// Fixed: when the repeat guard stopped the turn, the batch's results were
/// thrown away, so a call that really ran earlier in it (here a write) was
/// later reported to the model as interrupted.
#[tokio::test(flavor = "multi_thread")]
async fn the_repeat_guard_keeps_the_results_of_calls_that_ran() {
    let mut t = plain().await;
    let read = json!({"path": "a.txt"}).to_string();
    let write = json!({"path": "a.txt", "content": "hello"}).to_string();
    let mut batch: Vec<(&str, &str, &str)> = vec![("w", "write", write.as_str())];
    let ids: Vec<String> = (0..RepeatGuard::ABORT + 1)
        .map(|i| format!("r{i}"))
        .collect();
    for id in &ids {
        batch.push((id.as_str(), "read", read.as_str()));
    }
    batch.push(("after", "read", r#"{"path": "b.txt"}"#));
    t.push([calls(&batch)]);
    let err = t.prompt("go").await.unwrap_err();
    assert!(
        err.to_string().contains("repeated the same read call"),
        "{err}"
    );
    assert_eq!(std::fs::read_to_string(t.path("a.txt")).unwrap(), "hello");
    let r = results(&t.s);
    assert_eq!(r.len(), batch.len(), "every call is settled: {r:?}");
    assert_eq!(r[0].0, "w");
    assert!(!r[0].2 && r[0].1 != runner::TOOLS_INTERRUPTED, "{:?}", r[0]);
    assert!(!r[1].2 && r[1].1.contains("hello"), "{:?}", r[1]);
    let aborted = &r[RepeatGuard::ABORT as usize + 1];
    assert!(aborted.2 && aborted.1.contains("repeated"), "{aborted:?}");
    assert_eq!(r.last().unwrap().1, runner::TOOLS_INTERRUPTED);

    // The next request carries the real results, not "interrupted".
    t.push([text("ok")]);
    t.prompt("again").await.unwrap();
    let next = t.requests().last().unwrap().clone();
    let tool_msgs: Vec<&Value> = next["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|m| m["role"] == "tool")
        .collect();
    assert_eq!(tool_msgs.len(), batch.len());
    assert_ne!(tool_msgs[0]["content"], runner::TOOLS_INTERRUPTED);
}

/// Fixed: summary calls' tokens were dropped, understating the session's
/// usage and cost and `telchar stats`.
#[tokio::test(flavor = "multi_thread")]
async fn compaction_counts_the_summary_calls_tokens() {
    let mut t = start(Setup {
        store: true,
        ..Default::default()
    })
    .await;
    t.push([text_with_usage("one", 10, 1), text_with_usage("two", 20, 2)]);
    t.prompt("first").await.unwrap();
    t.prompt("second").await.unwrap();
    assert_eq!((t.s.usage.input, t.s.usage.output), (30, 3));
    t.push([text_with_usage("## Objective\n- summary", 70, 7)]);
    let mut sink = Rec(t.seen.clone());
    t.s.compact(&mut sink).await.unwrap();
    assert_eq!((t.s.usage.input, t.s.usage.output), (100, 10));
    let steps: Vec<(String, Usage)> = t
        .store()
        .entries(&t.s.id)
        .unwrap()
        .into_iter()
        .filter_map(|e| match e.record {
            Record::Step { model, usage } => Some((model, usage)),
            _ => None,
        })
        .collect();
    assert_eq!(steps.len(), 3);
    assert_eq!(steps[2].0, "fake/m");
    assert_eq!((steps[2].1.input, steps[2].1.output), (70, 7));
}

/// Fixed: when the system prompt and tools alone filled the window, every
/// step summarized the (already small) history again. After the first
/// compaction it now says so once and stops.
#[tokio::test(flavor = "multi_thread")]
async fn compaction_does_not_repeat_when_the_history_is_already_small() {
    let mut t = start(Setup {
        models: json!({"m": {"limit": {"context": 3000, "output": 500}}}),
        ..Default::default()
    })
    .await;
    assert!(
        t.s.estimate_prompt() > 2_550,
        "the tools alone are over the ceiling: {}",
        t.s.estimate_prompt()
    );
    let is_summary = |b: &Value| {
        b["messages"]
            .to_string()
            .contains("Do not continue the task or call tools.")
    };
    t.push([text("one")]);
    t.prompt("first").await.unwrap();
    t.push([text("## Objective\n- summary"), text("two")]);
    t.prompt("second").await.unwrap();
    assert_eq!(t.requests().iter().filter(|b| is_summary(b)).count(), 1);
    for (i, p) in ["third", "fourth"].into_iter().enumerate() {
        t.push([text(&format!("answer {i}"))]);
        t.prompt(p).await.unwrap();
    }
    assert_eq!(
        t.requests().iter().filter(|b| is_summary(b)).count(),
        1,
        "compacted again with nothing to summarize"
    );
    let notices = t.seen.lock().unwrap().notices.clone();
    let skipped: Vec<&String> = notices
        .iter()
        .filter(|n| n.contains("not compacted"))
        .collect();
    assert_eq!(skipped.len(), 1, "{notices:?}");
}

/// Fixed: the prompt estimate counted only the built-in tools, not MCP,
/// plugin, Code Mode or automation tools the model is also sent.
#[tokio::test(flavor = "multi_thread")]
async fn the_prompt_estimate_counts_every_offered_tool() {
    let plain = plain().await;
    let stored = start(Setup {
        store: true,
        ..Default::default()
    })
    .await;
    let (description, parameters) = telchar_core::automation::tool_spec();
    let spec = telchar_ai::ToolSpec {
        name: telchar_core::automation::TOOL.into(),
        description,
        parameters,
        freeform: None,
    };
    // A stored session is also offered the artifact tool and its prompt
    // section (D106).
    let (description, parameters) = telchar_core::artifact::spec();
    let artifact = telchar_ai::ToolSpec {
        name: telchar_core::artifact::TOOL.into(),
        description,
        parameters,
        freeform: None,
    };
    let extra = serde_json::to_string(&spec).unwrap().len() as u64 / 4
        + serde_json::to_string(&artifact).unwrap().len() as u64 / 4;
    let section = telchar_core::artifact::PROMPT.len() as u64 / 4;
    let diff = stored.s.estimate_prompt() - plain.s.estimate_prompt();
    assert!(
        diff.abs_diff(extra + section) <= 3,
        "{diff} vs {extra} (+{section} for the prompt section)"
    );
}
