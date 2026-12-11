//! The permission mode on Claude Code's route with its own tools (D113,
//! stage 1), end to end against the fake `claude` (see `claude_fake`):
//! the starting `--permission-mode` flag, a change mid-session sent as
//! Claude Code's `set_permission_mode` control request on the running
//! process (never a restart), the mode read back from `init`, Claude
//! Code's own auto mode, and a refused auto mode leaving the mode where
//! it was with Claude Code's reason while the turn goes on.
//!
//! The session reaches Claude Code through the process-wide registry, so
//! the tests set the environment it reads and run one at a time.

mod claude_fake;
mod plugin_support;

use claude_fake::{expect_interrupt, expect_startup, expect_turn, Fake, Kind, Step};
use plugin_support::{options, serial};
use serde_json::{json, Value};
use std::sync::{Arc, OnceLock};
use std::time::Duration;
use telchar_core::claude_agents;
use telchar_core::config::{Config, Loaded};
use telchar_core::permission::{Fixed, Reply};
use telchar_core::permission_mode::Mode;
use telchar_core::session::{Session, Sink};

fn data() -> &'static std::path::Path {
    static DATA: OnceLock<tempfile::TempDir> = OnceLock::new();
    DATA.get_or_init(|| tempfile::tempdir().unwrap()).path()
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
    std::env::set_var(
        telchar_ai::claude_agent::PATH_VAR,
        claude_fake::executable(),
    );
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

fn session(e: &Env) -> Session {
    let config: Config =
        serde_json::from_value(json!({"model": "claude-agent/haiku", "snapshots": false})).unwrap();
    let l = Loaded {
        config,
        files: vec![],
        root: e.dir.path().to_path_buf(),
        ..Default::default()
    };
    Session::new(
        &l,
        e.dir.path().to_path_buf(),
        options(),
        Arc::new(Fixed(Reply::Once(None))),
        None,
    )
    .unwrap()
}

async fn close() {
    tokio::time::timeout(
        Duration::from_secs(30),
        telchar_ai::claude_agent::global().close(),
    )
    .await
    .expect("the registry closed");
}

fn check(fake: &Fake) {
    if let Err(e) = fake.check() {
        panic!("{e}");
    }
}

/// A start-up answer from a Claude Code that registered Telchar's hooks,
/// running in permission mode `mode` (its initialize answer's
/// `current_permission_mode`).
fn startup_in(mode: &str) -> Step {
    let mut s = expect_startup();
    s.reply["hooks_applied"] = json!(true);
    s.reply["hook_on_failure_supported"] = json!(true);
    s.reply["current_permission_mode"] = json!(mode);
    s
}

fn guarded_startup() -> Step {
    startup_in("default")
}

/// Claude Code's `init`, naming the permission mode it runs in.
fn init(mode: &str) -> Value {
    json!({"type": "system", "subtype": "init", "session_id": "s", "mcp_servers": [],
        "tools": [], "permissionMode": mode})
}

fn text(t: &str) -> Value {
    json!({"type": "assistant", "uuid": telchar_ai::claude_agent::uuid(),
        "parent_tool_use_id": null, "session_id": "s",
        "message": {"id": format!("msg_{}", telchar_ai::claude_agent::uuid()), "role": "assistant",
            "content": [{"type": "text", "text": t}],
            "usage": {"input_tokens": 20, "output_tokens": 2}}})
}

fn result(t: &str) -> Value {
    json!({"type": "result", "subtype": "success", "is_error": false, "result": t, "num_turns": 1,
        "stop_reason": "end_turn", "session_id": "s", "usage": {"input_tokens": 30, "output_tokens": 7}})
}

/// A turn that says `t` in mode `mode`.
fn turn(mode: &str, t: &str) -> Step {
    let mut s = expect_turn();
    s.replies = vec![init(mode), text(t), result(t)];
    s
}

/// The step that takes Telchar's `set_permission_mode` request and
/// answers it with `answer` (`{"mode": ...}` on success, or an error).
fn mode_change(answer: Value) -> Step {
    let mut s = claude_fake::replay("tools")
        .into_iter()
        .find(|s| s.kind == Kind::Exchange)
        .unwrap();
    s.input = json!({"type": "control_request", "request_id": "rec-mode",
        "request": {"subtype": "set_permission_mode"}});
    let mut reply = json!({"type": "control_response", "response": {"request_id": "rec-mode"}});
    match answer.get("error") {
        Some(e) => {
            reply["response"]["subtype"] = json!("error");
            reply["response"]["error"] = e.clone();
        }
        None => {
            reply["response"]["subtype"] = json!("success");
            reply["response"]["response"] = answer;
        }
    }
    s.replies = vec![reply];
    s
}

#[derive(Default)]
struct Seen {
    text: String,
    notices: Vec<String>,
}

impl Sink for Seen {
    fn text(&mut self, d: &str) {
        self.text.push_str(d);
    }
    fn notice(&mut self, m: &str) {
        self.notices.push(m.to_string());
    }
}

async fn prompt(s: &mut Session, text: &str) -> Seen {
    let mut sink = Seen::default();
    tokio::time::timeout(Duration::from_secs(30), s.prompt(text, &mut sink))
        .await
        .expect("the turn finished")
        .unwrap();
    sink
}

/// Claude Code's processes, without the model probes.
fn sessions(fake: &Fake) -> Vec<Arc<claude_fake::Run>> {
    fake.runs().into_iter().filter(|r| !r.is_probe()).collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_starting_mode_is_passed_as_claude_codes_flag() {
    let _serial = serial();
    for (mode, flag) in [
        (Mode::Build, "default"),
        (Mode::Plan, "plan"),
        (Mode::Auto, "auto"),
        (Mode::AcceptEdits, "acceptEdits"),
    ] {
        let e = start(vec![startup_in(flag), turn(flag, "HI"), expect_interrupt()]);
        let mut s = session(&e);
        s.set_permission_mode(Some(mode)).unwrap();
        // Claude Code's own auto mode decides on its tools; Telchar's
        // judge is on its gate in auto only, for Telchar's own tools
        // beside them (D113, #270).
        assert_eq!(
            s.gate_for_bus().auto().is_some(),
            mode == Mode::Auto,
            "{mode:?}"
        );
        let seen = prompt(&mut s, "Say hi.").await;
        assert_eq!(seen.text, "HI");
        let run = &sessions(&e.fake)[0];
        assert_eq!(
            run.arg("--permission-mode=").as_deref(),
            Some(flag),
            "{mode:?}"
        );
        // Started in it: no change asked.
        assert!(run.requests("set_permission_mode").is_empty());
        assert_eq!(claude_agents::permission_mode(&s.id), Some(mode));
        close().await;
        check(&e.fake);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_mode_chosen_passes_no_flag_and_adopts_the_one_claude_code_reports() {
    let _serial = serial();
    // Claude Code's own settings start it in auto.
    let e = start(vec![
        startup_in("auto"),
        turn("auto", "HI"),
        expect_interrupt(),
    ]);
    let mut s = session(&e);
    prompt(&mut s, "Say hi.").await;
    let run = &sessions(&e.fake)[0];
    assert_eq!(run.arg("--permission-mode="), None);
    assert_eq!(claude_agents::permission_mode(&s.id), Some(Mode::Auto));
    close().await;
    check(&e.fake);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_change_mid_session_is_a_control_request_on_the_running_process() {
    let _serial = serial();
    let e = start(vec![
        guarded_startup(),
        turn("default", "ONE"),
        mode_change(json!({"mode": "acceptEdits"})),
        turn("acceptEdits", "TWO"),
        mode_change(json!({"mode": "plan"})),
        turn("plan", "THREE"),
        expect_interrupt(),
    ]);
    let mut s = session(&e);
    assert_eq!(prompt(&mut s, "One.").await.text, "ONE");
    assert_eq!(claude_agents::permission_mode(&s.id), Some(Mode::Build));
    s.set_permission_mode(Some(Mode::AcceptEdits)).unwrap();
    assert_eq!(prompt(&mut s, "Two.").await.text, "TWO");
    assert_eq!(
        claude_agents::permission_mode(&s.id),
        Some(Mode::AcceptEdits)
    );
    s.set_permission_mode(Some(Mode::Plan)).unwrap();
    let seen = prompt(&mut s, "Three.").await;
    assert_eq!(seen.text, "THREE");
    assert!(seen.notices.is_empty(), "{:?}", seen.notices);
    let runs = sessions(&e.fake);
    assert_eq!(runs.len(), 1, "a mode change never restarts Claude Code");
    let asked: Vec<Value> = runs[0]
        .requests("set_permission_mode")
        .iter()
        .map(|m| m["request"].clone())
        .collect();
    assert_eq!(
        asked,
        vec![
            json!({"subtype": "set_permission_mode", "mode": "acceptEdits"}),
            json!({"subtype": "set_permission_mode", "mode": "plan"}),
        ]
    );
    close().await;
    check(&e.fake);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_ui_switches_the_running_process_between_turns() {
    let _serial = serial();
    let e = start(vec![
        guarded_startup(),
        turn("default", "ONE"),
        mode_change(json!({"mode": "auto"})),
        turn("auto", "TWO"),
        expect_interrupt(),
    ]);
    let mut s = session(&e);
    prompt(&mut s, "One.").await;
    // Shift+Tab between turns: asked at once, not at the next turn.
    let answer = claude_agents::set_permission_mode(&s.id, Mode::Auto).await;
    assert_eq!(answer, Some(Ok(Mode::Auto)));
    assert_eq!(claude_agents::permission_mode(&s.id), Some(Mode::Auto));
    // The next turn asks nothing more.
    s.set_permission_mode(Some(Mode::Auto)).unwrap();
    assert_eq!(prompt(&mut s, "Two.").await.text, "TWO");
    assert_eq!(
        sessions(&e.fake)[0].requests("set_permission_mode").len(),
        1
    );
    // No process for a session that never ran: nothing to ask.
    assert_eq!(
        claude_agents::set_permission_mode("ses_none", Mode::Auto).await,
        None
    );
    close().await;
    check(&e.fake);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_refused_auto_mode_stays_where_it_was_with_claude_codes_reason() {
    let _serial = serial();
    let reason = "Auto mode is unavailable for this model\u{1b}[31m";
    let e = start(vec![
        guarded_startup(),
        turn("default", "ONE"),
        mode_change(json!({"error": reason})),
        // The turn goes on, in the mode Claude Code is in.
        turn("default", "TWO"),
        expect_interrupt(),
    ]);
    let mut s = session(&e);
    prompt(&mut s, "One.").await;
    s.set_permission_mode(Some(Mode::Auto)).unwrap();
    let seen = prompt(&mut s, "Two.").await;
    assert_eq!(seen.text, "TWO");
    assert_eq!(seen.notices.len(), 1, "{:?}", seen.notices);
    let n = &seen.notices[0];
    assert!(
        n.starts_with(
            "Claude Code didn't switch to auto mode: Auto mode is unavailable for this model"
        ),
        "{n}"
    );
    // Claude Code's text is shown, its control characters never.
    assert!(!n.contains('\u{1b}'), "{n:?}");
    assert_eq!(claude_agents::permission_mode(&s.id), Some(Mode::Build));
    close().await;
    check(&e.fake);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_refusal_asked_from_the_ui_is_claude_codes_reason() {
    let _serial = serial();
    let e = start(vec![
        guarded_startup(),
        turn("default", "ONE"),
        mode_change(json!({"error": "auto mode is turned off by your organisation"})),
        expect_interrupt(),
    ]);
    let mut s = session(&e);
    prompt(&mut s, "One.").await;
    let answer = claude_agents::set_permission_mode(&s.id, Mode::Auto).await;
    assert_eq!(
        answer,
        Some(Err(
            "Claude Code didn't switch to auto mode: auto mode is turned off by your organisation"
                .into()
        ))
    );
    assert_eq!(claude_agents::permission_mode(&s.id), Some(Mode::Build));
    close().await;
    check(&e.fake);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_mode_claude_code_changed_by_itself_is_read_back() {
    let _serial = serial();
    // Its plan approval moved it on, or its circuit breaker went back to
    // default: a later system message says so.
    let mut t = expect_turn();
    t.replies = vec![
        init("auto"),
        text("HI"),
        json!({"type": "system", "subtype": "status", "session_id": "s", "permissionMode": "default"}),
        result("HI"),
    ];
    let e = start(vec![startup_in("auto"), t, expect_interrupt()]);
    let mut s = session(&e);
    s.set_permission_mode(Some(Mode::Auto)).unwrap();
    prompt(&mut s, "Say hi.").await;
    assert_eq!(claude_agents::permission_mode(&s.id), Some(Mode::Build));
    close().await;
    check(&e.fake);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_reported_mode_that_isnt_one_is_ignored() {
    let _serial = serial();
    let mut t = expect_turn();
    t.replies = vec![
        init("default"),
        json!({"type": "system", "subtype": "status", "session_id": "s",
            "permissionMode": "plan\u{1b}]0;x\u{7}"}),
        json!({"type": "system", "subtype": "status", "session_id": "s",
            "permissionMode": "x".repeat(500)}),
        text("HI"),
        result("HI"),
    ];
    let e = start(vec![guarded_startup(), t, expect_interrupt()]);
    let mut s = session(&e);
    prompt(&mut s, "Say hi.").await;
    assert_eq!(claude_agents::permission_mode(&s.id), Some(Mode::Build));
    close().await;
    check(&e.fake);
}

/// After the fallback to Telchar's tools (no guard registered), the
/// process runs in the mode Telchar runs it in (`dontAsk`): its mode isn't
/// the session's, so it is neither read back nor switched, and the
/// session's route is Telchar's.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_process_on_telchars_tools_is_never_read_or_switched() {
    let _serial = serial();
    let mut t = expect_turn();
    t.replies = vec![init("dontAsk"), text("HI"), result("HI")];
    let e = start(vec![
        expect_startup(),
        expect_startup(),
        t,
        expect_interrupt(),
    ]);
    let mut s = session(&e);
    s.set_permission_mode(Some(Mode::Auto)).unwrap();
    prompt(&mut s, "Say hi.").await;
    assert_eq!(
        s.mode_route(),
        telchar_core::permission_mode::Route::Telchar
    );
    assert_eq!(claude_agents::permission_mode(&s.id), None);
    let answer = claude_agents::set_permission_mode(&s.id, Mode::Auto).await;
    assert!(matches!(answer, Some(Err(_))), "{answer:?}");
    for run in sessions(&e.fake) {
        assert!(run.requests("set_permission_mode").is_empty());
    }
    close().await;
    check(&e.fake);
}

/// Claude Code given `--permission-mode=auto` it can't run in starts in
/// default instead (it doesn't exit; its binary says "reverted to default
/// permissions"). Telchar sees the default in its start-up answer, asks
/// once more, and on the refusal says why and goes on in default.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn auto_claude_code_dropped_at_launch_is_said_and_the_turn_goes_on() {
    let _serial = serial();
    let e = start(vec![
        startup_in("default"),
        mode_change(json!({"error": "Auto mode is unavailable for this model"})),
        turn("default", "HI"),
        expect_interrupt(),
    ]);
    let mut s = session(&e);
    s.set_permission_mode(Some(Mode::Auto)).unwrap();
    let seen = prompt(&mut s, "Say hi.").await;
    assert_eq!(seen.text, "HI");
    let run = &sessions(&e.fake)[0];
    assert_eq!(run.arg("--permission-mode=").as_deref(), Some("auto"));
    assert_eq!(
        seen.notices,
        ["Claude Code didn't switch to auto mode: Auto mode is unavailable for this model"]
    );
    assert_eq!(claude_agents::permission_mode(&s.id), Some(Mode::Build));
    close().await;
    check(&e.fake);
}
