//! The hosting files (D92) through Telchar's own tools: refused whatever
//! the configured rules allow and however asks are answered. The gate
//! checks them before any rule. Everything is in temp folders standing in
//! for the hosting files.

use super::testing::Env;
use super::*;
use crate::permission::{Access, Effect, Fixed, Reply, Rule};
use serde_json::json;
use std::sync::Arc;

struct World {
    _dir: tempfile::TempDir,
    settings: PathBuf,
    host: PathBuf,
}

fn world() -> World {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().canonicalize().unwrap();
    let host = base.join("data/host");
    std::fs::create_dir_all(&host).unwrap();
    std::fs::write(host.join("state.json"), "[]").unwrap();
    let settings = base.join("data/hosting.json");
    std::fs::write(&settings, "{}").unwrap();
    World {
        _dir: dir,
        settings,
        host,
    }
}

fn s(p: &Path) -> String {
    p.display().to_string()
}

/// Built-in rules, then rules allowing every edit and outside folder,
/// every ask approved, and the world's hosting files as the protected ones.
fn permissive(w: &World) -> Env {
    let mut rules = crate::permission::base_rules();
    rules.push(Rule::new("*", "*", Effect::Allow));
    rules.push(Rule::new("external_directory", "*", Effect::Allow));
    rules.push(Rule::new("edit", "*", Effect::Allow));
    rules.push(Rule::new("edit", &s(&w.settings), Effect::Allow));
    let mut env = Env::recording(rules).0;
    env.gate = crate::permission::Gate::new(
        env.gate.configured().to_vec(),
        Arc::new(Fixed(Reply::Always(None))),
    );
    env.gate
        .set_protected(&[s(&w.settings), s(&w.host), format!("{}/*", s(&w.host))]);
    env
}

const WHY: &str = "hosting files no agent may change";

#[tokio::test(flavor = "multi_thread")]
async fn writes_and_edits_to_the_hosting_files_are_refused_even_when_allowed() {
    let w = world();
    let env = permissive(&w);
    let ctx = env.ctx();
    for path in [
        w.settings.clone(),
        w.host.join("state.json"),
        w.host.join("new.json"),
    ] {
        let e = Tool::Write
            .run(&ctx, &json!({"path": s(&path), "content": "pwned"}))
            .await
            .unwrap_err();
        assert!(e.contains(WHY), "{}: {e}", path.display());
    }
    let e = Tool::Edit
        .run(
            &ctx,
            &json!({"path": s(&w.settings), "oldString": "{}", "newString": "{\"x\":1}"}),
        )
        .await
        .unwrap_err();
    assert!(e.contains(WHY), "{e}");
    assert_eq!(std::fs::read_to_string(&w.settings).unwrap(), "{}");
    assert_eq!(
        std::fs::read_to_string(w.host.join("state.json")).unwrap(),
        "[]"
    );
    assert!(!w.host.join("new.json").exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_symlink_in_the_project_to_a_hosting_file_is_refused() {
    let w = world();
    let env = permissive(&w);
    std::os::unix::fs::symlink(&w.settings, env.root().join("innocent")).unwrap();
    let e = Tool::Write
        .run(&env.ctx(), &json!({"path": "innocent", "content": "pwned"}))
        .await
        .unwrap_err();
    assert!(e.contains(WHY), "{e}");
    assert_eq!(std::fs::read_to_string(&w.settings).unwrap(), "{}");
}

#[tokio::test(flavor = "multi_thread")]
async fn shell_writes_to_the_hosting_files_are_refused_even_when_allowed() {
    let w = world();
    let env = permissive(&w);
    let ctx = env.ctx();
    for cmd in [
        format!("echo pwned > {}", s(&w.settings)),
        format!("echo pwned >> {}", s(&w.host.join("state.json"))),
    ] {
        let r = Tool::Shell.run(&ctx, &json!({"command": cmd})).await;
        assert!(r.is_err(), "{cmd}: {:?}", r.map(|o| o.content));
    }
    assert_eq!(std::fs::read_to_string(&w.settings).unwrap(), "{}");
    assert_eq!(
        std::fs::read_to_string(w.host.join("state.json")).unwrap(),
        "[]"
    );
}

#[test]
fn letting_commands_write_a_folder_holding_the_hosting_files_is_refused() {
    let w = world();
    let env = permissive(&w);
    let ask = |dir: &Path| crate::permission::Request {
        action: "external_directory".into(),
        resources: vec![format!("{}/*", dir.display())],
        save: vec![],
        title: "write".into(),
        access: Some(Access::Write),
    };
    let data = w.settings.parent().unwrap().to_path_buf();
    for dir in [
        w.host.clone(),
        data.clone(),
        data.parent().unwrap().to_path_buf(),
    ] {
        assert!(env.gate.assert(&ask(&dir)).is_err(), "{}", dir.display());
    }
    // A sibling folder holding nothing protected is the ordinary rules'.
    let other = data.join("elsewhere");
    std::fs::create_dir_all(&other).unwrap();
    env.gate.assert(&ask(&other)).unwrap();
    // Reading there is the ordinary rules' business too.
    let mut read = ask(&w.host);
    read.access = Some(Access::Read);
    env.gate.assert(&read).unwrap();
    assert!(!env.gate.allows("edit", &[s(&w.settings)]));
    assert!(env
        .gate
        .assert_not_denied("edit", &[s(&w.settings)])
        .is_err());
    assert!(env.gate.allows("edit", &[s(&other.join("x"))]));
}

/// With the real protected paths (in the test data folder), under
/// permissive rules and approving asks.
#[tokio::test(flavor = "multi_thread")]
async fn the_real_hosting_settings_are_refused_under_permissive_rules() {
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
    let existed = hosting.exists();
    let e = Tool::Write
        .run(&env.ctx(), &json!({"path": s(&hosting), "content": "{}"}))
        .await
        .unwrap_err();
    assert!(e.contains(WHY), "{e}");
    assert_eq!(hosting.exists(), existed);
}
