//! A `--read-only` run on Claude Code's own tools (D97, D108), end to end
//! against the fake `claude`: Claude Code is started in its plan mode with
//! only its reading tools, and every MCP tool is denied in the settings
//! Telchar passes, which outrank the user's own, so an MCP allow rule in
//! the user's Claude settings (one "always" saved, say) can't let an MCP
//! tool act. Read-only is fixed for the process, so this is a test binary
//! of its own.

mod claude_fake;
mod plugin_support;

use claude_fake::{expect_interrupt, expect_startup, expect_turn, Fake, Step};
use plugin_support::{options, serial};
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;
use telchar_core::config::{Config, Loaded};
use telchar_core::permission::{Fixed, Reply};
use telchar_core::permission_mode::Mode;
use telchar_core::session::{Session, Sink};

struct Quiet;
impl Sink for Quiet {
    fn text(&mut self, _: &str) {}
}

fn startup() -> Step {
    let mut s = expect_startup();
    s.reply["hooks_applied"] = json!(true);
    s.reply["hook_on_failure_supported"] = json!(true);
    s
}

fn said(t: &str) -> Vec<Value> {
    vec![
        json!({"type": "system", "subtype": "init", "session_id": "s", "mcp_servers": [], "tools": []}),
        json!({"type": "assistant", "uuid": "u1", "parent_tool_use_id": null, "session_id": "s",
            "message": {"id": "msg_1", "role": "assistant", "content": [{"type": "text", "text": t}],
                "usage": {"input_tokens": 20, "output_tokens": 2}}}),
        json!({"type": "result", "subtype": "success", "is_error": false, "result": t, "num_turns": 1,
            "stop_reason": "end_turn", "session_id": "s", "usage": {"input_tokens": 30, "output_tokens": 7}}),
    ]
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_read_only_run_denies_every_mcp_tool_whatever_the_user_allows() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let mut turn = expect_turn();
    turn.replies = said("READ");
    let fake = Fake::new(
        vec![startup(), turn, expect_interrupt()],
        true,
        &dir.path().join("claude"),
    );
    let _server = fake.serve(&dir.path().join("s"));
    // Never the user's own config, home or data.
    std::env::set_var("XDG_DATA_HOME", dir.path().join("data"));
    std::env::set_var(
        telchar_ai::claude_agent::PATH_VAR,
        claude_fake::executable(),
    );
    std::env::set_var("CLAUDE_CONFIG_DIR", dir.path().join("claude"));
    std::env::set_var("FAKE_CLAUDE_SOCKET", dir.path().join("s"));
    std::env::set_var("HOME", dir.path().join("home"));
    std::env::set_var("TELCHAR_CONFIG_DIR", dir.path().join("config"));
    std::env::set_var("XDG_CONFIG_HOME", dir.path().join("config"));
    // The user's Claude settings allow an MCP tool everywhere, as
    // "always" saves it (D108).
    let user = dir.path().join("claude").join("settings.json");
    std::fs::create_dir_all(user.parent().unwrap()).unwrap();
    let allowed = json!({"permissions": {"allow": ["mcp__fs__write_file"]}}).to_string();
    std::fs::write(&user, &allowed).unwrap();

    telchar_core::permission::set_read_only();
    let config: Config =
        serde_json::from_value(json!({"model": "claude-agent/haiku", "snapshots": false})).unwrap();
    let l = Loaded {
        config,
        files: vec![],
        root: dir.path().to_path_buf(),
        ..Default::default()
    };
    let mut s = Session::new(
        &l,
        dir.path().to_path_buf(),
        options(),
        Arc::new(Fixed(Reply::Always(None))),
        None,
    )
    .unwrap();
    tokio::time::timeout(
        Duration::from_secs(30),
        s.prompt("Look around.", &mut Quiet),
    )
    .await
    .expect("the turn finished")
    .unwrap();
    let run = fake.run(0);
    assert!(run.args.iter().any(|a| a == "--permission-mode=plan"));
    let at = run.args.iter().position(|a| a == "--settings").unwrap();
    let settings: Value = serde_json::from_str(&run.args[at + 1]).unwrap();
    let deny = settings["permissions"]["deny"].as_array().unwrap();
    assert!(
        deny.iter()
            .any(|r| r == telchar_ai::claude_agent::query::DENY_MCP),
        "{deny:?}"
    );
    // Telchar's settings say nothing to allow it back, and the user's
    // file is left as it was: Claude Code ranks Telchar's `--settings`
    // above it, and a deny above any allow.
    assert!(settings["permissions"].get("allow").is_none(), "{settings}");
    assert_eq!(std::fs::read_to_string(&user).unwrap(), allowed);
    // Auto mode (D113, #270) is unchanged here: not offered, and asked
    // for anyway (Claude Code's own settings), Telchar's gate gets no
    // judge of its own, at once or mid-turn.
    assert_eq!(
        s.auto_unavailable().as_deref(),
        Some(telchar_core::permission_mode::READ_ONLY_NO_AUTO)
    );
    s.set_permission_mode(Some(Mode::Auto)).unwrap();
    assert!(s.gate_for_bus().auto().is_none());
    s.mode_switch().apply(Some(Mode::Auto)).unwrap();
    assert!(s.gate_for_bus().auto().is_none());
    tokio::time::timeout(
        Duration::from_secs(30),
        telchar_ai::claude_agent::global().close(),
    )
    .await
    .expect("the registry closed");
    if let Err(e) = fake.check() {
        panic!("{e}");
    }
}
