//! A tailbus reply sent from inside Code Mode's `execute` (#351), against
//! the fake `tailbus mcp` (`fixtures/tailbus_mcp.py`) and a scripted
//! model. A user's own MCP entry for tailbus keeps Code Mode on unless they
//! turn it off, so its `msg_send` is reached only through `execute`: a
//! reply sent there answers the request, and the sender gets it alone.
//! Telchar's own entry turns Code Mode off, so there `msg_send` is never
//! inside `execute`. Never a real provider.

mod scripted;

use scripted::*;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use telchar_core::mcp::{Mcp, McpConfig, ServerConfig};
use telchar_core::tailbus_peer::{self as peer, Incoming, Kind};

fn python() -> Option<&'static str> {
    ["python3", "python"].into_iter().find(|p| {
        std::process::Command::new(p)
            .arg("--version")
            .output()
            .is_ok_and(|o| o.status.success())
    })
}

fn fixture() -> String {
    format!(
        "{}/tests/fixtures/tailbus_mcp.py",
        env!("CARGO_MANIFEST_DIR")
    )
}

/// A fake `tailbus` binary in `dir`: a script running the fixture.
fn fake_bin(py: &str, dir: &Path) -> PathBuf {
    let bin = dir.join("tailbus");
    telchar_test_support::write_executable(
        &bin,
        format!("#!/bin/sh\nexec {py} {} \"$@\"\n", fixture()),
    );
    bin
}

/// The calls of `tool` a fake logged to `log`, by their arguments.
fn calls(log: &Path, tool: &str) -> Vec<Value> {
    std::fs::read_to_string(log)
        .unwrap_or_default()
        .lines()
        .map(|l| serde_json::from_str::<Value>(l).unwrap())
        .filter(|e| e["call"] == tool)
        .map(|e| e["args"]["body"].clone())
        .collect()
}

struct World {
    t: T,
    /// What the tailbus server logs.
    log: PathBuf,
    /// What the server named `other` logs: the same fixture, not tailbus.
    other: PathBuf,
    _dir: tempfile::TempDir,
}

/// The logs of a world in `dir`: the tailbus server's, and `other`'s.
fn logs(dir: &Path) -> (PathBuf, PathBuf) {
    (dir.join("log.jsonl"), dir.join("other.jsonl"))
}

/// A session with the MCP servers `mcp`, on tailbus through the server
/// `tailbus` names.
async fn world(mcp: Arc<Mcp>, tailbus: Option<&str>, dir: tempfile::TempDir) -> World {
    let (log, other) = logs(dir.path());
    let mut t = start(Setup {
        mcp: Some(mcp),
        ..Default::default()
    })
    .await;
    t.s.set_tailbus_server(tailbus.map(str::to_string));
    World {
        t,
        log,
        other,
        _dir: dir,
    }
}

/// The local server entry of the fake, logging to `log`, with more
/// variables for it.
fn entry(command: Vec<String>, log: &Path, extra: &[(&str, &str)]) -> Value {
    let mut env = json!({"FAKE_TAILBUS_LOG": log.display().to_string()});
    for (k, v) in extra {
        env[*k] = json!(v);
    }
    json!({"type": "local", "command": command, "environment": env})
}

/// The user's own entry for tailbus, named `tailbus`, Code Mode left as
/// it defaults (on), with a server named `other` beside it that has tools
/// of the same names. `fail` makes the tailbus server's `msg_send` fail.
async fn user_world(py: &str, fail: bool) -> World {
    let dir = tempfile::tempdir().unwrap();
    let bin = fake_bin(py, dir.path());
    let (log, other) = logs(dir.path());
    let fails: &[(&str, &str)] = if fail {
        &[("FAKE_TAILBUS_FAIL", "msg_send")]
    } else {
        &[]
    };
    let servers = json!({
        "tailbus": entry(vec![bin.display().to_string(), "mcp".into()], &log, fails),
        "other": entry(vec![py.into(), fixture()], &other, &[]),
    });
    let cfg: McpConfig = serde_json::from_value(json!({ "servers": servers })).unwrap();
    // The server the session is on tailbus through, as Telchar finds it.
    let on = peer::user_server(&cfg.servers);
    assert_eq!(on.as_deref(), Some("tailbus"));
    assert!(cfg.servers["tailbus"].codemode(), "Code Mode stays on");
    let mcp = Mcp::connect(&cfg, dir.path()).await;
    world(mcp, on.as_deref(), dir).await
}

fn request(id: &str) -> Incoming {
    Incoming {
        id: id.into(),
        kind: Kind::Request,
        from: "helper@m".into(),
        to: "api@m".into(),
        owner: None,
        body: "What's the status?".into(),
        reply_to: None,
        expects_reply: true,
        attachments: vec![],
        ask: None,
        answer: None,
    }
}

/// An `execute` call running `code`.
fn execute(code: &str) -> String {
    call("c1", "execute", json!({ "code": code }))
}

/// The tools the model was offered on its first request.
fn offered(t: &T) -> Vec<String> {
    tool_names(&t.requests()[0])
}

async fn serve(w: &mut World, id: &str) {
    let mut sink = Rec(w.t.seen.clone());
    w.t.s
        .prompt_from_tailbus(&request(id), &mut sink)
        .await
        .unwrap();
}

/// The execute call's own result: (output, failed).
fn executed(w: &World) -> (String, bool) {
    let seen = w.t.seen.lock().unwrap();
    let (_, out, failed) = seen
        .tools
        .iter()
        .find(|(n, _, _)| n == "execute")
        .expect("execute ran")
        .clone();
    (out, failed)
}

/// With the user's own entry, `msg_send` isn't offered to the model
/// directly: only `execute` reaches it.
#[tokio::test(flavor = "multi_thread")]
async fn a_users_tailbus_entry_is_reached_only_through_execute() {
    let Some(py) = python() else { return };
    let mut w = user_world(py, false).await;
    w.t.push([text("hi")]);
    w.t.prompt("hello").await.unwrap();
    let tools = offered(&w.t);
    assert!(tools.contains(&"execute".to_string()), "{tools:?}");
    assert!(!tools.iter().any(|t| t.contains("msg_send")), "{tools:?}");
}

/// The model replies to the request from inside `execute`: that reply
/// answers it, and the host sends no final text after it.
#[tokio::test(flavor = "multi_thread")]
async fn a_reply_from_inside_execute_is_the_only_answer() {
    let Some(py) = python() else { return };
    let mut w = user_world(py, false).await;
    w.t.push([
        execute(
            "await tools.tailbus.msg_send({ to: 'helper@m', body: 'from code', reply_to: '01A' }); return 'sent'",
        ),
        text("I answered it."),
    ]);
    serve(&mut w, "01A").await;
    let (out, failed) = executed(&w);
    assert!(!failed, "{out}");
    assert_eq!(calls(&w.log, "msg_send"), vec![json!("from code")]);
    assert!(w.t.s.answers().contains(&peer::Transport, "01A"));
    // Its own turn again sends nothing more.
    w.t.push([text("again")]);
    serve(&mut w, "01A").await;
    assert_eq!(calls(&w.log, "msg_send"), vec![json!("from code")]);
}

/// A progress note from inside `execute` doesn't answer: the final text
/// still goes out, once.
#[tokio::test(flavor = "multi_thread")]
async fn a_progress_note_from_inside_execute_doesnt_answer() {
    let Some(py) = python() else { return };
    let mut w = user_world(py, false).await;
    w.t.push([
        execute(
            "await tools.tailbus.msg_send({ to: 'helper@m', body: 'working', reply_to: '01A', progress: true })",
        ),
        text("the answer"),
    ]);
    serve(&mut w, "01A").await;
    assert_eq!(
        calls(&w.log, "msg_send"),
        vec![json!("working"), json!("the answer")]
    );
}

/// The reply call fails inside `execute` (the program catches it and ends
/// well): nothing is marked, and the host answers with the final text,
/// once.
#[tokio::test(flavor = "multi_thread")]
async fn a_failed_reply_inside_execute_marks_nothing() {
    let Some(py) = python() else { return };
    let mut w = user_world(py, true).await;
    w.t.push([
        execute(
            "try { await tools.tailbus.msg_send({ to: 'helper@m', body: 'from code', reply_to: '01A' }) } catch (e) { return 'caught' } return 'sent'",
        ),
        text("it failed"),
    ]);
    serve(&mut w, "01A").await;
    let (out, failed) = executed(&w);
    assert!(!failed && out.contains("caught"), "{out}");
    assert_eq!(
        calls(&w.log, "msg_send"),
        vec![json!("from code"), json!("it failed")]
    );
}

/// A tool of the same name on another server, called from inside
/// `execute`, answers nothing: the request still gets the final text, once.
#[tokio::test(flavor = "multi_thread")]
async fn a_same_named_tool_on_another_server_inside_execute_marks_nothing() {
    let Some(py) = python() else { return };
    let mut w = user_world(py, false).await;
    w.t.push([
        execute(
            "await tools.other.msg_send({ to: 'helper@m', body: 'elsewhere', reply_to: '01A' }); return 'sent'",
        ),
        text("final"),
    ]);
    serve(&mut w, "01A").await;
    let (out, failed) = executed(&w);
    assert!(!failed, "{out}");
    assert_eq!(calls(&w.other, "msg_send"), vec![json!("elsewhere")]);
    assert_eq!(calls(&w.log, "msg_send"), vec![json!("final")]);
}

/// Telchar's own entry ([`peer::server_config`]) turns Code Mode off: its
/// `msg_send` is offered directly and isn't in `execute`'s catalog, even
/// when another server's tools make `execute` available.
#[tokio::test(flavor = "multi_thread")]
async fn telchars_own_entry_keeps_msg_send_out_of_execute() {
    let Some(py) = python() else { return };
    let dir = tempfile::tempdir().unwrap();
    let bin = fake_bin(py, dir.path());
    let (log, other) = logs(dir.path());
    let mut own = peer::server_config(
        bin.to_str().unwrap(),
        "api",
        &peer::billing("fake", false, None),
        "fake/m",
    );
    assert!(!own.codemode());
    if let ServerConfig::Local { environment, .. } = &mut own {
        environment.insert("FAKE_TAILBUS_LOG".into(), log.display().to_string());
    }
    let cfg: McpConfig = serde_json::from_value(json!({"servers": {
        "other": entry(vec![py.into(), fixture()], &other, &[]),
    }}))
    .unwrap();
    let mcp = Mcp::connect(&cfg, dir.path()).await;
    let st = mcp.add(peer::SERVER, own).await;
    assert!(
        !matches!(st, telchar_core::mcp::Status::Failed(_)),
        "{st:?}"
    );
    let mut w = world(mcp, Some(peer::SERVER), dir).await;
    w.t.push([
        execute(
            "await tools.tailbus.msg_send({ to: 'helper@m', body: 'from code', reply_to: '01A' }); return 'sent'",
        ),
        text("final"),
    ]);
    serve(&mut w, "01A").await;
    let tools = offered(&w.t);
    assert!(
        tools.contains(&"execute".to_string()) && tools.contains(&"tailbus_msg_send".to_string()),
        "{tools:?}"
    );
    let (out, failed) = executed(&w);
    assert!(failed, "{out}");
    assert_eq!(calls(&w.log, "msg_send"), vec![json!("final")]);
}
