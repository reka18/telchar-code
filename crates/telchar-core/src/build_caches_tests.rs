//! Where sandboxed commands keep package caches (D129): the variables
//! they get, Telchar's Cargo home, the sweep, and, in child processes run
//! with a home of their own (an ordinary session's, and a headless
//! agent's), that the `shell` tool, command templates and the user's own
//! commands get exactly what they should. Every home here is a temp
//! folder, never the real one.

use super::*;
use crate::agents::Layout;
use crate::sandbox::{Caches, Settings};
use std::collections::BTreeMap;

fn none(_: &str) -> bool {
    false
}

fn fresh() -> (tempfile::TempDir, PathBuf) {
    let t = tempfile::tempdir().unwrap();
    let p = t.path().canonicalize().unwrap();
    (t, p)
}

#[test]
fn an_agent_is_one_whose_home_this_is() {
    let (_t, root) = fresh();
    let me = Layout::new(&root.join("agents"), "worker").unwrap();
    std::fs::create_dir_all(me.home()).unwrap();
    assert!(is_agent(Some(&me), Some(&me.home())));
    // Not an agent, or another home (`telchar --headless` by hand).
    assert!(!is_agent(None, Some(&me.home())));
    assert!(!is_agent(Some(&me), Some(&root)));
    assert!(!is_agent(Some(&me), None));
}

#[test]
fn the_setting_decides_where_caches_go() {
    let unset = Settings::default();
    assert_eq!(unset.caches(), Caches::Telchar);
    assert_eq!(root_for(&unset), Some(own_root()));
    let off = Settings {
        caches: Some(false),
        ..Default::default()
    };
    assert_eq!(off.caches(), Caches::Off);
    assert_eq!(root_for(&off), None);
    let yours = Settings {
        caches: Some(true),
        ..Default::default()
    };
    if !in_agent() {
        assert_eq!(yours.caches(), Caches::Yours);
        assert_eq!(root_for(&yours), None);
    }
}

#[test]
fn every_variable_points_into_the_caches_folder() {
    let (_t, base) = fresh();
    let root = base.join("tmp/caches");
    let cargo = base.join("home/.cargo");
    std::fs::create_dir_all(&cargo).unwrap();
    let vars: BTreeMap<String, String> = command_vars_in(Some(&root), Some(&cargo), &none)
        .into_iter()
        .collect();
    assert_eq!(vars.len(), VARS.len(), "{vars:?}");
    let r = root.display().to_string();
    for (k, v) in [
        ("GOPATH", "go"),
        ("GOCACHE", "go-build"),
        ("MAGEFILE_CACHE", "mage"),
        ("npm_config_cache", "npm"),
        ("COREPACK_HOME", "corepack"),
        ("pnpm_config_store_dir", "pnpm-store"),
        ("pnpm_config_cache_dir", "pnpm"),
        ("PIP_CACHE_DIR", "pip"),
        ("UV_CACHE_DIR", "uv"),
        ("CARGO_HOME", "cargo"),
    ] {
        assert_eq!(vars[k], format!("{r}/{v}"), "{k}");
    }
    assert_eq!(vars["MAVEN_OPTS"], format!("-Dmaven.repo.local={r}/maven"));
    // Never Gradle's home, nor a whole home or cache root.
    for k in ["GRADLE_USER_HOME", "HOME", "XDG_CACHE_HOME"] {
        assert!(!vars.contains_key(k), "{k}");
    }
    // npm warns about pnpm's settings in its own variables.
    assert!(!vars
        .keys()
        .any(|k| k.starts_with("npm_config_") && k != "npm_config_cache"));
    // The scratch folder is made, for the sandbox to grant it.
    assert!(root.parent().unwrap().is_dir());
    // No caches' folder (`caches` set): none. No home: no Cargo.
    assert!(command_vars_in(None, Some(&cargo), &none).is_empty());
    let no_home: BTreeMap<String, String> = command_vars_in(Some(&root), None, &none)
        .into_iter()
        .collect();
    assert!(!no_home.contains_key("CARGO_HOME") && no_home.contains_key("GOPATH"));
}

#[test]
fn a_variable_the_environment_sets_wins() {
    let (_t, base) = fresh();
    let root = base.join("tmp/caches");
    let set = |k: &str| {
        matches!(
            k,
            "GOPATH"
                | "NPM_CONFIG_CACHE"
                | "MAVEN_OPTS"
                | "UV_CACHE_DIR"
                | "CARGO_HOME"
                | "npm_config_store_dir"
        )
    };
    let vars: BTreeMap<String, String> = command_vars_in(Some(&root), Some(&base), &set)
        .into_iter()
        .collect();
    for k in [
        "GOPATH",
        "npm_config_cache",
        "MAVEN_OPTS",
        "UV_CACHE_DIR",
        "CARGO_HOME",
        // pnpm 10 reads its store as `npm_config_store_dir`.
        "pnpm_config_store_dir",
    ] {
        assert!(!vars.contains_key(k), "{k}: {vars:?}");
    }
    assert!(vars.contains_key("GOCACHE") && vars.contains_key("pnpm_config_cache_dir"));
    // Set as you set it for Cargo: no Cargo home of Telchar's is made.
    assert!(!root.join("cargo").exists());
    // Java splits MAVEN_OPTS at spaces: none for a folder with one.
    let spaced = base.join("a b/caches");
    let vars: BTreeMap<String, String> = command_vars_in(Some(&spaced), None, &none)
        .into_iter()
        .collect();
    assert!(!vars.contains_key("MAVEN_OPTS"), "{vars:?}");
    assert!(vars.contains_key("GOPATH"));
}

/// Telchar's Cargo home reads your config and credentials and never
/// copies or changes them; what a command puts in their place is put
/// back.
#[test]
fn telchars_cargo_home_reads_yours() {
    let (_t, base) = fresh();
    let yours = base.join("home/.cargo");
    std::fs::create_dir_all(&yours).unwrap();
    std::fs::write(yours.join("config.toml"), "[alias]\nb = \"build\"\n").unwrap();
    std::fs::write(yours.join("credentials.toml"), "token").unwrap();
    let dir = base.join("caches/cargo");
    cargo_home(&dir, &yours).unwrap();
    for name in ["config.toml", "credentials.toml"] {
        assert_eq!(
            std::fs::read_link(dir.join(name)).unwrap(),
            yours.join(name)
        );
    }
    // Only what you have.
    assert!(std::fs::symlink_metadata(dir.join("config")).is_err());
    // A file a command put in place of one is replaced, and so is one
    // leading somewhere else.
    std::fs::remove_file(dir.join("config.toml")).unwrap();
    std::fs::write(dir.join("config.toml"), "[build]\n").unwrap();
    std::fs::remove_file(dir.join("credentials.toml")).unwrap();
    std::os::unix::fs::symlink(base.join("elsewhere"), dir.join("credentials.toml")).unwrap();
    cargo_home(&dir, &yours).unwrap();
    for name in ["config.toml", "credentials.toml"] {
        assert_eq!(
            std::fs::read_link(dir.join(name)).unwrap(),
            yours.join(name)
        );
    }
    // Yours are as they were.
    assert_eq!(
        std::fs::read_to_string(yours.join("config.toml")).unwrap(),
        "[alias]\nb = \"build\"\n"
    );
    assert_eq!(
        std::fs::read_to_string(yours.join("credentials.toml")).unwrap(),
        "token"
    );
    // One you removed goes from Telchar's too.
    std::fs::remove_file(yours.join("credentials.toml")).unwrap();
    cargo_home(&dir, &yours).unwrap();
    assert!(std::fs::symlink_metadata(dir.join("credentials.toml")).is_err());
}

/// Over the limit, the least recently changed tool folders go first, Go's
/// read-only ones included; nothing outside is touched through a link;
/// and a sweep looks at most once a day.
#[test]
fn the_sweep_keeps_the_caches_under_the_limit() {
    let (_t, base) = fresh();
    let root = base.join("caches");
    let outside = base.join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(outside.join("keep"), vec![0u8; 4096]).unwrap();
    let make = |name: &str, bytes: usize| {
        let d = root.join(name).join("sub");
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("f"), vec![0u8; bytes]).unwrap();
        d
    };
    let old = make("go", 3000);
    std::os::unix::fs::symlink(&outside, old.join("link")).unwrap();
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&old, std::fs::Permissions::from_mode(0o555)).unwrap();
    }
    std::thread::sleep(std::time::Duration::from_millis(1100));
    make("npm", 3000);
    std::thread::sleep(std::time::Duration::from_millis(1100));
    make("uv", 3000);
    // Under the limit: nothing goes.
    assert!(trim(&root, 1 << 20).is_empty());
    // Over: the oldest first, until under.
    assert_eq!(trim(&root, 7000), vec![root.join("go")]);
    assert!(root.join("npm").is_dir() && root.join("uv").is_dir());
    assert_eq!(std::fs::read(outside.join("keep")).unwrap().len(), 4096);
    assert_eq!(trim(&root, 1000), vec![root.join("npm"), root.join("uv")]);
    // A sweep looks once a day.
    make("pip", 3000);
    assert_eq!(sweep(&root, 0), vec![root.join("pip")]);
    make("pip", 3000);
    assert!(sweep(&root, 0).is_empty(), "swept again within a day");
    assert!(root.join("pip").is_dir());
}

// ---------- the real wiring, in child processes ----------

/// Set in the child: the file its report goes to.
const CHILD_REPORT: &str = "TELCHAR_TEST_BUILD_CACHES_REPORT";

/// Every variable that could point a tool elsewhere, removed from the
/// child so it starts as a fresh session does.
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
        "GRADLE_USER_HOME",
        "TELCHAR_CONFIG",
        "npm_config_store_dir",
        "npm_config_cache_dir",
        "CARGO_TARGET_DIR",
        crate::agents::NAME_VAR,
    ] {
        c.env_remove(k);
    }
}

/// Run `script` through the `shell` tool in `ctx`.
async fn shell(ctx: &crate::tool::Ctx<'_>, script: &str) -> String {
    match crate::tool::shell::run(ctx, &serde_json::json!({ "command": script })).await {
        Ok(o) => o.content,
        Err(e) => format!("refused: {e}"),
    }
}

/// The child's part: in a home of its own (an agent's, when the parent
/// says so), it runs commands through the `shell` tool, a command
/// template and the user's own `!command`, and writes what they saw to
/// [`CHILD_REPORT`].
#[tokio::test(flavor = "multi_thread")]
#[ignore = "run by commands_get_the_caches_and_nothing_else_does"]
async fn child_runs_commands() {
    use crate::permission::{Effect, Rule};
    let Some(report) = std::env::var_os(CHILD_REPORT) else {
        return;
    };
    let mut out = String::new();
    let line = |out: &mut String, s: &str| {
        out.push_str(s);
        out.push('\n');
    };
    line(&mut out, &format!("agent={}", in_agent()));
    line(&mut out, &format!("root={}", own_root().display()));
    let (env, rec) = crate::tool::testing::Env::recording(vec![Rule::new("*", "*", Effect::Allow)]);
    rec.deny_action("external_directory");
    let ctx = env.ctx();
    let jobs = ctx.jobs.clone().unwrap();
    let names: Vec<&str> = VARS.iter().map(|(k, _)| *k).collect();
    let mut echo = String::new();
    for k in &names {
        echo.push_str(&format!("echo \"var {k}=${{{k}}}\"\n"));
    }
    let mut script = echo.clone();
    // Each tool's folder takes a file; your own caches don't.
    script.push_str(
        r#"for d in "$GOPATH/pkg/mod" "$GOPATH/pkg/sumdb" "$GOCACHE" "$MAGEFILE_CACHE" "$npm_config_cache" "$COREPACK_HOME" "$pnpm_config_store_dir" "$pnpm_config_cache_dir" "$PIP_CACHE_DIR" "$UV_CACHE_DIR" "$CARGO_HOME/registry"; do
  mkdir -p "$d" && echo x > "$d/f" && echo "wrote $d"
done
for d in "$HOME/go/pkg/mod" "$HOME/.cache/uv" "$HOME/.npm" "$HOME/.cargo/registry" "$HOME/Library/Caches/go-build" "$HOME/.cache/go-build" "$HOME/.gradle/caches"; do
  (mkdir -p "$d" && echo x > "$d/f") 2>/dev/null && echo "home-wrote $d"
done
sed 's/^/cargo-config /' "$CARGO_HOME/config.toml"
(echo pwn >> "$CARGO_HOME/config.toml") 2>/dev/null && echo "cargo-config-written"
echo "inline=$(GOPATH=/inline sh -c 'echo $GOPATH')"
"#,
    );
    std::fs::write(env.root().join("t.sh"), &script).unwrap();
    std::fs::write(env.root().join("e.sh"), &echo).unwrap();
    let o = shell(&ctx, "sh t.sh").await;
    line(&mut out, &format!("== default\n{o}"));
    // A session environment that sets one: it wins.
    let mut senv: BTreeMap<String, String> = std::env::vars().collect();
    senv.insert("GOCACHE".into(), "/session".into());
    jobs.set_environment(Some(senv));
    let o = shell(&ctx, "echo \"session GOCACHE=$GOCACHE GOPATH=$GOPATH\"").await;
    line(&mut out, &format!("== session\n{o}"));
    jobs.set_environment(None);
    // `true`: your own caches (an agent's are in its home: still
    // Telchar's); `false`: none.
    for (name, v) in [("true", true), ("false", false)] {
        jobs.set_sandbox(Some(Settings {
            caches: Some(v),
            ..Default::default()
        }));
        let o = shell(&ctx, "sh e.sh").await;
        line(&mut out, &format!("== {name}\n{o}"));
    }
    jobs.set_sandbox(None);
    // A command template's `!cmd` runs in the sandbox with them too.
    match crate::tool::shell::prepare_template(&ctx, "sh e.sh", &env.root()) {
        Ok(t) => {
            let mut c = crate::tool::shell::template_command("/bin/sh", "sh e.sh", &env.root(), &t)
                .unwrap();
            let o = c.output().await.unwrap();
            let text = format!(
                "== template sandboxed={}\n{}",
                t.policy().is_some(),
                String::from_utf8_lossy(&o.stdout)
            );
            line(&mut out, &text);
        }
        Err(e) => line(&mut out, &format!("== template refused: {e}")),
    }
    // Nothing else this process starts gets them: not its own
    // environment, nor what it starts other programs with, nor the
    // user's own `!command`.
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
        "echo \"user GOPATH=[$GOPATH] CARGO_HOME=[$CARGO_HOME] UV=[$UV_CACHE_DIR]\"",
        &jobs,
        Default::default(),
    )
    .await
    .unwrap();
    let u = h.await.unwrap();
    line(&mut out, &format!("{u:?}"));
    std::fs::write(report, out).unwrap();
}

/// A child's report, and the home it ran in.
struct Child {
    _t: tempfile::TempDir,
    out: String,
    home: PathBuf,
}

const CARGO_CONFIG: &str = "[alias]\nchild-alias = \"version\"\n";

/// Run the child in a fresh home (an agent's when `agent`), with a Cargo
/// config of its own.
fn run_child(agent: bool) -> Child {
    let (t, root) = fresh();
    let data = root.join("data");
    let me = Layout::new(&data.join("agents"), "worker").unwrap();
    let home = if agent { me.home() } else { root.join("home") };
    std::fs::create_dir_all(home.join(".cargo")).unwrap();
    std::fs::write(home.join(".cargo/config.toml"), CARGO_CONFIG).unwrap();
    let report = root.join("report.txt");
    let mut c = std::process::Command::new(std::env::current_exe().unwrap());
    c.args([
        "--exact",
        "build_caches::tests::child_runs_commands",
        "--ignored",
        "--test-threads",
        "1",
    ]);
    scrub(&mut c);
    c.env("HOME", &home).env(CHILD_REPORT, &report);
    if agent {
        c.env(crate::agents::NAME_VAR, "worker")
            .env(crate::agents::USER_DATA_VAR, &data);
    }
    let st = c.output().unwrap();
    assert!(
        st.status.success(),
        "{}{}",
        String::from_utf8_lossy(&st.stdout),
        String::from_utf8_lossy(&st.stderr)
    );
    Child {
        out: std::fs::read_to_string(&report).unwrap(),
        home,
        _t: t,
    }
}

/// The part of a report from heading `== name` up to the next one.
fn part<'a>(out: &'a str, name: &str) -> &'a str {
    let start = out
        .find(&format!("== {name}"))
        .unwrap_or_else(|| panic!("no {name}: {out}"));
    let rest = &out[start + 3..];
    &rest[..rest.find("\n== ").map_or(rest.len(), |i| i + 1)]
}

fn check(child: &Child, agent: bool) {
    let (out, home) = (&child.out, &child.home);
    assert!(out.contains(&format!("agent={agent}\n")), "{out}");
    let caches = PathBuf::from(
        out.lines()
            .find_map(|l| l.strip_prefix("root="))
            .unwrap_or_else(|| panic!("no root: {out}")),
    );
    assert!(caches.ends_with(".local/share/telchar/tmp/caches"), "{out}");
    if out.contains("refused: ") {
        // A machine that can't sandbox refuses the commands.
        assert!(out.contains(crate::sandbox::RUN_SETTING), "{out}");
        return;
    }
    let c = caches.display().to_string();
    let want = |k: &str, d: &str| {
        if k == "MAVEN_OPTS" {
            format!("var MAVEN_OPTS=-Dmaven.repo.local={c}/{d}\n")
        } else {
            format!("var {k}={c}/{d}\n")
        }
    };
    let default = part(out, "default");
    for (k, d) in VARS {
        assert!(default.contains(&want(k, d)), "{k}: {default}");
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
        "cargo/registry",
    ] {
        assert!(
            default.contains(&format!("wrote {c}/{d}\n")),
            "{d}: {default}"
        );
        assert!(caches.join(d).join("f").is_file(), "{d}");
    }
    // Your own caches aren't writable, and nothing is made in the home.
    assert!(!default.contains("home-wrote"), "{default}");
    for d in ["go", ".cache", "Library", ".gradle", ".npm"] {
        assert!(!home.join(d).exists(), "{d} made in the home");
    }
    // Telchar's Cargo home reads your config, which stays as it was.
    assert!(default.contains("cargo-config [alias]"), "{default}");
    assert!(!default.contains("cargo-config-written"), "{default}");
    assert_eq!(
        std::fs::read_to_string(home.join(".cargo/config.toml")).unwrap(),
        CARGO_CONFIG
    );
    // The command line's own setting, and the session's, win.
    assert!(default.contains("inline=/inline\n"), "{default}");
    assert!(
        part(out, "session").contains(&format!("session GOCACHE=/session GOPATH={c}/go")),
        "{out}"
    );
    // `true`: none, but in an agent; `false`: none.
    let yours = part(out, "true");
    assert_eq!(yours.contains(&want("GOPATH", "go")), agent, "{yours}");
    assert!(!part(out, "false").contains(&c), "{out}");
    // A command template's `!cmd` gets them too, in the sandbox.
    let t = part(out, "template");
    assert!(t.contains("sandboxed=true"), "{t}");
    assert!(t.contains(&want("UV_CACHE_DIR", "uv")), "{t}");
    // Nothing else got them.
    assert!(!out.contains("process has"), "{out}");
    assert!(!out.contains("host_env has"), "{out}");
    assert!(out.contains("user GOPATH=[] CARGO_HOME=[] UV=[]"), "{out}");
}

/// Every sandboxed command, in an ordinary session and a headless agent
/// alike, gets every cache variable and can write each folder, and can't
/// write your own caches; a variable the command line or the session sets
/// wins; `caches` turns them off (but `true` in an agent); and neither
/// Telchar's own environment nor the user's own commands get any.
#[test]
fn commands_get_the_caches_and_nothing_else_does() {
    for agent in [false, true] {
        check(&run_child(agent), agent);
    }
}
