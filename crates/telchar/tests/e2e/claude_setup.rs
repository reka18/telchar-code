//! Choosing Claude without Claude Code (D114), through the real binary:
//! `telchar auth login claude-agent` and `/login` on a pseudo-terminal,
//! against a fake release server (a loopback copy of downloads.claude.ai,
//! signed with a test key only a test build can swap in) whose binary is
//! a fake installer that puts a fake `claude` in the test's own
//! `$HOME/.local/bin`. Nothing reaches the network, the real Claude Code,
//! or your own home, config, keychain or PATH.

use crate::harness::Env;
use crate::tui::{no_claude_path, Ui};
use serde_json::json;
use telchar_test_support::claude_release::{self as fake, Server, TestKey};

const VERSION: &str = "2.1.300";
const API_KEY: &str = "sk-ant-api03-claude-setup-e2e-secret-4f1c";

/// A world with no `claude` anywhere it looks, and a fake release.
struct Setup {
    e: Env,
    server: Server,
    vars: Vec<(String, String)>,
}

impl Setup {
    /// `None` (skipped) where a `claude` sits in the system folders or
    /// `python3` is missing (the fake `claude`'s login check uses it).
    fn new() -> Option<Setup> {
        let (path_var, path) = no_claude_path()?;
        if crate::harness::python().is_none() {
            eprintln!("skipped: python3 is not installed");
            return None;
        }
        let e = Env::new();
        e.config("http://127.0.0.1:9/v1", json!({}));
        let key = TestKey::new("E2E Release Signing");
        let key_file = e.root.join("release-key.asc");
        std::fs::write(&key_file, key.public_armored()).unwrap();
        let server = Server::start();
        server.release(&key, VERSION, &fake::installer(VERSION, VERSION, "e2e"));
        let codesign = fake::fake_codesign(&e.root, &e.root.join("codesign.log"), true);
        let p = |p: &std::path::Path| p.display().to_string();
        let vars = vec![
            (path_var.to_string(), path.to_string()),
            ("TELCHAR_CLAUDE_DOWNLOADS_URL".into(), server.url.clone()),
            ("TELCHAR_CLAUDE_TEST_KEY".into(), p(&key_file)),
            ("TELCHAR_CLAUDE_TEST_CODESIGN".into(), p(&codesign)),
        ];
        Some(Setup { e, server, vars })
    }

    fn with(&mut self, k: &str, v: &str) -> &mut Self {
        self.vars.push((k.into(), v.into()));
        self
    }

    fn ui(&self, args: &str) -> Option<Ui> {
        let vars: Vec<(&str, &str)> = self
            .vars
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        Ui::start_with(&self.e, args, &vars).map(Ui::traced)
    }

    fn installed(&self) -> bool {
        self.e.home.join(".local/bin/claude").exists()
    }

    fn installer_ran(&self) -> Option<String> {
        std::fs::read_to_string(self.e.home.join("installer-ran")).ok()
    }

    fn auth(&self) -> serde_json::Value {
        std::fs::read_to_string(self.e.data.join("telchar/auth.json"))
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn auth_login_installs_after_yes_then_logs_in_and_saves_the_models() {
    let Some(mut s) = Setup::new() else { return };
    // A proxy reaches `claude install` (the loopback server is exempt).
    s.with("HTTPS_PROXY", "http://proxy.invalid:3128")
        .with("NO_PROXY", "127.0.0.1,localhost");
    let Some(mut ui) = s.ui("auth login claude-agent") else {
        return;
    };
    ui.wait_for("How do you want to use Claude?").await;
    ui.wait_for("Which (number, Enter for 1):").await;
    ui.send(b"1\r").await;
    ui.wait_for(&format!("Telchar will download Claude Code {VERSION}"))
        .await;
    ui.wait_for("31DD DE24 DDFA B679 F42D 7BD2 BAA9 29FF 1A7E CACE")
        .await;
    ui.wait_for("Install it? [y/N]").await;
    assert!(!s.server.binary_fetched(), "downloaded before yes");
    ui.send(b"y\r").await;
    ui.wait_for("Claude Code successfully installed!").await;
    ui.wait_for("isn't on your PATH").await;
    // Claude Code's own login first, and the default.
    ui.wait_for("Sign in to your Claude subscription").await;
    ui.wait_for("1. Use Claude Code's own login").await;
    ui.send(b"\r").await;
    ui.wait_for("fake claude auth login").await;
    ui.wait_for(&format!(
        "Claude Code {VERSION} is signed in; 2 models saved"
    ))
    .await;
    ui.read_to_end().await;
    assert!(s.installed());
    let ran = s.installer_ran().unwrap();
    assert!(ran.contains(&format!("args=install {VERSION}")), "{ran}");
    assert!(ran.contains("proxy=http://proxy.invalid:3128"), "{ran}");
    let models = std::fs::read_to_string(s.e.data.join("telchar/claude-agent/models.json"))
        .expect("the models were saved");
    assert!(models.contains("opus"), "{models}");
    // The version check and the install ran in this order.
    let calls = std::fs::read_to_string(s.e.home.join("claude-calls")).unwrap_or_default();
    assert!(calls.contains("auth login"), "{calls}");
    // `auth list` names the copy and the PATH note.
    let vars: Vec<(&str, &str)> = s
        .vars
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    let mut c = s.e.command(&["auth", "list"]);
    c.envs(vars.iter().copied());
    let out = crate::harness::finish(c.spawn().unwrap()).await;
    let launcher = s.e.home.join(".local/bin/claude");
    assert!(
        out.stdout
            .contains(&format!("Claude Code at {}", launcher.display())),
        "{}",
        out.both()
    );
    assert!(out.stdout.contains("isn't on your PATH"), "{}", out.both());
}

#[tokio::test(flavor = "multi_thread")]
async fn no_and_ctrl_c_install_nothing() {
    for answer in [&b"n\r"[..], b"\r", b"\x03"] {
        let Some(s) = Setup::new() else { return };
        let Some(mut ui) = s.ui("auth login claude-agent") else {
            return;
        };
        ui.wait_for("How do you want to use Claude?").await;
        ui.send(b"1\r").await;
        ui.wait_for("Install it? [y/N]").await;
        ui.send(answer).await;
        ui.read_to_end().await;
        assert!(!s.installed(), "{answer:?}");
        assert_eq!(s.installer_ran(), None, "{answer:?}");
        assert!(!s.server.binary_fetched(), "{answer:?}");
        assert!(
            crate::tui::plain(&ui.screen).contains("Claude wasn't set up"),
            "{answer:?}: {}",
            crate::tui::plain(&ui.screen)
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn use_the_api_reaches_the_key_entry_and_saves_it() {
    let Some(s) = Setup::new() else { return };
    let Some(mut ui) = s.ui("auth login claude-agent") else {
        return;
    };
    ui.wait_for("How do you want to use Claude?").await;
    ui.send(b"2\r").await;
    ui.wait_for("Open it in the browser? [y/N]").await;
    ui.send(b"n\r").await;
    ui.wait_for("API key for anthropic:").await;
    ui.send(API_KEY.as_bytes()).await;
    ui.send(b"\r").await;
    ui.wait_for("Saved a key for anthropic").await;
    ui.read_to_end().await;
    assert_eq!(s.auth()["anthropic"]["key"], API_KEY);
    assert!(!ui.screen.contains(API_KEY), "the key was echoed");
    assert!(
        s.server.hits().is_empty(),
        "the API path contacted the downloads"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn the_sign_in_picker_asks_too_and_installs_nothing_on_no() {
    let Some(s) = Setup::new() else { return };
    let Some(mut ui) = s.ui("auth login") else {
        return;
    };
    ui.wait_for("Provider to sign in to").await;
    ui.send(b"anthropic\r").await;
    ui.wait_for("How do you want to use Claude?").await;
    ui.send(b"1\r").await;
    ui.wait_for("Install it? [y/N]").await;
    ui.send(b"no\r").await;
    ui.wait_for("Nothing was installed.").await;
    ui.read_to_end().await;
    assert!(!s.installed());
    assert!(!s.server.binary_fetched());
}

#[tokio::test(flavor = "multi_thread")]
async fn piped_input_cannot_answer_and_nothing_is_fetched() {
    let Some(s) = Setup::new() else { return };
    let mut c = s.e.command(&["auth", "login", "claude-agent"]);
    c.envs(s.vars.iter().map(|(k, v)| (k.as_str(), v.as_str())));
    c.stdin(std::process::Stdio::piped());
    let mut child = c.spawn().unwrap();
    {
        use tokio::io::AsyncWriteExt;
        let mut stdin = child.stdin.take().unwrap();
        let _ = stdin.write_all(b"1\ny\ny\n").await;
    }
    let out = crate::harness::finish(child).await;
    assert_eq!(out.code, Some(1), "{}", out.both());
    assert!(
        out.stderr
            .contains("At a terminal, run `telchar auth login claude-agent`"),
        "{}",
        out.both()
    );
    assert!(s.server.hits().is_empty());
    assert!(!s.installed());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_read_only_process_shows_the_manual_steps() {
    let Some(s) = Setup::new() else { return };
    let Some(mut ui) = s.ui("--read-only auth login claude-agent") else {
        return;
    };
    ui.wait_for("How do you want to use Claude?").await;
    ui.send(b"1\r").await;
    ui.wait_for("started with --read-only").await;
    ui.wait_for("curl -fsSL https://claude.ai/install.sh | bash")
        .await;
    ui.read_to_end().await;
    assert!(s.server.hits().is_empty());
    assert!(!s.installed());
}

#[tokio::test(flavor = "multi_thread")]
async fn running_as_root_is_refused() {
    let Some(mut s) = Setup::new() else { return };
    s.with("TELCHAR_CLAUDE_TEST_ROOT", "1");
    let Some(mut ui) = s.ui("auth login claude-agent") else {
        return;
    };
    ui.wait_for("How do you want to use Claude?").await;
    ui.send(b"1\r").await;
    ui.wait_for("Run Telchar as yourself").await;
    ui.wait_for("Use an Anthropic API key instead? [y/N]").await;
    ui.send(b"n\r").await;
    ui.read_to_end().await;
    assert!(s.server.hits().is_empty(), "nothing is fetched as root");
    assert!(!s.installed());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_claude_install_offers_retry_the_api_and_the_manual_steps() {
    let Some(s) = Setup::new() else { return };
    std::fs::write(s.e.home.join("fail-install"), "").unwrap();
    let Some(mut ui) = s.ui("auth login claude-agent") else {
        return;
    };
    ui.wait_for("How do you want to use Claude?").await;
    ui.send(b"1\r").await;
    ui.wait_for("Install it? [y/N]").await;
    ui.send(b"y\r").await;
    ui.wait_for("fake installer failed on purpose").await;
    ui.wait_for("Claude Code wasn't installed: claude install exited")
        .await;
    ui.wait_for("1. Try again").await;
    ui.wait_for("2. Use the API instead").await;
    ui.wait_for("3. Show the manual steps").await;
    ui.send(b"3\r").await;
    ui.wait_for("curl -fsSL https://claude.ai/install.sh | bash")
        .await;
    ui.read_to_end().await;
    assert!(!s.installed());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bad_signature_runs_nothing_through_the_binary() {
    let Some(s) = Setup::new() else { return };
    // The release re-signed by a key the test build wasn't given.
    let other = TestKey::new("Not The Release Key");
    s.server
        .release(&other, VERSION, &fake::installer(VERSION, VERSION, "e2e"));
    let Some(mut ui) = s.ui("auth login claude-agent") else {
        return;
    };
    ui.wait_for("How do you want to use Claude?").await;
    ui.send(b"1\r").await;
    ui.wait_for("isn't signed by the key Telchar knows").await;
    ui.wait_for("Which (number, Enter to stop):").await;
    ui.send(b"\r").await;
    ui.read_to_end().await;
    assert!(!s.server.binary_fetched());
    assert!(!s.installed());
    assert!(!crate::tui::plain(&ui.screen).contains("Install it?"));
}

#[tokio::test(flavor = "multi_thread")]
async fn installed_but_logged_out_goes_straight_to_claude_codes_login() {
    let Some(s) = Setup::new() else { return };
    let launcher = s.e.home.join(".local/bin/claude");
    std::fs::create_dir_all(launcher.parent().unwrap()).unwrap();
    telchar_test_support::write_executable(&launcher, fake::fake_claude(VERSION));
    let Some(mut ui) = s.ui("auth login claude-agent") else {
        return;
    };
    ui.wait_for("fake claude auth login").await;
    ui.wait_for("is signed in").await;
    ui.read_to_end().await;
    let shown = crate::tui::plain(&ui.screen);
    assert!(!shown.contains("How do you want to use Claude?"), "{shown}");
    assert!(s.server.hits().is_empty(), "nothing was installed");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_headless_run_never_installs() {
    let Some(s) = Setup::new() else { return };
    std::fs::write(
        s.e.config_dir.join("telchar.json"),
        json!({"model": "claude-agent/haiku", "permissions": []}).to_string(),
    )
    .unwrap();
    let mut c = s.e.command(&["run", "say hello"]);
    c.envs(s.vars.iter().map(|(k, v)| (k.as_str(), v.as_str())));
    let out = crate::harness::finish(c.spawn().unwrap()).await;
    assert_ne!(out.code, Some(0), "{}", out.both());
    // Nobody can be asked here: it says where to set Claude up.
    assert!(
        out.both().contains(
            "Claude Code isn't installed. At a terminal, run `telchar auth login claude-agent`"
        ),
        "{}",
        out.both()
    );
    assert!(
        s.server.hits().is_empty(),
        "a headless run fetched something"
    );
    assert!(!s.installed());
}

/// `/login`'s install runs on the terminal and the UI takes it back, redrawn
/// without asking the terminal where its cursor is (#376).
#[tokio::test(flavor = "multi_thread")]
async fn the_ui_asks_installs_on_the_terminal_and_comes_back_to_the_models() {
    let Some(s) = Setup::new() else { return };
    let Some(mut ui) = s.ui("") else { return };
    ui.wait_for("fake/m").await;
    ui.send(b"/login\r").await;
    ui.wait_for("type to filter").await;
    ui.send(b"claude").await;
    ui.wait_for("Claude Pro/Max (Claude Code)").await;
    ui.send(b"\r").await;
    ui.wait_for("How do you want to use Claude?").await;
    ui.wait_for("Use your Claude subscription").await;
    ui.wait_for("billed per token").await;
    // Enter: the subscription, on the terminal.
    ui.send(b"\r").await;
    ui.wait_for("Install it? [y/N]").await;
    ui.send(b"y\r").await;
    ui.wait_for("Sign in to your Claude subscription").await;
    ui.send(b"\r").await;
    ui.wait_for("Press Enter to go back to Telchar").await;
    ui.send(b"\r").await;
    // Back in the UI: the check saved the models, and the picker opens.
    ui.wait_for("Models · Claude Agent").await;
    ui.wait_for("claude-agent/opus").await;
    assert!(s.installed());
    // On a terminal that never says where its cursor is (this one), the
    // UI's redraw never asks, and the terminal's text is gone (#376).
    ui.wait_gone("Press Enter to go back to Telchar").await;
    assert!(
        !ui.screen.contains(WHERE),
        "the UI asked where the cursor is"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn the_ui_read_only_shows_the_manual_steps_and_installs_nothing() {
    let Some(s) = Setup::new() else { return };
    let Some(mut ui) = s.ui("--read-only") else {
        return;
    };
    ui.wait_for("fake/m").await;
    ui.send(b"/login\r").await;
    ui.wait_for("type to filter").await;
    ui.send(b"claude").await;
    ui.wait_for("Claude Pro/Max (Claude Code)").await;
    ui.send(b"\r").await;
    ui.wait_for("How do you want to use Claude?").await;
    ui.send(b"\r").await;
    ui.wait_for("--read-only").await;
    ui.wait_for("install.sh").await;
    assert!(s.server.hits().is_empty());
    assert!(!s.installed());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_turn_failing_for_a_missing_claude_points_to_login() {
    let Some(s) = Setup::new() else { return };
    std::fs::write(
        s.e.config_dir.join("telchar.json"),
        json!({"model": "claude-agent/haiku", "permissions": []}).to_string(),
    )
    .unwrap();
    let Some(mut ui) = s.ui("--prompt 'say hello'") else {
        return;
    };
    // What to do at the computer, as a phone shows it too.
    ui.wait_for("Claude Code isn't installed on this computer")
        .await;
    ui.wait_for("Set up Claude: /login").await;
    assert!(
        s.server.hits().is_empty(),
        "the turn's failure fetched something"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn ctrl_c_at_the_login_menu_after_the_install_runs_nothing() {
    let Some(s) = Setup::new() else { return };
    let Some(mut ui) = s.ui("auth login claude-agent") else {
        return;
    };
    ui.wait_for("How do you want to use Claude?").await;
    ui.send(b"1\r").await;
    ui.wait_for("Install it? [y/N]").await;
    ui.send(b"y\r").await;
    ui.wait_for("Sign in to your Claude subscription").await;
    // The login menu's own prompt, after its last row: the first menu's
    // "Which (number, Enter for 1):" is still on the terminal as drawn,
    // so waiting for the prompt alone could match that one (#363).
    ui.wait_for("saved by Telchar Which (number, Enter for 1):")
        .await;
    // Ctrl-C stops there: no default taken (the process ends before an
    // Enter could matter).
    ui.send(b"\x03").await;
    ui.read_to_end().await;
    let shown = crate::tui::plain(&ui.screen);
    assert!(!shown.contains("fake claude auth login"), "{shown}");
    assert!(!shown.contains("Your OAuth token"), "{shown}");
    assert!(!s.e.home.join("claude-logged-in").exists());
    assert!(shown.contains("not signed in"), "{shown}");
    assert!(s.installed(), "the install itself finished");
}

/// A Ctrl-C after the install, while Telchar checks the new copy's login
/// (before the login menu is drawn), stops at the menu: it isn't
/// forgotten, leaving the menu waiting for an answer (#363).
#[tokio::test(flavor = "multi_thread")]
async fn ctrl_c_before_the_login_menu_is_drawn_stops_there() {
    let Some(s) = Setup::new() else { return };
    // `claude auth status` waits (until the Ctrl-C ends it).
    std::fs::write(s.e.home.join("auth-status-waits"), "15").unwrap();
    let Some(mut ui) = s.ui("auth login claude-agent") else {
        return;
    };
    ui.wait_for("How do you want to use Claude?").await;
    ui.send(b"1\r").await;
    ui.wait_for("Install it? [y/N]").await;
    ui.send(b"y\r").await;
    ui.wait_for("isn't on your PATH").await;
    let started = s.e.home.join("auth-status-started");
    let waited = std::time::Instant::now();
    while !started.exists() {
        assert!(
            waited.elapsed() < std::time::Duration::from_secs(30),
            "claude auth status never ran"
        );
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    let pressed = std::time::Instant::now();
    ui.send(b"\x03").await;
    ui.read_to_end().await;
    let shown = crate::tui::plain(&ui.screen);
    // The menu is shown, its question isn't answered with its default.
    assert!(
        shown.contains("saved by Telchar Which (number, Enter for 1):"),
        "{shown}"
    );
    assert!(!shown.contains("fake claude auth login"), "{shown}");
    assert!(!s.e.home.join("claude-logged-in").exists());
    assert!(shown.contains("not signed in"), "{shown}");
    assert!(
        pressed.elapsed() < std::time::Duration::from_secs(10),
        "Telchar went on after the Ctrl-C: {:?}",
        pressed.elapsed()
    );
    assert!(s.installed(), "the install itself finished");
}

/// A Ctrl-C during the installed copy's version check (in `/login`)
/// says the copy is installed and to try again, and "Press Enter to go
/// back" still waits, so that message stays readable (#363).
#[tokio::test(flavor = "multi_thread")]
async fn ctrl_c_at_the_final_version_check_still_waits_to_go_back() {
    let Some(s) = Setup::new() else { return };
    // The installed copy's first `--version` waits (until the Ctrl-C).
    std::fs::write(s.e.home.join("version-waits"), "15").unwrap();
    let Some(mut ui) = s.ui("") else { return };
    ui.wait_for("fake/m").await;
    ui.send(b"/login\r").await;
    ui.wait_for("type to filter").await;
    ui.send(b"claude").await;
    ui.wait_for("Claude Pro/Max (Claude Code)").await;
    ui.send(b"\r").await;
    ui.wait_for("How do you want to use Claude?").await;
    ui.send(b"\r").await;
    ui.wait_for("Install it? [y/N]").await;
    ui.send(b"y\r").await;
    let started = s.e.home.join("version-started");
    let waited = std::time::Instant::now();
    while !started.exists() {
        assert!(
            waited.elapsed() < std::time::Duration::from_secs(30),
            "the installed copy's --version never ran"
        );
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    ui.send(b"\x03").await;
    ui.wait_for("its version check").await;
    ui.wait_for("was stopped. Run the same command again").await;
    ui.wait_for("Press Enter to go back to Telchar").await;
    ui.wait_still(std::time::Duration::from_millis(500)).await;
    let shown = crate::tui::plain(&ui.screen);
    assert!(!shown.contains("did not report its version"), "{shown}");
    assert!(
        !shown.contains("Claude wasn't set up"),
        "went back without waiting"
    );
    ui.send(b"\r").await;
    ui.wait_for("Claude wasn't set up").await;
    assert!(s.installed(), "the install itself finished");
}

#[tokio::test(flavor = "multi_thread")]
async fn ctrl_c_at_the_uis_terminal_prompt_installs_nothing_and_waits_to_go_back() {
    let Some(s) = Setup::new() else { return };
    let Some(mut ui) = s.ui("") else { return };
    ui.wait_for("fake/m").await;
    ui.send(b"/login\r").await;
    ui.wait_for("type to filter").await;
    ui.send(b"claude").await;
    ui.wait_for("Claude Pro/Max (Claude Code)").await;
    ui.send(b"\r").await;
    ui.wait_for("How do you want to use Claude?").await;
    ui.send(b"\r").await;
    ui.wait_for("Install it? [y/N]").await;
    // Ctrl-C (read on a thread the signal may miss), then Enter.
    ui.send(b"\x03").await;
    ui.wait_for("Nothing was installed.").await;
    // "Press Enter to go back" waits for the Enter, not the Ctrl-C.
    ui.wait_for("Press Enter to go back to Telchar").await;
    ui.wait_still(std::time::Duration::from_millis(500)).await;
    assert!(
        !crate::tui::plain(&ui.screen).contains("Claude wasn't set up"),
        "went back without waiting"
    );
    ui.send(b"\r").await;
    ui.wait_for("Claude wasn't set up").await;
    assert!(!s.installed());
    assert!(!s.server.binary_fetched());
    assert_eq!(s.installer_ran(), None);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_piped_anthropic_key_is_saved_and_the_picker_offers_sign_out() {
    let Some(s) = Setup::new() else { return };
    // Piped: no question, the key is read from standard input.
    let mut c = s.e.command(&["auth", "login", "anthropic"]);
    c.envs(s.vars.iter().map(|(k, v)| (k.as_str(), v.as_str())));
    c.stdin(std::process::Stdio::piped());
    let mut child = c.spawn().unwrap();
    {
        use tokio::io::AsyncWriteExt;
        let mut stdin = child.stdin.take().unwrap();
        stdin.write_all(API_KEY.as_bytes()).await.unwrap();
    }
    let out = crate::harness::finish(child).await;
    assert_eq!(out.code, Some(0), "{}", out.both());
    assert!(!out.both().contains("How do you want"), "{}", out.both());
    assert_eq!(s.auth()["anthropic"]["key"], API_KEY);
    assert!(s.server.hits().is_empty());
    // At a terminal, the picker's question offers to sign out of it.
    let Some(mut ui) = s.ui("auth login") else {
        return;
    };
    ui.wait_for("Provider to sign in to").await;
    ui.send(b"anthropic\r").await;
    ui.wait_for("How do you want to use Claude?").await;
    ui.wait_for("3. Sign out").await;
    ui.send(b"3\r").await;
    ui.read_to_end().await;
    assert!(s.auth().get("anthropic").is_none(), "{}", s.auth());
    assert!(s.server.hits().is_empty());
}

/// The served session's turn (what a phone shows for a session it moved
/// to `claude-agent`, D114): the machine's message says what to do at
/// its terminal, and nothing is fetched or installed.
#[tokio::test(flavor = "multi_thread")]
async fn a_served_turn_without_claude_says_what_to_do_at_the_computer() {
    use futures_util::StreamExt;
    use tokio::io::{AsyncBufReadExt, BufReader};
    let Some(s) = Setup::new() else { return };
    std::fs::write(
        s.e.config_dir.join("telchar.json"),
        json!({"model": "claude-agent/haiku", "permissions": []}).to_string(),
    )
    .unwrap();
    let mut c = s.e.command(&["serve", "--port", "0"]);
    c.envs(s.vars.iter().map(|(k, v)| (k.as_str(), v.as_str())));
    let mut child = c.spawn().unwrap();
    let mut err = BufReader::new(child.stderr.take().unwrap()).lines();
    let url = tokio::time::timeout(std::time::Duration::from_secs(20), async {
        while let Some(line) = err.next_line().await.unwrap() {
            if let Some(at) = line.find("http://") {
                return line[at..].split_whitespace().next().unwrap().to_string();
            }
        }
        panic!("serve exited before listening");
    })
    .await
    .expect("serve did not start");
    tokio::spawn(async move { while let Ok(Some(_)) = err.next_line().await {} });
    let token = std::fs::read_to_string(s.e.data.join("telchar/serve-token"))
        .unwrap()
        .trim()
        .to_string();
    let http = reqwest::Client::new();
    let created: serde_json::Value = http
        .post(format!("{url}/sessions"))
        .bearer_auth(&token)
        .json(&json!({}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let sid = created["id"].as_str().unwrap().to_string();
    let r = http
        .post(format!("{url}/sessions/{sid}/messages"))
        .bearer_auth(&token)
        .json(&json!({"text": "say hello"}))
        .send()
        .await
        .unwrap();
    let mut body = r.bytes_stream();
    let mut seen = String::new();
    let _ = tokio::time::timeout(std::time::Duration::from_secs(30), async {
        while let Some(Ok(chunk)) = body.next().await {
            seen.push_str(&String::from_utf8_lossy(&chunk));
            if seen.contains("event: done") || seen.contains("event:done") {
                break;
            }
        }
    })
    .await;
    assert!(seen.contains(telchar_ai::claude_agent::MISSING), "{seen}");
    assert!(
        s.server.hits().is_empty(),
        "the served turn fetched something"
    );
    assert!(!s.installed());
    let _ = child.kill().await;
}

/// A headless agent (nobody attends it) answers a request with where to
/// set Claude Code up, and installs nothing.
#[tokio::test(flavor = "multi_thread")]
async fn a_headless_agent_answers_with_where_to_set_claude_up() {
    use telchar::core::bus::SessionKind;
    let Some(s) = Setup::new() else { return };
    std::fs::write(
        s.e.config_dir.join("telchar.json"),
        json!({"model": "claude-agent/haiku", "permissions": []}).to_string(),
    )
    .unwrap();
    let vars: Vec<(&str, &str)> = s
        .vars
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    let agent = crate::headless::start(&s.e, "claudeless", &vars);
    agent.wait_for("started as claudeless").await;
    let b = crate::headless::member(&s.e, "ses_uiclaudeless", Some(SessionKind::Interactive)).await;
    let answer = crate::headless::request(&b, "claudeless", "say hello").await;
    assert!(
        answer.contains(telchar_ai::claude_agent::MISSING_UNATTENDED),
        "{answer}"
    );
    assert!(!answer.contains("At its terminal"), "{answer}");
    // The line can land in the log after the answer: wait for it before
    // stopping the agent.
    agent
        .wait_for("At a terminal, run `telchar auth login claude-agent`")
        .await;
    let (_, said) = agent.stop().await;
    assert!(
        said.contains("At a terminal, run `telchar auth login claude-agent`"),
        "{said}"
    );
    assert!(s.server.hits().is_empty(), "the agent fetched something");
    assert!(!s.installed());
}

/// The Homebrew row (D114 Q3), on a Mac with a fake `brew` on PATH: it
/// comes second, defaults to no, and runs exactly `brew install --cask
/// claude-code`; the downloads are never contacted.
#[cfg(target_os = "macos")]
#[tokio::test(flavor = "multi_thread")]
async fn on_a_mac_with_brew_the_homebrew_row_runs_brew_install_cask() {
    let Some(mut s) = Setup::new() else { return };
    let brew_dir = s.e.root.join("homebrew/bin");
    let cask_bin = s.e.root.join("cask-bin");
    std::fs::create_dir_all(&brew_dir).unwrap();
    let log = s.e.root.join("brew.log");
    fake::fake_brew(
        &brew_dir,
        VERSION,
        &log,
        &s.e.root.join("homebrew"),
        &cask_bin,
    );
    let path = s.vars[0].1.clone();
    s.vars[0].1 = format!("{}:{}:{path}", brew_dir.display(), cask_bin.display());
    let Some(mut ui) = s.ui("auth login claude-agent") else {
        return;
    };
    ui.wait_for("How do you want to use Claude?").await;
    ui.send(b"1\r").await;
    ui.wait_for("1. Claude Code's installer").await;
    ui.wait_for("2. Homebrew").await;
    ui.send(b"2\r").await;
    ui.wait_for("Install Claude Code with Homebrew").await;
    ui.wait_for("Homebrew's copy doesn't update itself").await;
    ui.wait_for("Install it? [y/N]").await;
    ui.send(b"y\r").await;
    ui.wait_for("Installing Cask claude-code").await;
    ui.wait_for("Sign in to your Claude subscription").await;
    ui.send(b"\r").await;
    ui.wait_for("is signed in").await;
    ui.read_to_end().await;
    assert_eq!(
        std::fs::read_to_string(&log).unwrap(),
        "install --cask claude-code\n"
    );
    assert!(cask_bin.join("claude").exists());
    assert!(
        s.server.hits().is_empty(),
        "Homebrew's row used the downloads"
    );
    assert!(!s.installed(), "the native installer ran too");
}

/// What a terminal is sent to ask where its cursor is. The test's
/// terminal never answers it.
const WHERE: &str = "\x1b[6n";

/// #376: on a terminal that never says where its cursor is (the test's
/// own pseudo-terminal doesn't), the headless wizard's redraws after the
/// install with its token and after `claude setup-token` never ask it, and
/// the wizard carries on with the terminal's text gone, where it used to
/// quit with "The cursor position could not be read".
#[tokio::test(flavor = "multi_thread")]
async fn the_wizard_comes_back_on_a_terminal_that_never_says_where_its_cursor_is() {
    let Some(s) = Setup::new() else { return };
    let Some(mut ui) = s.ui("headless worker") else {
        return;
    };
    for step in ["Step 1 of 8", "Step 2 of 8", "Step 3 of 8"] {
        ui.wait_for(step).await;
        ui.send(b"\r").await;
    }
    ui.wait_for("Step 4 of 8").await;
    ui.send(b"anthropic").await;
    ui.wait_still(std::time::Duration::from_millis(300)).await;
    ui.send(b"\r").await;
    ui.wait_for("How do you want to use Claude?").await;
    ui.send(b"\r").await;
    ui.wait_for("Install it? [y/N]").await;
    ui.send(b"y\r").await;
    // The install, then `claude setup-token`, on the terminal.
    ui.wait_for("Press Enter to go back to the wizard").await;
    ui.send(b"\r").await;
    // Back in the wizard: the token was taken, so the models are next.
    ui.wait_gone("Press Enter to go back to the wizard").await;
    ui.wait_on_screen("Provider: model").await;
    // Back to the sign-in step, and `claude setup-token` from there.
    ui.send(b"\x1b").await;
    ui.wait_on_screen("< run claude setup-token now >").await;
    ui.send(b"\r").await;
    ui.wait_for("Store this token securely.").await;
    ui.wait_gone("Store this token securely.").await;
    ui.wait_on_screen("Provider: model").await;
    ui.wait_still(std::time::Duration::from_millis(500)).await;
    assert!(
        !ui.screen.contains(WHERE),
        "the wizard asked where the cursor is"
    );
    assert!(
        !crate::tui::plain(&ui.screen).contains("cursor position"),
        "the wizard said it couldn't read the cursor"
    );
    assert!(s.installed());
    // Still running: Ctrl-C asks first, with answers given (#404); y
    // leaves.
    // A pasted Ctrl-C with a y after it, in one write: the y never
    // answers the question.
    ui.send(b"\x03y").await;
    ui.wait_for("Leave without saving? (y/n)").await;
    ui.wait_still(std::time::Duration::from_millis(800)).await;
    assert!(ui.running(), "the pasted y left the wizard");
    ui.quit_sending(b"y").await;
}

/// The headless wizard's install (#368): a Ctrl-C after Claude Code is
/// installed (here during the installed copy's version check, which it
/// ends) stops before `claude setup-token`: the token step never runs,
/// the terminal says Claude Code is installed and how to make the token,
/// "Press Enter to go back to the wizard" still waits, and the wizard is
/// then at the token's step with that note. (A Ctrl-C after a version
/// check that finished has no point a test can time; the unit tests on
/// `install_for_agent` cover it.)
#[tokio::test(flavor = "multi_thread")]
async fn the_wizards_install_stops_before_the_token_on_a_ctrl_c() {
    let Some(s) = Setup::new() else { return };
    std::fs::write(s.e.home.join("version-waits"), "15").unwrap();
    let Some(mut ui) = s.ui("headless worker") else {
        return;
    };
    for step in ["Step 1 of 8", "Step 2 of 8", "Step 3 of 8"] {
        ui.wait_for(step).await;
        ui.send(b"\r").await;
    }
    ui.wait_for("Step 4 of 8").await;
    ui.send(b"anthropic").await;
    ui.wait_still(std::time::Duration::from_millis(300)).await;
    ui.send(b"\r").await;
    ui.wait_for("How do you want to use Claude?").await;
    ui.send(b"\r").await;
    ui.wait_for("Install it? [y/N]").await;
    ui.send(b"y\r").await;
    let started = s.e.home.join("version-started");
    let waited = std::time::Instant::now();
    while !started.exists() {
        assert!(
            waited.elapsed() < std::time::Duration::from_secs(30),
            "the installed copy's --version never ran"
        );
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    ui.send(b"\x03").await;
    ui.wait_for("The token step was stopped").await;
    ui.wait_for("Press Enter to go back to the wizard").await;
    ui.wait_still(std::time::Duration::from_millis(500)).await;
    let calls = std::fs::read_to_string(s.e.home.join("claude-calls")).unwrap_or_default();
    assert!(!calls.contains("setup-token"), "{calls}");
    let shown = crate::tui::plain(&ui.screen);
    assert!(!shown.contains("wasn't installed"), "{shown}");
    assert!(!shown.contains("Create a Claude Code token"), "{shown}");
    // Back in the wizard, without asking where the cursor is (#376).
    ui.send(b"\r").await;
    // The terminal's message (which names the row and says the step was
    // stopped) must be gone first: `wait_for` also matches text still
    // drawn. Then what only the wizard's sign-in step draws: its title,
    // the token row selected, and the note.
    ui.wait_gone("Press Enter to go back to the wizard").await;
    ui.wait_on_screen("Provider: its sign-in").await;
    ui.wait_on_screen("< run claude setup-token now >").await;
    ui.wait_on_screen("token step was stopped").await;
    let shown = ui.term.screen().contents();
    assert!(!shown.contains("Press Enter"), "{shown}");
    assert!(!shown.contains("wasn't installed"), "{shown}");
    assert!(s.installed(), "the install itself finished");
    let calls = std::fs::read_to_string(s.e.home.join("claude-calls")).unwrap_or_default();
    assert!(!calls.contains("setup-token"), "{calls}");
}
