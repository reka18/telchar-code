//! Where sandboxed commands keep package caches (D129): the folders
//! Telchar makes, whatever a command left in their place; the variables
//! commands get and the ones you set; the one question a Cargo download
//! gets; and, in child processes run with a home of their own (an
//! ordinary session's, and a headless agent's), that the `shell` tool,
//! command templates and the user's own commands get exactly what they
//! should. Every home here is a temp folder, never the real one.

use super::*;
use crate::agents::Layout;
use crate::sandbox::{Caches, Settings};
use std::collections::BTreeMap;

fn fresh() -> (tempfile::TempDir, PathBuf) {
    let t = tempfile::tempdir().unwrap();
    let p = t.path().canonicalize().unwrap();
    (t, p)
}

/// An environment of these variables only.
fn env_of(vars: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
    let m: BTreeMap<String, String> = vars
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    move |k: &str| m.get(k).cloned()
}

fn vars_of(v: Vec<(String, String)>) -> BTreeMap<String, String> {
    v.into_iter().collect()
}

/// Everything under `p`, as relative paths.
fn listing(p: &Path) -> Vec<String> {
    let mut out = Vec::new();
    fn walk(base: &Path, p: &Path, out: &mut Vec<String>) {
        if let Ok(es) = std::fs::read_dir(p) {
            for e in es.flatten() {
                let q = e.path();
                out.push(q.strip_prefix(base).unwrap().display().to_string());
                if e.file_type().is_ok_and(|t| t.is_dir()) {
                    walk(base, &q, out);
                }
            }
        }
    }
    walk(p, p, &mut out);
    out.sort();
    out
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
    assert_eq!(root_for(&unset), Some(root()));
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
fn prepare_makes_the_folders_private_and_nothing_else() {
    let (_t, base) = fresh();
    let root = base.join("caches");
    let ready = prepare(&root);
    assert_eq!(ready.len(), dirs().len(), "{ready:?}");
    for d in &ready {
        assert!(d.starts_with(&root));
        let m = std::fs::symlink_metadata(d).unwrap();
        assert!(m.is_dir());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(m.permissions().mode() & 0o777, 0o700);
        }
    }
    // Nothing in them: the tools fill them.
    for d in &ready {
        assert_eq!(std::fs::read_dir(d).unwrap().count(), 0);
    }
    // Again, the same, and what a tool put there is left alone.
    std::fs::write(root.join("npm/f"), "x").unwrap();
    assert_eq!(prepare(&root), ready);
    assert_eq!(std::fs::read_to_string(root.join("npm/f")).unwrap(), "x");
    // No data folder yet: made as Telchar makes it.
    let gone = base.join("missing/caches");
    assert_eq!(prepare(&gone).len(), dirs().len());
}

/// Whatever is in the place of the caches' folder or a tool's folder,
/// Telchar changes and removes nothing, inside or outside, and leaves it
/// out.
#[test]
fn prepare_leaves_out_whatever_is_in_their_place() {
    let (_t, base) = fresh();
    let outside = base.join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(outside.join("keep"), "keep").unwrap();
    // The caches' folder itself.
    for (name, kind) in [("a", 0), ("b", 1), ("c", 2)] {
        let root = base.join(format!("caches-{name}"));
        match kind {
            0 => std::os::unix::fs::symlink(&outside, &root).unwrap(),
            1 => std::os::unix::fs::symlink(base.join("nowhere"), &root).unwrap(),
            _ => std::fs::write(&root, "f").unwrap(),
        }
        assert!(prepare(&root).is_empty(), "{name}");
        assert!(!base.join("nowhere").exists(), "{name}: made elsewhere");
        let vars = command_vars(Some(&root), &env_of(&[("GOENV", "off")]), Some(&base));
        assert!(vars.is_empty(), "{name}: {vars:?}");
    }
    // A tool's folder, likewise: that one is left out, the rest stay.
    let root = base.join("caches");
    prepare(&root);
    std::fs::remove_dir(root.join("npm")).unwrap();
    std::os::unix::fs::symlink(&outside, root.join("npm")).unwrap();
    std::fs::remove_dir(root.join("uv")).unwrap();
    std::os::unix::fs::symlink(base.join("nowhere-uv"), root.join("uv")).unwrap();
    std::fs::remove_dir(root.join("pip")).unwrap();
    std::fs::write(root.join("pip"), "f").unwrap();
    let ready = prepare(&root);
    for d in ["npm", "uv", "pip"] {
        assert!(!ready.contains(&root.join(d)), "{d}: {ready:?}");
    }
    assert!(ready.contains(&root.join("go")));
    let vars = vars_of(command_vars(
        Some(&root),
        &env_of(&[("GOENV", "off")]),
        Some(&base),
    ));
    for k in ["npm_config_cache", "UV_CACHE_DIR", "PIP_CACHE_DIR"] {
        assert!(!vars.contains_key(k), "{k}: {vars:?}");
    }
    assert!(vars.contains_key("GOCACHE"));
    // Nothing changed outside, nothing made elsewhere, and the
    // things in their place are as they were.
    assert_eq!(listing(&outside), vec!["keep".to_string()]);
    assert!(!base.join("nowhere-uv").exists());
    assert_eq!(std::fs::read_to_string(root.join("pip")).unwrap(), "f");
    assert!(std::fs::symlink_metadata(root.join("npm"))
        .unwrap()
        .file_type()
        .is_symlink());
    // A caches' folder others can write isn't one.
    let shared = base.join("shared/caches");
    std::fs::create_dir_all(&shared).unwrap();
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&shared, std::fs::Permissions::from_mode(0o777)).unwrap();
    }
    assert!(prepare(&shared).is_empty());
}

/// Many sessions starting at once make the folders once, and all see
/// them.
#[test]
fn parallel_starts_agree() {
    let (_t, base) = fresh();
    let root = base.join("caches");
    let handles: Vec<_> = (0..8)
        .map(|_| {
            let r = root.clone();
            std::thread::spawn(move || prepare(&r))
        })
        .collect();
    let results: Vec<Vec<PathBuf>> = handles.into_iter().map(|h| h.join().unwrap()).collect();
    for r in &results {
        assert_eq!(r.len(), dirs().len(), "{r:?}");
        assert_eq!(r, &results[0]);
    }
}

#[test]
fn every_variable_points_into_the_caches_folder() {
    let (_t, base) = fresh();
    let root = base.join("caches");
    let home = base.join("home");
    // Never the developer's own `go env -w` settings.
    let none = env_of(&[("GOENV", "off")]);
    let vars = vars_of(command_vars(Some(&root), &none, Some(&home)));
    let r = root.display().to_string();
    for (k, v) in [
        ("GOPATH", "go"),
        ("GOMODCACHE", "go/pkg/mod"),
        ("GOCACHE", "go-build"),
        ("MAGEFILE_CACHE", "mage"),
        ("npm_config_cache", "npm"),
        ("COREPACK_HOME", "corepack"),
        ("pnpm_config_store_dir", "pnpm-store"),
        ("pnpm_config_cache_dir", "pnpm"),
        ("PIP_CACHE_DIR", "pip"),
        ("UV_CACHE_DIR", "uv"),
    ] {
        assert_eq!(vars[k], format!("{r}/{v}"), "{k}");
    }
    assert_eq!(vars["MAVEN_OPTS"], format!("-Dmaven.repo.local={r}/maven"));
    // `go install` goes where it went before: `~/go/bin`.
    assert_eq!(vars["GOBIN"], home.join("go/bin").display().to_string());
    // Cargo and Gradle stay where they are.
    for k in ["CARGO_HOME", "GRADLE_USER_HOME", "HOME", "XDG_CACHE_HOME"] {
        assert!(!vars.contains_key(k), "{k}");
    }
    // npm warns about pnpm's settings in its own variables.
    assert!(!vars
        .keys()
        .any(|k| k.starts_with("npm_config_") && k != "npm_config_cache"));
    assert_eq!(vars.len(), TOOLS.len() + 1, "{vars:?}");
    // `caches` set (no folder), or no home: none.
    assert!(command_vars(None, &none, Some(&home)).is_empty());
    assert!(command_vars(Some(&root), &none, None).is_empty());
    // Java splits MAVEN_OPTS at spaces: none for a folder with one.
    let spaced = base.join("a b");
    std::fs::create_dir_all(&spaced).unwrap();
    let vars = vars_of(command_vars(
        Some(&spaced.join("caches")),
        &none,
        Some(&home),
    ));
    assert!(!vars.contains_key("MAVEN_OPTS") && vars.contains_key("GOPATH"));
}

/// High 5: a variable you set wins and its folder stays writable; one
/// written out as the default counts as unset; `GOMODCACHE` can't slip
/// past `GOPATH`; `GOBIN` is yours.
#[test]
fn variables_you_set() {
    let (_t, base) = fresh();
    let root = base.join("caches");
    let home = base.join("home");
    let h = |p: &str| home.join(p).display().to_string();
    let r = |p: &str| root.join(p).display().to_string();
    let run = |vars: &[(&str, &str)]| {
        let mut vars = vars.to_vec();
        if !vars.iter().any(|(k, _)| *k == "GOENV") {
            vars.push(("GOENV", "off"));
        }
        let get = env_of(&vars);
        (
            vars_of(command_vars(Some(&root), &get, Some(&home))),
            your_dirs(&get, &home),
        )
    };
    // The defaults written out: Telchar's folder, nothing of yours.
    let (v, y) = run(&[
        ("GOPATH", &h("go")),
        (
            "GOCACHE",
            &h(if cfg!(target_os = "macos") {
                "Library/Caches/go-build"
            } else {
                ".cache/go-build"
            }),
        ),
        ("npm_config_cache", &h(".npm")),
        ("UV_CACHE_DIR", &h(".cache/uv")),
        ("GOMODCACHE", &h("go/pkg/mod")),
    ]);
    assert_eq!(v["GOPATH"], r("go"));
    assert_eq!(v["GOMODCACHE"], r("go/pkg/mod"));
    assert_eq!(v["GOCACHE"], r("go-build"));
    assert_eq!(v["npm_config_cache"], r("npm"));
    assert_eq!(v["UV_CACHE_DIR"], r("uv"));
    assert!(y.is_empty(), "{y:?}");
    // Your own GOPATH: neither GOPATH nor GOMODCACHE is set, its caches
    // stay writable, and `go install` goes to its own `bin`.
    let (v, y) = run(&[("GOPATH", "/opt/go")]);
    for k in ["GOPATH", "GOMODCACHE", "GOBIN"] {
        assert!(!v.contains_key(k), "{k}: {v:?}");
    }
    // As before D129: its module cache, not its checksum database.
    assert_eq!(y, vec![PathBuf::from("/opt/go/pkg/mod")]);
    // Your own GOMODCACHE: kept and writable; GOPATH is still Telchar's.
    let (v, y) = run(&[("GOMODCACHE", "/opt/mod")]);
    assert!(!v.contains_key("GOMODCACHE"));
    assert_eq!(v["GOPATH"], r("go"));
    assert_eq!(y, vec![PathBuf::from("/opt/mod")]);
    // Others: npm (in either case), pnpm 10's name, uv, mage.
    let (v, y) = run(&[
        ("NPM_CONFIG_CACHE", "/c/npm"),
        ("npm_config_store_dir", "/c/pnpm"),
        ("UV_CACHE_DIR", "/c/uv"),
        ("MAGEFILE_CACHE", "/c/mage"),
    ]);
    for k in [
        "npm_config_cache",
        "pnpm_config_store_dir",
        "UV_CACHE_DIR",
        "MAGEFILE_CACHE",
    ] {
        assert!(!v.contains_key(k), "{k}: {v:?}");
    }
    // Only npm's stays writable, as before D129; pnpm's, uv's and
    // mage's are refused and offered.
    assert_eq!(y, vec![PathBuf::from("/c/npm")]);
    // Your MAVEN_OPTS gets the local repository added.
    let (v, _) = run(&[("MAVEN_OPTS", "-Xmx2g")]);
    assert_eq!(
        v["MAVEN_OPTS"],
        format!("-Xmx2g -Dmaven.repo.local={}", r("maven"))
    );
    let (v, _) = run(&[("MAVEN_OPTS", "-Dmaven.repo.local=/m -Xmx2g")]);
    assert!(!v.contains_key("MAVEN_OPTS"));
    // A relative one is yours, but no folder of it becomes writable.
    let (v, y) = run(&[("PIP_CACHE_DIR", "rel/pip")]);
    assert!(!v.contains_key("PIP_CACHE_DIR"));
    assert!(y.is_empty());
    // Your GOBIN, in your environment or `go env -w`, wins.
    let (v, _) = run(&[("GOBIN", "/opt/bin")]);
    assert!(!v.contains_key("GOBIN") && v.contains_key("GOPATH"));
    let goenv = base.join("goenv");
    std::fs::write(&goenv, "GOBIN=/env/bin\n").unwrap();
    let g = goenv.display().to_string();
    let (v, _) = run(&[("GOENV", &g)]);
    assert!(!v.contains_key("GOBIN"), "{v:?}");
    // `go env -w GOPATH=…`: `go install` goes to its `bin`, and its
    // GOMODCACHE can't take the module cache elsewhere.
    std::fs::write(&goenv, "GOPATH=/env/go\nGOMODCACHE=/env/mod\n").unwrap();
    let (v, y) = run(&[("GOENV", &g)]);
    assert_eq!(v["GOBIN"], "/env/go/bin");
    assert_eq!(v["GOMODCACHE"], r("go/pkg/mod"));
    assert!(y.is_empty());
    let (v, _) = run(&[("GOENV", "off")]);
    assert_eq!(v["GOBIN"], h("go/bin"));
}

/// Your own cache folders become writable, but never one too broad,
/// protected, or holding something protected.
#[test]
fn your_folders_are_never_too_broad_or_protected() {
    let home = dirs::home_dir().unwrap();
    let (_t, base) = fresh();
    let mine = base.join("gocache");
    let ssh = home.join(".ssh");
    let env: BTreeMap<String, String> = [
        ("GOCACHE", mine.display().to_string()),
        ("PIP_CACHE_DIR", home.display().to_string()),
        ("UV_CACHE_DIR", "/".to_string()),
        ("MAGEFILE_CACHE", ssh.join("mage").display().to_string()),
        ("npm_config_cache", base.display().to_string()),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_string(), v))
    .collect();
    let protected = vec![
        crate::sandbox::canonical(&ssh).display().to_string(),
        base.join("secret").display().to_string(),
    ];
    let got = crate::sandbox::your_cache_dirs(Some(&env), &protected);
    if crate::build_caches::in_agent() {
        return;
    }
    assert_eq!(got, vec![crate::sandbox::canonical(&mine)], "{got:?}");
}

/// A build that has to download into Cargo's caches gets one question,
/// for its `registry` and `git` folders both (never Cargo's whole home),
/// made when missing; with the answer it runs again and works. One with
/// nothing to download gets none. A `CARGO_HOME` you set asks the same.
#[tokio::test(flavor = "multi_thread")]
async fn a_cargo_download_asks_once_for_its_caches() {
    use crate::permission::{Effect, Rule};
    if crate::sandbox::support() != crate::sandbox::Support::Yes {
        return;
    }
    let (_t, base) = fresh();
    let cargo = base.join("cargo");
    std::fs::create_dir_all(&cargo).unwrap();
    std::fs::write(cargo.join("config.toml"), "").unwrap();
    let (env, rec) = crate::tool::testing::Env::recording(vec![Rule::new("*", "*", Effect::Allow)]);
    let ctx = env.ctx();
    let mut senv: BTreeMap<String, String> = std::env::vars().collect();
    senv.insert("CARGO_HOME".into(), cargo.display().to_string());
    ctx.jobs.as_ref().unwrap().set_environment(Some(senv));
    // Cargo's own steps, played by a script: the index, the download,
    // a git checkout; and its lock file, which it goes on without.
    std::fs::write(
        env.root().join("fetch.sh"),
        r#"{ echo x > "$CARGO_HOME/.package-cache"; } 2>/dev/null
mkdir -p "$CARGO_HOME/registry/index/i/.cache" 2>/dev/null && echo x > "$CARGO_HOME/registry/index/i/.cache/c" || { echo "error: failed to write cache, path: $CARGO_HOME/registry/index/i/.cache/c, error: Operation not permitted (os error 1)"; exit 101; }
mkdir -p "$CARGO_HOME/registry/cache/i" && echo x > "$CARGO_HOME/registry/cache/i/c.crate" || exit 101
mkdir -p "$CARGO_HOME/git/db/r" && echo x > "$CARGO_HOME/git/db/r/HEAD" || exit 101
echo fetched
"#,
    )
    .unwrap();
    let o = crate::tool::shell::run(&ctx, &serde_json::json!({"command": "sh fetch.sh"}))
        .await
        .unwrap()
        .content;
    let asked: Vec<(String, Vec<String>)> = rec
        .requests()
        .into_iter()
        .filter(|(a, _)| a == "external_directory")
        .collect();
    assert_eq!(asked.len(), 1, "{asked:?}\n{o}");
    assert_eq!(
        asked[0].1,
        vec![
            format!("{}/registry/*", cargo.display()),
            format!("{}/git/*", cargo.display())
        ]
    );
    assert!(o.contains("fetched"), "{o}");
    assert!(o.contains(&format!(
        "Writing to {}/registry and {}/git was allowed",
        cargo.display(),
        cargo.display()
    )));
    assert!(cargo.join("registry/cache/i/c.crate").is_file());
    assert!(cargo.join("git/db/r/HEAD").is_file());
    // Its config and lock file weren't writable.
    assert_eq!(
        std::fs::read_to_string(cargo.join("config.toml")).unwrap(),
        ""
    );
    assert!(!cargo.join(".package-cache").exists());
    // Nothing to download: no question.
    let before = rec.requests().len();
    std::fs::write(
        env.root().join("build.sh"),
        "ls \"$CARGO_HOME/registry\" >/dev/null && echo built\n",
    )
    .unwrap();
    let o = crate::tool::shell::run(&ctx, &serde_json::json!({"command": "sh build.sh"}))
        .await
        .unwrap()
        .content;
    assert!(o.contains("built"), "{o}");
    assert_eq!(rec.requests().len(), before);
}

#[test]
fn only_cargos_caches_are_offered_together() {
    let (_t, base) = fresh();
    let cargo = base.join("cargo");
    std::fs::create_dir_all(&cargo).unwrap();
    let env: BTreeMap<String, String> =
        [("CARGO_HOME".to_string(), cargo.display().to_string())].into();
    let both = vec![cargo.join("registry"), cargo.join("git")];
    for p in [
        "registry/index/x/.cache/a",
        "registry/cache/x/a.crate",
        "git/checkouts/r",
        ".package-cache",
        ".global-cache",
    ] {
        assert_eq!(
            crate::sandbox::offer_folders(&cargo.join(p), &cargo, Some(&env), true),
            both,
            "{p}"
        );
    }
    // Its config, its `bin`, or anything else: the folder as always.
    for p in ["config.toml", "bin/tool", "credentials.toml"] {
        assert_eq!(
            crate::sandbox::offer_folders(&cargo.join(p), &cargo, Some(&env), true),
            vec![cargo.clone()],
            "{p}"
        );
    }
    let other = base.join("other/f");
    assert_eq!(
        crate::sandbox::offer_folders(&other, &base, Some(&env), true),
        vec![base.clone()]
    );
    // The folders are made when missing, and only there.
    // Not a path Cargo's own error named as one it was writing (a panic's
    // location in its sources, say): the folder as always.
    assert_eq!(
        crate::sandbox::offer_folders(
            &cargo.join("registry/src/x/lib.rs"),
            &cargo,
            Some(&env),
            false
        ),
        vec![cargo.clone()]
    );
    assert_eq!(crate::sandbox::make_offered(&both), both);
    assert!(both.iter().all(|d| d.is_dir()));
    // No Cargo home yet: it's made too, in a real folder of this user's.
    let fresh_home = base.join("fresh/.cargo");
    std::fs::create_dir_all(base.join("fresh")).unwrap();
    let pair = vec![fresh_home.join("registry"), fresh_home.join("git")];
    assert_eq!(crate::sandbox::make_offered(&pair), pair);
    // But never two folders up.
    let deep = base.join("none/.cargo/registry");
    assert!(crate::sandbox::make_offered(&[deep]).is_empty());
    assert!(!base.join("none").exists());
    let other = base.join("other");
    std::os::unix::fs::symlink(base.join("elsewhere"), &other).unwrap();
    assert!(crate::sandbox::make_offered(&[other.join("registry")]).is_empty());
    assert!(!base.join("elsewhere").exists());
}

// ---------- the real wiring, in child processes ----------

/// Set in the child: the file its report goes to, and a folder outside.
const CHILD_REPORT: &str = "TELCHAR_TEST_BUILD_CACHES_REPORT";
const CHILD_OUTSIDE: &str = "TELCHAR_TEST_BUILD_CACHES_OUTSIDE";

/// Every variable that could point a tool elsewhere, removed from the
/// child so it starts as a fresh session does.
fn scrub(c: &mut std::process::Command) {
    for t in TOOLS {
        c.env_remove(t.var);
        c.env_remove(t.var.to_uppercase());
    }
    for k in crate::agents::REMOVED_VARS {
        c.env_remove(k);
    }
    for k in [
        "GOBIN",
        "GOENV",
        "CARGO_HOME",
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
    let outside = std::env::var(CHILD_OUTSIDE).unwrap();
    let mut out = String::new();
    let line = |out: &mut String, s: &str| {
        out.push_str(s);
        out.push('\n');
    };
    line(&mut out, &format!("agent={}", in_agent()));
    line(&mut out, &format!("root={}", root().display()));
    let (env, rec) = crate::tool::testing::Env::recording(vec![Rule::new("*", "*", Effect::Allow)]);
    rec.deny_action("external_directory");
    let ctx = env.ctx();
    let jobs = ctx.jobs.clone().unwrap();
    let mut names: Vec<&str> = TOOLS.iter().map(|t| t.var).collect();
    names.push("GOBIN");
    let mut echo = String::new();
    for k in &names {
        echo.push_str(&format!("echo \"var {k}=${{{k}}}\"\n"));
    }
    let mut script = echo.clone();
    // Each tool's folder takes a file; your own caches don't, nor
    // `go install`'s folder, nor the caches' folder itself.
    script.push_str(
        r#"for d in "$GOMODCACHE" "$GOPATH/pkg/sumdb" "$GOCACHE" "$MAGEFILE_CACHE" "$npm_config_cache" "$COREPACK_HOME" "$pnpm_config_store_dir" "$pnpm_config_cache_dir" "$PIP_CACHE_DIR" "$UV_CACHE_DIR"; do
  mkdir -p "$d" && echo x > "$d/f" && echo "wrote $d"
done
for d in "$HOME/go/pkg/mod" "$HOME/.cache/uv" "$HOME/.npm" "$HOME/.cargo/registry" "$HOME/Library/Caches/go-build" "$HOME/.cache/go-build" "$HOME/.gradle/caches" "$GOBIN" "$(dirname "$GOCACHE")/new"; do
  (mkdir -p "$d" && echo x > "$d/f") 2>/dev/null && echo "home-wrote $d"
done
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
    // A command puts something else in place of a tool's folder (where
    // the sandbox lets it): the next command gets no variable for it,
    // and nothing outside changes.
    let o = shell(
        &ctx,
        &format!(
            "rm -rf \"$npm_config_cache\" && ln -s '{outside}' \"$npm_config_cache\" && echo replaced"
        ),
    )
    .await;
    line(&mut out, &format!("== replace\n{o}"));
    let o = shell(&ctx, "sh e.sh").await;
    line(&mut out, &format!("== after\n{o}"));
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
        "echo \"user GOPATH=[$GOPATH] GOBIN=[$GOBIN] UV=[$UV_CACHE_DIR]\"",
        &jobs,
        Default::default(),
    )
    .await
    .unwrap();
    let u = h.await.unwrap();
    line(&mut out, &format!("{u:?}"));
    std::fs::write(report, out).unwrap();
}

/// A child's report, the home it ran in, and the folder outside.
struct Child {
    _t: tempfile::TempDir,
    out: String,
    home: PathBuf,
    outside: PathBuf,
}

/// Run the child in a fresh home (an agent's when `agent`).
fn run_child(agent: bool) -> Child {
    let (t, root) = fresh();
    let data = root.join("data");
    let me = Layout::new(&data.join("agents"), "worker").unwrap();
    let home = if agent { me.home() } else { root.join("home") };
    std::fs::create_dir_all(home.join(".cargo")).unwrap();
    let outside = root.join("outside");
    std::fs::create_dir_all(&outside).unwrap();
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
    c.env("HOME", &home)
        .env(CHILD_REPORT, &report)
        .env(CHILD_OUTSIDE, &outside)
        // Go's settings file, where this home's config folder has it.
        .env("GOENV", home.join("goenv-none"));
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
        outside,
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
    assert!(caches.ends_with(".local/share/telchar/caches"), "{out}");
    let caches = crate::sandbox::canonical(&caches);
    if out.contains("refused: ") {
        // A machine that can't sandbox refuses the commands.
        assert!(out.contains(crate::sandbox::RUN_SETTING), "{out}");
        return;
    }
    let c = caches.display().to_string();
    let default = part(out, "default");
    for t in TOOLS {
        let p = if t.sub.is_empty() {
            format!("{c}/{}", t.dir)
        } else {
            format!("{c}/{}/{}", t.dir, t.sub)
        };
        let want = if t.var == "MAVEN_OPTS" {
            format!("var MAVEN_OPTS=-Dmaven.repo.local={p}\n")
        } else {
            format!("var {}={p}\n", t.var)
        };
        assert!(default.contains(&want), "{}: {default}", t.var);
    }
    let gobin = format!("var GOBIN={}\n", home.join("go/bin").display());
    assert!(default.contains(&gobin), "{default}");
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
        assert!(
            default.contains(&format!("wrote {c}/{d}\n")),
            "{d}: {default}"
        );
    }
    // Your own caches, `go install`'s folder and the caches' folder
    // itself aren't writable, and nothing is made in the home.
    assert!(!default.contains("home-wrote"), "{default}");
    for d in ["go", ".cache", "Library", ".gradle", ".npm"] {
        assert!(!home.join(d).exists(), "{d} made in the home");
    }
    assert!(!home.join(".cargo/registry").exists());
    // The command line's own setting, and the session's, win.
    assert!(default.contains("inline=/inline\n"), "{default}");
    assert!(
        part(out, "session").contains(&format!("session GOCACHE=/session GOPATH={c}/go")),
        "{out}"
    );
    // `true`: none, but in an agent; `false`: none.
    let yours = part(out, "true");
    assert_eq!(
        yours.contains(&format!("var GOPATH={c}/go")),
        agent,
        "{yours}"
    );
    assert!(!part(out, "false").contains(&c), "{out}");
    // A command template's `!cmd` gets them too, in the sandbox.
    let t = part(out, "template");
    assert!(t.contains("sandboxed=true"), "{t}");
    assert!(t.contains(&format!("var UV_CACHE_DIR={c}/uv")), "{t}");
    // Something else in place of a tool's folder: no variable for it
    // after, and nothing outside changed.
    if part(out, "replace").contains("replaced") {
        let after = part(out, "after");
        assert!(after.contains("var npm_config_cache=\n"), "{after}");
        assert!(
            after.contains(&format!("var GOCACHE={c}/go-build")),
            "{after}"
        );
    }
    assert_eq!(listing(&child.outside), Vec::<String>::new());
    // Nothing else got them.
    assert!(!out.contains("process has"), "{out}");
    assert!(!out.contains("host_env has"), "{out}");
    assert!(out.contains("user GOPATH=[] GOBIN=[] UV=[]"), "{out}");
}

/// Every sandboxed command, in an ordinary session and a headless agent
/// alike, gets every cache variable and can write each folder, and can't
/// write your own caches; a variable the command line or the session sets
/// wins; `caches` turns them off (but `true` in an agent); what a command
/// leaves in a folder's place is left out; and neither Telchar's
/// own environment nor the user's own commands get any.
#[test]
fn commands_get_the_caches_and_nothing_else_does() {
    for agent in [false, true] {
        check(&run_child(agent), agent);
    }
}

/// Cargo names the path it couldn't write a line or two above the cause:
/// that path is the one refused.
#[test]
fn a_refusal_named_above_its_cause_is_read() {
    let (_t, base) = fresh();
    let cargo = base.join("cargo");
    std::fs::create_dir_all(&cargo).unwrap();
    let target = cargo.join("registry/src/x/itoa-1.0.19");
    let out = format!(
        "error: failed to download `itoa v1.0.19`\n\nCaused by:\n  failed to create directory `{}`\n\nCaused by:\n  Operation not permitted (os error 1)\n",
        target.display()
    );
    let policy = crate::sandbox::Policy {
        write: vec![base.join("project")],
        tmpdir: base.join("tmp"),
        ..Default::default()
    };
    match crate::sandbox::refused_write(&out, &base, &policy) {
        Some(crate::sandbox::Refusal::Write { path, folder }) => {
            assert_eq!(path, target);
            assert_eq!(folder, cargo);
        }
        other => panic!("{other:?}"),
    }
    // A cause with no `Caused by:` above it names nothing.
    let bare = format!(
        "failed to create directory `{}`\nOperation not permitted (os error 1)\n",
        target.display()
    );
    assert!(crate::sandbox::refused_write(&bare, &base, &policy).is_none());
}

/// Ordinary output above an OS error offers nothing it didn't before: a
/// Python traceback, a Rust panic in Cargo's sources, a cause line with
/// more than the OS error, a `failed to` line without backquotes, and a
/// path alone above `Caused by:`.
#[test]
fn ordinary_output_above_an_error_offers_nothing_new() {
    let (_t, base) = fresh();
    let lib = base.join("lib/python3/shutil.py");
    std::fs::create_dir_all(lib.parent().unwrap()).unwrap();
    std::fs::write(&lib, "").unwrap();
    let src = base.join(".cargo/registry/src/x/lib.rs");
    std::fs::create_dir_all(src.parent().unwrap()).unwrap();
    std::fs::write(&src, "").unwrap();
    let policy = crate::sandbox::Policy {
        write: vec![base.join("project")],
        tmpdir: base.join("tmp"),
        ..Default::default()
    };
    for out in [
        format!(
            "Traceback (most recent call last):\n  File \"{}\", line 10, in copy\n    os.chmod(p)\nPermissionError: [Errno 1] Operation not permitted\n",
            lib.display()
        ),
        format!(
            "thread 'main' panicked at {}:10:5:\ncalled `Result::unwrap()` on an `Err` value: Os {{ code: 1, kind: PermissionDenied, message: \"Operation not permitted\" }}\n",
            src.display()
        ),
        format!(
            "error: failed to read `{}`\n\nCaused by:\n  Operation not permitted (os error 1), and more\n",
            src.display()
        ),
        format!(
            "error: failed to read {}\n\nCaused by:\n  Operation not permitted (os error 1)\n",
            src.display()
        ),
        format!("{}\nCaused by:\n  Permission denied (os error 13)\n", lib.display()),
    ] {
        assert!(
            crate::sandbox::refused_write(&out, &base, &policy).is_none(),
            "{out}"
        );
        assert!(!crate::sandbox::cargo_was_writing(&out, &base, &src), "{out}");
    }
}
