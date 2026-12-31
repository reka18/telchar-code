//! A command template's `` !`cmd` `` runs as the `shell` tool's commands
//! do: checked by the same permission checks first, then under the same
//! sandbox policy (writes, protected paths, network) with the session's
//! own `TMPDIR`, and refused where they are refused (`sudo`, a machine
//! that can't sandbox). See `docs/design/sandbox.md`.

use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Once};
use telchar_core::command::Command;
use telchar_core::config::{self, Loaded, Sources};
use telchar_core::permission::{Fixed, Reply};
use telchar_core::sandbox::{self, support, Support, RUN_SETTING};
use telchar_core::session::{Options, Session};

fn isolate() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let dir = tempfile::Builder::new()
            .prefix("telchar-template-sandbox-")
            .tempdir()
            .unwrap()
            .keep();
        std::env::set_var("XDG_DATA_HOME", dir.join("data"));
        std::env::set_var("XDG_STATE_HOME", dir.join("state"));
        std::env::set_var("XDG_CACHE_HOME", dir.join("cache"));
    });
}

/// A project (with `.git`), a global config folder, and a folder outside
/// the project whose path the project's `p` file holds, so a command can
/// compute it where the analysis can't see it.
struct World {
    _t: tempfile::TempDir,
    global: PathBuf,
    repo: PathBuf,
    out: PathBuf,
}

fn world_named(project: &str) -> World {
    isolate();
    let t = tempfile::tempdir().unwrap();
    let base = t.path().canonicalize().unwrap();
    let global = base.join("config");
    let repo = base.join(project);
    let out = base.join("outside");
    for d in [&global, &repo, &out] {
        std::fs::create_dir_all(d).unwrap();
    }
    std::fs::create_dir_all(repo.join(".git")).unwrap();
    std::fs::write(repo.join("p"), out.display().to_string()).unwrap();
    World {
        _t: t,
        global,
        repo,
        out,
    }
}

fn world() -> World {
    world_named("app")
}

/// Config with every permission allowed, plus `extra`.
fn load(w: &World, extra: Value) -> Loaded {
    let mut c = json!({
        "model": "fake/m",
        "snapshots": false,
        "providers": {"fake": {"protocol": "openai-chat", "settings": {"baseURL": "http://127.0.0.1:9/v1", "apiKey": "x"}}},
        "permissions": [{"action": "*", "resource": "*", "effect": "allow"}],
    });
    if let (Some(c), Some(e)) = (c.as_object_mut(), extra.as_object()) {
        for (k, v) in e {
            if k == "permissions" {
                c["permissions"]
                    .as_array_mut()
                    .unwrap()
                    .extend(v.as_array().unwrap().iter().cloned());
            } else {
                c.insert(k.clone(), v.clone());
            }
        }
    }
    let s = Sources {
        global_dir: w.global.clone(),
        file: None,
        content: Some(c.to_string()),
        project: true,
        per_repo: true,
    };
    config::load_from(&w.repo, &s).unwrap()
}

fn session(w: &World, l: &Loaded) -> Session {
    Session::new(
        l,
        w.repo.clone(),
        Options {
            agent: Some("build".into()),
            model: None,
            resume: None,
            title: Some("t".into()),
            parent: None,
            mcp: None,
            questioner: None,
            id: None,
        },
        Arc::new(Fixed(Reply::Once(None))),
        None,
    )
    .unwrap()
}

fn template(t: &str) -> Command {
    Command {
        template: t.into(),
        ..Default::default()
    }
}

fn supported() -> bool {
    support() == Support::Yes
}

async fn expand(s: &Session, t: &str) -> Result<String, String> {
    s.expand_command(&template(t), "")
        .await
        .map_err(|e| format!("{e:#}"))
}

/// Expand where the sandbox works; elsewhere check the template was
/// refused and say so (`None`).
async fn sandboxed(s: &Session, t: &str) -> Option<String> {
    let r = expand(s, t).await;
    if !supported() {
        let e = r.expect_err("refused where the sandbox can't work");
        assert!(e.contains(RUN_SETTING), "{e}");
        return None;
    }
    Some(r.unwrap())
}

fn seen_tmpdir(o: &str) -> PathBuf {
    let line = o
        .lines()
        .find_map(|l| l.split_once("TMPDIR=").map(|(_, r)| r))
        .unwrap_or_else(|| panic!("no TMPDIR in {o}"));
    PathBuf::from(line.trim().trim_end_matches('/'))
}

/// Regression: a template's command could write wherever you can, since
/// it didn't run in the sandbox.
#[tokio::test(flavor = "multi_thread")]
async fn a_template_command_cannot_write_outside_the_project() {
    let w = world();
    let l = load(&w, json!({}));
    let s = session(&w, &l);
    let t = r#"Result: !`d=$(cat p); echo pwn > "$d/f"; echo inside > in.txt; echo ran`"#;
    let Some(o) = sandboxed(&s, t).await else {
        return;
    };
    assert!(!w.out.join("f").exists(), "the template escaped: {o}");
    assert!(w.repo.join("in.txt").is_file(), "{o}");
    assert!(o.contains("ran"), "{o}");
    assert!(o.contains("The sandbox refused a write"), "{o}");
}

/// Regression: a template's command used the system temp folder, not the
/// session's own.
#[tokio::test(flavor = "multi_thread")]
async fn a_template_command_gets_the_sessions_own_tmpdir() {
    let w = world();
    let l = load(&w, json!({}));
    let s = session(&w, &l);
    let Some(o) = sandboxed(&s, r#"!`echo "TMPDIR=$TMPDIR"; printf x > "$TMPDIR/t"`"#).await else {
        return;
    };
    let tmp = seen_tmpdir(&o);
    assert_eq!(tmp, sandbox::session_tmp(&s.id).unwrap());
    assert!(tmp.join("t").is_file());
    // The session holds it; once the session is gone, it goes too.
    assert!(!sandbox::tmp::sweep_in(&sandbox::tmp::root()).contains(&tmp));
    assert!(tmp.join("t").is_file());
    drop(s);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while tmp.exists() {
        assert!(std::time::Instant::now() < deadline, "the folder stayed");
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_template_command_cannot_read_a_protected_path() {
    let w = world();
    std::fs::write(w.out.join("secret"), "s3cret").unwrap();
    std::fs::write(w.out.join("public"), "hello").unwrap();
    let deny = json!({"permissions": [{"action": "read", "resource": format!("{}/secret", w.out.display()), "effect": "deny"}]});
    let l = load(&w, deny);
    let s = session(&w, &l);
    let t = r#"!`d=$(cat p); cat "$d/public"; cat "$d/secret"`"#;
    let Some(o) = sandboxed(&s, t).await else {
        return;
    };
    assert!(o.contains("hello"), "{o}");
    assert!(!o.contains("s3cret"), "{o}");
    assert!(o.contains("The sandbox protects"), "{o}");
}

/// A folder your rules let commands write is in the template's policy
/// too, as it is in the `shell` tool's.
#[tokio::test(flavor = "multi_thread")]
async fn a_template_command_may_write_a_folder_approved_for_it() {
    let w = world();
    let allow = json!({"permissions": [{"action": "external_directory", "resource": format!("{}/*", w.out.display()), "effect": "allow"}]});
    let l = load(&w, allow);
    let s = session(&w, &l);
    let t = r#"!`d=$(cat p); echo ok > "$d/f"; echo done`"#;
    let Some(o) = sandboxed(&s, t).await else {
        return;
    };
    assert_eq!(
        std::fs::read_to_string(w.out.join("f")).unwrap(),
        "ok\n",
        "{o}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn sudo_in_a_template_is_refused_before_anything_runs() {
    let w = world();
    let l = load(&w, json!({}));
    let s = session(&w, &l);
    let e = expand(&s, "!`touch first` !`sudo -n true`")
        .await
        .unwrap_err();
    if supported() {
        assert!(e.contains("sudo can't gain privileges"), "{e}");
    } else {
        assert!(e.contains(RUN_SETTING), "{e}");
    }
    assert!(!w.repo.join("first").exists(), "a command ran: {e}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_machine_that_cant_sandbox_refuses_template_commands() {
    let w = world();
    let l = load(&w, json!({}));
    let s = session(&w, &l);
    s.jobs()
        .set_sandbox_support(Some(Support::No("a test machine".into())));
    let e = expand(&s, "!`touch marker`").await.unwrap_err();
    assert!(e.contains(RUN_SETTING), "{e}");
    assert!(e.contains("a test machine"), "{e}");
    assert!(!w.repo.join("marker").exists());

    // `"unsupported": "run"` runs them, unsandboxed, as the shell tool's.
    let l = load(&w, json!({"sandbox": {"unsupported": "run"}}));
    let s = session(&w, &l);
    s.jobs()
        .set_sandbox_support(Some(Support::No("a test machine".into())));
    expand(&s, r#"!`d=$(cat p); echo x > "$d/run"`"#)
        .await
        .unwrap();
    assert!(w.out.join("run").exists());
}

/// A check whether the sandbox works that didn't answer refuses a
/// template's commands even with `"unsupported": "run"`; a template that
/// runs no command expands as ever (#523).
#[tokio::test(flavor = "multi_thread")]
async fn an_unanswered_check_refuses_template_commands_even_with_run() {
    let w = world();
    let l = load(&w, json!({"sandbox": {"unsupported": "run"}}));
    let s = session(&w, &l);
    s.jobs().set_sandbox_support(Some(Support::Unanswered(
        "the check didn't answer (simulated)".into(),
    )));
    let e = expand(&s, "!`touch marker`").await.unwrap_err();
    assert!(e.contains("couldn't tell"), "{e}");
    assert!(e.contains("simulated"), "{e}");
    assert!(!e.contains(RUN_SETTING), "{e}");
    assert!(!w.repo.join("marker").exists());
    assert_eq!(
        expand(&s, "no command here, just `code`").await.unwrap(),
        "no command here, just `code`"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn with_the_sandbox_off_template_commands_run_unsandboxed() {
    let w = world();
    let l = load(&w, json!({"sandbox": {"enabled": false}}));
    let s = session(&w, &l);
    let o = expand(
        &s,
        r#"!`d=$(cat p); echo x > "$d/off"; echo "TMPDIR=$TMPDIR"`"#,
    )
    .await
    .unwrap();
    assert!(w.out.join("off").exists(), "{o}");
    assert!(!o.contains("telchar-sandbox-"), "{o}");
}

#[tokio::test(flavor = "multi_thread")]
async fn network_none_applies_to_template_commands() {
    let Some(perl) = ["/usr/bin/perl", "/bin/perl"]
        .into_iter()
        .find(|p| Path::new(p).is_file())
    else {
        return;
    };
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let probe = format!(
        r#"{perl} -MIO::Socket::INET -e 'print IO::Socket::INET->new(PeerAddr => "127.0.0.1:{port}", Timeout => 5) ? "CONNECTED" : "REFUSED"'"#
    );
    let w = world();
    let l = load(&w, json!({"sandbox": {"network": "none"}}));
    let s = session(&w, &l);
    let Some(o) = sandboxed(&s, &format!("!`{probe}`")).await else {
        return;
    };
    assert!(o.contains("REFUSED"), "{o}");
    // With the network open (the default), it connects.
    let l = load(&w, json!({}));
    let s = session(&w, &l);
    let o = sandboxed(&s, &format!("!`{probe}`")).await.unwrap();
    assert!(o.contains("CONNECTED"), "{o}");
    drop(listener);
}

/// The permission checks still come first: a deny refuses without running
/// anything, whatever the sandbox would allow.
#[tokio::test(flavor = "multi_thread")]
async fn a_deny_rule_still_refuses_a_template_command() {
    let w = world();
    let deny =
        json!({"permissions": [{"action": "shell", "resource": "touch *", "effect": "deny"}]});
    let l = load(&w, deny);
    let s = session(&w, &l);
    let e = expand(&s, "!`echo a > a.txt` !`touch b`")
        .await
        .unwrap_err();
    assert!(e.contains("not running"), "{e}");
    assert!(!w.repo.join("a.txt").exists());
    assert!(!w.repo.join("b").exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn unicode_project_paths_work() {
    let w = world_named("prøjekt 日本");
    let l = load(&w, json!({}));
    let s = session(&w, &l);
    let Some(o) = sandboxed(
        &s,
        r#"!`echo hi > "ünï.txt"; d=$(cat p); echo pwn > "$d/f"; echo "TMPDIR=$TMPDIR"`"#,
    )
    .await
    else {
        return;
    };
    assert!(w.repo.join("ünï.txt").is_file(), "{o}");
    assert!(!w.out.join("f").exists(), "{o}");
    assert_eq!(seen_tmpdir(&o), sandbox::session_tmp(&s.id).unwrap());
}

/// Two at a time, several sessions at once: each command gets its own
/// session's folder and none escapes.
#[tokio::test(flavor = "multi_thread")]
async fn many_template_commands_at_once() {
    let w = world();
    let l = load(&w, json!({}));
    let sessions: Vec<Session> = (0..4).map(|_| session(&w, &l)).collect();
    let t =
        r#"!`echo "TMPDIR=$TMPDIR"` !`d=$(cat p); echo pwn > "$d/f$$"` !`echo "TMPDIR=$TMPDIR"`"#;
    let runs = futures_util::future::join_all(sessions.iter().map(|s| expand(s, t))).await;
    for (s, r) in sessions.iter().zip(runs) {
        if !supported() {
            assert!(r.unwrap_err().contains(RUN_SETTING));
            continue;
        }
        let o = r.unwrap();
        assert_eq!(seen_tmpdir(&o), sandbox::session_tmp(&s.id).unwrap(), "{o}");
    }
    let escaped: Vec<_> = std::fs::read_dir(&w.out).unwrap().flatten().collect();
    assert!(escaped.is_empty(), "{escaped:?}");
}
