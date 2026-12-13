//! `telchar headless sign` (D101) end to end: a model's command through
//! Telchar's shell tool, under the sandbox, with the real binary. The
//! person approves the plan in the prompt; the command signs only with the
//! approval the shell tool gave that one process, once.
//!
//! Everything is throwaway: the homes, the repository, the GPG home. Every
//! git command sees `GIT_CONFIG_GLOBAL=/dev/null`. Without gpg the test is
//! skipped, unless `TELCHAR_REQUIRE_GPG` is set (CI), when it fails.

#![cfg(unix)]

use serde_json::json;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use telchar_core::config::ToolOutputConfig;
use telchar_core::permission::{base_rules, Asker, Effect, Gate, Reply, Request, Rule};
use telchar_core::tool::{shell, Ctx};

/// Answers every prompt with `reply`, keeping what was asked.
struct Person {
    reply: Reply,
    asked: Mutex<Vec<Request>>,
}

impl Asker for Person {
    fn ask(&self, req: &Request) -> Reply {
        self.asked.lock().unwrap().push(req.clone());
        self.reply.clone()
    }
}

fn run(dir: &Path, prog: &str, args: &[&str]) -> (bool, String) {
    let o = Command::new(prog)
        .args(args)
        .current_dir(dir)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    (
        o.status.success(),
        format!(
            "{}{}",
            String::from_utf8_lossy(&o.stdout),
            String::from_utf8_lossy(&o.stderr)
        ),
    )
}

fn git(dir: &Path, args: &[&str]) -> String {
    let mut all = vec![
        "-c",
        "user.name=Agent Bot",
        "-c",
        "user.email=agent@example.invalid",
        "-c",
        "commit.gpgsign=false",
    ];
    all.extend_from_slice(args);
    let (ok, out) = run(dir, "git", &all);
    assert!(ok, "git {args:?}: {out}");
    out.trim_end().to_string()
}

/// The real binary, with no terminal (its own session), as a model's
/// command would run outside the shell tool.
fn telchar_detached(bin: &Path, dir: &Path, args: &[&str], env: &[(&str, &str)]) -> (bool, String) {
    use std::os::unix::process::CommandExt;
    let mut c = Command::new(bin);
    c.args(args)
        .current_dir(dir)
        .stdin(Stdio::null())
        .envs(env.iter().copied());
    // SAFETY: setsid only makes a system call.
    unsafe {
        c.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }
    let o = c.output().unwrap();
    (
        o.status.success(),
        format!(
            "{}{}",
            String::from_utf8_lossy(&o.stdout),
            String::from_utf8_lossy(&o.stderr)
        ),
    )
}

fn have_gpg() -> bool {
    let ok = Command::new("gpg")
        .arg("--version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    if !ok && std::env::var_os("TELCHAR_REQUIRE_GPG").is_some() {
        panic!("gpg isn't installed, and TELCHAR_REQUIRE_GPG says the signing tests must run");
    }
    ok
}

/// A throwaway GPG home (short path: gpg-agent's socket) with one key.
fn gpg_home() -> (tempfile::TempDir, PathBuf, String) {
    let tmp = tempfile::Builder::new()
        .prefix("tsi")
        .tempdir_in("/tmp")
        .unwrap();
    let home = tmp.path().canonicalize().unwrap().join("g");
    std::fs::create_dir(&home).unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&home, std::fs::Permissions::from_mode(0o700)).unwrap();
    let gpg = |args: &[&str]| {
        let o = Command::new("gpg")
            .args(args)
            .env("GNUPGHOME", &home)
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        String::from_utf8_lossy(&o.stdout).into_owned()
    };
    let uid = "Signer Person <signer@example.invalid>";
    gpg(&[
        "--batch",
        "--pinentry-mode",
        "loopback",
        "--passphrase",
        "",
        "--quick-gen-key",
        uid,
        "ed25519",
        "sign",
        "never",
    ]);
    let fpr = gpg(&["--batch", "--with-colons", "--fingerprint", "--", uid])
        .lines()
        .find(|l| l.starts_with("fpr:"))
        .and_then(|l| l.split(':').nth(9))
        .unwrap()
        .to_string();
    (tmp, home, fpr)
}

struct KillAgent(PathBuf);

impl Drop for KillAgent {
    fn drop(&mut self) {
        let _ = Command::new("gpgconf")
            .args(["--kill", "all"])
            .env("GNUPGHOME", &self.0)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

/// One test, run in order: the process's environment is set once for it.
#[tokio::test(flavor = "multi_thread")]
async fn a_model_signs_only_the_plan_the_person_approved() {
    if !have_gpg() {
        eprintln!("skipped: gpg isn't installed");
        return;
    }
    let homes = tempfile::tempdir().unwrap();
    let h = homes.path().canonicalize().unwrap();
    for (k, v) in [
        ("HOME", h.join("home")),
        ("XDG_STATE_HOME", h.join("state")),
        ("XDG_DATA_HOME", h.join("data")),
        ("XDG_CONFIG_HOME", h.join("config")),
        ("XDG_CACHE_HOME", h.join("cache")),
    ] {
        std::fs::create_dir_all(&v).unwrap();
        std::env::set_var(k, v);
    }
    std::env::set_var("GIT_CONFIG_GLOBAL", "/dev/null");
    std::env::set_var("GIT_CONFIG_NOSYSTEM", "1");
    std::env::remove_var("GNUPGHOME");
    let jobs = shell::Jobs::default();
    if !matches!(
        jobs.sandbox_decision(),
        telchar_core::sandbox::Decision::Enforce
    ) {
        // CI's runners sandbox (macOS and Linux with Landlock): there this
        // test must run, not skip.
        if std::env::var_os("TELCHAR_REQUIRE_GPG").is_some() {
            panic!("no sandbox on this runner, so the model-run signing test can't run");
        }
        eprintln!("skipped: no sandbox here, so a model-run signing is refused by design");
        return;
    }
    let (_g, gnupg, fpr) = gpg_home();
    let _kill = KillAgent(gnupg.clone());
    // The project: the repository, the agent's worktree and the binary.
    let project = tempfile::tempdir().unwrap();
    let root = project.path().canonicalize().unwrap();
    let repo = root.join("repo");
    let wts = root.join("wts");
    std::fs::create_dir_all(&repo).unwrap();
    std::fs::create_dir_all(&wts).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    std::fs::write(repo.join("README.md"), "hi\n").unwrap();
    git(&repo, &["add", "README.md"]);
    git(&repo, &["commit", "-q", "-m", "Start"]);
    let wt = wts.join("task");
    git(
        &repo,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "task",
            wt.to_str().unwrap(),
            "main",
        ],
    );
    std::fs::write(wt.join("a.txt"), "a\n").unwrap();
    git(&wt, &["add", "a.txt"]);
    git(
        &wt,
        &[
            "commit",
            "-q",
            "-m",
            "Add a",
            "-m",
            "Signed-off-by: Agent Bot <agent@example.invalid>",
        ],
    );
    let bin_dir = root.join("bin");
    std::fs::create_dir_all(&bin_dir).unwrap();
    let bin = bin_dir.join("telchar");
    std::os::unix::fs::symlink(env!("CARGO_BIN_EXE_telchar"), &bin).unwrap();
    let args = format!(
        "--repo {} --worktrees {} --name 'Signer Person' --email signer@example.invalid --key {fpr} --gnupghome {} -m 'Add a, signed'",
        repo.display(),
        wts.display(),
        gnupg.display()
    );
    let mut rules = base_rules();
    rules.push(Rule::new("*", "*", Effect::Allow));
    let ctx_with = |gate: &'static Gate| Ctx {
        cwd: root.clone(),
        root: root.clone(),
        gate,
        shell: "/bin/sh".into(),
        session_id: "headless-sign-test".into(),
        limits: ToolOutputConfig::default(),
        client: reqwest::Client::new(),
        jobs: Some(jobs.clone()),
        websearch: None,
        format: None,
        lsp: None,
        progress: None,
    };
    let tip = || git(&repo, &["rev-parse", "refs/heads/task"]);
    let before = tip();

    // 1. Declined in the prompt: nothing runs, nothing changes.
    let no = Arc::new(Person {
        reply: Reply::Reject(None),
        asked: Mutex::default(),
    });
    let gate: &'static Gate = Box::leak(Box::new(Gate::new(rules.clone(), no.clone())));
    let command = format!("{} headless sign {args}", bin.display());
    assert!(shell::run(&ctx_with(gate), &json!({ "command": command }))
        .await
        .is_err());
    assert!(no.asked.lock().unwrap()[0].title.contains("Signing plan"));
    assert_eq!(tip(), before);

    // 2. Ways around the prompt: the command runs without an approval and
    //    refuses, changing nothing.
    let yes = Arc::new(Person {
        reply: Reply::Once(None),
        asked: Mutex::default(),
    });
    let gate: &'static Gate = Box::leak(Box::new(Gate::new(rules.clone(), yes.clone())));
    let script = root.join("x.sh");
    std::fs::write(&script, format!("{command}\n")).unwrap();
    let mut bypasses = vec![
        format!("bash {}", script.display()),
        format!("{command}; true"),
        format!("t={}; $t headless sign {args}", bin.display()),
        format!("env {command}"),
    ];
    // A terminal the model makes: still the model's (sandboxed).
    if cfg!(target_os = "macos") {
        bypasses.push(format!("echo y | script -q /dev/null {command}"));
    } else if Path::new("/usr/bin/script").exists() {
        let quoted = command.replace('\'', "'\\''");
        bypasses.push(format!("echo y | script -qec '{quoted}' /dev/null"));
    }
    for b in &bypasses {
        let out = shell::run(&ctx_with(gate), &json!({ "command": b })).await;
        let text = match out {
            Ok(o) => o.content,
            Err(e) => e,
        };
        assert_eq!(tip(), before, "{b}: signed without an approval:\n{text}");
    }

    // 3. Approved once: it signs exactly the plan.
    let out = shell::run(&ctx_with(gate), &json!({ "command": command }))
        .await
        .unwrap_or_else(|e| panic!("{e}"));
    assert!(
        out.content.contains("Signed and verified"),
        "{}",
        out.content
    );
    let o = telchar_core::git::fixture()
        .args(["log", "-1", "--format=%G?|%GF|%an <%ae>|%B", "task"])
        .current_dir(&repo)
        .env("GNUPGHOME", &gnupg)
        .output()
        .unwrap();
    let shown = String::from_utf8_lossy(&o.stdout).into_owned();
    assert!(
        shown.starts_with(&format!(
            "G|{fpr}|Signer Person <signer@example.invalid>|Add a, signed"
        )),
        "{shown}"
    );
    assert!(shown.contains("Signed-off-by: Signer Person <signer@example.invalid>"));
    assert!(!shown.contains("Agent Bot"));
    let signed = tip();
    assert_ne!(signed, before);

    // 4. Outside the shell tool, with no terminal: no approval, refused;
    //    an approval id made up or reused: refused.
    for env in [
        vec![],
        vec![(
            "TELCHAR_SIGN_APPROVAL",
            "0123456789abcdef0123456789abcdef0123456789abcdef",
        )],
    ] {
        let mut a: Vec<String> = vec!["headless".into(), "sign".into()];
        a.extend(
            [
                "--repo",
                repo.to_str().unwrap(),
                "--worktrees",
                wts.to_str().unwrap(),
                "--name",
                "Signer Person",
                "--email",
                "signer@example.invalid",
                "--key",
                &fpr,
                "--gnupghome",
                gnupg.to_str().unwrap(),
                "--keep",
            ]
            .iter()
            .map(|s| s.to_string()),
        );
        let a: Vec<&str> = a.iter().map(String::as_str).collect();
        let (ok, out) = telchar_detached(&bin, &root, &a, &env);
        assert!(!ok, "{env:?}: {out}");
        assert_eq!(tip(), signed, "{env:?}");
    }

    // 5. The preview runs without asking and changes nothing.
    let asked = yes.asked.lock().unwrap().len();
    let preview = format!("{} headless sign {args} --preview", bin.display());
    let out = shell::run(&ctx_with(gate), &json!({ "command": preview }))
        .await
        .unwrap();
    assert!(out.content.contains("already pushed") || out.content.contains("Signing plan"));
    let shell_asks = yes.asked.lock().unwrap()[asked..]
        .iter()
        .filter(|r| r.action == "shell")
        .count();
    assert_eq!(shell_asks, 0);
    assert_eq!(tip(), signed);
}
