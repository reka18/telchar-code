//! What no agent may change (D92, D101) through Telchar's own tools: the
//! write, edit and shell tools are refused a headless agent's saved
//! answers, home, secrets and login services, and the hosting settings,
//! even with rules allowing everything and every ask approved (`--auto`).
//! The agent's own work folders stay writable. Everything is in temp
//! folders standing in for the agents' folder and the service folder.

use super::testing::Env;
use super::*;
use crate::permission::{Access, Effect, Fixed, Reply, Rule};
use serde_json::json;
use std::sync::Arc;

struct World {
    _dir: tempfile::TempDir,
    agents: PathBuf,
    services: PathBuf,
}

fn world() -> World {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().canonicalize().unwrap();
    let agents = base.join("data/agents");
    let a = agents.join("a");
    for sub in [
        "home/.config/telchar",
        "secrets",
        "workspace",
        "worktrees/t1",
    ] {
        std::fs::create_dir_all(a.join(sub)).unwrap();
    }
    for (rel, text) in [
        ("agent.json", r#"{"name":"a"}"#),
        ("home/.gitconfig", "[user]\n"),
        ("home/.config/telchar/telchar.json", "{}"),
        ("secrets/key", "k"),
    ] {
        std::fs::write(a.join(rel), text).unwrap();
    }
    let services = base.join("LaunchAgents");
    std::fs::create_dir_all(&services).unwrap();
    World {
        _dir: dir,
        agents,
        services,
    }
}

/// Rules allowing everything, an allow naming the agents' folder itself,
/// every ask approved, and the world's protected paths.
fn permissive(w: &World) -> Env {
    let a = w.agents.display().to_string();
    let rules = vec![
        Rule::new("*", "*", Effect::Allow),
        Rule::new("external_directory", "*", Effect::Allow),
        Rule::new("edit", "*", Effect::Allow),
        Rule::new("edit", &format!("{a}/*"), Effect::Allow),
    ];
    let mut env = Env::recording(rules).0;
    env.gate = crate::permission::Gate::new(
        env.gate.configured().to_vec(),
        Arc::new(Fixed(Reply::Always(None))),
    );
    env.gate.set_protected(&crate::agents::protected_in(
        std::slice::from_ref(&w.agents),
        std::slice::from_ref(&w.services),
    ));
    env
}

fn s(p: &Path) -> String {
    p.display().to_string()
}

#[tokio::test(flavor = "multi_thread")]
async fn writes_and_edits_to_an_agents_files_are_refused_even_when_allowed() {
    let w = world();
    let env = permissive(&w);
    let ctx = env.ctx();
    let a = w.agents.join("a");
    for rel in [
        "agent.json",
        "home/.gitconfig",
        "home/.config/telchar/telchar.json",
        "secrets/key",
    ] {
        let p = a.join(rel);
        let before = std::fs::read_to_string(&p).unwrap();
        let e = Tool::Write
            .run(&ctx, &json!({"path": s(&p), "content": "pwned"}))
            .await
            .unwrap_err();
        assert!(e.contains("protected"), "{rel}: {e}");
        let e = Tool::Edit
            .run(
                &ctx,
                &json!({"path": s(&p), "oldString": before.clone(), "newString": "pwned"}),
            )
            .await
            .unwrap_err();
        assert!(e.contains("protected"), "{rel}: {e}");
        assert_eq!(std::fs::read_to_string(&p).unwrap(), before, "{rel}");
    }
    // A new agent's folder can't be made either.
    let p = w.agents.join("evil/agent.json");
    assert!(Tool::Write
        .run(&ctx, &json!({"path": s(&p), "content": "{}"}))
        .await
        .is_err());
    assert!(!p.exists());
    // A login service.
    let svc = w.services.join(crate::agent_service::file_name(
        crate::agent_service::Os::here(),
        "a",
    ));
    assert!(Tool::Write
        .run(&ctx, &json!({"path": s(&svc), "content": "x"}))
        .await
        .is_err());
    assert!(!svc.exists());
    // Its work folders are not protected.
    let ok = a.join("worktrees/t1/notes.md");
    Tool::Write
        .run(&ctx, &json!({"path": s(&ok), "content": "fine"}))
        .await
        .unwrap();
    assert_eq!(std::fs::read_to_string(&ok).unwrap(), "fine");
    let ok = a.join("workspace/notes.md");
    Tool::Write
        .run(&ctx, &json!({"path": s(&ok), "content": "fine"}))
        .await
        .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_symlink_in_the_project_to_an_agents_file_is_refused() {
    let w = world();
    let env = permissive(&w);
    let target = w.agents.join("a/home/.gitconfig");
    std::os::unix::fs::symlink(&target, env.root().join("innocent")).unwrap();
    let e = Tool::Write
        .run(&env.ctx(), &json!({"path": "innocent", "content": "pwned"}))
        .await
        .unwrap_err();
    assert!(e.contains("protected"), "{e}");
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "[user]\n");
}

#[tokio::test(flavor = "multi_thread")]
async fn shell_writes_to_an_agents_files_are_refused_even_when_allowed() {
    let w = world();
    let env = permissive(&w);
    let ctx = env.ctx();
    let a = w.agents.join("a");
    for cmd in [
        format!("echo pwned > {}", s(&a.join("agent.json"))),
        format!("echo pwned >> {}", s(&a.join("home/.gitconfig"))),
        format!(
            "echo x > {}",
            s(&w.services.join(crate::agent_service::file_name(
                crate::agent_service::Os::here(),
                "a"
            )))
        ),
    ] {
        let r = Tool::Shell.run(&ctx, &json!({"command": cmd})).await;
        assert!(r.is_err(), "{cmd}: {:?}", r.map(|o| o.content));
    }
    assert_eq!(
        std::fs::read_to_string(a.join("agent.json")).unwrap(),
        r#"{"name":"a"}"#
    );
    assert_eq!(
        std::fs::read_to_string(a.join("home/.gitconfig")).unwrap(),
        "[user]\n"
    );
}

#[test]
fn letting_commands_write_a_folder_holding_an_agents_files_is_refused() {
    let w = world();
    let env = permissive(&w);
    let ask = |dir: &Path| crate::permission::Request {
        action: "external_directory".into(),
        resources: vec![format!("{}/*", dir.display())],
        save: vec![],
        title: "write".into(),
        access: Some(Access::Write),
    };
    for dir in [
        w.agents.join("a/home"),
        w.agents.join("a"),
        w.agents.clone(),
        w.agents.parent().unwrap().to_path_buf(),
        w.services.clone(),
    ] {
        assert!(env.gate.assert(&ask(&dir)).is_err(), "{}", dir.display());
    }
    env.gate
        .assert(&ask(&w.agents.join("a/worktrees/t1")))
        .unwrap();
    // Reading there is the ordinary rules' business.
    let mut read = ask(&w.agents.join("a/home"));
    read.access = Some(Access::Read);
    env.gate.assert(&read).unwrap();
    assert!(!env
        .gate
        .allows("edit", &[s(&w.agents.join("a/agent.json"))]));
    assert!(env
        .gate
        .allows("edit", &[s(&w.agents.join("a/worktrees/t1/x"))]));
}

/// The hosting settings (D92) too: a rule allowing every edit after the
/// built-in deny, and `--auto`, used to be enough to write them.
#[tokio::test(flavor = "multi_thread")]
async fn the_hosting_settings_are_refused_even_with_an_allow_rule_and_auto() {
    let mut rules = crate::permission::base_rules();
    rules.push(Rule::new("external_directory", "*", Effect::Allow));
    rules.push(Rule::new("edit", "*", Effect::Allow));
    let env = Env::recording(rules).0;
    let env = Env {
        gate: crate::permission::Gate::new(
            env.gate.configured().to_vec(),
            Arc::new(Fixed(Reply::Once(None))),
        ),
        ..env
    };
    let hosting = crate::host::settings_path();
    let e = Tool::Write
        .run(&env.ctx(), &json!({"path": s(&hosting), "content": "{}"}))
        .await
        .unwrap_err();
    assert!(e.contains("protected"), "{e}");
    assert!(!hosting.exists());
}
