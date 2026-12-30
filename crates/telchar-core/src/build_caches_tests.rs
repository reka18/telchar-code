//! A headless agent's build caches: which variables its commands get,
//! and, in a child process run with an agent's environment, that the
//! `shell` tool really gives them to its sandboxed commands, and to
//! nothing else. Every home here is a temp folder, never the real one.

use super::*;
use crate::agents::Layout;
use std::collections::BTreeMap;

fn none(_: &str) -> bool {
    false
}

#[test]
fn only_an_agent_whose_home_this_is_gets_a_caches_folder() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path().canonicalize().unwrap();
    let me = Layout::new(&root.join("agents"), "worker").unwrap();
    std::fs::create_dir_all(me.home()).unwrap();
    let tmp = me.home().join(".local/share/telchar/tmp");
    assert_eq!(
        for_agent(Some(&me), Some(&me.home()), &tmp),
        Some(tmp.join("caches"))
    );
    // Not an agent, or another home (`telchar --headless` by hand).
    assert_eq!(for_agent(None, Some(&me.home()), &tmp), None);
    assert_eq!(for_agent(Some(&me), Some(&root), &tmp), None);
    assert_eq!(for_agent(Some(&me), None, &tmp), None);
}

#[test]
fn every_variable_points_into_the_caches_folder() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path().canonicalize().unwrap().join("tmp/caches");
    let vars: BTreeMap<String, String> = command_vars(Some(&root), &none).into_iter().collect();
    assert_eq!(vars.len(), VARS.len(), "{vars:?}");
    let r = root.display().to_string();
    for (k, v) in [
        ("GOPATH", "go"),
        ("GOCACHE", "go-build"),
        ("MAGEFILE_CACHE", "mage"),
        ("npm_config_cache", "npm"),
        ("COREPACK_HOME", "corepack"),
        ("npm_config_store_dir", "pnpm-store"),
        ("npm_config_cache_dir", "pnpm"),
        ("PIP_CACHE_DIR", "pip"),
        ("UV_CACHE_DIR", "uv"),
    ] {
        assert_eq!(vars[k], format!("{r}/{v}"), "{k}");
    }
    assert_eq!(vars["MAVEN_OPTS"], format!("-Dmaven.repo.local={r}/maven"));
    // Never a whole tool home that holds its config.
    for k in ["CARGO_HOME", "GRADLE_USER_HOME", "HOME", "XDG_CACHE_HOME"] {
        assert!(!vars.contains_key(k), "{k}");
    }
    // The scratch folder is made, for the sandbox to grant it; the caches
    // are left to the tools.
    assert!(root.parent().unwrap().is_dir());
    assert!(!root.exists());
    // Not an agent: nothing.
    assert!(command_vars(None, &none).is_empty());
}

#[test]
fn a_variable_the_environment_sets_wins() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path().canonicalize().unwrap().join("tmp/caches");
    let set = |k: &str| {
        matches!(
            k,
            "GOPATH" | "NPM_CONFIG_CACHE" | "MAVEN_OPTS" | "UV_CACHE_DIR"
        )
    };
    let vars: BTreeMap<String, String> = command_vars(Some(&root), &set).into_iter().collect();
    for k in ["GOPATH", "npm_config_cache", "MAVEN_OPTS", "UV_CACHE_DIR"] {
        assert!(!vars.contains_key(k), "{k}: {vars:?}");
    }
    assert!(vars.contains_key("GOCACHE") && vars.contains_key("npm_config_store_dir"));
    // Java splits MAVEN_OPTS at spaces: none for a folder with one.
    let spaced = t.path().canonicalize().unwrap().join("a b/caches");
    let vars: BTreeMap<String, String> = command_vars(Some(&spaced), &none).into_iter().collect();
    assert!(!vars.contains_key("MAVEN_OPTS"), "{vars:?}");
    assert!(vars.contains_key("GOPATH"));
}

// ---------- the real wiring, in a child process ----------

/// Set in the child: the file its report goes to.
const CHILD_REPORT: &str = "TELCHAR_TEST_BUILD_CACHES_REPORT";

/// Every variable that could point a tool elsewhere, removed from the
/// child so it starts as an agent does.
fn scrub(c: &mut std::process::Command) {
    for (k, _) in VARS {
        c.env_remove(k);
        c.env_remove(k.to_uppercase());
    }
    for k in crate::agents::REMOVED_VARS {
        c.env_remove(k);
    }
    for k in [
        "GOMODCACHE",
        "CARGO_HOME",
        "GRADLE_USER_HOME",
        "TELCHAR_CONFIG",
    ] {
        c.env_remove(k);
    }
}

/// The child's part: run as agent `worker` (its `HOME`, `TELCHAR_AGENT`,
/// the user's data folder), it runs commands through the `shell` tool
/// and writes what they saw to [`CHILD_REPORT`].
#[tokio::test(flavor = "multi_thread")]
#[ignore = "run by agent_commands_get_the_caches_and_nothing_else_does"]
async fn child_runs_commands_as_an_agent() {
    use crate::permission::{Effect, Rule};
    let Some(report) = std::env::var_os(CHILD_REPORT) else {
        return;
    };
    let mut out = String::new();
    let line = |out: &mut String, s: &str| {
        out.push_str(s);
        out.push('\n');
    };
    line(&mut out, &format!("root={:?}", root()));
    let (env, rec) = crate::tool::testing::Env::recording(vec![Rule::new("*", "*", Effect::Allow)]);
    rec.deny_action("external_directory");
    let ctx = env.ctx();
    let names: Vec<&str> = VARS.iter().map(|(k, _)| *k).collect();
    let mut script = String::new();
    for k in &names {
        script.push_str(&format!("echo \"var {k}=${{{k}}}\"\n"));
    }
    // Each tool's folder takes a file; the home's own caches don't.
    script.push_str(
        r#"for d in "$GOPATH/pkg/mod" "$GOPATH/pkg/sumdb" "$GOCACHE" "$MAGEFILE_CACHE" "$npm_config_cache" "$COREPACK_HOME" "$npm_config_store_dir" "$npm_config_cache_dir" "$PIP_CACHE_DIR" "$UV_CACHE_DIR"; do
  mkdir -p "$d" && echo x > "$d/f" && echo "wrote $d"
done
for d in "$HOME/go/pkg/mod" "$HOME/.cache/uv" "$HOME/Library/Caches/go-build" "$HOME/.cache/go-build" "$HOME/.gradle/caches"; do
  (mkdir -p "$d" && echo x > "$d/f") 2>/dev/null && echo "home-wrote $d"
done
echo "inline=$(GOPATH=/inline sh -c 'echo $GOPATH')"
"#,
    );
    std::fs::write(env.root().join("t.sh"), script).unwrap();
    let r = crate::tool::shell::run(&ctx, &serde_json::json!({"command": "sh t.sh"})).await;
    match r {
        Ok(o) => line(&mut out, &o.content),
        Err(e) => line(&mut out, &format!("refused: {e}")),
    }
    // A session environment that sets one: it wins.
    let mut senv: BTreeMap<String, String> = std::env::vars().collect();
    senv.insert("GOCACHE".into(), "/session".into());
    ctx.jobs.as_ref().unwrap().set_environment(Some(senv));
    let r = crate::tool::shell::run(
        &ctx,
        &serde_json::json!({"command": "echo \"session GOCACHE=$GOCACHE GOPATH=$GOPATH\""}),
    )
    .await;
    if let Ok(o) = r {
        line(&mut out, &o.content);
    }
    ctx.jobs.as_ref().unwrap().set_environment(None);
    // Nothing else this process starts gets them: not its own
    // environment, nor what MCP servers, language servers, formatters and
    // hooks are started with, nor the user's own `!command`.
    for k in &names {
        if std::env::var_os(k).is_some() {
            line(&mut out, &format!("process has {k}"));
        }
        if crate::child_env::host_env().contains_key(*k) {
            line(&mut out, &format!("host_env has {k}"));
        }
    }
    let (_, h) = crate::tool::shell::start_user(
        "/bin/sh",
        "ses_user",
        &env.root(),
        "echo \"user GOPATH=[$GOPATH] GOCACHE=[$GOCACHE] UV=[$UV_CACHE_DIR]\"",
        ctx.jobs.as_ref().unwrap(),
        Default::default(),
    )
    .await
    .unwrap();
    let u = h.await.unwrap();
    line(&mut out, &format!("{u:?}"));
    std::fs::write(report, out).unwrap();
}

/// A headless agent's sandboxed commands get every cache variable, can
/// write each folder, and still can't write the caches' default places in
/// its home; a variable the command line or the session sets wins; and
/// neither Telchar's own environment nor the user's own commands get any.
#[test]
fn agent_commands_get_the_caches_and_nothing_else_does() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path().canonicalize().unwrap();
    let data = root.join("data");
    let me = Layout::new(&data.join("agents"), "worker").unwrap();
    std::fs::create_dir_all(me.home()).unwrap();
    let report = root.join("report.txt");
    let mut c = std::process::Command::new(std::env::current_exe().unwrap());
    c.args([
        "--exact",
        "build_caches::tests::child_runs_commands_as_an_agent",
        "--ignored",
        "--test-threads",
        "1",
    ]);
    scrub(&mut c);
    c.env("HOME", me.home())
        .env(crate::agents::NAME_VAR, "worker")
        .env(crate::agents::USER_DATA_VAR, &data)
        .env(CHILD_REPORT, &report);
    let st = c.output().unwrap();
    assert!(
        st.status.success(),
        "{}{}",
        String::from_utf8_lossy(&st.stdout),
        String::from_utf8_lossy(&st.stderr)
    );
    let out = std::fs::read_to_string(&report).unwrap();
    // Telchar's scratch folder: the agent's `home/.local/share/telchar/
    // tmp`, which this crate's unit tests keep in a scratch root of their
    // own (see `paths::default_root`).
    let caches = out
        .lines()
        .find_map(|l| l.strip_prefix("root=Some(\"")?.strip_suffix("\")"))
        .map(PathBuf::from)
        .unwrap_or_else(|| panic!("no caches folder: {out}"));
    assert!(caches.ends_with(".local/share/telchar/tmp/caches"), "{out}");
    if out.contains("refused: ") {
        // A machine that can't sandbox refuses the commands.
        assert!(out.contains(crate::sandbox::RUN_SETTING), "{out}");
        return;
    }
    let c = caches.display().to_string();
    for (k, d) in VARS {
        let want = if *k == "MAVEN_OPTS" {
            format!("var MAVEN_OPTS=-Dmaven.repo.local={c}/{d}")
        } else {
            format!("var {k}={c}/{d}")
        };
        assert!(out.contains(&want), "{want}: {out}");
    }
    for d in [
        "go/pkg/mod",
        "go/pkg/sumdb",
        "go-build",
        "mage",
        "npm",
        "corepack",
        "pnpm-store",
        "pnpm",
        "pip",
        "uv",
    ] {
        assert!(out.contains(&format!("wrote {c}/{d}\n")), "{d}: {out}");
        assert!(caches.join(d).join("f").is_file(), "{d}");
    }
    // The home's own cache folders are as they were: not writable.
    assert!(!out.contains("home-wrote"), "{out}");
    for d in ["go", ".cache", "Library", ".gradle"] {
        assert!(!me.home().join(d).exists(), "{d} made in the home");
    }
    // The command line's own setting, and the session's, win.
    assert!(out.contains("inline=/inline\n"), "{out}");
    assert!(
        out.contains(&format!("session GOCACHE=/session GOPATH={c}/go")),
        "{out}"
    );
    // Nothing else got them.
    assert!(!out.contains("process has"), "{out}");
    assert!(!out.contains("host_env has"), "{out}");
    assert!(out.contains("user GOPATH=[] GOCACHE=[] UV=[]"), "{out}");
}

/// A session that isn't a headless agent's gets none of them.
#[tokio::test(flavor = "multi_thread")]
async fn other_sessions_get_nothing_new() {
    use crate::permission::{Effect, Rule};
    if root().is_some() {
        return;
    }
    let (env, rec) = crate::tool::testing::Env::recording(vec![Rule::new("*", "*", Effect::Allow)]);
    rec.deny_action("external_directory");
    let ctx = env.ctx();
    let Ok(o) = crate::tool::shell::run(
        &ctx,
        &serde_json::json!({"command": "echo \"corepack=[$COREPACK_HOME] mage=[$MAGEFILE_CACHE]\""}),
    )
    .await
    else {
        return;
    };
    let mine = |k: &str| std::env::var(k).unwrap_or_default();
    assert!(
        o.content.contains(&format!(
            "corepack=[{}] mage=[{}]",
            mine("COREPACK_HOME"),
            mine("MAGEFILE_CACHE")
        )),
        "{}",
        o.content
    );
}
