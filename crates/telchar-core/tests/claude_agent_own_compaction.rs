//! Compaction on Claude Code's own tools (D119, #177), end to end against
//! the fake `claude` (see `claude_fake`): Claude Code compacts its own
//! context, so Telchar never compacts there (not at the ceiling, not
//! after an overflow), `/compact` is Claude Code's own `/compact` sent in
//! the same process (its background agents go on), Telchar's stored
//! history stays whole, and Claude Code's compaction is shown as a status
//! while it runs and a notice once it's done. On Telchar's tools nothing
//! changes, and a history Claude Code hasn't seen (another model's, after
//! a switch) is still Telchar's to compact (#292's review).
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
    loaded_with(dir, telchar, 4000, 1000)
}

fn loaded_with(dir: &std::path::Path, telchar: bool, context: u64, output: u64) -> Loaded {
    let mut provider =
        json!({"models": {"haiku": {"limit": {"context": context, "output": output}}}});
    if telchar {
        provider["settings"] = json!({"tools": "telchar"});
    }
    let config: Config = serde_json::from_value(json!({
        "model": "claude-agent/haiku",
        "snapshots": false,
        "compaction": {"background": false},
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
    session_on(e, loaded(e.dir.path(), telchar))
}

fn session_on(e: &Env, loaded: Loaded) -> Session {
    Session::new(
        &loaded,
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
    answer_at(t, 30_000)
}

/// A turn answering `t`, its prompt `input` tokens.
fn answer_at(t: &str, input: u64) -> Step {
    turn_with(vec![init(), text(t, input), result(t, input)])
}

/// Claude Code rejecting the prompt as too long.
fn too_long() -> Step {
    turn_with(vec![
        json!({"type": "result", "subtype": "success", "is_error": true,
        "result": "Prompt is too long", "num_turns": 1, "session_id": "s",
        "stop_reason": null, "usage": {"input_tokens": 0, "output_tokens": 0}}),
    ])
}

/// What Telchar's own summary request is answered with.
const SUMMARY: &str = "SUMMARY-OF-TELCHAR";

/// A side call of Telchar's (its summary): a process of its own.
fn side_call(t: &str) -> Vec<Step> {
    let t = &format!("## Objective\n- {t}");
    vec![
        expect_startup(),
        turn_with(vec![init(), text(t, 100), result(t, 100)]),
        expect_interrupt(),
    ]
}

/// A session whose history another model wrote before the switch to
/// Claude Code: `n` exchanges of `size` characters each, stored and
/// reopened as the terminal reopens a session.
fn foreign(e: &Env, n: usize, size: usize) -> Session {
    use telchar_core::store::Info;
    let store = Store::open(&db(e)).unwrap();
    let id = format!("ses_foreign{n}x{size}");
    store
        .create(&Info {
            id: id.clone(),
            directory: e.dir.path().display().to_string(),
            title: Some("t".into()),
            agent: "build".into(),
            // Switched to Claude Code since.
            model: "claude-agent/haiku".into(),
            parent_id: None,
            created: 1,
            updated: 1,
            usage: Default::default(),
        })
        .unwrap();
    another_model(e, &id, n, size);
    reopen(e, &id)
}

/// Store `n` exchanges of `size` characters each in session `id`, as
/// another model would have answered them.
fn another_model(e: &Env, id: &str, n: usize, size: usize) {
    use telchar_core::store::Record;
    let store = Store::open(&db(e)).unwrap();
    let add = |message| {
        store.append(id, &Record::Message { message }).unwrap();
    };
    for i in 0..n {
        add(telchar_ai::Message::user(format!(
            "Q{i} {}",
            "q".repeat(size)
        )));
        add(telchar_ai::Message {
            role: Role::Assistant,
            parts: vec![telchar_ai::Part::text(format!("A{i} {}", "a".repeat(size)))],
        });
    }
}

/// Session `id` reopened from the store, on Claude Code's own tools.
fn reopen(e: &Env, id: &str) -> Session {
    let mut options = options();
    options.resume = Some(id.to_string());
    Session::new(
        &loaded(e.dir.path(), false),
        e.dir.path().to_path_buf(),
        options,
        Arc::new(Fixed(Reply::Once(None))),
        Some(Store::open(&db(e)).unwrap()),
    )
    .unwrap()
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
    fn context(&mut self, tokens: u64) {
        self.0.lock().unwrap().push(format!("context:{tokens}"));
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
    let mut script = vec![expect_startup(), answer("FIRST")];
    script.extend(side_call(SUMMARY));
    script.extend([
        expect_interrupt(),
        expect_startup(),
        answer("SECOND"),
        expect_interrupt(),
    ]);
    let e = start(script);
    let mut s = session(&e, true);
    assert!(!s.claude_compacts());
    prompt(&mut s, "First question.").await;
    assert!(s.compacts_before("Second question."));
    let shown = prompt(&mut s, "Second question.").await;
    assert!(shown.telchar_compacted(), "{:?}", shown.all());
    assert_eq!(shown.text(), "SECOND");
    assert!(
        layout(&s).iter().any(|l| l.contains(SUMMARY)),
        "{:?}",
        layout(&s)
    );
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
    // The gauge follows what it came to.
    assert_eq!(shown.with("context:"), ["9584"]);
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

// D119 review: a history Claude Code hasn't seen (another model wrote it
// before the switch) is sent whole to a new Claude session, so it's
// Telchar's to fit: past the ceiling Telchar compacts it first, as on any
// route, and Claude Code starts from the summary.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_history_claude_code_hasnt_seen_is_compacted_at_the_ceiling() {
    let _serial = serial();
    let mut script = side_call(SUMMARY);
    script.extend([guarded_startup(), answer("AFTER"), expect_interrupt()]);
    let e = start(script);
    let mut s = foreign(&e, 4, 4000);
    assert_eq!(layout(&s).len(), 8);
    assert!(!s.claude_compacts(), "Claude Code would start from it");
    assert!(s.compacts_before("Next question."));
    let shown = prompt(&mut s, "Next question.").await;
    assert!(shown.telchar_compacted(), "{:?}", shown.all());
    assert_eq!(shown.text(), "AFTER");
    let runs = chats(&e.fake);
    assert_eq!(runs.len(), 2, "the summary's, then Claude Code's");
    let sent = runs[1].users()[0]["message"]["content"].to_string();
    assert!(sent.contains(SUMMARY), "{sent}");
    assert!(!sent.contains("qqqq"), "the whole history was sent");
    // Claude Code holds the session now: it compacts from here on.
    assert!(s.claude_compacts());
    close().await;
    check(&e.fake);
}

// D119 review: Claude Code rejecting as too long the history it was given
// from Telchar's (after a switch from another model) isn't its own
// context to compact: Telchar compacts it and the turn goes on.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_too_long_history_after_a_switch_is_compacted_and_the_turn_recovers() {
    let _serial = serial();
    // The rejected process stops before the summary's starts.
    let mut script = vec![guarded_startup(), too_long(), expect_interrupt()];
    script.extend(side_call(SUMMARY));
    script.extend([guarded_startup(), answer("RECOVERED"), expect_interrupt()]);
    let e = start(script);
    let mut s = foreign(&e, 6, 400);
    let mut shown = Shown::default();
    within("the turn", s.prompt("Next question.", &mut shown))
        .await
        .unwrap();
    assert!(shown.telchar_compacted(), "{:?}", shown.all());
    assert_eq!(shown.text(), "RECOVERED");
    close().await;
    check(&e.fake);
}

// D119 review: `/compact` while Claude Code is behind (another model
// answered since its last turn) can't go to Claude Code; Telchar's summary
// compacts instead of a refusal.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn slash_compact_while_claude_code_is_behind_uses_telchars_summary() {
    let _serial = serial();
    let mut script = vec![guarded_startup(), answer("FIRST")];
    script.extend(side_call(SUMMARY));
    script.push(expect_interrupt());
    let e = start(script);
    let mut s = session(&e, false);
    // The front end's jobs handle, which keeps the session's process
    // across a rebuild (#257).
    let jobs = s.jobs();
    prompt(&mut s, "First question.").await;
    let id = s.id.clone();
    drop(s);
    another_model(&e, &id, 1, 10);
    let mut s = reopen(&e, &id);
    s.adopt_jobs(jobs.clone());
    assert_eq!(layout(&s).len(), 4);
    assert!(s.claude_compacts(), "a small catch-up: Claude Code's");
    let mut shown = Shown::default();
    within("the compaction", s.compact(&mut shown))
        .await
        .unwrap();
    assert!(shown.telchar_compacted(), "{:?}", shown.all());
    assert!(!shown.notices().iter().any(|n| n.contains("hasn't seen")));
    let main = chats(&e.fake).remove(0);
    assert!(
        !main
            .users()
            .iter()
            .any(|u| u["message"]["content"] == "/compact"),
        "sent to Claude Code"
    );
    assert!(
        layout(&s).iter().any(|l| l.contains(SUMMARY)),
        "{:?}",
        layout(&s)
    );
    drop(s);
    drop(jobs);
    close().await;
    check(&e.fake);
}

// D119 review: a session that fell back to Telchar's tools is on Telchar's
// route: Telchar compacts it at the ceiling, and `/compact` is Telchar's.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_session_that_fell_back_compacts_as_telchars_route() {
    let _serial = serial();
    let e = start(vec![
        expect_startup(),
        expect_startup(),
        answer("FIRST"),
        expect_interrupt(),
    ]);
    let mut s = session(&e, false);
    let shown = prompt(&mut s, "First question.").await;
    assert!(
        shown
            .notices()
            .iter()
            .any(|n| n == agent::registry::GUARD_REFUSED),
        "{:?}",
        shown.notices()
    );
    assert!(!s.claude_compacts());
    assert!(s.compacts_before("Second question."));
    close().await;
    check(&e.fake);
}

// D119 review: `/compact` goes in the process the turns ran in, near a
// full window too: Claude Code's output limit is the same for every turn
// of the session (#257), so neither the turns nor `/compact` need a new
// process.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn slash_compact_near_a_full_window_keeps_the_process() {
    let _serial = serial();
    let e = start(vec![
        guarded_startup(),
        answer_at("FIRST", 99_500),
        answer_at("SECOND", 99_500),
        compact_command(),
        expect_interrupt(),
    ]);
    let mut s = session_on(&e, loaded_with(e.dir.path(), false, 100_000, 32_000));
    prompt(&mut s, "First question.").await;
    prompt(&mut s, "Second question.").await;
    let before = chats(&e.fake).len();
    let mut shown = Shown::default();
    within("the compaction", s.compact(&mut shown))
        .await
        .unwrap();
    assert_eq!(shown.notices(), [COMPACTED]);
    assert_eq!(chats(&e.fake).len(), before, "a new process for /compact");
    assert!(
        !shown.notices().iter().any(|n| n.contains("background")),
        "{:?}",
        shown.notices()
    );
    close().await;
    check(&e.fake);
}

// D119 review: Claude Code exiting during `/compact` fails it with the
// status cleared; the next prompt goes on in a new process.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn claude_code_exiting_during_slash_compact_fails_it_cleanly() {
    let _serial = serial();
    // Compacting, and nothing after it: Claude Code exits.
    let mut compacting = status(json!("compacting"));
    compacting["compact_output_chars"] = json!(0);
    let e = start(vec![
        guarded_startup(),
        answer("FIRST"),
        turn_with(vec![compacting]),
        guarded_startup(),
        answer("SECOND"),
        expect_interrupt(),
    ]);
    let mut s = session(&e, false);
    prompt(&mut s, "First question.").await;
    let shown = Shown::default();
    let mut sink = shown.clone();
    let run = chats(&e.fake).remove(0);
    let exit = {
        let shown = shown.clone();
        let run = run.clone();
        async move {
            until("compacting", || {
                shown.statuses().iter().any(|s| s == "compacting")
            })
            .await;
            run.exit(1).await;
        }
    };
    let (r, _) = within("the compaction", async {
        tokio::join!(s.compact(&mut sink), exit)
    })
    .await;
    assert!(r.is_err(), "{:?}", shown.all());
    assert_eq!(shown.statuses(), ["compacting", "-"]);
    assert_eq!(layout(&s).len(), 2);
    let shown = prompt(&mut s, "Second question.").await;
    assert_eq!(shown.text(), "SECOND");
    assert_eq!(chats(&e.fake).len(), 2);
    close().await;
    check(&e.fake);
}

// D119 review: Esc during `/compact` (the front end drops it) interrupts
// Claude Code's command and leaves the session free: the next prompt goes
// to the same process.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn esc_during_slash_compact_interrupts_it_and_frees_the_session() {
    let _serial = serial();
    let held = claude_fake::Gate::default();
    let mut compacting = status(json!("compacting"));
    compacting["compact_output_chars"] = json!(0);
    let command = turn_with(vec![
        compacting,
        json!({"type": "result", "subtype": "success", "is_error": false,
            "result": "", "num_turns": 0, "session_id": "s",
            "usage": {"input_tokens": 0, "output_tokens": 0}}),
    ])
    .before_result(&held);
    let e = start(vec![
        guarded_startup(),
        answer("FIRST"),
        command,
        expect_interrupt(), // Esc
        answer("SECOND"),
        expect_interrupt(),
    ]);
    let mut s = session(&e, false);
    // The front end's jobs handle, which keeps the session's process
    // across the rebuild after Esc (#257).
    let jobs = s.jobs();
    prompt(&mut s, "First question.").await;
    let id = s.id.clone();
    let shown = Shown::default();
    let mut sink = shown.clone();
    let task = tokio::spawn(async move {
        let _ = s.compact(&mut sink).await;
        s
    });
    until("compacting", || {
        shown.statuses().iter().any(|s| s == "compacting")
    })
    .await;
    task.abort();
    let _ = task.await;
    let run = chats(&e.fake).remove(0);
    until("the interrupt was sent", || {
        !run.requests("interrupt").is_empty()
    })
    .await;
    held.open();
    // The front end reopens the session with its jobs handle, as the
    // terminal does after Esc.
    let mut s = reopen(&e, &id);
    s.adopt_jobs(jobs.clone());
    let shown = prompt(&mut s, "Second question.").await;
    assert_eq!(shown.text(), "SECOND");
    assert_eq!(chats(&e.fake).len(), 1, "the same process");
    drop(s);
    drop(jobs);
    close().await;
    check(&e.fake);
}
