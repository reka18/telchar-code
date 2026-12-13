//! `telchar_core::git::fixture` with git settings handed down in
//! `GIT_CONFIG_COUNT` and `GIT_CONFIG_PARAMETERS`, as an agent's shell
//! hands down commit signing (#380): a fixture's git never sees them. The
//! one test in its own binary, because it sets the process's environment.

use std::path::Path;

#[test]
fn a_fixture_never_sees_the_config_its_parent_passes_down() {
    let tmp = tempfile::tempdir().unwrap();
    let hooks = tmp.path().join("hooks");
    let repo = tmp.path().join("repo");
    for d in [&hooks, &repo] {
        std::fs::create_dir_all(d).unwrap();
    }
    telchar_test_support::write_executable(hooks.join("pre-commit"), "#!/bin/sh\nexit 1\n");
    // Signing with a key nobody has, a failing hook, another default
    // branch. The only test in this binary: nothing else reads the
    // environment while it changes.
    let hooks_value = hooks.display().to_string();
    let count = [
        ("commit.gpgsign", "true"),
        ("user.signingkey", "0000000000000000DEADBEEF00000000"),
        ("core.hooksPath", hooks_value.as_str()),
    ];
    std::env::set_var("GIT_CONFIG_COUNT", count.len().to_string());
    for (i, (k, v)) in count.iter().enumerate() {
        std::env::set_var(format!("GIT_CONFIG_KEY_{i}"), k);
        std::env::set_var(format!("GIT_CONFIG_VALUE_{i}"), v);
    }
    std::env::set_var(
        "GIT_CONFIG_PARAMETERS",
        "'init.defaultbranch'='elsewhere' 'tag.gpgsign'='true'",
    );
    std::env::set_var("GNUPGHOME", tmp.path().join("gnupg"));

    // A plain git does see them, so what follows proves something.
    let plain = |key: &str| {
        let o = std::process::Command::new("git")
            .args(["config", "--get", key])
            .current_dir(&repo)
            .output()
            .unwrap();
        String::from_utf8_lossy(&o.stdout).trim().to_string()
    };
    assert_eq!(plain("commit.gpgsign"), "true");
    assert_eq!(plain("init.defaultbranch"), "elsewhere");

    let git = |dir: &Path, args: &[&str]| {
        let o = telchar_core::git::fixture()
            .current_dir(dir)
            .args(args)
            .output()
            .unwrap();
        let err = String::from_utf8_lossy(&o.stderr);
        assert!(o.status.success(), "git {args:?}: {err}");
        String::from_utf8_lossy(&o.stdout).trim().to_string()
    };
    git(&repo, &["init", "-q"]);
    git(&repo, &["commit", "-q", "--allow-empty", "-m", "one"]);
    git(&repo, &["tag", "-a", "-m", "t", "v1"]);
    assert_ne!(git(&repo, &["branch", "--show-current"]), "elsewhere");
    assert_eq!(git(&repo, &["log", "-1", "--format=%G?"]), "N");
    let scopes = git(&repo, &["config", "--list", "--show-scope"]);
    assert!(
        !scopes.lines().any(|l| l.starts_with("command\t")),
        "{scopes}"
    );
}
