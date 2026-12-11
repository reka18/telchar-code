//! Compaction on Claude Code's own tools (D119, #177), end to end against
//! the fake `claude` (see `claude_fake`): Claude Code compacts its own
//! context, so Telchar never compacts there (not at the ceiling, not
//! after an overflow), `/compact` is Claude Code's own `/compact` sent in
//! the same process (its background agents go on), Telchar's stored
//! history stays whole, and Claude Code's compaction is shown as a status
//! while it runs and a notice once it's done. On Telchar's tools nothing
//! changes.
//!
//! The shapes are those Claude Code 2.1.345 sent in a real run (#177):
//! `status` `compacting`, `status` `null` with `compact_result`, then
//! `compact_boundary` with `compact_metadata`, then a synthetic user
//! message with the summary, then the reply.
//!
//! No real `claude`, config, home, keychain or network: every test runs in
//! its own temporary folder. The tests share the global registry's
//! environment, so they run one at a time.

mod claude_fake;
mod plugin_support;

use claude_fake::{expect_interrupt, expect_startup, expect_turn, turn_part, Fake, Run, Step};
use plugin_support::{options, serial};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;
use telchar_ai::claude_agent as agent;
use telchar_ai::Role;
use telchar_core::config::{Config, Loaded};
use telchar_core::permission::{Fixed, Reply};
use telchar_core::session::{Session, Sink};
use telchar_core::store::Store;

const DEADLINE: Duration = Duration::from_secs(30);
/// What the notice says for the recorded compaction.
const COMPACTED: &str = "Claude Code compacted its context (46.7k → 9.6k tokens)";

fn data() -> &'static std::path::Path {
    static DATA: OnceLock<tempfile::TempDir> = OnceLock::new();
    DATA.get_or_init(|| tempfile::tempdir().unwrap()).path()
}

async fn within<T>(what: &str, f: impl std::future::Future<Output = T>) -> T {
    tokio::time::timeout(DEADLINE, f)
        .await
        .unwrap_or_else(|_| panic!("{what} within {DEADLINE:?}"))
}

async fn until(what: &str, f: impl Fn() -> bool) {
    within(what, async {
        while !f() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
}

struct Env {
    dir: tempfile::TempDir,
    fake: Fake,
    _server: tokio::task::JoinHandle<()>,
}

fn start(script: Vec<Step>) -> Env {
    let dir = tempfile::tempdir().unwrap();
    let fake = Fake::new(script, true, &dir.path().join("claude"));
    let server = fake.serve(&dir.path().join("s"));
    std::env::set_var("XDG_DATA_HOME", data());
    std::env::set_var(agent::PATH_VAR, claude_fake::executable());
    std::env::set_var("CLAUDE_CONFIG_DIR", dir.path().join("claude"));
    std::env::set_var("FAKE_CLAUDE_SOCKET", dir.path().join("s"));
    // Never the user's own config, skills or data.
    std::env::set_var("HOME", dir.path().join("home"));
    std::env::set_var("TELCHAR_CONFIG_DIR", dir.path().join("config"));
    std::env::set_var("XDG_CONFIG_HOME", dir.path().join("config"));
    Env {
        dir,
        fake,
        _server: server,
    }
}

/// A session on `claude-agent/haiku` with a window so small that any reply
/// passes Telchar's ceiling; `telchar` puts it on Telchar's tools.
fn loaded(dir: &std::path::Path, telchar: bool) -> Loaded {
    let mut provider = json!({"models": {"haiku": {"limit": {"context": 4000, "output": 1000}}}});
    if telchar {
        provider["settings"] = json!({"tools": "telchar"});
    }
    let config: Config = serde_json::from_value(json!({
        "model": "claude-agent/haiku",
        "snapshots": false,
        "providers": {"claude-agent": provider},
    }))
    .unwrap();
    Loaded {
        config,
        files: vec![],
        root: dir.to_path_buf(),
        ..Default::default()
    }
}

fn session(e: &Env, telchar: bool) -> Session {
    Session::new(
        &loaded(e.dir.path(), telchar),
        e.dir.path().to_path_buf(),
        options(),
        Arc::new(Fixed(Reply::Once(None))),
        Some(Store::open(&db(e)).unwrap()),
    )
    .unwrap()
}

fn db(e: &Env) -> std::path::PathBuf {
    e.dir.path().join("db.sqlite")
}

/// The user and assistant messages stored for session `id`.
fn stored(e: &Env, id: &str) -> usize {
    Store::open(&db(e))
        .unwrap()
        .entries(id)
        .unwrap()
        .iter()
        .filter(|en| {
            matches!(&en.record, telchar_core::store::Record::Message { message }
                if message.role != Role::System)
        })
        .count()
}

async fn close() {
    within("the registry closed", agent::global().close()).await;
}

fn check(fake: &Fake) {
    if let Err(e) = fake.check() {
        panic!("{e}");
    }
}

fn guarded_startup() -> Step {
    let mut s = expect_startup();
    s.reply["hooks_applied"] = json!(true);
    s.reply["hook_on_failure_supported"] = json!(true);
    s
}

fn uuid() -> String {
    agent::uuid()
}

fn init() -> Value {
    json!({"type": "system", "subtype": "init", "session_id": "s", "mcp_servers": [], "tools": []})
}

fn text(t: &str, input: u64) -> Value {
    json!({"type": "assistant", "uuid": uuid(), "parent_tool_use_id": null, "session_id": "s",
        "message": {"id": format!("msg_{}", uuid()), "role": "assistant",
            "content": [{"type": "text", "text": t}],
            "usage": {"input_tokens": 2, "cache_read_input_tokens": input, "output_tokens": 20}}})
}

fn result(t: &str, input: u64) -> Value {
    json!({"type": "result", "subtype": "success", "is_error": false, "result": t, "num_turns": 1,
        "stop_reason": "end_turn", "session_id": "s",
        "usage": {"input_tokens": 2, "cache_read_input_tokens": input, "output_tokens": 20}})
}

/// A turn answering `t`, its prompt `input` tokens: far over the ceiling
/// of [`loaded`]'s window.
fn answer(t: &str) -> Step {
    turn_with(vec![init(), text(t, 30_000), result(t, 30_000)])
}

fn turn_with(replies: Vec<Value>) -> Step {
    let mut t = expect_turn();
    t.replies = replies;
    t
}

fn status(s: Value) -> Value {
    json!({"type": "system", "subtype": "status", "status": s, "session_id": "s", "uuid": uuid()})
}

/// Claude Code compacting, as 2.1.345 says it (#177).
fn compaction(trigger: &str) -> Vec<Value> {
    let mut ended = status(Value::Null);
    ended["compact_result"] = json!("success");
    let mut compacting = status(json!("compacting"));
    compacting["compact_output_chars"] = json!(0);
    vec![
        compacting,
        ended,
        json!({"type": "system", "subtype": "compact_boundary", "session_id": "s", "uuid": uuid(),
            "compact_metadata": {"trigger": trigger, "pre_tokens": 46664, "post_tokens": 9584,
                "cumulative_dropped_tokens": 37080, "duration_ms": 5491}}),
    ]
}

/// The synthetic user message holding Claude Code's summary.
fn summary() -> Value {
    json!({"type": "user", "uuid": uuid(), "parent_tool_use_id": null, "session_id": "s",
        "isSynthetic": true,
        "message": {"role": "user", "content": [{"type": "text",
            "text": "This session is being continued from a previous conversation that ran out of context. Summary: SUMMARY-TEXT"}]}})
}

/// Claude Code's own `/compact`: it compacts, and its result has no reply.
fn compact_command() -> Step {
    let mut replies = compaction("manual");
    replies.push(
        json!({"type": "result", "subtype": "success", "is_error": false,
        "result": "", "num_turns": 0, "session_id": "s", "stop_reason": null,
        "usage": {"input_tokens": 0, "output_tokens": 0}}),
    );
    turn_with(replies)
}

/// What a front end saw: text, notices and statuses, in order.
#[derive(Default, Clone)]
struct Shown(Arc<Mutex<Vec<String>>>);

impl Shown {
    fn all(&self) -> Vec<String> {
        self.0.lock().unwrap().clone()
    }
    fn with(&self, prefix: &str) -> Vec<String> {
        self.all()
            .iter()
            .filter_map(|l| l.strip_prefix(prefix).map(str::to_string))
            .collect()
    }
    fn text(&self) -> String {
        self.with("text:").concat()
    }
    fn notices(&self) -> Vec<String> {
        self.with("notice:")
    }
    fn statuses(&self) -> Vec<String> {
        self.with("status:")
    }
    /// Telchar's own compaction ran.
    fn telchar_compacted(&self) -> bool {
        self.all().iter().any(|l| l.starts_with("compaction"))
    }
}

impl Sink for Shown {
    fn text(&mut self, d: &str) {
        let mut v = self.0.lock().unwrap();
        match v.last_mut().filter(|l| l.starts_with("text:")) {
            Some(l) => l.push_str(d),
            None => v.push(format!("text:{d}")),
        }
    }
    fn notice(&mut self, m: &str) {
        self.0.lock().unwrap().push(format!("notice:{m}"));
    }
    fn status(&mut self, s: Option<&str>) {
        self.0
            .lock()
            .unwrap()
            .push(format!("status:{}", s.unwrap_or("-")));
    }
    fn compaction_start(&mut self) {
        self.0.lock().unwrap().push("compaction start".into());
    }
    fn compaction_end(&mut self, outcome: Result<&str, &str>) {
        self.0
            .lock()
            .unwrap()
            .push(format!("compaction end {outcome:?}"));
    }
    fn compacted(&mut self, before: u64, after: u64) {
        self.0
            .lock()
            .unwrap()
            .push(format!("compacted {before} {after}"));
    }
}

async fn prompt(s: &mut Session, text: &str) -> Shown {
    let mut shown = Shown::default();
    within("the turn", s.prompt(text, &mut shown))
        .await
        .unwrap();
    shown
}

/// The user and assistant texts of the history.
fn layout(s: &Session) -> Vec<String> {
    s.messages
        .iter()
        .filter(|m| m.role != Role::System)
        .map(|m| {
            let t: String = m
                .parts
                .iter()
                .filter_map(|p| match p {
                    telchar_ai::Part::Text(t) => Some(t.text.clone()),
                    _ => None,
                })
                .collect();
            format!(
                "{}:{t}",
                if m.role == Role::User {
                    "user"
                } else {
                    "assistant"
                }
            )
        })
        .collect()
}

/// The chats (not login checks) Telchar started.
fn chats(fake: &Fake) -> Vec<Arc<Run>> {
    fake.runs().into_iter().filter(|r| !r.is_probe()).collect()
}

/// What Telchar sent as the last user message.
fn last_sent(run: &Run) -> Value {
    run.users().last().unwrap()["message"]["content"].clone()
}

// D119: on Claude Code's own tools Telchar never compacts at its ceiling:
// with a window any reply passes, the next prompt goes to the same Claude
// Code session as it is, with no summary request (which would have been a
// second `claude` the script doesn't have), and the history stays whole.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_ceiling_compaction_on_claude_codes_own_tools() {
    let _serial = serial();
    let e = start(vec![
        guarded_startup(),
        answer("FIRST"),
        answer("SECOND"),
        expect_interrupt(),
    ]);
    let mut s = session(&e, false);
    assert!(s.claude_compacts());
    prompt(&mut s, "First question.").await;
    assert!(
        !s.compacts_before("Second question."),
        "the terminal would ask about a compaction"
    );
    let shown = prompt(&mut s, "Second question.").await;
    assert_eq!(shown.text(), "SECOND");
    assert!(!shown.telchar_compacted(), "{:?}", shown.all());
    assert_eq!(
        layout(&s),
        [
            "user:First question.",
            "assistant:FIRST",
            "user:Second question.",
            "assistant:SECOND"
        ]
    );
    let runs = chats(&e.fake);
    assert_eq!(runs.len(), 1, "no side call");
    assert_eq!(
        last_sent(&runs[0]).to_string(),
        json!([{"type": "text", "text": "Second question."}]).to_string()
    );
    close().await;
    check(&e.fake);
}

// The regression guard: on Telchar's tools the same session would compact
// at the ceiling, as before D119.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn telchars_tools_still_compact_at_the_ceiling() {
    let _serial = serial();
    let e = start(vec![expect_startup(), answer("FIRST"), expect_interrupt()]);
    let mut s = session(&e, true);
    assert!(!s.claude_compacts());
    prompt(&mut s, "First question.").await;
    assert!(s.compacts_before("Second question."));
    close().await;
    check(&e.fake);
}

// D119: Claude Code compacting by itself during a turn shows a status
// while it runs and one notice once it's done; its summary (a synthetic
// user message) isn't shown or kept, and the reply is.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn claude_codes_own_compaction_shows_a_status_and_a_notice() {
    let _serial = serial();
    let mut replies = vec![init()];
    replies.extend(compaction("auto"));
    replies.push(summary());
    replies.push(text("Pear, on Fridays.", 9584));
    replies.push(result("Pear, on Fridays.", 9584));
    let e = start(vec![
        guarded_startup(),
        answer("FIRST"),
        turn_with(replies),
        expect_interrupt(),
    ]);
    let mut s = session(&e, false);
    prompt(&mut s, "First question.").await;
    let shown = prompt(&mut s, "Which item is empty?").await;
    assert_eq!(shown.text(), "Pear, on Fridays.");
    assert_eq!(shown.statuses(), ["compacting", "-"]);
    assert_eq!(shown.notices(), [COMPACTED]);
    // The status comes before the notice, and the notice before the reply.
    let all = shown.all();
    let at = |l: &str| all.iter().position(|x| x == l).unwrap();
    assert!(at("status:compacting") < at(&format!("notice:{COMPACTED}")));
    assert!(at(&format!("notice:{COMPACTED}")) < at("text:Pear, on Fridays."));
    assert!(!shown.text().contains("SUMMARY-TEXT"));
    assert!(!shown.telchar_compacted());
    assert_eq!(layout(&s).len(), 4, "{:?}", layout(&s));
    assert!(!layout(&s).iter().any(|l| l.contains("SUMMARY-TEXT")));
    close().await;
    check(&e.fake);
}

// D119: `/compact` is Claude Code's own: sent alone, as Claude Code's own
// input (not marked as composed by Telchar, which would make it text for
// the model), in the same process; no summary request of Telchar's, the
// history stays whole, and the next prompt continues the session.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn slash_compact_is_forwarded_and_writes_no_summary() {
    let _serial = serial();
    let e = start(vec![
        guarded_startup(),
        answer("FIRST"),
        compact_command(),
        answer("SECOND"),
        expect_interrupt(),
    ]);
    let mut s = session(&e, false);
    prompt(&mut s, "First question.").await;
    let mut shown = Shown::default();
    within("the compaction", s.compact(&mut shown))
        .await
        .unwrap();
    assert_eq!(shown.statuses(), ["compacting", "-"]);
    assert_eq!(shown.notices(), [COMPACTED]);
    assert!(!shown.telchar_compacted(), "{:?}", shown.all());
    assert_eq!(layout(&s), ["user:First question.", "assistant:FIRST"]);
    let run = chats(&e.fake).remove(0);
    let sent = run.users().last().unwrap().clone();
    assert_eq!(sent["message"]["content"], "/compact");
    assert!(sent.get("client_composed").is_none(), "{sent}");
    // The next prompt goes to the same session, with nothing to catch up.
    let shown = prompt(&mut s, "Second question.").await;
    assert_eq!(shown.text(), "SECOND");
    assert_eq!(chats(&e.fake).len(), 1, "one process throughout");
    assert_eq!(
        last_sent(&run).to_string(),
        json!([{"type": "text", "text": "Second question."}]).to_string()
    );
    assert_eq!(layout(&s).len(), 4);
    // The stored history is whole too.
    assert_eq!(stored(&e, &s.id), 4);
    close().await;
    check(&e.fake);
}

// `/compact` when Claude Code has nothing to compact: its reason, as a
// notice, and nothing else.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn slash_compact_with_nothing_to_compact_says_why() {
    let _serial = serial();
    let e = start(vec![
        guarded_startup(),
        answer("FIRST"),
        turn_with(vec![
            json!({"type": "result", "subtype": "success", "is_error": false,
            "result": "Not enough messages to compact.", "num_turns": 0, "session_id": "s",
            "usage": {"input_tokens": 0, "output_tokens": 0}}),
        ]),
        expect_interrupt(),
    ]);
    let mut s = session(&e, false);
    prompt(&mut s, "First question.").await;
    let mut shown = Shown::default();
    within("the compaction", s.compact(&mut shown))
        .await
        .unwrap();
    assert_eq!(
        shown.notices(),
        ["Claude Code didn't compact its context: Not enough messages to compact."]
    );
    assert!(!shown.statuses().iter().any(|s| s == "compacting"));
    assert_eq!(layout(&s).len(), 2);
    close().await;
    check(&e.fake);
}

// D119: Claude Code rejecting a prompt as too long is its error to report:
// it compacts on its own, and when it still fails Telchar doesn't compact
// (no summary request, no new process) and the turn fails with the error.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_overflow_is_reported_without_a_compaction_of_telchars() {
    let _serial = serial();
    let e = start(vec![
        guarded_startup(),
        answer("FIRST"),
        turn_with(vec![
            json!({"type": "result", "subtype": "success", "is_error": true,
            "result": "Prompt is too long", "num_turns": 1, "session_id": "s",
            "stop_reason": null, "usage": {"input_tokens": 0, "output_tokens": 0}}),
        ]),
        expect_interrupt(),
    ]);
    let mut s = session(&e, false);
    prompt(&mut s, "First question.").await;
    let mut shown = Shown::default();
    let r = within("the turn", s.prompt("Second question.", &mut shown)).await;
    let err = format!("{:#}", r.unwrap_err());
    assert!(err.contains("Prompt is too long"), "{err}");
    assert!(!shown.telchar_compacted(), "{:?}", shown.all());
    assert_eq!(chats(&e.fake).len(), 1, "no side call, no new process");
    close().await;
    check(&e.fake);
}

// D119 amends D109: a `/compact` no longer needs a new Claude Code
// process, so it neither asks nor stops the background agents; they go
// on, and the next prompt continues the same session.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn slash_compact_leaves_background_agents_running() {
    const REC: &str = "background-agent";
    let _serial = serial();
    let e = start(vec![
        guarded_startup(),
        turn_part(REC, "launch"),
        compact_command(),
        turn_part(REC, "next"),
        expect_interrupt(),
    ]);
    let mut s = session(&e, false);
    prompt(
        &mut s,
        "Review the parser in the background, then tell me what it found.",
    )
    .await;
    let id = s.id.clone();
    until("the agent is listed", || {
        agent::global().agents(&id).len() == 1
    })
    .await;
    let mut shown = Shown::default();
    within("the compaction", s.compact(&mut shown))
        .await
        .unwrap();
    assert_eq!(shown.notices(), [COMPACTED]);
    let run = chats(&e.fake).remove(0);
    assert!(run.requests("stop_task").is_empty(), "an agent was stopped");
    assert!(!run.closed.is_open(), "Claude Code was stopped");
    assert_eq!(agent::global().agents(&id).len(), 1, "the agent goes on");
    let shown = prompt(&mut s, "What was the marker? Reply only with it.").await;
    assert_eq!(shown.text(), "COPPER-OTTER");
    assert_eq!(chats(&e.fake).len(), 1);
    close().await;
    check(&e.fake);
}
