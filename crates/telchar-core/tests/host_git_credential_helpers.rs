//! #96, with real git: a repository that sets its own
//! `credential.<url>.helper` doesn't take the user's own credential
//! helpers away from Telchar's git. `git credential fill` through the
//! hardened builder still gets the user's plain helper's answer for that
//! URL, the user's URL-scoped helper still answers only its own URL, and
//! the repository's helper never runs.
//!
//! Nothing here reads the user's own config: HOME, XDG_CONFIG_HOME and
//! git's global config point into a temporary folder. That stand-in is
//! the user's config here, so Telchar's git keeps reading it instead of
//! the tests' own (`telchar_core::git::keep_users_config`, #382).

#![cfg(unix)]

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

fn have_git() -> bool {
    Command::new("git") // git-guard: test fixture
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
}

/// A credential helper script that answers `get` with `password` and
/// logs each call to `log`.
fn helper(dir: &Path, name: &str, password: &str, log: &Path) -> PathBuf {
    let p = dir.join(name);
    telchar_test_support::write_executable(
        &p,
        format!(
            "#!/bin/sh\necho \"{name} $1\" >> '{}'\n[ \"$1\" = get ] && printf 'username=u\\npassword={password}\\n'\nexit 0\n",
            log.display()
        ),
    );
    p
}

/// `git credential fill` for `host` through the hardened builder: the
/// password it got, if any.
fn fill(repo: &Path, host: &str) -> Option<String> {
    let mut c = telchar_core::git::command(repo);
    c.args(["credential", "fill"])
        .env("GIT_TERMINAL_PROMPT", "0")
        .env_remove("GIT_ASKPASS")
        .env_remove("SSH_ASKPASS")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = c.spawn().unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(format!("protocol=https\nhost={host}\n\n").as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    if !out.status.success() {
        return None;
    }
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .find_map(|l| l.strip_prefix("password=").map(str::to_string))
}

#[test]
fn a_repositorys_url_helper_leaves_the_users_helpers_in_force() {
    if !have_git() {
        eprintln!("skipped: no git");
        return;
    }
    telchar_core::git::keep_users_config();
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path().canonicalize().unwrap();
    let home = base.join("home");
    std::fs::create_dir_all(home.join(".config")).unwrap();
    let log = base.join("calls.log");
    let mine = helper(&base, "mine", "from-mine", &log);
    let scoped = helper(&base, "scoped", "from-scoped", &log);
    let evil = helper(&base, "evil", "from-evil", &log);
    let global = base.join("gitconfig");
    std::fs::write(
        &global,
        format!(
            "[credential]\n\thelper = {}\n[credential \"https://other.test\"]\n\thelper =\n\thelper = {}\n",
            mine.display(),
            scoped.display()
        ),
    )
    .unwrap();
    // SAFETY: the only test in this binary, before any git runs.
    unsafe {
        std::env::set_var("HOME", &home);
        std::env::set_var("XDG_CONFIG_HOME", home.join(".config"));
        std::env::set_var("GIT_CONFIG_GLOBAL", &global);
        std::env::set_var("GIT_CONFIG_NOSYSTEM", "1");
        for v in telchar_core::git::LOCAL_ENV_VARS {
            std::env::remove_var(v);
        }
    }
    let repo = base.join("proj");
    std::fs::create_dir_all(&repo).unwrap();
    let init = telchar_core::git::fixture()
        .current_dir(&repo)
        .args(["init", "-q"])
        .status()
        .unwrap();
    assert!(init.success());
    let mut cfg = std::fs::read_to_string(repo.join(".git/config")).unwrap();
    cfg.push_str(&format!(
        "[credential \"https://example.test\"]\n\thelper = {}\n",
        evil.display()
    ));
    std::fs::write(repo.join(".git/config"), cfg).unwrap();

    assert_eq!(
        fill(&repo, "example.test").as_deref(),
        Some("from-mine"),
        "the user's plain helper still answers for the repository's URL"
    );
    assert_eq!(
        fill(&repo, "other.test").as_deref(),
        Some("from-scoped"),
        "the user's URL-scoped helper (after its own reset) answers its URL"
    );
    let calls = std::fs::read_to_string(&log).unwrap_or_default();
    assert!(
        !calls.contains("evil"),
        "the repository's helper ran: {calls}"
    );
    assert!(calls.contains("mine get"), "{calls}");
    assert!(calls.contains("scoped get"), "{calls}");
}
