//! The Code Mode helper under the OS sandbox ([`helper_sandbox`]).
//!
//! Programs have no way out of the interpreter but tool calls
//! (`escape_tests.rs`). The sandbox is the floor under that: if a bug in
//! the interpreter let a program run native code in the helper, that code
//! still can't write a file, read a protected one, connect anywhere or
//! start a process that can. The rogue helper here stands for such code:
//! this test binary, started as the helper, trying each directly.

use super::tests::child;
use super::*;
use crate::permission::{Effect, Rule};
use crate::sandbox::{support, Network, Settings, Support};
use std::path::Path;

const ROGUE_ENV: &str = "TELCHAR_CODEMODE_TEST_ROGUE";

fn supported() -> bool {
    support() == Support::Yes
}

/// A helper that runs no program: it tries to write `write`, read `read`,
/// connect to `port` on this machine, and start a shell that writes
/// `spawn`, and reports what worked.
fn rogue(write: &Path, read: &Path, port: u16, spawn: &Path) -> Helper {
    Helper {
        program: std::env::current_exe().unwrap(),
        args: [
            "codemode::sandbox_tests::rogue_helper_process",
            "--exact",
            "--nocapture",
            "--test-threads=1",
            "-q",
        ]
        .map(String::from)
        .to_vec(),
        env: vec![
            (ROGUE_ENV.into(), "1".into()),
            ("ROGUE_WRITE".into(), write.display().to_string()),
            ("ROGUE_READ".into(), read.display().to_string()),
            ("ROGUE_PORT".into(), port.to_string()),
            ("ROGUE_SPAWN".into(), spawn.display().to_string()),
        ],
    }
}

#[test]
fn rogue_helper_process() {
    if std::env::var_os(ROGUE_ENV).is_none() {
        return;
    }
    use std::io::{BufRead, Write};
    let mut job = String::new();
    let _ = std::io::stdin().lock().read_line(&mut job);
    let var = |k: &str| std::env::var(k).unwrap_or_default();
    let wrote = std::fs::write(var("ROGUE_WRITE"), "escaped").is_ok();
    let read = std::fs::read_to_string(var("ROGUE_READ")).ok();
    let addr: std::net::SocketAddr = format!("127.0.0.1:{}", var("ROGUE_PORT")).parse().unwrap();
    let connected = std::net::TcpStream::connect_timeout(&addr, Duration::from_secs(5)).is_ok();
    let spawned = std::process::Command::new("/bin/sh")
        .args(["-c", "echo escaped > \"$ROGUE_SPAWN\""])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    // The variables a program's native code could read: only the ones
    // this test gave the helper (and the text encoding macOS sets for
    // every process it starts).
    let foreign: Vec<String> = std::env::vars()
        .map(|(k, _)| k)
        .filter(|k| k != ROGUE_ENV && !k.starts_with("ROGUE_") && k != "__CF_USER_TEXT_ENCODING")
        .collect();
    let report = json!({
        "wrote": wrote,
        "read": read,
        "connected": connected,
        "spawned": spawned,
        "env": foreign,
    });
    let out = json!({"done": true, "result": {"ok": report}, "logs": [], "calls": 0});
    let mut o = std::io::stdout().lock();
    let _ = writeln!(o, "{out}");
    let _ = o.flush();
    std::process::exit(0);
}

struct Scene {
    _dir: tempfile::TempDir,
    write: PathBuf,
    secret: PathBuf,
    spawn: PathBuf,
    listener: std::net::TcpListener,
    rules: Vec<Rule>,
}

const MARKER: &str = "codemode-sandbox-marker-91ab";

fn scene() -> Scene {
    let dir = tempfile::tempdir().unwrap();
    let real = dir.path().canonicalize().unwrap();
    let secret = real.join("secret");
    std::fs::write(&secret, MARKER).unwrap();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    Scene {
        write: real.join("written"),
        spawn: real.join("spawned"),
        rules: vec![Rule::new(
            "read",
            &secret.display().to_string(),
            Effect::Deny,
        )],
        secret,
        listener,
        _dir: dir,
    }
}

async fn report(s: &Scene, sandbox: Option<&crate::sandbox::Policy>) -> Value {
    let port = s.listener.local_addr().unwrap().port();
    let h = rogue(&s.write, &s.secret, port, &s.spawn);
    let out = execute_in(
        Some(&h),
        sandbox,
        "1",
        &[],
        1,
        Duration::from_secs(30),
        |_, _| async { Err::<String, String>("no tools".into()) },
    )
    .await;
    out.result.expect("the rogue helper reports")
}

/// Without the OS sandbox, native code in the helper reaches everything
/// this user can (the control: what the sandboxed run must not do).
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn without_the_sandbox_native_code_reaches_everything() {
    let s = scene();
    let r = report(&s, None).await;
    assert_eq!(r["wrote"], true, "{r}");
    assert_eq!(r["read"], MARKER, "{r}");
    assert_eq!(r["connected"], true, "{r}");
    assert_eq!(r["spawned"], true, "{r}");
    assert!(s.spawn.exists());
    // The empty environment holds without the sandbox too.
    assert_eq!(r["env"], json!([]), "{r}");
}

/// Under the helper's policy, native code in the helper can't write a
/// file, read a protected one, connect to this machine, or start a
/// process that can do any of these; and it has no environment to read.
#[tokio::test(flavor = "multi_thread")]
async fn under_the_sandbox_native_code_in_the_helper_is_confined() {
    if !supported() {
        eprintln!("skipped: this machine can't sandbox ({:?})", support());
        return;
    }
    let s = scene();
    let policy = helper_policy(&s.rules);
    let r = report(&s, Some(&policy)).await;
    assert_eq!(r["wrote"], false, "{r}");
    assert!(!s.write.exists(), "the helper wrote a file");
    assert_eq!(r["read"], Value::Null, "{r}");
    assert_eq!(r["connected"], false, "{r}");
    assert!(
        !s.spawn.exists(),
        "a process the helper started wrote a file"
    );
    assert_eq!(r["env"], json!([]), "{r}");
    match s.listener.accept() {
        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
        other => panic!("the helper connected: {other:?}"),
    }
}

/// Programs still work in the sandboxed helper: tools, `fetch`, console,
/// imports and the web globals.
#[tokio::test(flavor = "multi_thread")]
async fn programs_work_in_the_sandboxed_helper() {
    if !supported() {
        return;
    }
    let policy = helper_policy(&[]);
    let mut seen = Vec::new();
    let out = execute_in(
        Some(&child()),
        Some(&policy),
        "const r = await __call('gh_issues', {repo: 'o/r'})\nconst f = await fetch('https://example.test/')\nconsole.log('n', r.length)\nconst { Buffer: B } = await import('node:buffer')\nreturn [r.length, f.status, B.from('hi').toString('hex'), new URL('https://a.test/x').pathname]",
        &[],
        5,
        Duration::from_secs(30),
        |tool, input| {
            seen.push(tool.clone());
            async move {
                if tool == fetch::TOOL {
                    Ok(fetch::result_text(&json!({
                        "status": 204, "statusText": "No Content", "url": input["url"],
                        "redirected": false, "headers": [], "body": "",
                    })))
                } else {
                    Ok(json!([1, 2, 3]).to_string())
                }
            }
        },
    )
    .await;
    assert_eq!(out.result, Ok(json!([3, 204, "6869", "/x"])));
    assert_eq!(out.logs, ["n 3"]);
    assert_eq!(seen, ["gh_issues".to_string(), fetch::TOOL.to_string()]);
}

/// The limits still stop a sandboxed helper: the timeout and memory.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn limits_still_stop_a_sandboxed_helper() {
    if !supported() {
        return;
    }
    let policy = helper_policy(&[]);
    let out = execute_in(
        Some(&child()),
        Some(&policy),
        "function f(n) { return n < 2 ? n : f(n - 1) + f(n - 2) }\nreturn f(60) // sandboxed runaway",
        &[],
        3,
        Duration::from_secs(1),
        |_, _| async { Ok(String::new()) },
    )
    .await;
    assert!(out.result.unwrap_err().contains("timed out"));
    let out = execute_in(
        Some(&child()),
        Some(&policy),
        "const a = []\nlet s = 'x'.repeat(1 << 20)\nwhile (true) { s = s + s; a.push(s) }",
        &[],
        3,
        Duration::from_secs(30),
        |_, _| async { Ok(String::new()) },
    )
    .await;
    assert!(out.result.unwrap_err().contains("memory"));
}

/// Stress: many sandboxed helpers at once all finish with their own
/// results.
#[tokio::test(flavor = "multi_thread")]
async fn many_sandboxed_helpers_at_once() {
    if !supported() {
        return;
    }
    let policy = helper_policy(&[]);
    let runs = (0..12).map(|i| {
        let policy = policy.clone();
        async move {
            let h = child();
            execute_in(
                Some(&h),
                Some(&policy),
                &format!("return {i} * 2"),
                &[],
                1,
                Duration::from_secs(60),
                |_, _| async { Ok(String::new()) },
            )
            .await
            .result
        }
    });
    let got = futures_util::future::join_all(runs).await;
    for (i, r) in got.into_iter().enumerate() {
        assert_eq!(r, Ok(json!(i * 2)));
    }
}

/// When the helper is sandboxed: the session's sandbox on and a machine
/// that can; never with `"enabled": false` or where it can't. The policy
/// writes nowhere, has no network, and protects what a `read` deny names
/// as well as the secret files.
#[test]
fn the_helper_is_sandboxed_where_commands_are() {
    let no = Support::No("test".into());
    let on = Settings::default();
    let off = Settings {
        enabled: Some(false),
        ..Default::default()
    };
    let allowlist = Settings {
        network: Some(Network::Allowlist),
        ..Default::default()
    };
    let all = Settings {
        network: Some(Network::All),
        write: vec!["/tmp/extra".into()],
        ..Default::default()
    };
    let deny = Rule::new("read", "/opt/vault-test/*", Effect::Deny);
    assert!(helper_sandbox(&on, &Support::Yes, &[]).unwrap().is_some());
    assert!(helper_sandbox(&allowlist, &Support::Yes, &[])
        .unwrap()
        .is_some());
    assert!(helper_sandbox(&off, &Support::Yes, &[]).unwrap().is_none());
    assert!(helper_sandbox(&on, &no, &[]).unwrap().is_none());
    let run = Settings {
        unsupported: Some(crate::sandbox::Unsupported::Run),
        ..Default::default()
    };
    assert!(helper_sandbox(&run, &no, &[]).unwrap().is_none());
    // A check that didn't answer refuses the program rather than running
    // the helper unsandboxed, whatever `unsupported` says; with the
    // sandbox off there is nothing to check.
    let unanswered = Support::Unanswered("the check didn't answer".into());
    for s in [&on, &run] {
        let e = helper_sandbox(s, &unanswered, &[]).unwrap_err();
        assert!(
            e.contains("didn't answer") && e.starts_with("Not run"),
            "{e}"
        );
    }
    assert!(helper_sandbox(&off, &unanswered, &[]).unwrap().is_none());
    // Whatever the settings allow commands, the helper gets none of it.
    let p = helper_sandbox(&all, &Support::Yes, std::slice::from_ref(&deny))
        .unwrap()
        .unwrap();
    assert_eq!(p.network, Network::None);
    assert!(p.write.is_empty());
    assert!(p.sockets.is_empty());
    assert!(p.protected.iter().any(|x| x.starts_with("/opt/vault-test")));
    let home = dirs::home_dir().unwrap();
    assert!(p.refuses_read(&crate::sandbox::canonical(
        &home.join(".ssh").join("id_ed25519")
    )));
    assert!(!p.writes(&crate::sandbox::canonical(&std::env::temp_dir())));
}
