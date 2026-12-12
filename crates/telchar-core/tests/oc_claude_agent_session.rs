//! Telchar sessions on Claude Agent models, end to end against the fake
//! `claude` (see `claude_fake`): what a session's requests tell Claude
//! Code (OpenCode's session and instruction hooks for the provider,
//! `plugin.test.ts`, MIT), and that every tool call Claude makes is run
//! by Telchar under its own permission checks.
//!
//! The session reaches Claude Code through the process-wide registry, so
//! the tests set the environment it reads and run one at a time.

mod claude_fake;
mod plugin_support;

use claude_fake::{expect_startup, expect_turn, Fake, Kind, Step};
use plugin_support::{options, serial, Collect};
use serde_json::{json, Value};
use std::sync::{Arc, OnceLock};
use std::time::Duration;
use telchar_core::config::{Config, Loaded};
use telchar_core::permission::{Fixed, Reply};
use telchar_core::session::Session;
use telchar_core::store::Store;

/// Telchar's data folder, for the whole test binary: the registry reads
/// it once.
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
    // A chat's start lists models without context sizes, so the registry
    // also runs a login check: the fake answers those outside the script.
    let fake = Fake::new(script, true, &dir.path().join("claude"));
    let server = fake.serve(&dir.path().join("s"));
    std::env::set_var("XDG_DATA_HOME", data());
    std::env::set_var(
        telchar_ai::claude_agent::PATH_VAR,
        claude_fake::executable(),
    );
    std::env::set_var("CLAUDE_CONFIG_DIR", dir.path().join("claude"));
    std::env::set_var("FAKE_CLAUDE_SOCKET", dir.path().join("s"));
    std::env::set_var(telchar_core::SERVER_TOKEN_VAR, "secret-token");
    // Never the user's own config, skills or data.
    std::env::set_var("HOME", dir.path().join("home"));
    std::env::set_var("TELCHAR_CONFIG_DIR", dir.path().join("config"));
    std::env::set_var("XDG_CONFIG_HOME", dir.path().join("config"));
    std::fs::write(dir.path().join("AGENTS.md"), "PROJECT-RULE-MARKER").unwrap();
    Env {
        dir,
        fake,
        _server: server,
    }
}

fn loaded(dir: &std::path::Path, extra: Value) -> Loaded {
    // These tests cover Telchar's tools on Claude Code; its own tools
    // (D96) are covered in `claude_agent_own_tools.rs`.
    let mut v = json!({"model": "claude-agent/haiku", "snapshots": false,
        "providers": {"claude-agent": {"settings": {"tools": "telchar"}}}});
    for (k, val) in extra.as_object().unwrap() {
        v[k] = val.clone();
    }
    let config: Config = serde_json::from_value(v).unwrap();
    Loaded {
        config,
        files: vec![],
        root: dir.to_path_buf(),
        ..Default::default()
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

// plugin.test.ts: "passes the agent's role to Claude on every kind of
// request", "passes opencode's instructions to Claude, except the date and
// environment Claude Code writes itself", "leaves the output budget to
// Claude and keeps tool error flags"
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn oc_passes_the_agents_role_and_instructions_but_not_the_date_or_environment() {
    let _serial = serial();
    let e = start(vec![
        expect_startup(),
        expect_turn(),
        claude_fake::expect_interrupt(),
    ]);
    let l = loaded(
        e.dir.path(),
        json!({"agents": {"reviewer": {"system": "You review code."}}}),
    );
    let mut o = options();
    o.agent = Some("reviewer".into());
    let mut s = Session::new(
        &l,
        e.dir.path().to_path_buf(),
        o,
        Arc::new(Fixed(Reply::Once(None))),
        None,
    )
    .unwrap();
    let mut sink = Collect::default();
    let r = tokio::time::timeout(
        Duration::from_secs(20),
        s.prompt(
            "Remember the marker COPPER-OTTER. Reply only with that marker.",
            &mut sink,
        ),
    )
    .await;
    eprintln!(
        "runs {} check {:?} r {:?}",
        e.fake.runs().len(),
        e.fake.check(),
        r.as_ref().map(|r| r.as_ref().map_err(|e| e.to_string()))
    );
    r.unwrap().unwrap();
    assert_eq!(sink.0, "COPPER-OTTER");
    let run = e.fake.run(0);
    let append = run.initialize()["appendSystemPrompt"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(append.contains("# Agent role (from Telchar)\nYou review code."));
    assert!(append.contains("PROJECT-RULE-MARKER"));
    assert!(!append.contains("Today's date"));
    assert!(!append.contains("useful information about the environment"));
    // Claude picks its own output budget.
    assert!(!run.env.contains_key("CLAUDE_CODE_MAX_OUTPUT_TOKENS"));
    // Telchar's server token never reaches Claude Code.
    assert!(!run.env.contains_key("TELCHAR_SERVER_TOKEN"));
    assert_eq!(
        run.cwd,
        e.dir.path().canonicalize().unwrap().display().to_string()
    );
    close().await;
    check(&e.fake);
}

// plugin.test.ts: "tags requests by kind, and marks a fork's primary
// requests with its source"
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn oc_tags_requests_by_kind_and_marks_a_forks_primary_requests_with_its_source() {
    let _serial = serial();
    let e = start(vec![
        expect_startup(),
        expect_turn(),
        claude_fake::expect_interrupt(), // the source let go (#257)
        expect_startup(),
        claude_fake::turn("text", 1),
        claude_fake::expect_interrupt(),
    ]);
    let l = loaded(e.dir.path(), json!({}));
    let db = e.dir.path().join("db.sqlite");
    let mut s = Session::new(
        &l,
        e.dir.path().to_path_buf(),
        options(),
        Arc::new(Fixed(Reply::Once(None))),
        Some(Store::open(&db).unwrap()),
    )
    .unwrap();
    let mut sink = Collect::default();
    s.prompt(
        "Remember the marker COPPER-OTTER. Reply only with that marker.",
        &mut sink,
    )
    .await
    .unwrap();
    let source = s.id.clone();
    drop(s);
    // Let go, the source's process stops (#257).
    let chat = e
        .fake
        .runs()
        .into_iter()
        .find(|r| r.args.iter().any(|a| a == "--include-partial-messages"))
        .unwrap();
    tokio::time::timeout(Duration::from_secs(20), chat.closed.wait())
        .await
        .expect("the source's process stopped");
    let mut st = Store::open(&db).unwrap();
    let fork = st.fork(&source, "fork").unwrap();
    let mut o = options();
    o.resume = Some(fork.id.clone());
    let mut f = Session::new(
        &l,
        e.dir.path().to_path_buf(),
        o,
        Arc::new(Fixed(Reply::Once(None))),
        Some(Store::open(&db).unwrap()),
    )
    .unwrap();
    let mut sink = Collect::default();
    let r = f
        .prompt("What was the marker? Reply only with it.", &mut sink)
        .await;
    r.unwrap();
    // The fork's Claude session is a copy of its source's transcript, not
    // a new one.
    let run = e
        .fake
        .runs()
        .into_iter()
        .filter(|r| r.args.iter().any(|a| a == "--include-partial-messages"))
        .nth(1)
        .unwrap();
    let resumed = run.arg("--resume=").expect("the fork resumes a copy");
    assert_ne!(Some(resumed), e.fake.run(0).arg("--session-id="));
    close().await;
    check(&e.fake);
}

// --- Permission bridging ---

const CALL: &str = "toolu_shell";

/// A turn whose reply calls Telchar's `shell` tool, held until Telchar
/// answers; then the reply `DONE`.
fn shell_turn(command: &str) -> Vec<Step> {
    let input = json!({"command": command, "description": "Write the marker"});
    let event = |e: Value| json!({"type": "stream_event", "event": e, "parent_tool_use_id": null, "session_id": "s", "uuid": claude_fake_uuid()});
    let mut turn = expect_turn();
    turn.replies = vec![
        json!({"type": "system", "subtype": "init", "session_id": "s", "mcp_servers": [], "tools": []}),
        event(
            json!({"type": "message_start", "message": {"id": "msg_1", "model": "claude-haiku-5-5", "usage": {"input_tokens": 10, "output_tokens": 1}}}),
        ),
        json!({"type": "assistant", "uuid": "a-1", "parent_tool_use_id": null, "session_id": "s",
            "message": {"id": "msg_1", "role": "assistant", "content": [{"type": "tool_use", "id": CALL, "name": "mcp__telchar__shell", "input": input}], "usage": {"input_tokens": 10, "output_tokens": 20}}}),
        json!({"type": "control_request", "request_id": "hook-pre", "request": {"subtype": "hook_callback", "callback_id": "hook_0",
            "input": {"hook_event_name": "PreToolUse", "tool_name": "mcp__telchar__shell", "tool_use_id": CALL, "tool_input": input}}}),
    ];
    let after_hook = vec![
        event(
            json!({"type": "message_delta", "delta": {"stop_reason": "tool_use"}, "usage": {"output_tokens": 20}}),
        ),
        event(json!({"type": "message_stop"})),
        json!({"type": "control_request", "request_id": "call-1", "request": {"subtype": "mcp_message", "server_name": "telchar",
            "message": {"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": "shell", "arguments": input}}}}),
    ];
    let exchange = |id: &str, replies: Vec<Value>| {
        let mut s = claude_fake::replay("tools")
            .into_iter()
            .find(|s| s.kind == Kind::Exchange && s.input["type"] == "control_response")
            .unwrap();
        s.input = json!({"type": "control_response", "response": {"request_id": id}});
        s.replies = replies;
        s
    };
    let done = vec![
        json!({"type": "user", "uuid": "u-2", "parent_tool_use_id": null, "session_id": "s",
            "message": {"role": "user", "content": [{"type": "tool_result", "tool_use_id": CALL, "content": "ran"}]}}),
        event(
            json!({"type": "message_start", "message": {"id": "msg_2", "model": "claude-haiku-5-5", "usage": {"input_tokens": 30, "output_tokens": 1}}}),
        ),
        event(
            json!({"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}}),
        ),
        event(
            json!({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": "DONE"}}),
        ),
        json!({"type": "assistant", "uuid": "a-2", "parent_tool_use_id": null, "session_id": "s",
            "message": {"id": "msg_2", "role": "assistant", "content": [{"type": "text", "text": "DONE"}], "usage": {"input_tokens": 30, "output_tokens": 2}}}),
        event(json!({"type": "content_block_stop", "index": 0})),
        event(
            json!({"type": "message_delta", "delta": {"stop_reason": "end_turn"}, "usage": {"output_tokens": 2}}),
        ),
        event(json!({"type": "message_stop"})),
        json!({"type": "result", "subtype": "success", "is_error": false, "result": "DONE", "num_turns": 2, "stop_reason": "end_turn", "session_id": "s",
            "usage": {"input_tokens": 40, "output_tokens": 22}}),
    ];
    vec![
        turn,
        // Claude calls the tool once the hook answered.
        exchange("hook-pre", after_hook),
        exchange(
            "call-1",
            vec![
                json!({"type": "control_request", "request_id": "hook-post", "request": {"subtype": "hook_callback", "callback_id": "hook_1",
                "input": {"hook_event_name": "PostToolUse", "tool_name": "mcp__telchar__shell", "tool_use_id": CALL}}}),
            ],
        ),
        exchange("hook-post", done),
    ]
}

fn claude_fake_uuid() -> String {
    telchar_ai::claude_agent::uuid()
}

/// An interrupt that ends a turn still waiting for a tool result.
fn interrupt_waiting() -> Step {
    let mut s = claude_fake::expect_interrupt();
    s.replies = vec![
        json!({"type": "control_response", "response": {"subtype": "success", "request_id": "", "response": {}}}),
        json!({"type": "result", "subtype": "error_during_execution", "is_error": true, "errors": [], "num_turns": 1, "session_id": "s", "usage": {}}),
    ];
    s
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn claude_tool_calls_run_in_telchar_when_its_permissions_allow_them() {
    let _serial = serial();
    let marker = tempfile::tempdir().unwrap();
    let file = marker.path().join("marker.txt");
    let command = format!("echo RAN > {}", file.display());
    let mut script = vec![expect_startup()];
    script.extend(shell_turn(&command));
    script.push(claude_fake::expect_interrupt());
    let e = start(script);
    let l = loaded(e.dir.path(), json!({}));
    let mut s = Session::new(
        &l,
        e.dir.path().to_path_buf(),
        options(),
        Arc::new(Fixed(Reply::Once(None))),
        None,
    )
    .unwrap();
    let mut sink = Collect::default();
    s.prompt("Write the marker.", &mut sink).await.unwrap();
    assert_eq!(sink.0, "DONE");
    assert_eq!(std::fs::read_to_string(&file).unwrap().trim(), "RAN");
    // Claude Code was offered Telchar's tools only.
    let run = e.fake.run(0);
    assert!(run.args.contains(&"--tools=".to_string()));
    assert!(run
        .args
        .contains(&"--allowedTools=mcp__telchar__*".to_string()));
    assert!(run.args.contains(&"--permission-mode=dontAsk".to_string()));
    let results = run.mcp_results();
    assert_eq!(results.len(), 1);
    assert_eq!(results[0]["isError"], false);
    close().await;
    check(&e.fake);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn claude_tool_calls_never_run_when_telchars_permissions_refuse_them() {
    let _serial = serial();
    let marker = tempfile::tempdir().unwrap();
    let file = marker.path().join("marker.txt");
    let command = format!("echo RAN > {}", file.display());
    let mut steps = shell_turn(&command);
    steps.truncate(2);
    let mut script = vec![expect_startup()];
    script.extend(steps);
    script.push(interrupt_waiting());
    let e = start(script);
    let l = loaded(e.dir.path(), json!({}));
    let mut s = Session::new(
        &l,
        e.dir.path().to_path_buf(),
        options(),
        Arc::new(Fixed(Reply::Reject(None))),
        None,
    )
    .unwrap();
    let mut sink = Collect::default();
    let _ = s.prompt("Write the marker.", &mut sink).await;
    assert!(!file.exists());
    // The declined call is recorded as such, and the turn stopped.
    let declined = s.messages.iter().flat_map(|m| &m.parts).any(
        |p| matches!(p, telchar_ai::Part::ToolResult { id, is_error: true, .. } if id == CALL),
    );
    assert!(declined);
    // Claude was not handed a result for it: the waiting turn is
    // interrupted instead.
    close().await;
    assert!(e.fake.run(0).mcp_results().is_empty());
    check(&e.fake);
}

// Telchar's own (not an OpenCode port): the global `claude_agent`
// settings reach the registry as a turn starts, and with `prewarm` the
// session's process starts then, before the request is built, launched as
// the request launches it: that one process serves the turn.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn claude_prewarm_starts_the_sessions_process_as_its_turn_begins_and_that_process_serves_it()
{
    use telchar_ai::claude_agent::{global, Pool};
    let _serial = serial();
    let e = start(vec![
        expect_startup(),
        expect_turn(),
        claude_fake::expect_interrupt(),
    ]);
    let l = loaded(
        e.dir.path(),
        json!({"claude_agent": {"prewarm": true, "max_processes": 3}}),
    );
    let before = global().prewarmed();
    let mut s = Session::new(
        &l,
        e.dir.path().to_path_buf(),
        options(),
        Arc::new(Fixed(Reply::Once(None))),
        None,
    )
    .unwrap();
    let mut sink = Collect::default();
    tokio::time::timeout(
        Duration::from_secs(20),
        s.prompt(
            "Remember the marker COPPER-OTTER. Reply only with that marker.",
            &mut sink,
        ),
    )
    .await
    .expect("the turn finished")
    .unwrap();
    assert_eq!(sink.0, "COPPER-OTTER");
    assert_eq!(
        global().pool(),
        Pool {
            prewarm: true,
            spare: 0,
            max_processes: 3
        }
    );
    assert_eq!(global().prewarmed() - before, 1);
    // Login checks aside, one `claude` ran: the prewarmed one.
    let chats: Vec<_> = e
        .fake
        .runs()
        .into_iter()
        .filter(|r| r.args.iter().any(|a| a == "--include-partial-messages"))
        .collect();
    assert_eq!(chats.len(), 1);
    assert_eq!(chats[0].users().len(), 1);
    close().await;
    global().set_pool(Pool::default());
    check(&e.fake);
}

// #257: Claude Code takes its output limit when it starts, so the limit
// Telchar fits to the room left in the window (smaller with each turn of a
// long conversation) would need a new process every turn. It gets the
// configured limit, capped once at the room compaction leaves (here 15% of
// the window), and one process takes both turns.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn claude_code_gets_the_configured_output_limit_and_keeps_its_process() {
    let _serial = serial();
    let e = start(vec![
        expect_startup(),
        expect_turn(),
        claude_fake::turn("text", 1),
        claude_fake::expect_interrupt(),
    ]);
    let l = loaded(
        e.dir.path(),
        json!({"providers": {"claude-agent": {"settings": {"tools": "telchar"},
            "models": {"haiku": {"limit": {"context": 200000, "output": 198000}}}}}}),
    );
    let mut s = Session::new(
        &l,
        e.dir.path().to_path_buf(),
        options(),
        Arc::new(Fixed(Reply::Once(None))),
        None,
    )
    .unwrap();
    for text in [
        "Remember the marker COPPER-OTTER. Reply only with that marker.",
        "What was the marker? Reply only with it.",
    ] {
        let mut sink = Collect::default();
        tokio::time::timeout(Duration::from_secs(20), s.prompt(text, &mut sink))
            .await
            .expect("the turn finished")
            .unwrap();
        assert_eq!(sink.0, "COPPER-OTTER");
    }
    // The first chat's report lists models without a known context
    // window, so the registry (shared by this binary) may run a login check
    // alongside: a second `claude`, but not the session's (#308).
    assert_one_chat(&e.fake, "one process for both turns");
    let run = chats(&e.fake).remove(0);
    assert_eq!(
        run.env
            .get("CLAUDE_CODE_MAX_OUTPUT_TOKENS")
            .map(String::as_str),
        Some("30000")
    );
    assert_eq!(run.users().len(), 2);
    close().await;
    check(&e.fake);
}

// #257: letting a session go (its last front end dropped it) stops its
// Claude Code process on Telchar's tools, which have no relay of Claude
// Code's prompts to go with it (Claude Code's own tools:
// `claude_agent_background.rs`): it lives as long as the session, not
// longer.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn letting_a_session_go_stops_its_claude_code_process() {
    let _serial = serial();
    let e = start(vec![
        expect_startup(),
        expect_turn(),
        claude_fake::expect_interrupt(),
    ]);
    let l = loaded(e.dir.path(), json!({}));
    let mut s = Session::new(
        &l,
        e.dir.path().to_path_buf(),
        options(),
        Arc::new(Fixed(Reply::Once(None))),
        None,
    )
    .unwrap();
    let mut sink = Collect::default();
    tokio::time::timeout(
        Duration::from_secs(20),
        s.prompt(
            "Remember the marker COPPER-OTTER. Reply only with that marker.",
            &mut sink,
        ),
    )
    .await
    .expect("the turn finished")
    .unwrap();
    let run = e.fake.run(0);
    assert!(run
        .args
        .contains(&"--allowedTools=mcp__telchar__*".to_string()));
    assert!(telchar_ai::claude_agent::relay::get(&s.id).is_none());
    assert!(!run.closed.is_open());
    let id = s.id.clone();
    drop(s);
    tokio::time::timeout(Duration::from_secs(20), run.closed.wait())
        .await
        .expect("the process stopped once the session was let go");
    assert!(logged(&id, "stopped: session closed"));
    close().await;
    check(&e.fake);
}

/// Whether the registry's process log has `what` for session `id`.
fn logged(id: &str, what: &str) -> bool {
    let log = std::fs::read_to_string(
        telchar_ai::claude_agent::global()
            .io()
            .storage
            .join(telchar_ai::claude_agent::registry::PROCESS_LOG),
    )
    .unwrap_or_default();
    log.lines()
        .any(|l| l.contains(&format!("session={id} ")) && l.contains(what))
}

/// A new session on `l`, stored in `db`, resuming `resume` on `model`.
fn session_in(
    l: &Loaded,
    dir: &std::path::Path,
    db: &std::path::Path,
    resume: Option<&str>,
    model: Option<&str>,
) -> Session {
    let mut o = options();
    o.resume = resume.map(str::to_string);
    o.model = model.map(str::to_string);
    Session::new(
        l,
        dir.to_path_buf(),
        o,
        Arc::new(Fixed(Reply::Once(None))),
        Some(Store::open(db).unwrap()),
    )
    .unwrap()
}

async fn prompt(s: &mut Session, text: &str) -> String {
    let mut sink = Collect::default();
    tokio::time::timeout(Duration::from_secs(20), s.prompt(text, &mut sink))
        .await
        .expect("the turn finished")
        .unwrap();
    sink.0
}

const FIRST: &str = "Remember the marker COPPER-OTTER. Reply only with that marker.";
const SECOND: &str = "What was the marker? Reply only with it.";

/// The `claude` processes that ran chats (not login checks).
fn chats(fake: &Fake) -> Vec<Arc<claude_fake::Run>> {
    fake.runs().into_iter().filter(|r| !r.is_probe()).collect()
}

/// Asserts that one `claude` ran the session's chats. A failure lists
/// every run (login checks too) and how each one's arguments,
/// environment and settings differ from the first's: a second chat
/// process means its launch differed or the first was taken for gone.
fn assert_one_chat(fake: &Fake, what: &str) {
    let chats = chats(fake);
    if chats.len() == 1 {
        return;
    }
    let runs = fake.runs();
    let mut out = format!(
        "{what}: {} chat processes, {} runs in all",
        chats.len(),
        runs.len()
    );
    for (i, r) in runs.iter().enumerate() {
        let kind = if r.is_probe() { "login check" } else { "chat" };
        out += &format!("\nrun {i} ({kind}, pid {}, cwd {})", r.pid, r.cwd);
        let Some(first) = runs.first().filter(|_| i > 0) else {
            out += &format!("\n  args {:?}", r.args);
            continue;
        };
        let (a, b) = (&first.args, &r.args);
        for x in a.iter().filter(|x| !b.contains(x)) {
            out += &format!("\n  - arg {x}");
        }
        for x in b.iter().filter(|x| !a.contains(x)) {
            out += &format!("\n  + arg {x}");
        }
        let mut keys: Vec<_> = first.env.keys().chain(r.env.keys()).collect();
        keys.sort();
        keys.dedup();
        for k in keys {
            let (was, is) = (first.env.get(k), r.env.get(k));
            if was != is {
                out += &format!("\n  env {k}: {was:?} -> {is:?}");
            }
        }
        if first.settings_file != r.settings_file {
            out += &format!(
                "\n  settings file: {:?} -> {:?}",
                first.settings_file, r.settings_file
            );
        }
    }
    panic!("{out}");
}

// #257, D109: with the remote hub on (as in the terminal app, serve and
// editors), letting a session go still stops its process: the hub reads
// the session's commands without holding them.
#[cfg(all(unix, feature = "remote"))]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn letting_a_session_go_with_the_remote_hub_on_stops_its_process() {
    use telchar_core::remote::tap::{kind, Hub};
    let _serial = serial();
    let e = start(vec![
        expect_startup(),
        expect_turn(),
        claude_fake::expect_interrupt(),
    ]);
    let hub = Hub::connect_to(
        kind::TUI,
        e.dir.path().join("no-gateway"),
        Default::default(),
        Duration::from_millis(50),
    );
    assert!(hub.is_on());
    let l = loaded(e.dir.path(), json!({}));
    let db = e.dir.path().join("db.sqlite");
    let mut s = session_in(&l, e.dir.path(), &db, None, None);
    let tap = hub.tap(&s);
    assert_eq!(prompt(&mut s, FIRST).await, "COPPER-OTTER");
    let run = e.fake.run(0);
    let id = s.id.clone();
    // The tab closes: its tap and its session go; the hub stays.
    drop(tap);
    drop(s);
    tokio::time::timeout(Duration::from_secs(20), run.closed.wait())
        .await
        .expect("the process stopped once the session was let go");
    assert!(logged(&id, "stopped: session closed"));
    drop(hub);
    close().await;
    check(&e.fake);
}

// #257: a front end rebuilding a session (`serve` after an abort, an undo
// or a model change: a fresh session that takes over the jobs it holds)
// keeps its process: the fresh session's own jobs, let go, are not the
// session let go.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rebuilding_a_session_as_serve_does_keeps_its_process() {
    let _serial = serial();
    let e = start(vec![
        expect_startup(),
        expect_turn(),
        claude_fake::turn("text", 1),
        claude_fake::expect_interrupt(),
    ]);
    let l = loaded(e.dir.path(), json!({}));
    let db = e.dir.path().join("db.sqlite");
    // `make_with`: the session, answering between turns; serve keeps its
    // jobs.
    let mut s = session_in(&l, e.dir.path(), &db, None, None);
    s.answer_claude_between_turns();
    let held = s.jobs();
    assert_eq!(prompt(&mut s, FIRST).await, "COPPER-OTTER");
    let id = s.id.clone();
    // `reload`: a fresh build, which adopts the jobs serve holds.
    let mut fresh = session_in(&l, e.dir.path(), &db, Some(&id), None);
    fresh.answer_claude_between_turns();
    fresh.set_id(&id);
    fresh.adopt_jobs(held.clone());
    drop(s);
    tokio::time::sleep(Duration::from_millis(300)).await;
    let run = e.fake.run(0);
    assert!(!run.closed.is_open(), "the rebuild kept the process");
    assert!(!logged(&id, "stopped:"));
    assert_eq!(prompt(&mut fresh, SECOND).await, "COPPER-OTTER");
    assert_one_chat(&e.fake, "one process for both turns");
    // Serve lets the session go: now it stops.
    drop(fresh);
    drop(held);
    tokio::time::timeout(Duration::from_secs(20), run.closed.wait())
        .await
        .expect("the process stopped once the session was let go");
    close().await;
    check(&e.fake);
}

/// A catalog in which Claude Code's two models have different output
/// limits; neither is configured.
fn catalog() -> Arc<telchar_core::catalog::ModelsDev> {
    let json = telchar_core::catalog::Json::parse(
        r#"{"claude-agent": {"id": "claude-agent", "name": "Claude Code", "env": [],
            "npm": "@ai-sdk/anthropic", "api": "https://api.test.invalid/v1",
            "models": {
              "haiku": {"id": "haiku", "name": "Haiku", "release_date": "2026-01-01",
                "tool_call": true, "limit": {"context": 200000, "output": 8000}},
              "sonnet": {"id": "sonnet", "name": "Sonnet", "release_date": "2026-01-01",
                "tool_call": true, "limit": {"context": 200000, "output": 64000}}}}}"#,
    )
    .unwrap();
    Arc::new(telchar_core::catalog::ModelsDev::fixed(
        telchar_core::catalog::normalize(&json),
    ))
}

// #257: switching between Claude Code's models keeps the process, even
// when the catalog gives them different output limits: unless one is
// configured, Claude Code picks its own, so the limit is never part of
// the launch. The model changes on the running process.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_model_switch_keeps_the_process_whatever_the_catalogs_output_limits() {
    let _serial = serial();
    let set_model = claude_fake::replay("controls")
        .into_iter()
        .find(|s| s.is_exchange_of("set_model"))
        .unwrap();
    let e = start(vec![
        expect_startup(),
        expect_turn(),
        set_model,
        claude_fake::turn("text", 1),
        claude_fake::expect_interrupt(),
    ]);
    let mut l = loaded(e.dir.path(), json!({}));
    l.config.models_dev = Some(catalog());
    for (spec, limit) in [("claude-agent/haiku", 8000), ("claude-agent/sonnet", 64000)] {
        let m = l.config.resolve_model(spec).unwrap();
        assert_eq!((m.max_output, m.output_configured), (Some(limit), false));
    }
    let db = e.dir.path().join("db.sqlite");
    let mut s = session_in(&l, e.dir.path(), &db, None, Some("claude-agent/haiku"));
    let held = s.jobs();
    assert_eq!(prompt(&mut s, FIRST).await, "COPPER-OTTER");
    let id = s.id.clone();
    let mut fresh = session_in(
        &l,
        e.dir.path(),
        &db,
        Some(&id),
        Some("claude-agent/sonnet"),
    );
    fresh.adopt_jobs(held.clone());
    drop(s);
    assert_eq!(prompt(&mut fresh, SECOND).await, "COPPER-OTTER");
    assert_one_chat(&e.fake, "one process for both models");
    let run = chats(&e.fake).remove(0);
    assert!(!run.env.contains_key("CLAUDE_CODE_MAX_OUTPUT_TOKENS"));
    assert_eq!(run.requests("set_model").len(), 1);
    assert!(!logged(&id, "stopped:"));
    drop(fresh);
    drop(held);
    close().await;
    check(&e.fake);
}

// #257: a session that moves from Claude Code to another provider lets
// its `claude` process go at once, with the reason in the log.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn moving_a_session_to_another_provider_stops_its_claude_code_process() {
    let _serial = serial();
    let e = start(vec![
        expect_startup(),
        expect_turn(),
        claude_fake::expect_interrupt(),
    ]);
    let l = loaded(
        e.dir.path(),
        json!({"providers": {
            "claude-agent": {"settings": {"tools": "telchar"}},
            "other": {"protocol": "openai-chat", "models": {"m": {}},
                "settings": {"baseURL": "http://127.0.0.1:9/v1", "apiKey": "x"}}}}),
    );
    let db = e.dir.path().join("db.sqlite");
    let mut s = session_in(&l, e.dir.path(), &db, None, None);
    let held = s.jobs();
    assert_eq!(prompt(&mut s, FIRST).await, "COPPER-OTTER");
    let id = s.id.clone();
    let run = e.fake.run(0);
    // The front end rebuilds the session on the other provider, keeping
    // its jobs.
    let mut other = session_in(&l, e.dir.path(), &db, Some(&id), Some("other/m"));
    other.adopt_jobs(held.clone());
    drop(s);
    tokio::time::timeout(Duration::from_secs(20), run.closed.wait())
        .await
        .expect("the process stopped once the session moved");
    assert!(logged(
        &id,
        "stopped: the session moved to another provider"
    ));
    drop(other);
    drop(held);
    close().await;
    check(&e.fake);
}
