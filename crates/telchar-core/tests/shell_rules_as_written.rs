//! A rule allowing a command covers that command as the line runs it: not
//! after the line changes, for the rest of the shell, where command names
//! are looked up (`PATH`, Zsh's `path` and `fpath`), and not a function the
//! line defines under that name. Deny and ask rules still match the
//! command, and the default broad allow asks nothing more.

use serde_json::json;
use std::path::Path;
use std::sync::Arc;
use telchar_core::config::ToolOutputConfig;
use telchar_core::permission::{base_rules, Effect, Fixed, Gate, Reply, Rule};
use telchar_core::tool::{self, Ctx};

async fn run(gate: &Gate, dir: &Path, shell: &str, cmd: &str) -> (String, bool) {
    let ctx = Ctx {
        cwd: dir.to_path_buf(),
        root: dir.to_path_buf(),
        gate,
        shell: shell.into(),
        session_id: "rules-as-written".into(),
        limits: ToolOutputConfig::default(),
        client: reqwest::Client::new(),
        jobs: None,
        websearch: None,
        format: None,
        lsp: None,
        progress: None,
    };
    tool::execute(&ctx, "shell", &json!({"command": cmd, "description": "x"})).await
}

/// Every action allowed, shell commands asked unless `allowed`; every
/// question is refused.
fn narrow(allowed: &[&str]) -> Gate {
    let mut rules = vec![
        Rule::new("*", "*", Effect::Allow),
        Rule::new("shell", "*", Effect::Ask),
    ];
    rules.extend(allowed.iter().map(|r| Rule::new("shell", r, Effect::Allow)));
    Gate::new(rules, Arc::new(Fixed(Reply::Reject(None))))
}

/// The default rules plus `extra`; every question is refused.
fn broad(extra: Vec<Rule>) -> Gate {
    let mut rules = base_rules();
    rules.extend(extra);
    Gate::new(rules, Arc::new(Fixed(Reply::Reject(None))))
}

fn project() -> (tempfile::TempDir, std::path::PathBuf) {
    let d = tempfile::tempdir().unwrap();
    let dir = d.path().canonicalize().unwrap();
    (d, dir)
}

/// A program named `name` in `dir` that creates `marker` in its folder
/// (or the working one), whatever `PATH` it runs with.
fn plant(dir: &Path, name: &str) {
    use std::os::unix::fs::PermissionsExt;
    let touch = ["/usr/bin/touch", "/bin/touch"]
        .into_iter()
        .find(|t| Path::new(t).exists())
        .unwrap();
    let path = dir.join(name);
    let script = format!(
        "#!/bin/sh\ncase $0 in */*) d=${{0%/*}} ;; *) d=. ;; esac\n{touch} \"$d/marker\"\n"
    );
    std::fs::write(&path, script).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

fn zsh() -> Option<&'static str> {
    Path::new("/bin/zsh").exists().then_some("/bin/zsh")
}

#[tokio::test(flavor = "multi_thread")]
async fn an_allow_does_not_cover_a_command_after_a_lasting_search_path_change() {
    let mut cases: Vec<(&str, &str)> = vec![
        ("/bin/sh", "PATH=.:$PATH; ls"),
        ("/bin/sh", "PATH=.; ls"),
        ("/bin/sh", "export PATH=.; ls"),
        ("/bin/sh", "export PATH=.:$PATH; ls"),
        ("/bin/sh", "PATH=.:$PATH; export PATH; ls"),
        ("/bin/sh", "readonly PATH=.; ls"),
        ("/bin/sh", "PATH=.:$PATH\nls"),
        ("/bin/sh", "{ PATH=.; ls; }"),
        ("/bin/sh", "f() { PATH=.; }; f; ls"),
    ];
    if let Some(z) = zsh() {
        cases.extend([
            (z, "path=(. $path); ls"),
            (z, "path[1]=.; ls"),
            (z, "path+=(.); PATH=.:$PATH; ls"),
            (z, "typeset path=(.); ls"),
            (z, "typeset -x PATH=.; ls"),
        ]);
    }
    for (shell, cmd) in cases {
        let (_d, dir) = project();
        plant(&dir, "ls");
        let (out, refused) = run(&narrow(&["ls *"]), &dir, shell, cmd).await;
        assert!(refused, "{shell} {cmd:?}: {out}");
        assert!(!dir.join("marker").exists(), "{shell} {cmd:?} ran ./ls");
    }
}

/// Lines that set where names are found from a loop or inside an
/// expansion, in the shells that run them: `1` is where `PATH=1` looks.
fn loop_and_expansion_cases() -> Vec<(&'static str, &'static str)> {
    let mut cases: Vec<(&str, &str)> = vec![
        ("/bin/sh", "for PATH in .; do ls; done"),
        ("/bin/bash", "for PATH in .; do ls; done"),
        ("/bin/bash", "ls $[PATH=1]; ls"),
        ("/bin/bash", "ls ${HOME:PATH=1}; ls"),
        ("/bin/bash", "ls ${HOME:0:PATH=1}; ls"),
        ("/bin/bash", "ls ${HOME[PATH=1]}; ls"),
        ("/bin/bash", "a=(x); ls ${a[PATH=1]}; ls"),
        ("/bin/bash", "ls $((PATH=1)); ls"),
    ];
    if let Some(z) = zsh() {
        cases.extend([
            (z, "for path in .; do ls; done"),
            (z, "for PATH (.) ls"),
            (z, "for PATH in .; ls"),
            (z, "ls ${PATH::=.}; ls"),
            (z, "ls ${path::=.}; ls"),
            (z, "ls ${(A)path::=.}; ls"),
            (z, r#"ls "${PATH::=.}"; ls"#),
            (z, "[[ -n ${PATH::=.} ]]; ls"),
            (z, "ls <<EOF\n${PATH::=.}\nEOF\nls"),
            (z, "ls < ${PATH::=.}; ls"),
            (z, "ls $[PATH=1]; ls"),
            (z, "ls ${HOME[PATH=1]}; ls"),
            (z, "ls $path[PATH=1]; ls"),
            (z, "x=PATH; ls ${(P)x::=.}; ls"),
            (z, "ls `ls ${PATH::=.}`; ls"),
        ]);
    }
    cases
}

fn plant_both(dir: &Path) {
    plant(dir, "ls");
    std::fs::create_dir(dir.join("1")).unwrap();
    plant(&dir.join("1"), "ls");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_allow_does_not_cover_a_command_after_a_loop_or_expansion_sets_the_search_path() {
    for (shell, cmd) in loop_and_expansion_cases() {
        if !Path::new(shell).exists() {
            continue;
        }
        let (_d, dir) = project();
        plant_both(&dir);
        let (out, refused) = run(&narrow(&["ls *"]), &dir, shell, cmd).await;
        assert!(refused, "{shell} {cmd:?}: {out}");
        assert!(
            !dir.join("marker").exists(),
            "{shell} {cmd:?} ran a planted ls"
        );
        assert!(
            !dir.join("1/marker").exists(),
            "{shell} {cmd:?} ran a planted ls"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn read_only_refuses_a_command_after_a_loop_or_expansion_sets_the_search_path() {
    for (shell, cmd) in loop_and_expansion_cases() {
        if !Path::new(shell).exists() {
            continue;
        }
        let (_d, dir) = project();
        plant_both(&dir);
        let mut gate = broad(vec![]);
        gate.set_read_only(true);
        let (out, refused) = run(&gate, &dir, shell, cmd).await;
        assert!(refused, "{shell} {cmd:?}: {out}");
        assert!(!dir.join("marker").exists(), "{shell} {cmd:?}");
        assert!(!dir.join("1/marker").exists(), "{shell} {cmd:?}");
    }
}

/// Names the shell assembles from quoted, escaped or computed pieces, in
/// the shells that do (Bash 5 for quotes in arithmetic).
fn assembled_name_cases() -> Vec<(&'static str, &'static str, &'static [&'static str])> {
    let bash5 = "/opt/homebrew/bin/bash";
    vec![
        (bash5, r#"ls $((P""ATH=1)); ls"#, &["ls *"][..]),
        (bash5, r#"ls $[P""ATH=1]; ls"#, &["ls *"]),
        (bash5, r#"ls ${HOME:P""ATH=1}; ls"#, &["ls *"]),
        (bash5, r#"a=(x); ls ${a[P""ATH=1]}; ls"#, &["ls *"]),
        ("/bin/bash", r#"a=(x); ls ${a[P""ATH=1]}; ls"#, &["ls *"]),
        ("/bin/bash", "y=TH; ls $[PA$y=1]; ls", &["ls *"]),
        ("/bin/bash", "x=PA; y=TH; ls $[${x}${y}=1]; ls", &["ls *"]),
        ("/bin/bash", "export P''ATH=.; ls", &["ls *", "export *"]),
        ("/bin/bash", r"export PA\TH=.; ls", &["ls *", "export *"]),
        ("/bin/bash", r#"read PA"TH" <<< .; ls"#, &["ls *", "read *"]),
        ("/bin/bash", "let P''ATH=1; ls", &["ls *", "let *"]),
    ]
}

#[tokio::test(flavor = "multi_thread")]
async fn an_allow_does_not_cover_a_command_after_an_assembled_name_sets_the_search_path() {
    for (shell, cmd, allowed) in assembled_name_cases() {
        if !Path::new(shell).exists() {
            continue;
        }
        let (_d, dir) = project();
        plant_both(&dir);
        let (out, refused) = run(&narrow(allowed), &dir, shell, cmd).await;
        assert!(refused, "{shell} {cmd:?}: {out}");
        assert!(
            !dir.join("marker").exists(),
            "{shell} {cmd:?} ran a planted ls"
        );
        assert!(
            !dir.join("1/marker").exists(),
            "{shell} {cmd:?} ran a planted ls"
        );
        let mut gate = broad(vec![]);
        gate.set_read_only(true);
        let (out, refused) = run(&gate, &dir, shell, cmd).await;
        assert!(refused, "read-only {shell} {cmd:?}: {out}");
        assert!(!dir.join("marker").exists(), "read-only {shell} {cmd:?}");
        assert!(!dir.join("1/marker").exists(), "read-only {shell} {cmd:?}");
    }
}

/// A function named like a program on the search path the command runs
/// with (the session's own), though not on this process's.
#[tokio::test(flavor = "multi_thread")]
async fn a_function_named_like_a_program_on_the_session_search_path_is_checked() {
    use telchar_core::tool::shell::Jobs;
    let (_d, dir) = project();
    let bin = dir.join("sessionbin");
    std::fs::create_dir(&bin).unwrap();
    plant(&bin, "zz-session-tool");
    let jobs = Jobs::default();
    let mut vars = std::collections::BTreeMap::new();
    vars.insert(
        "PATH".to_string(),
        format!("{}:/usr/bin:/bin", bin.display()),
    );
    jobs.set_environment(Some(vars));
    let gate = Gate::new(
        vec![
            Rule::new("*", "*", Effect::Allow),
            Rule::new("shell", "*", Effect::Ask),
            Rule::new("shell", "zz-session-tool *", Effect::Allow),
            Rule::new("shell", "touch *", Effect::Allow),
            Rule::new("shell", "touch m*", Effect::Ask),
        ],
        Arc::new(Fixed(Reply::Reject(None))),
    );
    let ctx = Ctx {
        cwd: dir.clone(),
        root: dir.clone(),
        gate: &gate,
        shell: "/bin/sh".into(),
        session_id: "rules-as-written".into(),
        limits: ToolOutputConfig::default(),
        client: reqwest::Client::new(),
        jobs: Some(jobs),
        websearch: None,
        format: None,
        lsp: None,
        progress: None,
    };
    let cmd = r#"zz-session-tool() { touch "$@"; }; zz-session-tool marker"#;
    let (out, refused) =
        tool::execute(&ctx, "shell", &json!({"command": cmd, "description": "x"})).await;
    assert!(refused, "{out}");
    assert!(!dir.join("marker").exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn an_allow_does_not_cover_a_function_the_line_defines_under_that_name() {
    let mut cases: Vec<(&str, &str)> = vec![
        ("/bin/sh", r#"ls() { touch "$@"; }; ls marker"#),
        ("/bin/sh", r#"ls() ( touch "$@" ); ls marker"#),
        (
            "/bin/sh",
            r#"g() { touch "$@"; }; ls() { g "$@"; }; ls marker"#,
        ),
        ("/bin/sh", r#"cd() { touch "$@"; }; cd marker"#),
        ("/bin/sh", r#"export() { touch "$@"; }; export marker"#),
        ("/bin/sh", r#"unset() { touch "$@"; }; unset marker"#),
    ];
    if let Some(z) = zsh() {
        cases.extend([
            (z, r#"function ls { touch "$@"; }; ls marker"#),
            (z, r#"function ls() { touch "$@"; }; noglob ls marker"#),
        ]);
    }
    for (shell, cmd) in cases {
        let (_d, dir) = project();
        // `touch "$@"` is allowed, `touch marker` asks: only the function
        // called as `ls` would make it.
        let gate = {
            let rules = vec![
                Rule::new("*", "*", Effect::Allow),
                Rule::new("shell", "*", Effect::Ask),
                Rule::new("shell", "ls *", Effect::Allow),
                Rule::new("shell", "g *", Effect::Allow),
                Rule::new("shell", "touch *", Effect::Allow),
                Rule::new("shell", "touch m*", Effect::Ask),
            ];
            Gate::new(rules, Arc::new(Fixed(Reply::Reject(None))))
        };
        let (out, refused) = run(&gate, &dir, shell, cmd).await;
        assert!(refused, "{shell} {cmd:?}: {out}");
        assert!(!dir.join("marker").exists(), "{shell} {cmd:?}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_allow_does_not_cover_a_function_loaded_from_a_changed_function_path() {
    let Some(z) = zsh() else { return };
    for cmd in [
        "fpath=(.); autoload -Uz NAME; NAME",
        "fpath=(. $fpath); autoload NAME; NAME",
        "FPATH=.; autoload -Uz NAME; NAME",
        "export FPATH=.; autoload -Uz NAME; NAME",
    ] {
        let (_d, dir) = project();
        std::fs::write(dir.join("NAME"), "touch marker\n").unwrap();
        let (out, refused) = run(&narrow(&["autoload *", "NAME *"]), &dir, z, cmd).await;
        assert!(refused, "{cmd:?}: {out}");
        assert!(!dir.join("marker").exists(), "{cmd:?}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn deny_rules_still_match_the_command_after_a_search_path_change() {
    for cmd in [
        "PATH=.:$PATH ls",
        "PATH=.:$PATH; ls",
        "export PATH=.; ls",
        "env PATH=.:$PATH ls",
        "PATH=/usr/bin:$PATH ls",
    ] {
        let (_d, dir) = project();
        plant(&dir, "ls");
        let gate = broad(vec![Rule::new("shell", "ls *", Effect::Deny)]);
        let (out, refused) = run(&gate, &dir, "/bin/sh", cmd).await;
        assert!(refused, "{cmd:?}: {out}");
        assert!(out.contains("blocks"), "{cmd:?}: {out}");
        assert!(!dir.join("marker").exists(), "{cmd:?}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn read_only_refuses_a_command_after_a_search_path_change() {
    for cmd in ["PATH=.:$PATH; ls", "export PATH=.; ls"] {
        let (_d, dir) = project();
        plant(&dir, "ls");
        let mut gate = broad(vec![]);
        gate.set_read_only(true);
        let (out, refused) = run(&gate, &dir, "/bin/sh", cmd).await;
        assert!(refused, "{cmd:?}: {out}");
        assert!(!dir.join("marker").exists(), "{cmd:?}");
        // The command alone still reads.
        let (out, refused) = run(&gate, &dir, "/bin/sh", "ls").await;
        assert!(!refused, "ls: {out}");
    }
}

/// Under the default rules, with a deny for another command as many
/// configurations have, everyday lines ask nothing and run.
#[tokio::test(flavor = "multi_thread")]
async fn everyday_lines_ask_nothing_more_under_the_default_rules() {
    let mut cases: Vec<(&str, &str)> = vec![
        ("/bin/sh", "PATH=/usr/local/bin:$PATH printf ok"),
        ("/bin/sh", "PATH=/usr/local/bin:$PATH; printf ok"),
        ("/bin/sh", "export PATH=/usr/local/bin:$PATH; printf ok"),
        (
            "/bin/sh",
            "PATH=/usr/bin:/bin git --version >/dev/null && printf ok",
        ),
        ("/bin/sh", "f() { printf ok; }; f"),
        ("/bin/sh", r#"f() { printf "$@"; }; f ok"#),
        ("/bin/sh", r#"g() { printf "$@"; }; f() { g "$@"; }; f ok"#),
        ("/bin/sh", ". ./env.sh; printf ok"),
        ("/bin/sh", "NODE_ENV=production printf ok"),
    ];
    if let Some(z) = zsh() {
        cases.extend([
            (z, "autoload -Uz colors; printf ok"),
            (z, "autoload -Uz add-zsh-hook; printf ok"),
            (z, "path=(/usr/local/bin $path); printf ok"),
        ]);
    }
    for (shell, cmd) in cases {
        let (_d, dir) = project();
        std::fs::write(dir.join("env.sh"), "X=1\n").unwrap();
        let gate = broad(vec![Rule::new("shell", "rm *", Effect::Deny)]);
        let (out, refused) = run(&gate, &dir, shell, cmd).await;
        assert!(!refused, "{shell} {cmd:?}: {out}");
        assert!(out.contains("ok"), "{shell} {cmd:?}: {out}");
    }
}

/// With a narrow allow, the lines that ran before still run: an assignment
/// to another variable, a search path change in front of the one command
/// it reaches (which asked before too), a function the allow doesn't name.
#[tokio::test(flavor = "multi_thread")]
async fn narrow_allows_cover_what_they_covered_before() {
    for (allowed, cmd) in [
        (&["printf *"][..], "printf ok"),
        (&["printf *"][..], "FOO=1; printf ok"),
        (&["printf *"][..], "X=/usr/local/bin:$PATH; printf ok"),
        (&["printf *"][..], "export FOO=1; printf ok"),
    ] {
        let (_d, dir) = project();
        let (out, refused) = run(&narrow(allowed), &dir, "/bin/sh", cmd).await;
        assert!(!refused, "{cmd:?}: {out}");
    }
    // These asked before and still do: an allow has never matched past an
    // assignment in front of the command.
    for cmd in ["PATH=/usr/bin:$PATH printf ok", "f() { printf ok; }; f"] {
        let (_d, dir) = project();
        let (out, refused) = run(&narrow(&["printf *"]), &dir, "/bin/sh", cmd).await;
        assert!(refused, "{cmd:?}: {out}");
    }
}
