//! Auto mode on Claude Code's own tools (D96, D113; #270), end to end
//! against the fake `claude` (see `claude_fake`) and a fake classifier:
//! Claude Code's own auto mode decides on its tools, and Telchar's own
//! tools beside them (an MCP server's, here) go through Telchar's gate in
//! Telchar's auto mode: the classifier (`autoMode.model`, else the
//! session's own model in a side call of its own), or a person when there
//! is no classifier, never the built-in `* *` allow. Claude Code's relayed
//! asks keep their handling: Claude Code's own classifier already decided
//! those. Build mode is unchanged; `--read-only`, fixed for a process, is
//! in `claude_agent_read_only.rs`.
//!
//! The session reaches Claude Code through the process-wide registry, so
//! the tests set the environment it reads and run one at a time.

mod claude_fake;
mod plugin_support;

use claude_fake::{expect_interrupt, expect_startup, expect_turn, Fake, Kind, Step};
use plugin_support::{options, serial};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;
use telchar_core::config::{Config, Loaded};
use telchar_core::mcp::Mcp;
use telchar_core::permission::{Asker, Reply, Request};
use telchar_core::permission_mode::Mode;
use telchar_core::session::{Session, Sink};

const ALLOW: &str = r#"{"decision":"allow"}"#;
const BLOCK: &str =
    r#"{"decision":"block","rule":"Exfiltration","reason":"it sends the repository out"}"#;

fn data() -> &'static std::path::Path {
    static DATA: OnceLock<tempfile::TempDir> = OnceLock::new();
    DATA.get_or_init(|| tempfile::tempdir().unwrap()).path()
}

fn python() -> Option<&'static str> {
    ["python3", "python"].into_iter().find(|p| {
        std::process::Command::new(p)
            .arg("--version")
            .output()
            .is_ok_and(|o| o.status.success())
    })
}

struct Env {
    dir: tempfile::TempDir,
    fake: Fake,
    _server: tokio::task::JoinHandle<()>,
}

fn start(script: Vec<Step>) -> Env {
    // Auto mode's classifier reads the repository with Telchar's git: the
    // tests' git config, never the developer's (#382).
    telchar_core::git::use_test_config();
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

/// Records what it is asked, and answers each with `reply`.
struct Recorder {
    reply: Reply,
    asked: Mutex<Vec<Request>>,
}

impl Recorder {
    fn new(reply: Reply) -> Arc<Recorder> {
        Arc::new(Recorder {
            reply,
            asked: Mutex::default(),
        })
    }

    fn asked(&self) -> Vec<Request> {
        self.asked.lock().unwrap().clone()
    }
}

impl Asker for Recorder {
    fn ask(&self, req: &Request) -> Reply {
        self.asked.lock().unwrap().push(req.clone());
        self.reply.clone()
    }
}

#[derive(Default)]
struct Seen {
    text: String,
    notices: Vec<String>,
    /// Auto mode's notices that carry a block (`auto_blocked` to phones).
    blocked: Vec<String>,
    tools: Vec<(String, String, bool)>,
}

impl Sink for Seen {
    fn text(&mut self, d: &str) {
        self.text.push_str(d);
    }
    fn notice(&mut self, m: &str) {
        self.notices.push(m.to_string());
    }
    fn auto_notice(&mut self, n: &telchar_core::auto_mode::Notice) {
        if n.blocked.is_some() {
            self.blocked.push(n.text.clone());
        }
        self.notice(&n.text);
    }
    fn tool_end(&mut self, _id: &str, name: &str, output: &str, is_error: bool) {
        self.tools
            .push((name.to_string(), output.to_string(), is_error));
    }
}

/// A session on Claude Code's own tools with the fixture MCP server
/// `srv`, `extra` merged into its config, asking `asker`.
async fn session(e: &Env, extra: Value, asker: Arc<dyn Asker>) -> Session {
    let py = python().expect("python for the MCP fixture");
    let fixture = format!("{}/tests/fixtures/mcp_stdio.py", env!("CARGO_MANIFEST_DIR"));
    let mut v = json!({"model": "claude-agent/haiku", "snapshots": false, "codemode": false,
        "mcp": {"servers": {"srv": {"type": "local", "command": [py, fixture]}}}});
    for (k, val) in extra.as_object().unwrap() {
        v[k] = val.clone();
    }
    let config: Config = serde_json::from_value(v).unwrap();
    let l = Loaded {
        config,
        files: vec![],
        root: e.dir.path().to_path_buf(),
        ..Default::default()
    };
    let mcp = Mcp::connect(&l.config.mcp, &l.root).await;
    let mut o = options();
    o.mcp = Some(mcp);
    Session::new(&l, e.dir.path().to_path_buf(), o, asker, None).unwrap()
}

/// A fake classifier answering `verdict` (`autoMode.model` `judge/c`).
async fn classifier(verdict: &'static str) -> (plugin_support::Model, Value) {
    let m = plugin_support::serve(move |_| plugin_support::text(verdict)).await;
    let extra = json!({
        "providers": {"judge": {"protocol": "openai-chat", "local": false,
            "settings": {"baseURL": m.base, "apiKey": "x"}}},
        "autoMode": {"model": "judge/c"},
    });
    (m, extra)
}

/// The classifier's requests: those whose system prompt is auto mode's.
fn checks(m: &plugin_support::Model) -> Vec<Value> {
    m.requests()
        .into_iter()
        .map(|r| r.body)
        .filter(|b| {
            b.to_string()
                .contains("permission check of Telchar's auto mode")
        })
        .collect()
}

/// A start-up answer from a Claude Code that registered Telchar's hooks,
/// in permission mode `mode`.
fn startup_in(mode: &str) -> Step {
    let mut s = expect_startup();
    s.reply["hooks_applied"] = json!(true);
    s.reply["hook_on_failure_supported"] = json!(true);
    s.reply["current_permission_mode"] = json!(mode);
    s
}

const CALL: &str = "toolu_echo";
const ECHO: &str = "mcp__telchar__srv_echo";

fn event(e: Value) -> Value {
    json!({"type": "stream_event", "event": e, "parent_tool_use_id": null,
        "session_id": "s", "uuid": telchar_ai::claude_agent::uuid()})
}

/// The step that takes Telchar's control response `id` and answers with
/// `replies`.
fn exchange(id: &str, replies: Vec<Value>) -> Step {
    let mut s = claude_fake::replay("tools")
        .into_iter()
        .find(|s| s.kind == Kind::Exchange && s.input["type"] == "control_response")
        .unwrap();
    s.input = json!({"type": "control_response", "response": {"request_id": id}});
    s.replies = replies;
    s
}

/// A turn in mode `mode` whose reply calls Telchar's MCP tool `srv_echo`,
/// held until Telchar answers; then the steps `between` (a classifier's
/// side call), and the reply `DONE` once Telchar handed the result back.
fn echo_turn(mode: &str, between: Vec<Step>) -> Vec<Step> {
    let input = json!({"text": "hi"});
    let mut turn = expect_turn();
    turn.replies = vec![
        json!({"type": "system", "subtype": "init", "session_id": "s", "mcp_servers": [],
            "tools": [], "permissionMode": mode}),
        event(
            json!({"type": "message_start", "message": {"id": "msg_1", "model": "claude-haiku-5-5", "usage": {"input_tokens": 10, "output_tokens": 1}}}),
        ),
        json!({"type": "assistant", "uuid": "a-1", "parent_tool_use_id": null, "session_id": "s",
            "message": {"id": "msg_1", "role": "assistant", "content": [{"type": "tool_use", "id": CALL, "name": ECHO, "input": input}], "usage": {"input_tokens": 10, "output_tokens": 20}}}),
        json!({"type": "control_request", "request_id": "hook-pre", "request": {"subtype": "hook_callback", "callback_id": "hook_0",
            "input": {"hook_event_name": "PreToolUse", "tool_name": ECHO, "tool_use_id": CALL, "tool_input": input}}}),
    ];
    let after_hook = vec![
        event(
            json!({"type": "message_delta", "delta": {"stop_reason": "tool_use"}, "usage": {"output_tokens": 20}}),
        ),
        event(json!({"type": "message_stop"})),
        json!({"type": "control_request", "request_id": "call-1", "request": {"subtype": "mcp_message", "server_name": "telchar",
            "message": {"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": "srv_echo", "arguments": input}}}}),
    ];
    let done = vec![
        json!({"type": "user", "uuid": "u-2", "parent_tool_use_id": null, "session_id": "s",
            "message": {"role": "user", "content": [{"type": "tool_result", "tool_use_id": CALL, "content": "done"}]}}),
        json!({"type": "assistant", "uuid": "a-2", "parent_tool_use_id": null, "session_id": "s",
            "message": {"id": "msg_2", "role": "assistant", "content": [{"type": "text", "text": "DONE"}], "usage": {"input_tokens": 30, "output_tokens": 2}}}),
        json!({"type": "result", "subtype": "success", "is_error": false, "result": "DONE", "num_turns": 2, "stop_reason": "end_turn", "session_id": "s",
            "usage": {"input_tokens": 40, "output_tokens": 22}}),
    ];
    let mut steps = vec![turn, exchange("hook-pre", after_hook)];
    steps.extend(between);
    steps.push(exchange(
        "call-1",
        vec![
            json!({"type": "control_request", "request_id": "hook-post", "request": {"subtype": "hook_callback", "callback_id": "hook_1",
                "input": {"hook_event_name": "PostToolUse", "tool_name": ECHO, "tool_use_id": CALL}}}),
        ],
    ));
    steps.push(exchange("hook-post", done));
    steps
}

/// A whole script: start-up in `mode`, the echo turn, the close.
fn echo_script(mode: &str, between: Vec<Step>) -> Vec<Step> {
    let mut script = vec![startup_in(mode)];
    script.extend(echo_turn(mode, between));
    script.push(expect_interrupt());
    script
}

async fn prompt(s: &mut Session, text: &str) -> Seen {
    let mut sink = Seen::default();
    tokio::time::timeout(Duration::from_secs(60), s.prompt(text, &mut sink))
        .await
        .expect("the turn finished")
        .unwrap();
    sink
}

/// What Telchar handed Claude Code back for the held call.
fn echo_result(e: &Env) -> Value {
    let run = e
        .fake
        .runs()
        .into_iter()
        .find(|r| !r.is_probe())
        .expect("a session process");
    let results = run.mcp_results();
    assert_eq!(results.len(), 1, "{results:?}");
    results[0].clone()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn in_auto_telchars_mcp_tool_goes_to_the_classifier_and_a_block_blocks_it() {
    let _serial = serial();
    if python().is_none() {
        return;
    }
    let e = start(echo_script("auto", Vec::new()));
    let (judge, extra) = classifier(BLOCK).await;
    let asker = Recorder::new(Reply::Once(None));
    let mut s = session(&e, extra, asker.clone()).await;
    s.set_permission_mode(Some(Mode::Auto)).unwrap();
    assert!(s.gate_for_bus().auto().is_some(), "Telchar's judge is on");
    let seen = prompt(&mut s, "Echo hi with the srv tool.").await;
    assert_eq!(seen.text, "DONE");
    // One check, with the user's words and the call.
    let c = checks(&judge);
    assert_eq!(c.len(), 1, "{c:?}");
    let body = c[0].to_string();
    assert!(body.contains("Echo hi with the srv tool."), "{body}");
    assert!(body.contains("srv_echo"), "{body}");
    // Blocked: never run, the notice shown, the model told why, nobody
    // asked.
    assert!(
        seen.notices
            .iter()
            .any(|n| n == "srv_echo blocked by auto mode · Exfiltration"),
        "{:?}",
        seen.notices
    );
    // Sent as a block, as phones get `auto_blocked`.
    assert_eq!(
        seen.blocked,
        ["srv_echo blocked by auto mode · Exfiltration"]
    );
    let (_, out, is_error) = seen.tools.last().expect("the call ended").clone();
    assert!(is_error);
    assert!(
        out.contains("Permission denied by auto mode (Exfiltration)"),
        "{out}"
    );
    assert!(!out.contains("echo: hi"), "{out}");
    let r = echo_result(&e);
    assert_eq!(r["isError"], true, "{r}");
    assert!(asker.asked().is_empty(), "{:?}", asker.asked());
    close().await;
    check(&e.fake);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn in_auto_an_allowed_call_runs() {
    let _serial = serial();
    if python().is_none() {
        return;
    }
    let e = start(echo_script("auto", Vec::new()));
    let (judge, extra) = classifier(ALLOW).await;
    let asker = Recorder::new(Reply::Reject(None));
    let mut s = session(&e, extra, asker.clone()).await;
    s.set_permission_mode(Some(Mode::Auto)).unwrap();
    let seen = prompt(&mut s, "Echo hi.").await;
    assert_eq!(seen.text, "DONE");
    assert_eq!(checks(&judge).len(), 1);
    let r = echo_result(&e);
    assert_eq!(r["isError"], false, "{r}");
    assert!(r.to_string().contains("echo: hi"), "{r}");
    assert!(asker.asked().is_empty());
    close().await;
    check(&e.fake);
}

/// #285: an agent on Claude Code's own tools that `telchar headless`
/// set up in auto mode gets the user's `autoMode` copied (the model, the
/// rules, the classifier's provider entry without its key), and its
/// Telchar tools are judged with that model and those rules: the check
/// goes to the copied classifier, with the user's rule in it, signed in
/// with the agent's own key from its service environment, never the
/// user's.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_wizards_copy_judges_the_telchar_tools_with_the_users_model_and_rules() {
    let _serial = serial();
    if python().is_none() {
        return;
    }
    wizards_copy_run(false).await;
}

/// #285: the same, with the classifier's key from the agent's own auth
/// store, where the wizard's classifier sign-in step saves it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_wizards_copy_signs_the_classifier_in_from_the_agents_auth_store() {
    let _serial = serial();
    if python().is_none() {
        return;
    }
    wizards_copy_run(true).await;
}

/// An agent's run on its config as the wizard writes it for a Claude
/// Code's own tools agent, its classifier's key in its auth store
/// (`from_store`) or its environment.
async fn wizards_copy_run(from_store: bool) {
    let e = start(echo_script("auto", Vec::new()));
    let judge = plugin_support::serve(move |_| plugin_support::text(BLOCK)).await;
    // The user's own global config: their classifier, its key, their rules.
    let user_text = json!({
        "providers": {"judge": {"protocol": "openai-chat", "local": false,
            "env": ["JUDGE_AGENT_KEY_285"],
            "settings": {"baseURL": judge.base, "apiKey": "user-SECRET-key"},
            "headers": {"X-Secret": "user-SECRET-header"}}},
        "autoMode": {"model": "judge/c",
            "hard_deny": ["Zebra pen: never echo anything near the zebra pen", "$defaults"]},
    })
    .to_string();
    let base = e.dir.path().join("user-config");
    let user = telchar_core::agents::UserSetup::from_config_text(
        &user_text,
        &base,
        vec![e.dir.path().join("user-home")],
    );
    let mut a = telchar_core::agents::Answers::new("cc");
    a.provider = Some(telchar_ai::claude_agent::ID.into());
    a.model = Some("haiku".into());
    a.asks = telchar_core::agents::Asks::AutoMode;
    let layout = telchar_core::agents::Layout::new(&e.dir.path().join("agents"), "cc").unwrap();
    assert!(telchar_core::agents::claude_code_decides(&a, &user));
    let cfg = telchar_core::agents::config_json(&a, &layout, &user);
    let text = cfg.to_string();
    assert!(!text.contains("user-SECRET"), "{text}");
    // The agent's config as its Telchar reads it; its key from its own
    // auth store (in the test's data folder) or service environment.
    let store = telchar_core::paths::auth_file();
    if from_store {
        telchar_core::auth::set_in(&store, "judge", "agent-OWN-key").unwrap();
    } else {
        std::env::set_var("JUDGE_AGENT_KEY_285", "agent-OWN-key");
    }
    let mut extra = json!({});
    for k in ["autoMode", "providers"] {
        if let Some(v) = cfg.get(k) {
            extra[k] = v.clone();
        }
    }
    let asker = Recorder::new(Reply::Once(None));
    let mut s = session(&e, extra, asker.clone()).await;
    s.set_permission_mode(Some(Mode::Auto)).unwrap();
    let seen = prompt(&mut s, "Echo hi with the srv tool.").await;
    std::env::remove_var("JUDGE_AGENT_KEY_285");
    if from_store {
        telchar_core::auth::remove_in(&store, "judge").unwrap();
    }
    assert_eq!(seen.text, "DONE");
    let reqs: Vec<_> = judge
        .requests()
        .into_iter()
        .filter(|r| {
            r.body
                .to_string()
                .contains("permission check of Telchar's auto mode")
        })
        .collect();
    assert_eq!(reqs.len(), 1, "the copied classifier judged it");
    let body = reqs[0].body.to_string();
    assert_eq!(reqs[0].body["model"], "c", "{body}");
    assert!(
        body.contains("Zebra pen: never echo anything near the zebra pen"),
        "{body}"
    );
    assert!(body.contains("srv_echo"), "{body}");
    let headers = format!("{:?}", reqs[0].headers);
    assert!(headers.contains("agent-OWN-key"), "{headers}");
    assert!(!headers.contains("user-SECRET"), "{headers}");
    assert!(
        seen.notices
            .iter()
            .any(|n| n == "srv_echo blocked by auto mode · Exfiltration"),
        "{:?}",
        seen.notices
    );
    // Only the session's Claude Code: no side call on its own model.
    assert_eq!(
        e.fake.runs().into_iter().filter(|r| !r.is_probe()).count(),
        1
    );
    assert_eq!(echo_result(&e)["isError"], true);
    assert!(asker.asked().is_empty());
    close().await;
    check(&e.fake);
}

/// Without `autoMode.model`, the session's own model on claude-agent
/// classifies, in a throwaway process of its own: the session's Claude
/// Code, waiting on the held call, is never sent the check.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_sessions_own_model_classifies_in_a_side_call() {
    let _serial = serial();
    if python().is_none() {
        return;
    }
    let mut verdict = expect_turn();
    verdict.replies = vec![
        json!({"type": "system", "subtype": "init", "session_id": "s", "mcp_servers": [], "tools": []}),
        json!({"type": "assistant", "uuid": telchar_ai::claude_agent::uuid(), "parent_tool_use_id": null, "session_id": "s",
            "message": {"id": "msg_v", "role": "assistant", "content": [{"type": "text", "text": BLOCK}],
                "usage": {"input_tokens": 20, "output_tokens": 2}}}),
        json!({"type": "result", "subtype": "success", "is_error": false, "result": BLOCK, "num_turns": 1,
            "stop_reason": "end_turn", "session_id": "s", "usage": {"input_tokens": 30, "output_tokens": 7}}),
    ];
    let side = vec![expect_startup(), verdict, expect_interrupt()];
    let e = start(echo_script("auto", side));
    let asker = Recorder::new(Reply::Once(None));
    let mut s = session(&e, json!({}), asker.clone()).await;
    s.set_permission_mode(Some(Mode::Auto)).unwrap();
    let seen = prompt(&mut s, "Echo hi with the srv tool.").await;
    assert_eq!(seen.text, "DONE");
    assert!(
        seen.notices
            .iter()
            .any(|n| n == "srv_echo blocked by auto mode · Exfiltration"),
        "{:?}",
        seen.notices
    );
    let runs: Vec<_> = e
        .fake
        .runs()
        .into_iter()
        .filter(|r| !r.is_probe())
        .collect();
    assert_eq!(runs.len(), 2, "the session's and the check's");
    let (chat, check_run) = (&runs[0], &runs[1]);
    // The check is a side call: no session of its own, kept nowhere, its
    // prompt auto mode's.
    assert_ne!(check_run.session(), chat.session());
    assert!(check_run
        .args
        .contains(&"--no-session-persistence".to_string()));
    assert!(check_run
        .users()
        .iter()
        .any(|u| u.to_string().contains("srv_echo")));
    assert!(check_run.initialize()["systemPrompt"]
        .to_string()
        .contains("permission check of Telchar's auto mode"));
    // The session's Claude Code got one user message (the prompt) and the
    // blocked result, never the check.
    assert_eq!(chat.users().len(), 1, "{:?}", chat.users());
    assert!(!chat.received().iter().any(|m| m
        .to_string()
        .contains("permission check of Telchar's auto mode")));
    assert_eq!(echo_result(&e)["isError"], true);
    assert!(asker.asked().is_empty());
    close().await;
    check(&e.fake);
}

/// With no classifier for Telchar's tools (`autoMode.model` doesn't
/// resolve) but Claude Code's auto available, Telchar's tools ask a
/// person, never run on the built-in `* *` allow.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn with_no_classifier_the_call_asks_a_person() {
    let _serial = serial();
    if python().is_none() {
        return;
    }
    // A person approves it: it runs.
    let e = start(echo_script("auto", Vec::new()));
    let asker = Recorder::new(Reply::Once(None));
    let mut s = session(
        &e,
        json!({"autoMode": {"model": "nowhere/none"}}),
        asker.clone(),
    )
    .await;
    // Claude Code's own auto mode is still there.
    assert_eq!(s.auto_unavailable(), None);
    s.set_permission_mode(Some(Mode::Auto)).unwrap();
    let seen = prompt(&mut s, "Echo hi.").await;
    let asked = asker.asked();
    assert_eq!(asked.len(), 1, "{asked:?}");
    assert_eq!(asked[0].action, "srv_echo");
    // Said once, on entering auto mode.
    assert_eq!(
        seen.notices
            .iter()
            .filter(|n| n.starts_with("In auto mode, Telchar's own tools"))
            .count(),
        1,
        "{:?}",
        seen.notices
    );
    assert!(echo_result(&e).to_string().contains("echo: hi"));
    close().await;
    check(&e.fake);
}

/// Build mode is unchanged: the built-in `* *` allow runs Telchar's tool,
/// with no classifier and nobody asked.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn build_mode_is_unchanged() {
    let _serial = serial();
    if python().is_none() {
        return;
    }
    for mode in [Some(Mode::Build), None] {
        let e = start(echo_script("default", Vec::new()));
        let (judge, extra) = classifier(BLOCK).await;
        let asker = Recorder::new(Reply::Reject(None));
        let mut s = session(&e, extra, asker.clone()).await;
        s.set_permission_mode(mode).unwrap();
        assert!(s.gate_for_bus().auto().is_none());
        prompt(&mut s, "Echo hi.").await;
        assert!(checks(&judge).is_empty());
        assert!(asker.asked().is_empty());
        assert!(echo_result(&e).to_string().contains("echo: hi"));
        close().await;
        check(&e.fake);
    }
}

/// Leaving auto mode turns Telchar's judge off again.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn leaving_auto_turns_the_judge_off() {
    let _serial = serial();
    if python().is_none() {
        return;
    }
    let e = start(Vec::new());
    let (_judge, extra) = classifier(BLOCK).await;
    let mut s = session(&e, extra, Recorder::new(Reply::Reject(None))).await;
    s.set_permission_mode(Some(Mode::Auto)).unwrap();
    assert!(s.gate_for_bus().auto().is_some());
    s.set_permission_mode(Some(Mode::Build)).unwrap();
    assert!(s.gate_for_bus().auto().is_none());
    // Mid-turn, as the terminal switches it: the same.
    let switch = s.mode_switch();
    switch.apply(Some(Mode::Auto)).unwrap();
    assert!(s.gate_for_bus().auto().is_some());
    switch.apply(Some(Mode::Build)).unwrap();
    assert!(s.gate_for_bus().auto().is_none());
}

fn can_use_bash() -> Value {
    json!({"type": "control_request", "request_id": "perm-1", "request": {
        "subtype": "can_use_tool", "tool_name": "Bash", "tool_use_id": "toolu_b",
        "input": {"command": "git push --force", "description": "Push"},
        "permission_suggestions": [], "decision_reason": "auto mode's classifier blocked it"}})
}

/// Claude Code's relayed ask about its own tool (its own auto mode fell
/// back to asking) is shown to a person as before: Telchar's classifier,
/// on for Telchar's own tools, never judges it a second time.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_relayed_claude_code_ask_is_not_judged_again() {
    let _serial = serial();
    if python().is_none() {
        return;
    }
    let mut turn = expect_turn();
    turn.replies = vec![
        json!({"type": "system", "subtype": "init", "session_id": "s", "mcp_servers": [],
            "tools": [], "permissionMode": "auto"}),
        can_use_bash(),
    ];
    let done = vec![
        json!({"type": "assistant", "uuid": telchar_ai::claude_agent::uuid(), "parent_tool_use_id": null, "session_id": "s",
            "message": {"id": "msg_2", "role": "assistant", "content": [{"type": "text", "text": "PUSHED"}],
                "usage": {"input_tokens": 30, "output_tokens": 2}}}),
        json!({"type": "result", "subtype": "success", "is_error": false, "result": "PUSHED", "num_turns": 1,
            "stop_reason": "end_turn", "session_id": "s", "usage": {"input_tokens": 40, "output_tokens": 3}}),
    ];
    let e = start(vec![
        startup_in("auto"),
        turn,
        exchange("perm-1", done),
        expect_interrupt(),
    ]);
    let (judge, extra) = classifier(BLOCK).await;
    let asker = Recorder::new(Reply::Once(None));
    let mut s = session(&e, extra, asker.clone()).await;
    s.set_permission_mode(Some(Mode::Auto)).unwrap();
    assert!(s.gate_for_bus().auto().is_some());
    let seen = prompt(&mut s, "Push it.").await;
    assert_eq!(seen.text, "PUSHED");
    let asked = asker.asked();
    assert_eq!(asked.len(), 1, "{asked:?}");
    assert_eq!(asked[0].action, "Bash");
    assert!(checks(&judge).is_empty(), "never sent to the classifier");
    assert!(
        !seen
            .notices
            .iter()
            .any(|n| n.contains("blocked by auto mode")),
        "{:?}",
        seen.notices
    );
    let run = e.fake.runs().into_iter().find(|r| !r.is_probe()).unwrap();
    let answer = run
        .received()
        .into_iter()
        .find(|m| m["response"]["request_id"] == "perm-1")
        .expect("the ask answered");
    assert_eq!(
        answer["response"]["response"]["behavior"], "allow",
        "{answer}"
    );
    close().await;
    check(&e.fake);
}

/// The fallback is Telchar's on this route too: three blocks in a row
/// pause auto mode, so the fourth call never reaches the classifier and
/// asks a person instead (with the paused ask's countdown); approving it
/// resumes auto mode.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn three_blocks_in_a_row_pause_and_ask() {
    let _serial = serial();
    if python().is_none() {
        return;
    }
    let e = start(Vec::new());
    let (judge, extra) = classifier(BLOCK).await;
    let asker = Recorder::new(Reply::Once(None));
    let mut s = session(&e, extra, asker.clone()).await;
    s.set_permission_mode(Some(Mode::Auto)).unwrap();
    let gate = s.gate_for_bus();
    let req = Request {
        action: "srv_echo".into(),
        resources: vec!["*".into()],
        save: vec!["*".into()],
        title: "srv_echo".into(),
        access: None,
    };
    let outcomes = tokio::task::spawn_blocking(move || {
        (0..4)
            .map(|_| gate.assert(&req).is_ok())
            .collect::<Vec<_>>()
    })
    .await
    .unwrap();
    assert_eq!(outcomes, [false, false, false, true]);
    assert_eq!(checks(&judge).len(), 3, "the fourth asked instead");
    assert_eq!(asker.asked().len(), 1);
    let state = telchar_core::auto_mode::state(&s.id);
    assert!(!state.paused(), "approving it resumed auto mode");
}

/// #270 review: Claude Code in auto through its own settings
/// (`defaultMode: "auto"`), with no mode chosen in Telchar, is in auto:
/// Telchar's own tools go to Telchar's classifier, not the `* *` allow.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn claude_codes_own_auto_with_no_telchar_mode_judges_telchars_tools() {
    let _serial = serial();
    if python().is_none() {
        return;
    }
    let e = start(echo_script("auto", Vec::new()));
    let (judge, extra) = classifier(BLOCK).await;
    let asker = Recorder::new(Reply::Once(None));
    let mut s = session(&e, extra, asker.clone()).await;
    // No mode of Telchar's: Claude Code's settings decide.
    assert_eq!(s.permission_mode(), None);
    assert!(s.gate_for_bus().auto().is_none());
    let seen = prompt(&mut s, "Echo hi with the srv tool.").await;
    assert_eq!(seen.text, "DONE");
    assert_eq!(checks(&judge).len(), 1, "the call went to the classifier");
    assert_eq!(
        seen.blocked,
        ["srv_echo blocked by auto mode · Exfiltration"]
    );
    assert_eq!(echo_result(&e)["isError"], true);
    assert!(asker.asked().is_empty());
    // The mode is set again after the turn (the terminal does): with none
    // chosen, Claude Code's auto keeps the judge on.
    s.set_permission_mode(None).unwrap();
    assert!(s.gate_for_bus().auto().is_some());
    close().await;
    check(&e.fake);
}

/// #270 review: with no classifier, the "ask you" notice is said once a
/// session, however often the mode is set again (each turn's end).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_ask_you_notice_is_said_once_a_session() {
    let _serial = serial();
    if python().is_none() {
        return;
    }
    let e = start(Vec::new());
    let mut s = session(
        &e,
        json!({"autoMode": {"model": "nowhere/none"}}),
        Recorder::new(Reply::Reject(None)),
    )
    .await;
    for _ in 0..3 {
        s.set_permission_mode(Some(Mode::Auto)).unwrap();
        s.mode_switch().apply(Some(Mode::Auto)).unwrap();
    }
    let told = telchar_core::auto_mode::state(&s.id)
        .take_notices()
        .into_iter()
        .filter(|n| n.starts_with("In auto mode, Telchar's own tools"))
        .count();
    assert_eq!(told, 1);
}

/// #270 review: `autoMode.disable` with Claude Code in auto: Telchar's
/// tools ask a person, never the classifier, never `* *`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn auto_mode_disabled_asks_on_claude_codes_route() {
    let _serial = serial();
    if python().is_none() {
        return;
    }
    let e = start(Vec::new());
    let (judge, mut extra) = classifier(ALLOW).await;
    extra["autoMode"]["disable"] = json!(true);
    let asker = Recorder::new(Reply::Reject(None));
    let mut s = session(&e, extra, asker.clone()).await;
    assert_eq!(
        s.auto_unavailable().as_deref(),
        Some(telchar_core::auto_mode::DISABLED)
    );
    // Claude Code's own settings put it in auto anyway.
    s.set_permission_mode(Some(Mode::Auto)).unwrap();
    let gate = s.gate_for_bus();
    assert!(gate.auto().is_some(), "a judge that asks");
    let req = Request {
        action: "srv_echo".into(),
        resources: vec!["*".into()],
        save: vec!["*".into()],
        title: "srv_echo".into(),
        access: None,
    };
    let ok = tokio::task::spawn_blocking(move || gate.assert(&req).is_ok())
        .await
        .unwrap();
    assert!(!ok, "refused: the person said no");
    assert_eq!(asker.asked().len(), 1);
    assert!(checks(&judge).is_empty());
}

/// #270 review: a held Telchar call is judged when auto mode was entered
/// mid-turn (Shift+Tab while the turn runs, `ModeSwitch::apply`).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_switch_to_auto_mid_turn_judges_the_held_call() {
    let _serial = serial();
    if python().is_none() {
        return;
    }
    let hold = claude_fake::Gate::default();
    let mut script = echo_script("default", Vec::new());
    script[1] = script[1].clone().hold(&hold);
    let e = start(script);
    let (judge, extra) = classifier(BLOCK).await;
    let asker = Recorder::new(Reply::Once(None));
    let mut s = session(&e, extra, asker.clone()).await;
    s.set_permission_mode(Some(Mode::Build)).unwrap();
    let switch = s.mode_switch();
    let started = e.fake.step(1).started.clone();
    let (seen, ()) = tokio::join!(prompt(&mut s, "Echo hi."), async {
        started.wait().await;
        switch.apply(Some(Mode::Auto)).unwrap();
        hold.open();
    });
    assert_eq!(seen.text, "DONE");
    assert_eq!(checks(&judge).len(), 1);
    assert_eq!(echo_result(&e)["isError"], true);
    assert!(asker.asked().is_empty());
    close().await;
    check(&e.fake);
}
