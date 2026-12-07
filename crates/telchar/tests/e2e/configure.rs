//! `telchar configure` (D92) in a terminal: installing the host's login
//! service (with the service manager's commands logged, never run), adding
//! an allowed folder, and uninstalling.

use crate::harness::Env;
use crate::tui::Ui;
use std::path::PathBuf;

/// The service file's place in `home` on this platform.
fn service_file(home: &std::path::Path) -> PathBuf {
    if cfg!(target_os = "macos") {
        home.join("Library/LaunchAgents/com.skepticdogsoftware.telchar.host.plist")
    } else {
        home.join(".config/systemd/user/telchar-host.service")
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn configure_installs_the_host_adds_a_folder_and_uninstalls() {
    let e = Env::new();
    let short = tempfile::tempdir_in("/tmp").unwrap();
    // A stand-in for Telchar's tmux: the install only checks it's there
    // and Telchar's own; nothing here runs a session.
    let tmux = short.path().join("tmux");
    telchar_test_support::write_executable(&tmux, "#!/bin/sh\nexit 0\n");
    let log = short.path().join("service.log");
    std::fs::create_dir_all(e.home.join("code/app")).unwrap();
    let vars = [
        ("TELCHAR_TMUX", tmux.to_str().unwrap()),
        (
            "TELCHAR_HOST_DIR",
            &*short.path().join("h").display().to_string(),
        ),
        ("TELCHAR_SERVICE_LOG", log.to_str().unwrap()),
    ];
    let vars: Vec<(&str, &str)> = vars.iter().map(|(k, v)| (*k, &**v)).collect();
    let Some(mut ui) = Ui::start_with(&e, "configure", &vars) else {
        return;
    };
    // The first time, it offers the host.
    ui.wait_on_screen("Install the host?").await;
    ui.send(b"y").await;
    ui.wait_on_screen("Installed the host").await;
    let file = service_file(&e.home);
    let text = std::fs::read_to_string(&file).unwrap();
    assert!(text.contains("__host"), "{text}");
    let logged = std::fs::read_to_string(&log).unwrap();
    if cfg!(target_os = "macos") {
        assert!(logged.contains("launchctl bootstrap gui/"), "{logged}");
    } else {
        assert!(
            logged.contains("systemctl --user enable --now telchar-host.service"),
            "{logged}"
        );
    }
    // Add ~/code/app.
    ui.send(b"\x1b[B").await;
    ui.send(b"\r").await;
    ui.wait_on_screen("Add a folder: ~/").await;
    ui.send(b"code/app\r").await;
    ui.wait_on_screen("Added ~/code/app.").await;
    let saved = std::fs::read_to_string(e.data.join("telchar/hosting.json")).unwrap();
    let want = e.home.join("code/app").canonicalize().unwrap();
    assert!(saved.contains(&*want.display().to_string()), "{saved}");
    // Back to Host, and uninstall.
    for _ in 0..3 {
        ui.send(b"k").await;
    }
    ui.send(b"u").await;
    ui.wait_on_screen("Uninstall the host?").await;
    ui.send(b"y").await;
    ui.wait_on_screen("Uninstalled the host.").await;
    assert!(!file.exists());
    let logged = std::fs::read_to_string(&log).unwrap();
    if cfg!(target_os = "macos") {
        assert!(
            logged
                .lines()
                .last()
                .unwrap()
                .starts_with("launchctl bootout gui/"),
            "{logged}"
        );
    } else {
        assert!(
            logged.contains("systemctl --user disable --now"),
            "{logged}"
        );
    }
    ui.send(b"q").await;
    ui.read_to_end().await;
    assert!(ui.status().await.success());
}

#[test]
fn configure_needs_a_terminal() {
    let e = Env::new();
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_telchar"))
        .arg("configure")
        .current_dir(&e.project)
        .env_clear()
        .envs(e.vars())
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("run it in a terminal"));
    // Nothing was written.
    assert!(!e.data.join("telchar/hosting.json").exists());
}
