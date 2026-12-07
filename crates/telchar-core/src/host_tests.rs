//! Tests for the host of background sessions (D92).

use super::*;
use std::path::PathBuf;
use std::time::{Duration, Instant};

#[test]
fn the_config_hides_tmux_and_detaches_on_ctrl_bracket() {
    let c = conf();
    for line in [
        "set -g status off",
        "set -g prefix None",
        "unbind -a",
        "bind -n C-] detach-client",
        "set -g mouse on",
        "set -g default-terminal tmux-256color",
    ] {
        assert!(c.lines().any(|l| l == line), "{line:?} in\n{c}");
    }
    // No other key is bound, and Ctrl-b (a Telchar key) isn't tmux's.
    assert_eq!(
        c.lines().filter(|l| l.starts_with("bind")).count(),
        1,
        "{c}"
    );
    assert!(!c.contains("C-b"), "{c}");
}

#[test]
fn only_session_ids_name_background_sessions() {
    for ok in ["ses_1a23d6823e4b244cb", "ses_X1"] {
        assert!(valid_session(ok), "{ok}");
    }
    for bad in [
        "",
        "ses_",
        "1a23",
        "ses_a b",
        "ses_a;rm",
        "ses_../x",
        "=ses_a",
        &format!("ses_{}", "a".repeat(65)),
    ] {
        assert!(!valid_session(bad), "{bad:?}");
    }
}

#[test]
fn the_list_is_kept_and_a_bad_file_is_empty() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("host").join("sessions.json");
    assert!(load(&p).is_empty());
    let e = vec![Entry {
        session: "ses_a1".into(),
        directory: "/home/me/app".into(),
        by: Some("My iPhone".into()),
        started: 5,
    }];
    save(&p, &e).unwrap();
    assert_eq!(load(&p), e);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&p).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    std::fs::write(&p, b"{").unwrap();
    assert!(load(&p).is_empty());
}

#[test]
fn a_background_session_runs_the_ui_continuing_it() {
    assert_eq!(ui_args("ses_a1"), ["--session", "ses_a1", "--any-folder"]);
}

/// A tmux to test with: `TELCHAR_TEST_TMUX`, else one on `PATH`.
fn test_tmux() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("TELCHAR_TEST_TMUX") {
        return Some(PathBuf::from(p));
    }
    std::env::var_os("PATH").and_then(|p| {
        std::env::split_paths(&p)
            .map(|d| d.join("tmux"))
            .find(|c| c.is_file())
    })
}

fn wait(what: &str, mut done: impl FnMut() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(start.elapsed() < Duration::from_secs(10), "{what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[cfg(unix)]
#[test]
fn sessions_start_list_and_stop_on_the_private_socket_only() {
    let Some(program) = test_tmux() else { return };
    // Under /tmp: short enough for the socket path.
    let d = tempfile::tempdir_in("/tmp").unwrap();
    let t = Tmux::in_dir(program, &d.path().join("host")).unwrap();
    assert!(t.list().is_empty(), "no server yet");
    let work = d.path().join("work");
    std::fs::create_dir_all(&work).unwrap();
    // A stand-in UI: records where it ran and what it was told, then waits.
    let ui = d.path().join("ui.sh");
    telchar_test_support::write_executable(
        &ui,
        "#!/bin/sh\necho \"$PWD $TELCHAR_BACKGROUND $*\" > \"$(dirname \"$0\")/ran\"\nexec sleep 30\n",
    );
    t.start("ses_a1", &work, &ui, &ui_args("ses_a1")).unwrap();
    let ran = d.path().join("ran");
    wait("the UI ran", || ran.exists());
    let line = std::fs::read_to_string(&ran).unwrap();
    let (pwd, rest) = line.trim().split_once(' ').unwrap();
    assert_eq!(
        std::path::Path::new(pwd).canonicalize().unwrap(),
        work.canonicalize().unwrap(),
        "it runs in the session's folder"
    );
    assert_eq!(
        rest, "1 --session ses_a1 --any-folder",
        "told it's a background session"
    );
    assert_eq!(t.list(), vec![("ses_a1".to_string(), 0)]);
    assert!(t.running("ses_a1"));
    // A second one, and the same name again is refused.
    t.start("ses_b2", &work, &ui, &[]).unwrap();
    assert_eq!(t.list().len(), 2);
    assert!(t.start("ses_a1", &work, &ui, &[]).is_err());
    // Bad names never reach tmux.
    assert!(t.start("not-a-session", &work, &ui, &[]).is_err());
    assert!(t.stop("=ses_a1").is_err());
    // Stopping one leaves the other.
    t.stop("ses_a1").unwrap();
    wait("ses_a1 stopped", || !t.running("ses_a1"));
    assert!(t.running("ses_b2"));
    assert!(t.socket.exists(), "the private socket");
    t.stop("ses_b2").unwrap();
    let _ = t.command().arg("kill-server").output();
}

#[cfg(unix)]
#[test]
fn the_host_keeps_its_list_in_step_and_reopens_after_a_restart() {
    let Some(program) = test_tmux() else { return };
    let d = tempfile::tempdir_in("/tmp").unwrap();
    let t = Tmux::in_dir(program, &d.path().join("host")).unwrap();
    let ui = d.path().join("ui.sh");
    telchar_test_support::write_executable(&ui, "#!/bin/sh\nexec sleep 60\n");
    let work = d.path().join("work");
    std::fs::create_dir_all(&work).unwrap();
    let h = Host {
        tmux: t.clone(),
        state: d.path().join("state/sessions.json"),
        program: ui,
    };
    let e = |id: &str| Entry {
        session: id.into(),
        directory: work.display().to_string(),
        by: None,
        started: 1,
    };
    h.start(e("ses_a1")).unwrap();
    h.start(e("ses_b2")).unwrap();
    assert_eq!(h.running().len(), 2);
    // A folder that isn't one, or a bad id, is refused and not kept.
    let mut bad = e("ses_c3");
    bad.directory = "/nonexistent/x".into();
    assert!(h.start(bad).is_err());
    assert!(h.start(e("nope")).is_err());
    assert_eq!(load(&h.state).len(), 2);
    // Stopped by the host: gone from the list too.
    h.stop("ses_a1").unwrap();
    wait("ses_a1 stopped", || !t.running("ses_a1"));
    assert_eq!(
        load(&h.state)
            .iter()
            .map(|e| e.session.as_str())
            .collect::<Vec<_>>(),
        ["ses_b2"]
    );
    // A reboot: the tmux server is gone; restore reopens what was kept.
    let _ = t.command().arg("kill-server").output();
    wait("server gone", || t.list().is_empty());
    let r = h.restore();
    assert_eq!(r.len(), 1);
    assert!(r[0].1.is_ok(), "{r:?}");
    assert!(t.running("ses_b2"));
    // Exited from inside: sync drops it.
    t.stop("ses_b2").unwrap();
    wait("ses_b2 ended", || !t.running("ses_b2"));
    assert_eq!(h.sync(), ["ses_b2"]);
    assert!(load(&h.state).is_empty());
    // A kept session whose folder went away isn't reopened, and is dropped.
    let gone = d.path().join("gone");
    std::fs::create_dir_all(&gone).unwrap();
    let mut g = e("ses_d4");
    g.directory = gone.display().to_string();
    save(&h.state, &[g]).unwrap();
    std::fs::remove_dir(&gone).unwrap();
    let r = h.restore();
    assert!(r[0].1.as_ref().unwrap_err().contains("is gone"));
    assert!(load(&h.state).is_empty());
    let _ = t.command().arg("kill-server").output();
}

#[test]
fn no_agent_may_edit_the_hosts_files() {
    use crate::permission::{base_rules, evaluate, Effect};
    let rules = base_rules();
    let mut targets = vec![settings_path(), state_path()];
    if let Ok(d) = dir() {
        targets.push(d.join("tmux.conf"));
        targets.push(d.clone());
    }
    if let Some(s) = service_path() {
        targets.push(s);
    }
    for t in targets {
        let t = t.display().to_string();
        assert_eq!(evaluate("edit", &t, &rules), Effect::Deny, "{t}");
    }
    // Reading them is the ordinary rules' business; only edits are denied.
    assert_ne!(
        evaluate("read", &state_path().display().to_string(), &rules),
        Effect::Deny
    );
    // The protected list names each place, folders with their contents.
    let p = protected_paths();
    assert!(p.contains(&settings_path().display().to_string()), "{p:?}");
    assert!(p.iter().any(|x| x.ends_with("host/*")), "{p:?}");
}

#[test]
fn the_login_service_file_is_the_platforms_own() {
    let s = service_path().unwrap().display().to_string();
    if cfg!(target_os = "macos") {
        assert!(
            s.ends_with("Library/LaunchAgents/com.skepticdogsoftware.telchar.host.plist"),
            "{s}"
        );
    } else {
        assert!(s.ends_with("systemd/user/telchar-host.service"), "{s}");
    }
}

/// Fixed: the list used a tab between fields, which tmux prints as `_`
/// without a UTF-8 locale (under launchd), so no session was ever found.
#[cfg(unix)]
#[test]
fn sessions_are_listed_without_a_utf8_locale() {
    let Some(program) = test_tmux() else { return };
    let d = tempfile::tempdir_in("/tmp").unwrap();
    let t = Tmux::in_dir(program, &d.path().join("host")).unwrap();
    let work = d.path().join("w");
    std::fs::create_dir_all(&work).unwrap();
    t.start(
        "ses_loc1",
        &work,
        std::path::Path::new("/bin/sleep"),
        &["60".into()],
    )
    .unwrap();
    // The listing as a launchd service runs it: no locale at all.
    let mut c = t.command();
    c.env_clear().env("PATH", "/usr/bin:/bin");
    let out = c
        .args(["list-sessions", "-F", "#{session_name} #{session_attached}"])
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.lines().any(|l| l.starts_with("ses_loc1 ")), "{text}");
    t.stop("ses_loc1").unwrap();
    let _ = t.command().arg("kill-server").output();
}
