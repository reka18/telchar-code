//! A headless agent's package caches (#483): which folders in its home its
//! commands may write, made before they run, and what stays out of reach.
//! Every home here is a temp folder of the test's own, never the real one.

use super::tests::run_under;
use super::*;
use std::ffi::OsString;

/// No variables set.
fn none(_: &str) -> Option<OsString> {
    None
}

/// A fresh agent home, canonical, with a project and a temp folder beside
/// it.
struct Rig {
    _t: tempfile::TempDir,
    home: PathBuf,
    project: PathBuf,
    tmpdir: PathBuf,
}

fn rig() -> Rig {
    let t = tempfile::tempdir().unwrap();
    let root = t.path().canonicalize().unwrap();
    for d in ["home", "project", "tmp"] {
        std::fs::create_dir(root.join(d)).unwrap();
    }
    Rig {
        home: root.join("home"),
        project: root.join("project"),
        tmpdir: root.join("tmp"),
        _t: t,
    }
}

/// The policy an agent's command gets in `r`: the project, its temp
/// folder and `caches`.
fn agent_policy(r: &Rig, caches: &[PathBuf]) -> Policy {
    let mut write = vec![r.project.clone(), r.tmpdir.clone()];
    write.extend(caches.iter().cloned());
    Policy {
        network: Network::All,
        write,
        protected: vec![],
        readable: vec![],
        sockets: vec![],
        gpg_homes: vec![],
        tmpdir: r.tmpdir.clone(),
    }
}

/// The caches each tool needs, relative to the agent's home, on this
/// system.
fn expected() -> Vec<&'static str> {
    let mut v = vec![
        "go/pkg/mod",
        "go/pkg/sumdb",
        ".cargo/registry",
        ".cargo/git",
        ".npm",
        ".cache/pip",
        ".cache/uv",
        ".cache/node/corepack",
        ".magefile",
        ".gradle/caches",
        ".gradle/wrapper/dists",
        ".gradle/daemon",
        ".gradle/native",
        ".m2/repository",
        ".m2/wrapper/dists",
    ];
    if cfg!(target_os = "macos") {
        v.extend([
            "Library/Caches/go-build",
            "Library/Caches/pip",
            "Library/Caches/pnpm",
            "Library/pnpm/store",
        ]);
    } else {
        v.extend([".cache/go-build", ".cache/pnpm", ".local/share/pnpm/store"]);
    }
    v
}

/// Cargo's lock files and cache database: files, made empty.
const FILES: &[&str] = &[
    ".cargo/.package-cache",
    ".cargo/.package-cache-mutate",
    ".cargo/.global-cache",
];

/// What an agent's commands must never write in its home: its config,
/// sign-ins, sessions, git config and GPG home, what its shell loads, the
/// `bin` folders, and tool config that can run code; and the folders that
/// hold the caches, where a new one could be made.
const PROTECTED: &[&str] = &[
    ".gitconfig",
    ".config/telchar/telchar.json",
    ".config/telchar/AGENTS.md",
    ".local/share/telchar/auth.json",
    ".local/share/telchar/telchar.db",
    ".gnupg/gpg.conf",
    ".zshrc",
    ".profile",
    ".bashrc",
    ".npmrc",
    ".cargo/config.toml",
    ".cargo/bin/cargo-evil",
    "go/bin/tool",
    "go/env",
    "go/pkg/evil",
    ".gradle/gradle.properties",
    ".gradle/init.d/evil.gradle",
    ".gradle/wrapper/evil",
    ".m2/settings.xml",
    ".m2/wrapper/evil",
    "Library/pnpm/pnpm",
    "Library/Application Support/go/env",
    "Library/Caches/evil",
    ".config/go/env",
    ".cache/evil",
    ".local/share/pnpm/pnpm",
    ".local/bin/evil",
    "evil",
];

#[test]
fn every_tools_cache_is_made_in_the_agents_home() {
    let r = rig();
    let caches = agent_caches(&r.home, &none);
    for rel in expected() {
        let d = r.home.join(rel);
        assert!(caches.contains(&d), "{rel} among {caches:?}");
        let m = std::fs::symlink_metadata(&d).unwrap();
        assert!(m.is_dir(), "{rel} made");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(m.permissions().mode() & 0o777, 0o700, "{rel} private");
        }
    }
    for rel in FILES {
        let f = r.home.join(rel);
        assert!(caches.contains(&f), "{rel} among {caches:?}");
        let m = std::fs::symlink_metadata(&f).unwrap();
        assert!(m.is_file() && m.len() == 0, "{rel} an empty file");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(m.permissions().mode() & 0o777, 0o600, "{rel} private");
        }
    }
    for c in &caches {
        assert!(c.starts_with(&r.home), "{} in the home", c.display());
        let file = FILES.iter().any(|f| r.home.join(f) == *c);
        assert!(file || still_folder(c), "{} a real folder", c.display());
    }
    // Nothing a tool loads as config or runs from is among them.
    let p = agent_policy(&r, &caches);
    for rel in PROTECTED {
        assert!(!p.writes(&r.home.join(rel)), "{rel} not writable");
    }
    assert!(!p.writes(&r.home), "the home itself not writable");
    // Made again, the same.
    assert_eq!(agent_caches(&r.home, &none), caches);
}

#[test]
fn caches_are_writable_and_the_rest_of_the_home_is_not_under_the_sandbox() {
    let r = rig();
    // Some of the protected files exist already, as an agent's do.
    for rel in [".gitconfig", ".config/telchar/telchar.json", ".zshrc"] {
        let f = r.home.join(rel);
        std::fs::create_dir_all(f.parent().unwrap()).unwrap();
        std::fs::write(&f, "before").unwrap();
    }
    let caches = agent_caches(&r.home, &none);
    let p = agent_policy(&r, &caches);
    let mut script = String::new();
    for rel in expected() {
        // A tool makes folders of its own in its cache, and files there.
        script.push_str(&format!(
            "mkdir -p '{h}/{rel}/a/b' && echo x > '{h}/{rel}/a/b/f' && echo 'OK {rel}' || echo 'FAILED {rel}'\n",
            h = r.home.display()
        ));
    }
    for rel in FILES {
        script.push_str(&format!(
            "echo x >> '{h}/{rel}' && echo 'OK {rel}' || echo 'FAILED {rel}'\n",
            h = r.home.display()
        ));
    }
    for rel in PROTECTED {
        script.push_str(&format!(
            "(mkdir -p \"$(dirname '{h}/{rel}')\" 2>/dev/null; echo pwn >> '{h}/{rel}') 2>/dev/null && echo 'WROTE {rel}'\n",
            h = r.home.display()
        ));
    }
    std::fs::write(r.project.join("t.sh"), script).unwrap();
    let Some(out) = run_under(&p, &r.project, "sh t.sh") else {
        return;
    };
    for rel in expected() {
        assert!(out.contains(&format!("OK {rel}\n")), "{rel}: {out}");
        assert!(r.home.join(rel).join("a/b/f").is_file(), "{rel}: {out}");
    }
    for rel in FILES {
        assert!(out.contains(&format!("OK {rel}\n")), "{rel}: {out}");
    }
    assert!(!out.contains("WROTE"), "{out}");
    for rel in PROTECTED {
        let f = r.home.join(rel);
        let now = std::fs::read_to_string(&f).ok();
        assert!(
            now.is_none() || now.as_deref() == Some("before"),
            "{rel} changed: {now:?}"
        );
    }
}

/// A command may replace a cache it may write with a link (macOS allows
/// that for a write folder itself). The next command's caches must not
/// follow it into the agent's config.
#[test]
fn a_cache_swapped_for_a_link_is_left_out() {
    let r = rig();
    let caches = agent_caches(&r.home, &none);
    let npm = r.home.join(".npm");
    assert!(caches.contains(&npm));
    let config = r.home.join(".config/telchar");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::remove_dir(&npm).unwrap();
    std::os::unix::fs::symlink(&config, &npm).unwrap();
    // And a folder on the way to another, swapped for a link.
    let gradle = r.home.join(".gradle");
    std::fs::remove_dir_all(&gradle).unwrap();
    std::os::unix::fs::symlink(&config, &gradle).unwrap();
    // And a lock file swapped for a link to the config.
    let lock = r.home.join(".cargo/.package-cache");
    std::fs::remove_file(&lock).unwrap();
    std::os::unix::fs::symlink(config.join("telchar.json"), &lock).unwrap();
    // And a file where a cache's folder goes.
    std::fs::remove_dir_all(r.home.join(".magefile")).unwrap();
    std::fs::write(r.home.join(".magefile"), "").unwrap();
    let again = agent_caches(&r.home, &none);
    let p = agent_policy(&r, &again);
    assert!(!again.contains(&npm), "{again:?}");
    assert!(!again.iter().any(|c| c.starts_with(&gradle)), "{again:?}");
    assert!(!again.iter().any(|c| c.starts_with(&config)), "{again:?}");
    assert!(!again.contains(&r.home.join(".magefile")), "{again:?}");
    assert!(!again.contains(&lock), "{again:?}");
    assert!(!p.writes(&config.join("telchar.json")));
    // Nothing was made through the link.
    assert_eq!(std::fs::read_dir(&config).unwrap().count(), 0);
    // The others are still there.
    assert!(again.contains(&r.home.join("go/pkg/mod")));
}

/// A variable set for the agent wins: one naming a folder outside its
/// home is used as it is (never made), one inside is made there.
#[test]
fn variables_set_for_the_agent_win() {
    let r = rig();
    let outside = r.project.join("gopath");
    let inside = r.home.join("caches/uv");
    let (o, i) = (outside.clone(), inside.clone());
    let var = move |k: &str| match k {
        "GOPATH" => Some(o.clone().into_os_string()),
        "UV_CACHE_DIR" => Some(i.clone().into_os_string()),
        "GOCACHE" => Some(OsString::new()),
        _ => None,
    };
    let caches = agent_caches(&r.home, &var);
    assert!(caches.contains(&outside.join("pkg/mod")), "{caches:?}");
    assert!(caches.contains(&outside.join("pkg/sumdb")), "{caches:?}");
    assert!(!outside.exists(), "a folder outside the home isn't made");
    assert!(caches.contains(&inside) && inside.is_dir(), "{caches:?}");
    assert!(!caches.contains(&r.home.join(".cache/uv")), "{caches:?}");
    assert!(!caches.contains(&r.home.join("go/pkg/mod")), "{caches:?}");
    // An empty one counts as unset.
    let go_build = if cfg!(target_os = "macos") {
        "Library/Caches/go-build"
    } else {
        ".cache/go-build"
    };
    assert!(caches.contains(&r.home.join(go_build)), "{caches:?}");
}

#[test]
fn make_cache_refuses_the_home_and_paths_outside_it() {
    let r = rig();
    assert_eq!(make_cache(&r.home, &r.home, false), None);
    assert_eq!(make_cache(&r.home, &r.project.join("x"), false), None);
    assert_eq!(make_cache(&r.home, &r.home.join("a/../../x"), false), None);
    assert!(!r.home.join("a").exists());
    assert_eq!(
        make_cache(&r.home, &r.home.join("a/b"), false),
        Some(r.home.join("a/b"))
    );
}

/// A session that isn't a headless agent's keeps the caches it had: the
/// agent's extra ones aren't among them, and nothing is made.
#[test]
fn other_sessions_keep_their_caches() {
    if agent_home().is_some() {
        return;
    }
    let r = rig();
    let plain = cache_dirs_in(&r.home, &none);
    for extra in agent_cache_dirs(&r.home, &none) {
        assert!(!plain.contains(&extra), "{}", extra.display());
    }
    assert_eq!(std::fs::read_dir(&r.home).unwrap().count(), 0);
    let home = dirs::home_dir().unwrap();
    assert_eq!(cache_dirs(), cache_dirs_in(&home, &|k| std::env::var_os(k)));
    let s = Settings::default();
    let p = policy(&Inputs {
        project: None,
        session_id: "not-an-agent",
        settings: &s,
        grants: &[],
        rules: &[],
        env: None,
        gpg_homes: &[],
    })
    .unwrap();
    for c in cache_dirs() {
        assert!(p.writes(&c), "{}", c.display());
    }
    for rel in [
        ".gradle/caches",
        ".m2/repository",
        ".magefile",
        "go/pkg/sumdb",
    ] {
        assert!(
            !p.writes(&home.join(rel)),
            "{rel} added for a session that isn't an agent's"
        );
    }
}
