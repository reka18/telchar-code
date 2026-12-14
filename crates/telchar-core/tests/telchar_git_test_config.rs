//! Telchar's own git in a test process (#382): it reads the user's global
//! config until the process builds a fixture (`telchar_core::git::fixture`)
//! or asks for the tests' config, and from then on only the tests' own, so
//! a developer's `~/.gitconfig` (commit signing with a key nobody has, a
//! failing hook, another default branch, a commit template) or global
//! ignore and attributes files (#385) never change what a test sees. Git
//! in the programs Telchar starts (`telchar_core::child_env`) follows the
//! same switch. A test about the user's config keeps it for good.
//!
//! The one test in its own binary, because it sets the process's
//! environment and the process-wide switch.

#![cfg(unix)]

use std::path::Path;
use std::process::Command;
use telchar_core::git;

/// `cmd`'s output, trimmed, when it succeeds.
fn out(mut cmd: Command, args: &[&str]) -> Option<String> {
    let o = cmd
        .args(args)
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    o.status
        .success()
        .then(|| String::from_utf8_lossy(&o.stdout).trim().to_string())
}

/// The global and system settings Telchar's git sees in `dir`.
fn outside_settings(dir: &Path) -> Vec<String> {
    out(git::command(dir), &["config", "--list", "--show-scope"])
        .unwrap()
        .lines()
        .filter(|l| !l.starts_with("local\t") && !l.starts_with("command\t"))
        .map(str::to_string)
        .collect()
}

#[test]
fn telchar_git_in_tests_reads_only_the_tests_config() {
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path().canonicalize().unwrap();
    let home = base.join("home");
    let hooks = base.join("hooks");
    let repo = base.join("repo");
    for d in [&home, &hooks, &repo, &home.join(".config/git")] {
        std::fs::create_dir_all(d).unwrap();
    }
    telchar_test_support::write_executable(hooks.join("pre-commit"), "#!/bin/sh\nexit 1\n");
    std::fs::write(base.join("template"), "from the template\n").unwrap();
    let config = format!(
        "[user]\n\tname = Developer\n\temail = dev@example.invalid\n\t\
         signingkey = 0000000000000000DEADBEEF00000000\n\
         [commit]\n\tgpgsign = true\n\ttemplate = {}\n[tag]\n\tgpgsign = true\n\
         [init]\n\tdefaultBranch = elsewhere\n[core]\n\thooksPath = {}\n",
        base.join("template").display(),
        hooks.display()
    );
    std::fs::write(home.join(".gitconfig"), &config).unwrap();
    std::fs::write(home.join(".config/git/ignore"), "*.rs\n").unwrap();
    std::fs::write(home.join(".config/git/attributes"), "*.txt binary\n").unwrap();
    // SAFETY: the only test in this binary, before any git runs.
    unsafe {
        std::env::set_var("HOME", &home);
        std::env::set_var("XDG_CONFIG_HOME", home.join(".config"));
        std::env::set_var("GNUPGHOME", base.join("gnupg"));
        std::env::remove_var("GIT_CONFIG_GLOBAL");
        std::env::remove_var("GIT_CONFIG_NOSYSTEM");
    }
    let global = |key: &str| out(git::command(&repo), &["config", "--global", "--get", key]);
    // Which of the tests' git variables a program Telchar starts is given.
    let started = || -> Vec<String> {
        let c = telchar_core::child_env::scrubbed("sh");
        let mut set: Vec<String> = c
            .get_envs()
            .filter(|(_, v)| v.is_some())
            .map(|(k, _)| k.to_string_lossy().into_owned())
            .filter(|k| k == "GIT_CONFIG_GLOBAL" || k == "GIT_CONFIG_NOSYSTEM")
            .collect();
        set.sort();
        set
    };
    let both = ["GIT_CONFIG_GLOBAL", "GIT_CONFIG_NOSYSTEM"];
    // Whether the global ignore file ignores `a.rs`, and what the global
    // attributes file says of `a.txt`.
    let ignored = || out(git::command(&repo), &["check-ignore", "-q", "a.rs"]).is_some();
    let binary = || out(git::command(&repo), &["check-attr", "binary", "a.txt"]).unwrap();

    // A process that hasn't asked for the tests' config is a real user's:
    // their settings are in force.
    assert_eq!(global("commit.gpgsign").as_deref(), Some("true"));
    assert_eq!(global("init.defaultbranch").as_deref(), Some("elsewhere"));
    assert!(started().is_empty(), "{:?}", started());

    // Building a fixture switches Telchar's git to the tests' config.
    let init = git::fixture()
        .current_dir(&repo)
        .args(["init", "-q"])
        .status()
        .unwrap();
    assert!(init.success());
    assert_eq!(global("commit.gpgsign"), None);
    assert_eq!(started(), both);
    assert_eq!(global("init.defaultbranch"), None);
    assert_eq!(global("core.hookspath"), None);
    assert_eq!(global("commit.template"), None);
    let scopes = outside_settings(&repo);
    assert!(
        scopes.iter().all(|l| l.starts_with("global\tuser.")
            || l.starts_with("global\tcore.excludesfile=")
            || l.starts_with("global\tcore.attributesfile=")),
        "{scopes:?}"
    );
    assert!(!ignored());
    assert_eq!(binary(), "a.txt: binary: unspecified");
    // Telchar's git commits, unsigned and as the test identity, where the
    // developer's config would have it sign with a key nobody has.
    assert_eq!(
        out(
            git::command(&repo),
            &["commit", "-q", "--allow-empty", "-m", "one"]
        ),
        Some(String::new())
    );
    assert_eq!(
        out(git::command(&repo), &["log", "-1", "--format=%G?|%an|%B"]).as_deref(),
        Some("N|Telchar Tests|one")
    );
    // A test's own stand-in still wins over the tests' config.
    let mine = home.join(".gitconfig");
    let env: [(&str, &std::ffi::OsStr); 1] = [("GIT_CONFIG_GLOBAL", mine.as_os_str())];
    assert_eq!(
        out(
            git::command_env(&repo, &env),
            &["config", "--global", "--get", "commit.gpgsign"]
        )
        .as_deref(),
        Some("true")
    );

    // A test about the user's config keeps it, whatever comes later.
    git::keep_users_config();
    git::use_test_config();
    let _ = git::fixture();
    assert_eq!(global("commit.gpgsign").as_deref(), Some("true"));
    assert_eq!(
        global("commit.template"),
        Some(base.join("template").display().to_string())
    );
    assert!(ignored());
    assert_eq!(binary(), "a.txt: binary: set");
    assert!(started().is_empty(), "{:?}", started());
}
