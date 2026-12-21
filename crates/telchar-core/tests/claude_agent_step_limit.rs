//! A headless agent's step limit on Claude Code's own tools (D117),
//! against the fake `claude` (see `claude_fake`) and a local bus broker in
//! a temporary folder. Claude Code runs its own loop there, so the
//! agent's `steps` is passed as `--max-turns`, to a headless (unattended)
//! session only. Claude Code's `error_max_turns` ends the turn as a stop,
//! not a failure, and the sender's answer starts with the stop line.
//!
//! The session reaches Claude Code through the process-wide registry, so
//! the tests set the environment it reads and run one at a time.

mod claude_fake;
mod plugin_support;

use claude_fake::{expect_interrupt, expect_startup, expect_turn, Fake, Step};
use plugin_support::{options, serial};
use serde_json::{json, Value};
use std::sync::{Arc, OnceLock};
use std::time::Duration;
use telchar_core::bus::{self, broker, client};
use telchar_core::config::{Config, Loaded};
use telchar_core::permission::{Fixed, Reply};
use telchar_core::session::{Session, Sink};

const T: Duration = Duration::from_secs(30);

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

/// Claude Code's own tools, with the `build` agent's step limit `steps`.
fn loaded(dir: &std::path::Path, steps: Option<u32>) -> Loaded {
    let mut c = json!({"model": "claude-agent/haiku", "snapshots": false});
    if let Some(n) = steps {
        c["agents"] = json!({"build": {"steps": n}});
    }
    let config: Config = serde_json::from_value(c).unwrap();
    Loaded {
        config,
        files: vec![],
        root: dir.to_path_buf(),
        ..Default::default()
    }
}

fn session(e: &Env, steps: Option<u32>, unattended: bool) -> Session {
    let l = loaded(e.dir.path(), steps);
    let mut s = Session::new(
        &l,
        e.dir.path().to_path_buf(),
        options(),
        Arc::new(Fixed(Reply::Once(None))),
        None,
    )
    .unwrap();
    s.set_unattended(unattended);
    s
}

async fn close() {
    tokio::time::timeout(T, telchar_ai::claude_agent::global().close())
        .await
        .expect("the registry closed");
}

fn check(fake: &Fake) {
    if let Err(e) = fake.check() {
        panic!("{e}");
    }
}

/// A start-up answer from a Claude Code that registered Telchar's hooks.
fn guarded_startup() -> Step {
    let mut s = expect_startup();
    s.reply["hooks_applied"] = json!(true);
    s.reply["hook_on_failure_supported"] = json!(true);
    s
}

fn init() -> Value {
    json!({"type": "system", "subtype": "init", "session_id": "s", "mcp_servers": [], "tools": []})
}

fn uuid() -> String {
    telchar_ai::claude_agent::uuid()
}

fn text(t: &str) -> Value {
    json!({"type": "assistant", "uuid": uuid(), "parent_tool_use_id": null, "session_id": "s",
        "message": {"id": format!("msg_{}", uuid()), "role": "assistant",
            "content": [{"type": "text", "text": t}],
            "usage": {"input_tokens": 20, "output_tokens": 2}}})
}

/// One of Claude Code's own tool calls, cut off by the limit: no result.
fn tool_use(id: &str) -> Value {
    json!({"type": "assistant", "uuid": uuid(), "parent_tool_use_id": null, "session_id": "s",
        "message": {"id": format!("msg_{id}"), "role": "assistant",
            "content": [{"type": "tool_use", "id": id, "name": "Read",
                "input": {"file_path": "/nowhere/a.txt"}}],
            "usage": {"input_tokens": 10, "output_tokens": 5}}})
}

fn success(t: &str) -> Value {
    json!({"type": "result", "subtype": "success", "is_error": false, "result": t, "num_turns": 1,
        "stop_reason": "end_turn", "session_id": "s", "usage": {"input_tokens": 30, "output_tokens": 7}})
}

/// Claude Code's result at `--max-turns=n`, as the installed Claude Code
/// writes it: an error subtype, no `result`, the last reply's reason.
fn max_turns(n: u32) -> Value {
    json!({"type": "result", "subtype": "error_max_turns", "is_error": true, "num_turns": n + 1,
        "stop_reason": "tool_use", "session_id": "s",
        "errors": [format!("Reached maximum number of turns ({n})")],
        "usage": {"input_tokens": 30, "output_tokens": 7}})
}

/// Another error result: still a failure.
fn during_execution() -> Value {
    json!({"type": "result", "subtype": "error_during_execution", "is_error": true, "num_turns": 1,
        "session_id": "s", "errors": ["something broke"],
        "usage": {"input_tokens": 30, "output_tokens": 7}})
}

fn turn_with(replies: Vec<Value>) -> Step {
    let mut t = expect_turn();
    t.replies = replies;
    t
}

#[derive(Default)]
struct Seen {
    text: String,
}

impl Sink for Seen {
    fn text(&mut self, d: &str) {
        self.text.push_str(d);
    }
}

fn max_turns_arg(e: &Env) -> Option<String> {
    let run = e.fake.run(0);
    let found: Vec<&String> = run
        .args
        .iter()
        .filter(|a| a.starts_with("--max-turns"))
        .collect();
    assert!(found.len() <= 1, "{found:?}");
    found.first().map(|a| a.to_string())
}

/// A headless session on Claude Code's own tools passes its step limit as
/// `--max-turns`; Claude Code stopping there ends the turn as a stop, with
/// what streamed kept, and no nudge or second turn is sent.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_headless_session_passes_its_limit_and_a_stop_there_is_no_failure() {
    let _serial = serial();
    let e = start(vec![
        guarded_startup(),
        turn_with(vec![init(), text("Partway."), max_turns(3)]),
        expect_interrupt(),
    ]);
    let mut s = session(&e, Some(3), true);
    let mut seen = Seen::default();
    tokio::time::timeout(T, s.prompt("Dig in.", &mut seen))
        .await
        .expect("the turn finished")
        .expect("a stop at the limit is no failure");
    assert_eq!(seen.text, "Partway.");
    assert_eq!(max_turns_arg(&e).as_deref(), Some("--max-turns=3"));
    assert_eq!(s.stopped_at_step_limit(), Some(3));
    close().await;
    // No nudge for a reply, nor any other turn, was sent.
    check(&e.fake);
}

/// D120: an interactive (attended) session with no step limit set gets no
/// `--max-turns`, as in Claude Code's own terminal; `--max-steps 0` lifts
/// the agent's; a finished turn isn't a stop.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_attended_session_without_a_limit_gets_no_turn_limit() {
    let _serial = serial();
    for (steps, max) in [(None, None), (Some(3), Some(0)), (Some(0), None)] {
        let e = start(vec![
            guarded_startup(),
            turn_with(vec![init(), text("Done."), success("Done.")]),
            expect_interrupt(),
        ]);
        let mut s = session(&e, steps, false);
        s.set_max_steps(max);
        let mut seen = Seen::default();
        tokio::time::timeout(T, s.prompt("Dig in.", &mut seen))
            .await
            .expect("the turn finished")
            .unwrap();
        assert_eq!(seen.text, "Done.");
        assert_eq!(max_turns_arg(&e), None, "{steps:?} {max:?}");
        assert_eq!(s.stopped_at_step_limit(), None);
        close().await;
        check(&e.fake);
    }
}

/// D120: `telchar run --max-steps 4` on Claude Code's own tools is passed
/// as `--max-turns=4`, over the agent's `steps`; Claude Code stopping
/// there is the run's stop at the limit (exit code 3).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn max_steps_is_passed_as_max_turns() {
    let _serial = serial();
    let e = start(vec![
        guarded_startup(),
        turn_with(vec![init(), text("Partway."), max_turns(4)]),
        expect_interrupt(),
    ]);
    let mut s = session(&e, Some(9), false);
    s.set_max_steps(Some(4));
    let mut seen = Seen::default();
    tokio::time::timeout(T, s.prompt("Dig in.", &mut seen))
        .await
        .expect("the turn finished")
        .expect("a stop at the limit is no failure");
    assert_eq!(seen.text, "Partway.");
    assert_eq!(max_turns_arg(&e).as_deref(), Some("--max-turns=4"));
    assert_eq!(s.stopped_at_step_limit(), Some(4));
    close().await;
    check(&e.fake);
}

/// D120: an attended session with the agent's `steps` passes it as
/// `--max-turns`, and keeps one Claude Code process across its turns: the
/// limit is the same for every turn, so it never restarts it (#257). A
/// stop in one turn is that turn's alone.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_attended_limit_keeps_one_process() {
    let _serial = serial();
    let e = start(vec![
        guarded_startup(),
        turn_with(vec![init(), text("Partway."), max_turns(3)]),
        turn_with(vec![init(), text("Done."), success("Done.")]),
        expect_interrupt(),
    ]);
    let mut s = session(&e, Some(3), false);
    let mut seen = Seen::default();
    tokio::time::timeout(T, s.prompt("Dig in.", &mut seen))
        .await
        .expect("the turn finished")
        .expect("a stop at the limit is no failure");
    assert_eq!(s.stopped_at_step_limit(), Some(3));
    tokio::time::timeout(T, s.prompt("continue", &mut seen))
        .await
        .expect("the turn finished")
        .unwrap();
    assert_eq!(s.stopped_at_step_limit(), None);
    assert_eq!(
        e.fake.runs().into_iter().filter(|r| !r.is_probe()).count(),
        1,
        "one process"
    );
    assert_eq!(max_turns_arg(&e).as_deref(), Some("--max-turns=3"));
    close().await;
    check(&e.fake);
}

/// Negative: Claude Code's other error results still fail the turn; only
/// `error_max_turns` is a stop.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn another_error_result_still_fails_the_turn() {
    let _serial = serial();
    let e = start(vec![
        guarded_startup(),
        turn_with(vec![init(), during_execution()]),
        expect_interrupt(),
    ]);
    let mut s = session(&e, None, true);
    let mut seen = Seen::default();
    let r = tokio::time::timeout(T, s.prompt("Dig in.", &mut seen))
        .await
        .expect("the turn finished");
    let err = format!("{:#}", r.expect_err("a failure"));
    assert!(err.contains("something broke"), "{err}");
    assert_eq!(s.stopped_at_step_limit(), None);
    // The default limit when the agent sets none.
    assert_eq!(max_turns_arg(&e).as_deref(), Some("--max-turns=200"));
    close().await;
    check(&e.fake);
}

/// A bus broker in a short temporary folder (socket paths have a length
/// limit), and a member of it.
struct World {
    _tmp: tempfile::TempDir,
    dir: std::path::PathBuf,
    broker: tokio::task::JoinHandle<std::io::Result<()>>,
}

impl World {
    async fn new() -> World {
        let tmp = tempfile::Builder::new()
            .prefix("csl")
            .tempdir_in("/tmp")
            .unwrap();
        let dir = tmp.path().join("bus");
        let opts = broker::Options {
            dir: dir.clone(),
            mailbox: tmp.path().join("state").join("mailbox.db"),
            idle: Duration::from_secs(60),
            limits: broker::Limits::default(),
            version: env!("CARGO_PKG_VERSION").into(),
            fresh_every: telchar_core::daemon::fs::FRESH_EVERY,
        };
        let broker = tokio::spawn(broker::serve(opts));
        let start = std::time::Instant::now();
        while broker::read_registration(&dir).is_err() {
            assert!(start.elapsed() < T, "the broker didn't start");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        World {
            _tmp: tmp,
            dir,
            broker,
        }
    }

    async fn member(&self, id: &str, title: &str) -> bus::Bus {
        let b = bus::Bus::join(
            client::session_member(id, Some(title), "/p", "build", "fake/m", true),
            client::Options {
                start: false,
                dir: Some(self.dir.clone()),
                ..Default::default()
            },
        );
        assert!(
            matches!(b.ready(T).await, bus::Joined::On(_)),
            "{:?}",
            b.status()
        );
        b
    }
}

impl Drop for World {
    fn drop(&mut self) {
        self.broker.abort();
    }
}

/// `sender`'s request to the worker: its id.
async fn ask(sender: &bus::Bus, body: &str) -> String {
    sender
        .send("worker", bus::Kind::Request, body, None, 0)
        .await
        .unwrap()[0]["id"]
        .as_str()
        .unwrap()
        .to_string()
}

/// Serve the next request `incoming` brings in `s`, as a headless agent
/// does.
async fn serve(s: &mut Session, incoming: &mut tokio::sync::mpsc::UnboundedReceiver<bus::Message>) {
    serve_turn(s, incoming)
        .await
        .expect("a stop at the limit is no failure");
}

/// [`serve`], with the turn's own result.
async fn serve_turn(
    s: &mut Session,
    incoming: &mut tokio::sync::mpsc::UnboundedReceiver<bus::Message>,
) -> anyhow::Result<()> {
    let m = tokio::time::timeout(T, incoming.recv())
        .await
        .expect("a request")
        .expect("open");
    let mut sink = Seen::default();
    tokio::time::timeout(T, s.prompt_from_bus(&m, &mut sink))
        .await
        .expect("the turn finished")
}

/// The answer `sender` got to request `id`.
async fn answer(sender: &bus::Bus, id: &str) -> String {
    let start = std::time::Instant::now();
    loop {
        if let Some(m) = sender.wait(Duration::from_secs(2), Some(id)).await {
            if m.kind == bus::Kind::Response {
                return m.body;
            }
        }
        assert!(start.elapsed() < T, "no answer to {id}");
    }
}

/// The sender's side: the answer to a request whose turn Claude Code
/// stopped at `--max-turns` starts with Telchar's stop line, then what
/// streamed before it; with nothing streamed, the stop line alone. A
/// request in a worktree names its task to follow up with.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_sender_sees_the_stop_line_then_what_streamed() {
    let _serial = serial();
    let e = start(vec![
        guarded_startup(),
        turn_with(vec![init(), text("Read half the files."), max_turns(5)]),
        turn_with(vec![tool_use("toolu_r1"), max_turns(5)]),
        expect_interrupt(),
    ]);
    let w = World::new().await;
    let sender = w.member("ses_sender", "Sender").await;
    let agent = w.member("ses_agent", "Worker").await;
    let mut incoming = agent.incoming().unwrap();
    let mut s = session(&e, Some(5), true);
    s.set_bus(Some(agent.clone()));

    let id = ask(&sender, "Read everything").await;
    serve(&mut s, &mut incoming).await;
    assert_eq!(
        answer(&sender, &id).await,
        "Stopped at the step limit (5 steps). Send a follow-up to carry on.\n\nRead half the files."
    );

    // In a worktree, with nothing said before the limit.
    s.set_bus_follow_up(Some("fix".into()), None);
    let id = ask(&sender, "Read the rest").await;
    serve(&mut s, &mut incoming).await;
    assert_eq!(
        answer(&sender, &id).await,
        "Stopped at the step limit (5 steps). Send a follow-up with task fix to carry on."
    );
    assert_eq!(max_turns_arg(&e).as_deref(), Some("--max-turns=5"));
    drop(s);
    close().await;
    check(&e.fake);
}

/// Regression: a session someone attends (the UI serving a bus request)
/// with no step limit set (none by default, D120) never asked for a turn
/// limit, so an `error_max_turns` from Claude Code fails the request as
/// any error does, with no stop line (D117's line is for headless agents,
/// and only a limit Telchar set is a stop).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_attended_session_answers_without_the_stop_line() {
    let _serial = serial();
    let e = start(vec![
        guarded_startup(),
        turn_with(vec![init(), text("Read half the files."), max_turns(5)]),
        expect_interrupt(),
    ]);
    let w = World::new().await;
    let sender = w.member("ses_sender", "Sender").await;
    let agent = w.member("ses_agent", "Worker").await;
    let mut incoming = agent.incoming().unwrap();
    let mut s = session(&e, None, false);
    s.set_bus(Some(agent.clone()));
    let id = ask(&sender, "Read everything").await;
    let err = serve_turn(&mut s, &mut incoming)
        .await
        .expect_err("a limit nobody asked for is a failure");
    assert!(
        format!("{err:#}").contains("maximum number of turns"),
        "{err:#}"
    );
    let a = answer(&sender, &id).await;
    assert!(
        a.starts_with("The session couldn't finish this request:")
            && a.contains("maximum number of turns")
            && !a.contains("Stopped at the step limit"),
        "{a}"
    );
    assert_eq!(s.stopped_at_step_limit(), None);
    assert_eq!(max_turns_arg(&e), None);
    drop(s);
    close().await;
    check(&e.fake);
}

/// On Claude Code's own tools a Telchar step is a whole Claude Code run,
/// so Telchar's step count never makes a stop line: with `steps: 1` a
/// complete answer is answered as it is. Only `error_max_turns` is a stop.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_finished_run_with_a_limit_of_one_has_no_stop_line() {
    let _serial = serial();
    let e = start(vec![
        guarded_startup(),
        turn_with(vec![init(), text("All done."), success("All done.")]),
        expect_interrupt(),
    ]);
    let w = World::new().await;
    let sender = w.member("ses_sender", "Sender").await;
    let agent = w.member("ses_agent", "Worker").await;
    let mut incoming = agent.incoming().unwrap();
    let mut s = session(&e, Some(1), true);
    s.set_bus(Some(agent.clone()));
    let id = ask(&sender, "Do it all").await;
    serve(&mut s, &mut incoming).await;
    assert_eq!(answer(&sender, &id).await, "All done.");
    assert_eq!(s.stopped_at_step_limit(), None);
    assert_eq!(max_turns_arg(&e).as_deref(), Some("--max-turns=1"));
    drop(s);
    close().await;
    check(&e.fake);
}

/// The tools Telchar offered Claude Code beside its own, in run `i`.
fn offered(e: &Env, i: usize) -> Vec<String> {
    e.fake.run(i).initialize()["sdkMcpServerManifests"]["telchar"]["toolsListResult"]["tools"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|t| t["name"].as_str().unwrap_or_default().to_string())
        .collect()
}

/// Whether any message sent to Claude Code carries Telchar's text-only
/// last-step instruction.
fn said_text_only(e: &Env) -> bool {
    let marker = "MAXIMUM STEPS REACHED";
    e.fake
        .runs()
        .iter()
        .any(|r| r.users().iter().any(|u| u.to_string().contains(marker)))
}

/// #306: on Claude Code's own tools the limit is its `--max-turns` alone.
/// With `steps: 1`, every turn was Telchar's last step: it told Claude
/// Code to answer in text only and dropped the bus tools Telchar keeps
/// beside Claude Code's. Neither happens: the turn is sent as any other.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_limit_of_one_keeps_the_bus_tools_and_says_nothing_of_text_only() {
    let _serial = serial();
    let e = start(vec![
        guarded_startup(),
        turn_with(vec![init(), text("All done."), success("All done.")]),
        expect_interrupt(),
    ]);
    let w = World::new().await;
    let sender = w.member("ses_sender", "Sender").await;
    let agent = w.member("ses_agent", "Worker").await;
    let mut incoming = agent.incoming().unwrap();
    let mut s = session(&e, Some(1), true);
    s.set_bus(Some(agent.clone()));
    let id = ask(&sender, "Do it all").await;
    serve(&mut s, &mut incoming).await;
    assert_eq!(answer(&sender, &id).await, "All done.");
    assert_eq!(max_turns_arg(&e).as_deref(), Some("--max-turns=1"));
    let run = e
        .fake
        .runs()
        .iter()
        .position(|r| !r.is_probe())
        .expect("a Claude Code run");
    let tools = offered(&e, run);
    assert!(
        tools.iter().any(|t| t.starts_with("bus_")),
        "the bus tools are kept: {tools:?}"
    );
    assert!(!said_text_only(&e), "no text-only last step");
    drop(s);
    close().await;
    check(&e.fake);
}

/// #306, attended: a session the terminal watches with the agent's
/// `steps: 1` sends Claude Code its turn as it is, with no text-only
/// instruction and no ask to go on; `--max-turns=1` is the limit.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_attended_limit_of_one_sends_no_text_only_step() {
    let _serial = serial();
    let e = start(vec![
        guarded_startup(),
        turn_with(vec![init(), text("Done."), success("Done.")]),
        expect_interrupt(),
    ]);
    let mut s = session(&e, Some(1), false);
    s.ask_at_step_limit();
    let mut seen = Seen::default();
    tokio::time::timeout(T, s.prompt("Dig in.", &mut seen))
        .await
        .expect("the turn finished")
        .unwrap();
    assert_eq!(seen.text, "Done.");
    assert_eq!(max_turns_arg(&e).as_deref(), Some("--max-turns=1"));
    assert!(!said_text_only(&e), "no text-only last step");
    assert_eq!(s.stopped_at_step_limit(), None);
    close().await;
    check(&e.fake);
}

/// A fake `tailbus mcp` for one test: the fixture, logging every call to
/// `log`.
async fn fake_tailbus(
    dir: &std::path::Path,
) -> Option<(Arc<telchar_core::mcp::Mcp>, std::path::PathBuf)> {
    let py = ["python3", "python"].into_iter().find(|p| {
        std::process::Command::new(p)
            .arg("--version")
            .output()
            .is_ok_and(|o| o.status.success())
    })?;
    use telchar_core::tailbus_peer as peer;
    let fixture = format!(
        "{}/tests/fixtures/tailbus_mcp.py",
        env!("CARGO_MANIFEST_DIR")
    );
    let bin = dir.join("tailbus");
    telchar_test_support::write_executable(
        &bin,
        format!("#!/bin/sh\nexec {py} {fixture} \"$@\"\n"),
    );
    let log = dir.join("tailbus.jsonl");
    let mut server = peer::server_config(bin.to_str().unwrap(), "worker", "none", "m");
    if let telchar_core::mcp::ServerConfig::Local { environment, .. } = &mut server {
        environment.insert("FAKE_TAILBUS_LOG".into(), log.display().to_string());
    }
    let mcp = telchar_core::mcp::Mcp::connect(&telchar_core::mcp::McpConfig::default(), dir).await;
    let st = mcp.add(peer::SERVER, server).await;
    assert!(
        !matches!(st, telchar_core::mcp::Status::Failed(_)),
        "{st:?}"
    );
    Some((mcp, log))
}

fn tailbus_sends(log: &std::path::Path) -> Vec<Value> {
    std::fs::read_to_string(log)
        .unwrap_or_default()
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .filter(|e| e["call"] == "msg_send")
        .map(|e| e["args"].clone())
        .collect()
}

/// D126 with D117: a headless agent's tailbus request whose turn Claude
/// Code stopped at `--max-turns` is answered with the stop line first, as
/// a local bus request is.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_tailbus_sender_sees_the_stop_line_too() {
    let _serial = serial();
    let e = start(vec![
        guarded_startup(),
        turn_with(vec![init(), text("Read half the files."), max_turns(5)]),
        expect_interrupt(),
    ]);
    let Some((mcp, log)) = fake_tailbus(e.dir.path()).await else {
        eprintln!("skipped: python3 is not installed");
        return;
    };
    let l = loaded(e.dir.path(), Some(5));
    let mut o = options();
    o.mcp = Some(mcp);
    let mut s = Session::new(
        &l,
        e.dir.path().to_path_buf(),
        o,
        Arc::new(Fixed(Reply::Once(None))),
        None,
    )
    .unwrap();
    s.set_unattended(true);
    s.set_tailbus_server(Some(telchar_core::tailbus_peer::SERVER.into()));
    s.set_bus_follow_up(Some("fix".into()), Some("lib".into()));
    let m = telchar_core::tailbus_peer::Incoming {
        id: "01REQ".into(),
        kind: telchar_core::tailbus_peer::Kind::Request,
        from: "coord@far-mac".into(),
        to: "worker@this-mac".into(),
        owner: None,
        body: "Read everything".into(),
        reply_to: None,
        expects_reply: true,
        attachments: vec![],
        ask: None,
        answer: None,
    };
    let mut sink = Seen::default();
    tokio::time::timeout(T, s.prompt_from_tailbus(&m, &mut sink))
        .await
        .expect("the turn finished")
        .expect("a stop at the limit is no failure");
    let answers: Vec<Value> = tailbus_sends(&log)
        .into_iter()
        .filter(|a| a["reply_to"] == "01REQ")
        .collect();
    assert_eq!(answers.len(), 1, "{answers:?}");
    assert_eq!(
        answers[0]["body"],
        "Stopped at the step limit (5 steps). Send a follow-up with task fix and repo lib to carry on.\n\nRead half the files."
    );
    drop(s);
    close().await;
    check(&e.fake);
}
