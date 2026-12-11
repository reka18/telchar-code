//! The launch key (what needs a new `claude` to change) and the process
//! log (#257).

use super::*;
use crate::claude_agent::{self as agent, query};
use crate::{Options, Protocol, Provider};

/// Telchar's tool `name`, its parameters built in the order `keys` gives.
fn tool(name: &str, keys: &[&str]) -> ToolSpec {
    let mut props = serde_json::Map::new();
    for k in keys {
        props.insert(
            (*k).to_string(),
            json!({"type": "string", "description": k}),
        );
    }
    let mut params = serde_json::Map::new();
    let mut required = keys.to_vec();
    required.sort();
    params.insert("required".into(), json!(required));
    params.insert("properties".into(), Value::Object(props));
    params.insert("type".into(), json!("object"));
    ToolSpec {
        name: name.into(),
        description: format!("The {name} tool."),
        parameters: Value::Object(params),
        freeform: None,
    }
}

/// One of a session's requests on Claude Code's own tools, as Telchar's
/// session builds it for every turn.
fn turn(model: &str, effort: Option<&str>, mode: Option<&str>, keys: &[&str]) -> Request {
    let mut o = serde_json::Map::new();
    o.insert(agent::DIRECTORY_OPTION.into(), json!("/work/project"));
    o.insert(agent::TOOLS_OPTION.into(), json!(agent::OWN_TOOLS));
    o.insert(agent::KEEP_OPTION.into(), json!(["bus_send", "mcp_lookup"]));
    o.insert(
        agent::PROTECTED_OPTION.into(),
        json!(["/data/hosting.json", "/data/host/*"]),
    );
    o.insert(agent::AGENT_OPTION.into(), json!("You review code."));
    o.insert(agent::INSTRUCTIONS_OPTION.into(), json!("RULES"));
    if let Some(e) = effort {
        o.insert("effort".into(), json!(e));
    }
    if let Some(m) = mode {
        o.insert(agent::PERMISSION_MODE_OPTION.into(), json!(m));
    }
    let req = crate::Request {
        model: model.into(),
        system: "Telchar's own prompt.".into(),
        messages: vec![crate::Message::user("hello")],
        tools: vec![tool("bus_send", keys), tool("mcp_lookup", keys)],
        options: Options::from_map(o),
        headers: vec![
            (agent::SESSION_HEADER.to_string(), "s-1".to_string()),
            (agent::KIND_HEADER.to_string(), "primary".to_string()),
        ],
        ..Default::default()
    };
    let p = Provider {
        protocol: Protocol::ClaudeAgent,
        name: agent::ID.into(),
        ..Default::default()
    };
    agent::agent_request(&p, &req).unwrap()
}

// Two turns with the same settings launch alike, whatever else differs
// between them: the model, the effort and the permission mode (D113) are
// set on the running process, and JSON built twice (a tool's parameters,
// its keys added in another order) is the same JSON.
#[test]
fn two_turns_with_the_same_settings_have_equal_launch_keys() {
    let a = turn("haiku", None, Some("default"), &["path", "query", "limit"]);
    let b = turn(
        "sonnet",
        Some("high"),
        Some("auto"),
        &["limit", "path", "query"],
    );
    let c = turn("haiku", Some("low"), None, &["query", "limit", "path"]);
    for (x, y) in [(&a, &b), (&a, &c), (&b, &c)] {
        assert_eq!(x.launch(), y.launch());
        assert!(x.launch().changed(&y.launch()).is_empty());
    }
    // Built twice from the same request, too.
    assert_eq!(a.launch(), a.clone().launch());
    // The `--settings` Claude Code gets from it, built twice, agree.
    let (oa, ob) = (a.own.clone().unwrap(), b.own.clone().unwrap());
    assert_eq!(oa.settings(), ob.settings());
    assert_eq!(oa.settings().to_string(), ob.settings().to_string());
    // The permission mode did reach the requests: it just isn't launched.
    assert_eq!(a.permission_mode.as_deref(), Some("default"));
    assert_eq!(b.permission_mode.as_deref(), Some("auto"));
}

// A headless agent's step limit reaches Claude Code's own tools as its
// turn limit (D117); a zero, a negative or no limit is none, and Telchar's
// tools (the fallback included) never take one.
#[test]
fn the_turn_limit_reaches_only_claude_codes_own_tools() {
    let with = |n: Option<Value>, own: bool| -> Request {
        let mut o = serde_json::Map::new();
        o.insert(agent::DIRECTORY_OPTION.into(), json!("/work/project"));
        if own {
            o.insert(agent::TOOLS_OPTION.into(), json!(agent::OWN_TOOLS));
        }
        if let Some(n) = n {
            o.insert(agent::MAX_TURNS_OPTION.into(), n);
        }
        let req = crate::Request {
            model: "haiku".into(),
            messages: vec![crate::Message::user("hello")],
            options: Options::from_map(o),
            headers: vec![
                (agent::SESSION_HEADER.to_string(), "s-1".to_string()),
                (agent::KIND_HEADER.to_string(), "primary".to_string()),
            ],
            ..Default::default()
        };
        let p = Provider {
            protocol: Protocol::ClaudeAgent,
            name: agent::ID.into(),
            ..Default::default()
        };
        agent::agent_request(&p, &req).unwrap()
    };
    assert_eq!(with(Some(json!(1)), true).max_turns, Some(1));
    assert_eq!(with(Some(json!(200)), true).max_turns, Some(200));
    assert_eq!(with(Some(json!(0)), true).max_turns, None);
    assert_eq!(with(Some(json!(-3)), true).max_turns, None);
    assert_eq!(with(None, true).max_turns, None);
    assert_eq!(with(Some(json!(5)), false).max_turns, None);
    // Falling back to Telchar's tools drops it.
    let r = with(Some(json!(5)), true);
    assert_eq!(r.telchar().max_turns, None);
    assert_ne!(r.launch(), with(None, true).launch());
}

// Each part that does need a new process is named, and only that part.
#[test]
fn a_changed_part_is_named_alone() {
    let base = turn("haiku", None, None, &["path"]);
    let key = base.launch();
    let mut cases: Vec<(Request, Vec<&str>)> = Vec::new();
    let mut r = base.clone();
    r.max_output = Some(4096);
    cases.push((r, vec!["output limit"]));
    let mut r = base.clone();
    r.connection.insert(
        "ANTHROPIC_CUSTOM_HEADERS".into(),
        "x-key: SECRET-VALUE".into(),
    );
    cases.push((r, vec!["connection"]));
    let mut r = base.clone();
    r.system = query::preset(Some("Another role."), Some("RULES"));
    cases.push((r, vec!["system prompt"]));
    let mut r = base.clone();
    r.tools.pop();
    cases.push((r, vec!["Telchar's tools"]));
    let mut r = base.clone();
    r.tools[0].description.push_str(" Changed.");
    cases.push((r, vec!["Telchar's tools"]));
    let mut r = base.clone();
    r.directory = Some(PathBuf::from("/work/other"));
    cases.push((r, vec!["folder"]));
    let mut r = base.clone();
    r.own
        .as_mut()
        .unwrap()
        .protected
        .push("/data/agents/*".into());
    cases.push((r, vec!["protected paths"]));
    let mut r = base.clone();
    r.own.as_mut().unwrap().read_only = true;
    cases.push((r, vec!["read-only"]));
    let mut r = base.clone();
    r.max_turns = Some(200);
    cases.push((r, vec!["turn limit"]));
    let r = base.telchar();
    cases.push((r, vec!["whose tools"]));
    for (r, want) in cases {
        let got = key.changed(&r.launch());
        assert_eq!(got, want);
        assert_ne!(key, r.launch());
        // Never a value: the connection may carry a secret.
        let said = Why::Launch(got).to_string();
        assert!(!said.contains("SECRET-VALUE"), "{said}");
    }
}

// What the log says for each reason a process stops.
#[test]
fn each_reason_reads_in_the_log() {
    let cases = [
        (
            Why::Launch(vec!["system prompt", "folder"]),
            "launch changed (system prompt, folder)",
        ),
        (Why::Exited(Some(3)), "exited with code 3"),
        (Why::Exited(None), "ended by a signal"),
        (
            Why::Evicted,
            "evicted to make room (claude_agent.max_processes)",
        ),
        (Why::SessionClosed, "session closed"),
        (Why::Closing, "Telchar closed its Claude Code processes"),
        (Why::Spare, "spare not needed"),
        (Why::SideCall, "side call done"),
    ];
    for (why, text) in cases {
        assert_eq!(why.to_string(), text);
    }
    assert!(Why::History.to_string().starts_with("history changed"));
    assert!(Why::Failed("it didn't start")
        .to_string()
        .contains("it didn't start"));
}

// The log is a file of its own in the storage folder, appended one line
// per event, owner-only, and moved aside once it grows past its limit.
#[test]
fn the_process_log_appends_and_rolls_over() {
    let dir = tempfile::tempdir().unwrap();
    let storage = dir.path().join("storage");
    log_line(
        &storage,
        Some("s-1"),
        Some(42),
        "started: a new Claude session",
    );
    log_line(&storage, None, None, "stopped: spare not needed");
    let text = std::fs::read_to_string(storage.join(PROCESS_LOG)).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 2, "{text}");
    assert!(lines[0].ends_with(" session=s-1 pid=42 started: a new Claude session"));
    assert!(lines[1].ends_with(" session=- pid=- stopped: spare not needed"));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(storage.join(PROCESS_LOG))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o077, 0, "{mode:o}");
    }
    std::fs::write(
        storage.join(PROCESS_LOG),
        vec![b'x'; PROCESS_LOG_MAX as usize + 1],
    )
    .unwrap();
    log_line(&storage, Some("s-2"), Some(7), "stopped: session closed");
    let text = std::fs::read_to_string(storage.join(PROCESS_LOG)).unwrap();
    assert_eq!(text.lines().count(), 1, "started again");
    assert!(text.contains("session=s-2"));
    let old = std::fs::metadata(storage.join(format!("{PROCESS_LOG}.1"))).unwrap();
    assert_eq!(old.len(), PROCESS_LOG_MAX + 1);
}
