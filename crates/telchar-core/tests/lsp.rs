//! Language-server diagnostics in `write`/`edit` results and the `lsp`
//! tool, end to end against a fake server (`fixtures/lsp_fake.py`).

use serde_json::json;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};
use telchar_core::config::ToolOutputConfig;
use telchar_core::lsp::{Lsp, Setting};
use telchar_core::permission::{base_rules, Fixed, Gate, Reply};
use telchar_core::tool::{self, Ctx};

fn python() -> Option<&'static str> {
    ["python3", "python"].into_iter().find(|p| {
        std::process::Command::new(p)
            .arg("--version")
            .output()
            .is_ok_and(|o| o.status.success())
    })
}

fn ctx<'a>(root: &Path, gate: &'a Gate, lsp: Arc<Lsp>) -> Ctx<'a> {
    Ctx {
        cwd: root.into(),
        root: root.into(),
        gate,
        shell: "/bin/sh".into(),
        session_id: "test".into(),
        limits: ToolOutputConfig::default(),
        client: reqwest::Client::new(),
        jobs: None,
        websearch: None,
        format: None,
        lsp: Some(lsp),
        progress: None,
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn diagnostics_follow_writes_and_edits() {
    let Some(py) = python() else { return };
    let fixture = format!("{}/tests/fixtures/lsp_fake.py", env!("CARGO_MANIFEST_DIR"));
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let setting: Setting = serde_json::from_value(json!({
        "fake": {"command": [py, fixture], "extensions": [".fake"],
                 "initialization": {"flavor": "spicy"}},
        "broken": {"command": ["/nonexistent/language-server"], "extensions": [".nope"]},
        "silent": {"command": ["sleep", "30"], "extensions": [".slow"]}
    }))
    .unwrap();
    let mut lsp = Lsp::new(Some(&setting), root.clone()).unwrap();
    lsp.timeouts.startup_wait = Duration::from_millis(500);
    let lsp = Arc::new(lsp);
    let gate = Gate::new(base_rules(), Arc::new(Fixed(Reply::Once(None))));
    let ctx = ctx(&root, &gate, lsp.clone());
    let file = root.join("a.fake");
    // Let the fake server finish starting first: on a cold CI machine Python
    // can take longer than the short startup wait used below for slow servers.
    assert!(
        lsp.has_clients(&file).await,
        "the fake language server started"
    );

    // write: errors in this file (warnings left out) and in other files.
    let started = Instant::now();
    let (out, err) = tool::execute(
        &ctx,
        "write",
        &json!({"path": "a.fake", "content": "fine\n  ERROR here\nWARN there\n"}),
    )
    .await;
    assert!(!err, "{out}");
    let expected = format!(
        "Created file successfully: a.fake\n\nLSP errors detected in this file, please fix:\n<diagnostics file=\"{}\">\nERROR [2:3] error found (spicy)\n</diagnostics>",
        file.display()
    );
    assert!(
        out.starts_with(&expected),
        "{out}\n--- after {:?}; diagnostics held: {:#?}; expected file {}",
        started.elapsed(),
        lsp.diagnostics(),
        file.display()
    );
    assert!(!out.contains("warn found"), "{out}");
    assert!(
        out.contains(&format!(
            "\n\nLSP errors detected in other files:\n<diagnostics file=\"{}\">\nERROR [1:1] error found (spicy)\n</diagnostics>",
            root.join("other.fake").display()
        )),
        "{out}"
    );

    // edit fixing the error: nothing to report, and other files are not listed.
    let (out, err) = tool::execute(
        &ctx,
        "edit",
        &json!({"path": "a.fake", "oldString": "ERROR here", "newString": "ok here"}),
    )
    .await;
    assert!(!err, "{out}");
    assert_eq!(out, "Edited a.fake (1 replacement)");

    // edit bringing one back: sent as a didChange, reported again.
    let (out, _) = tool::execute(
        &ctx,
        "edit",
        &json!({"path": "a.fake", "oldString": "fine", "newString": "ERROR fine"}),
    )
    .await;
    assert!(
        out.ends_with(&format!(
            "LSP errors detected in this file, please fix:\n<diagnostics file=\"{}\">\nERROR [1:1] error found (spicy)\n</diagnostics>",
            file.display()
        )),
        "{out}"
    );
    assert!(!out.contains("other files"), "{out}");

    // The lsp tool asks the same server.
    let (out, err) = tool::execute(
        &ctx,
        "lsp",
        &json!({"operation": "goToDefinition", "path": "a.fake", "line": 1, "character": 1}),
    )
    .await;
    assert!(!err, "{out}");
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v[0]["range"]["start"]["line"], 0);
    let (out, _) = tool::execute(
        &ctx,
        "lsp",
        &json!({"operation": "hover", "path": "a.fake", "line": 1, "character": 1}),
    )
    .await;
    assert_eq!(out, "No results found for hover");

    // A server that cannot start, or never answers, does not hold up edits.
    for name in ["x.nope", "x.slow"] {
        let t = Instant::now();
        let (out, err) =
            tool::execute(&ctx, "write", &json!({"path": name, "content": "ERROR"})).await;
        assert!(!err, "{out}");
        assert!(!out.contains(&format!("file=\"{}", root.join(name).display())));
        assert!(
            t.elapsed() < Duration::from_secs(4),
            "{name}: {:?}",
            t.elapsed()
        );
    }
    let (out, err) = tool::execute(
        &ctx,
        "lsp",
        &json!({"operation": "hover", "path": "x.nope", "line": 1, "character": 1}),
    )
    .await;
    assert!(err && out.contains("No LSP server available"), "{out}");

    lsp.shutdown().await;
}

/// Against a real rust-analyzer, when installed: `cargo test -- --ignored`.
#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn rust_analyzer_reports_a_type_error() {
    let ok = std::process::Command::new("rust-analyzer")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success());
    if !ok {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    std::fs::write(
        root.join("Cargo.toml"),
        "[package]\nname = \"t\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    std::fs::create_dir(root.join("src")).unwrap();
    let mut lsp = Lsp::new(Some(&Setting::Enabled(true)), root.clone()).unwrap();
    lsp.timeouts.startup_wait = Duration::from_secs(30);
    lsp.timeouts.diagnostics = Duration::from_secs(30);
    let lsp = Arc::new(lsp);
    let gate = Gate::new(base_rules(), Arc::new(Fixed(Reply::Once(None))));
    let ctx = ctx(&root, &gate, lsp.clone());
    let (out, _) = tool::execute(
        &ctx,
        "write",
        &json!({"path": "src/lib.rs", "content": "pub fn f() -> u32 { \"no\" }\n"}),
    )
    .await;
    assert!(out.contains("LSP errors detected in this file"), "{out}");
    lsp.shutdown().await;
}

/// Against a real clangd, when installed: `cargo test -- --ignored`.
#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn clangd_reports_a_syntax_error() {
    let ok = std::process::Command::new("clangd")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success());
    if !ok {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let mut lsp = Lsp::new(Some(&Setting::Enabled(true)), root.clone()).unwrap();
    lsp.timeouts.startup_wait = Duration::from_secs(30);
    lsp.timeouts.diagnostics = Duration::from_secs(30);
    let lsp = Arc::new(lsp);
    let gate = Gate::new(base_rules(), Arc::new(Fixed(Reply::Once(None))));
    let ctx = ctx(&root, &gate, lsp.clone());
    let (out, _) = tool::execute(
        &ctx,
        "write",
        &json!({"path": "a.c", "content": "int main(void) {\n  int x = ;\n  return x;\n}\n"}),
    )
    .await;
    assert!(out.contains("LSP errors detected in this file"), "{out}");
    assert!(out.contains("ERROR [2:"), "{out}");
    lsp.shutdown().await;
}

/// A language server's environment is Telchar's without the local
/// server's token (OpenCode's `cli/test/env`, "session environment omits
/// server credentials", for language servers). Every test in this file
/// spawns children that must not see it, so setting it here is safe.
#[tokio::test(flavor = "multi_thread")]
async fn language_servers_do_not_inherit_the_server_token() {
    let Some(py) = python() else { return };
    std::env::set_var(telchar_core::SERVER_TOKEN_VAR, "secret-token");
    let fixture = format!("{}/tests/fixtures/lsp_fake.py", env!("CARGO_MANIFEST_DIR"));
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let seen = root.join("env.txt");
    let wrapper = format!(
        "import os, runpy, sys\n\
         open({seen:?}, 'w').write('[' + os.environ.get('TELCHAR_SERVER_TOKEN', '') + '][' + os.environ.get('HOME', '') + ']')\n\
         sys.argv = [{fixture:?}]\n\
         runpy.run_path({fixture:?}, run_name='__main__')\n",
        seen = seen.display().to_string(),
    );
    let setting: Setting = serde_json::from_value(json!({
        "fake": {"command": [py, "-c", wrapper], "extensions": [".fake"]}
    }))
    .unwrap();
    let lsp = Lsp::new(Some(&setting), root.clone()).unwrap();
    assert!(
        lsp.has_clients(&root.join("a.fake")).await,
        "the server started"
    );
    let home = std::env::var("HOME").unwrap_or_default();
    assert_eq!(
        std::fs::read_to_string(&seen).unwrap(),
        format!("[][{home}]")
    );
}

/// Files changed outside the agent reach the servers: the changes a server
/// registered a watcher for go out as `didChangeWatchedFiles` (ignored
/// paths and files it did not ask about do not), and a document it has
/// open gets its new text.
#[tokio::test(flavor = "multi_thread")]
async fn changes_made_outside_the_agent_reach_the_servers() {
    use telchar_core::lsp::path_to_uri;
    use telchar_core::watch::{native::Notify, Watcher};
    let Some(py) = python() else { return };
    let fixture = format!("{}/tests/fixtures/lsp_fake.py", env!("CARGO_MANIFEST_DIR"));
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    std::fs::create_dir(root.join("ignored")).unwrap();
    let setting: Setting = serde_json::from_value(json!({
        "fake": {"command": [py, fixture], "extensions": [".fake"],
                 "initialization": {"watch": "**/*.fake"}}
    }))
    .unwrap();
    let watcher = Watcher::new(Arc::new(Notify::new()));
    let lsp = Lsp::new(Some(&setting), root.clone())
        .unwrap()
        .watch_with(watcher.clone(), vec!["ignored".into()]);
    let a = root.join("a.fake");
    std::fs::write(&a, "fine\n").unwrap();
    lsp.touch(&a, true).await;
    assert_eq!(
        watcher.active(),
        1,
        "the project is watched once a server runs"
    );

    let watched = || async {
        lsp.request(Some(&a), "fake/watched", json!(null))
            .await
            .first()
            .and_then(|v| v.as_array().cloned())
            .unwrap_or_default()
    };
    let has = |list: &[serde_json::Value], path: &Path, kinds: &[u64]| {
        let uri = path_to_uri(path);
        list.iter()
            .any(|c| c["uri"] == uri && kinds.contains(&c["type"].as_u64().unwrap_or(0)))
    };
    let b = root.join("b.fake");
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        std::fs::write(&b, format!("{:?}", Instant::now())).unwrap();
        std::fs::write(root.join("notes.txt"), "x").unwrap();
        std::fs::write(root.join("ignored/c.fake"), "x").unwrap();
        std::fs::write(&a, "ERROR outside\n").unwrap();
        tokio::time::sleep(Duration::from_millis(300)).await;
        let list = watched().await;
        let errors = lsp
            .diagnostics()
            .get(&a)
            .is_some_and(|d| d.iter().any(|d| d.is_error()));
        if has(&list, &b, &[1, 2]) && errors {
            assert!(!has(&list, &root.join("notes.txt"), &[1, 2, 3]), "{list:?}");
            assert!(
                !has(&list, &root.join("ignored/c.fake"), &[1, 2, 3]),
                "{list:?}"
            );
            break;
        }
        assert!(
            Instant::now() < deadline,
            "no external change arrived: {list:?}"
        );
    }
    std::fs::remove_file(&b).unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while !has(&watched().await, &b, &[3]) {
        assert!(Instant::now() < deadline, "no deletion arrived");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    lsp.shutdown().await;
    assert_eq!(watcher.active(), 0, "the watch stops with the servers");
}
