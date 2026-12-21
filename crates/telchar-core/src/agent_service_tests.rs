//! Tests for headless agents' login services (D101). A temp folder stands
//! in for `~/Library/LaunchAgents` or `~/.config/systemd/user`, and a
//! recording runner for launchctl and systemctl: the real ones are never
//! run.

use super::*;
use std::sync::Mutex;

fn spec() -> Spec {
    Spec {
        name: "worker".into(),
        program: PathBuf::from("/Users/me/.local/bin/telchar"),
        log: PathBuf::from("/Users/me/.local/share/telchar/agents/worker/agent.log"),
        path: "/opt/homebrew/bin:/usr/bin:/bin".into(),
        lang: "en_US.UTF-8".into(),
        user: crate::agents::UserDirs {
            data: PathBuf::from("/Users/me/.local/share/telchar"),
            state: PathBuf::from("/Users/me/.local/state/telchar"),
            services: PathBuf::from("/Users/me/Library/LaunchAgents"),
            tailbus: PathBuf::from("/Users/me/.local/state/tailbus"),
        },
        tailbus: None,
    }
}

/// Records each command; answers `status` with `out`, fails what
/// `fail` names.
#[derive(Default)]
struct Rec {
    ran: Mutex<Vec<String>>,
    out: String,
    fail: Vec<&'static str>,
}

impl Runner for Rec {
    fn run(&self, c: &Cmd) -> Result<String, String> {
        let line = c.join(" ");
        self.ran.lock().unwrap().push(line.clone());
        if self.fail.iter().any(|f| line.contains(f)) {
            return Err(format!("{line} failed"));
        }
        Ok(self.out.clone())
    }
}

impl Rec {
    fn ran(&self) -> Vec<String> {
        self.ran.lock().unwrap().clone()
    }
}

fn places(os: Os, dir: &Path) -> Places {
    Places {
        os,
        dir: dir.to_path_buf(),
        uid: 501,
    }
}

#[test]
fn the_service_files_are_named_per_agent() {
    assert_eq!(
        file_name(Os::Mac, "worker"),
        "com.skepticdogsoftware.telchar.agent.worker.plist"
    );
    assert_eq!(
        file_name(Os::Linux, "worker"),
        "telchar-agent-worker.service"
    );
    assert_eq!(
        file_pattern(Os::Mac),
        "com.skepticdogsoftware.telchar.agent.*.plist"
    );
    assert_eq!(file_pattern(Os::Linux), "telchar-agent-*.service");
    let h = Path::new("/home/me");
    assert_eq!(dir_for(Os::Mac, h, None), h.join("Library/LaunchAgents"));
    assert_eq!(dir_for(Os::Linux, h, None), h.join(".config/systemd/user"));
    assert_eq!(
        dir_for(Os::Linux, h, Some(Path::new("/x/cfg"))),
        PathBuf::from("/x/cfg/systemd/user")
    );
}

#[test]
fn the_launchd_agent_runs_telchar_agent_name_and_restarts_it_on_failure() {
    let p = plist(&spec());
    assert!(p.contains("<string>com.skepticdogsoftware.telchar.agent.worker</string>"));
    assert!(p.contains(
        "<string>/Users/me/.local/bin/telchar</string>\n\t\t<string>__agent</string>\n\t\t<string>worker</string>"
    ));
    assert!(p.contains("<key>RunAtLoad</key>\n\t<true/>"));
    assert!(p.contains("<key>SuccessfulExit</key>\n\t\t<false/>"));
    assert!(p.contains("<key>PATH</key>\n\t\t<string>/opt/homebrew/bin:/usr/bin:/bin</string>"));
    assert!(p.contains("<key>LANG</key>\n\t\t<string>en_US.UTF-8</string>"));
    assert!(p.contains(
        "<key>TELCHAR_USER_DATA_DIR</key>\n\t\t<string>/Users/me/.local/share/telchar</string>"
    ));
    assert!(p.contains("<key>TELCHAR_USER_STATE_DIR</key>"));
    assert!(p.contains("<key>TELCHAR_USER_SERVICE_DIR</key>"));
    assert!(p.contains(
        "<key>StandardOutPath</key>\n\t<string>/Users/me/.local/share/telchar/agents/worker/agent.log</string>"
    ));
    assert!(p.contains("<key>StandardErrorPath</key>"));
    // A stopping agent gets longer than its minute for running requests.
    assert!(p.contains("<key>ExitTimeOut</key>\n\t<integer>75</integer>"));
    const { assert!(STOP_TIMEOUT_SECS > 60) };
    // Not on tailbus: no name on it, only where the user's tailbus is.
    assert!(!p.contains("TAILBUS_AGENT"));
    assert!(p.contains(
        "<key>TELCHAR_USER_TAILBUS_HOME</key>\n\t\t<string>/Users/me/.local/state/tailbus</string>"
    ));
    assert_eq!(file_text(Os::Mac, &spec()), p);
}

#[test]
fn the_plist_escapes_markup() {
    let mut s = spec();
    s.path = "/a\"b:/c</string><key>X</key>".into();
    s.program = PathBuf::from("/Users/a&b/telchar");
    let p = plist(&s);
    assert!(p.contains("/a&quot;b:/c&lt;/string&gt;&lt;key&gt;X&lt;/key&gt;"));
    assert!(p.contains("/Users/a&amp;b/telchar"));
    assert_eq!(
        p.matches("<key>").count(),
        plist(&spec()).matches("<key>").count()
    );
}

#[test]
fn the_systemd_unit_runs_telchar_agent_name_and_restarts_it_on_failure() {
    let u = unit(&spec());
    assert!(u.contains("Description=Telchar headless agent worker\n"));
    assert!(u.contains("ExecStart=\"/Users/me/.local/bin/telchar\" __agent worker\n"));
    assert!(u.contains("Environment=\"PATH=/opt/homebrew/bin:/usr/bin:/bin\"\n"));
    assert!(u.contains("Environment=\"LANG=en_US.UTF-8\"\n"));
    assert!(u.contains("Environment=\"TELCHAR_USER_DATA_DIR=/Users/me/.local/share/telchar\"\n"));
    assert!(u.contains("Restart=on-failure\n"));
    assert!(u.contains("TimeoutStopSec=75\n"));
    assert!(u.contains(
        "StandardOutput=append:/Users/me/.local/share/telchar/agents/worker/agent.log\n"
    ));
    assert!(u.contains("StandardError=append:"));
    assert!(u.contains("WantedBy=default.target\n"));
    assert_eq!(file_text(Os::Linux, &spec()), u);
    // systemd's specials are quoted.
    let mut s = spec();
    s.path = "/a b/%h\"x".into();
    assert!(unit(&s).contains("Environment=\"PATH=/a b/%%h\\\"x\"\n"));
}

#[test]
fn install_start_stop_status_and_uninstall_in_a_temp_folder_on_macos() {
    let d = tempfile::tempdir().unwrap();
    let dir = d.path().join("LaunchAgents");
    let p = places(Os::Mac, &dir);
    // Unloading what isn't loaded fails at first; install goes on.
    let r = Rec {
        fail: vec!["bootout"],
        ..Default::default()
    };
    let file = install(&p, &spec(), &r).unwrap();
    assert_eq!(
        file,
        dir.join("com.skepticdogsoftware.telchar.agent.worker.plist")
    );
    assert_eq!(std::fs::read_to_string(&file).unwrap(), plist(&spec()));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&file).unwrap().permissions().mode() & 0o777,
            0o644
        );
    }
    let t = "gui/501/com.skepticdogsoftware.telchar.agent.worker";
    assert_eq!(
        r.ran(),
        [
            format!("launchctl bootout {t}"),
            format!("launchctl bootstrap gui/501 {}", file.display()),
        ]
    );
    let r = Rec {
        out: "\tstate = running\n".into(),
        fail: vec!["bootstrap"],
        ..Default::default()
    };
    start(&p, "worker", &r).unwrap();
    assert_eq!(
        status(&p, "worker", &r),
        Status {
            installed: true,
            running: true
        }
    );
    stop(&p, "worker", &r).unwrap();
    assert_eq!(
        r.ran(),
        [
            format!("launchctl bootstrap gui/501 {}", file.display()),
            format!("launchctl kickstart {t}"),
            format!("launchctl print {t}"),
            format!("launchctl bootout {t}"),
        ]
    );
    let r = Rec {
        out: "\tstate = waiting\n".into(),
        ..Default::default()
    };
    assert!(!status(&p, "worker", &r).running);
    uninstall(&p, "worker", &r).unwrap();
    assert!(!file.exists());
    assert_eq!(
        status(&p, "worker", &r),
        Status {
            installed: false,
            running: false
        }
    );
    // Uninstalling again is fine; starting what isn't installed isn't.
    uninstall(&p, "worker", &r).unwrap();
    assert!(start(&p, "worker", &r).is_err());
}

#[test]
fn install_start_stop_status_and_uninstall_in_a_temp_folder_on_linux() {
    let d = tempfile::tempdir().unwrap();
    let dir = d.path().join("systemd/user");
    let p = places(Os::Linux, &dir);
    let r = Rec::default();
    let file = install(&p, &spec(), &r).unwrap();
    assert_eq!(file, dir.join("telchar-agent-worker.service"));
    assert_eq!(std::fs::read_to_string(&file).unwrap(), unit(&spec()));
    let r2 = Rec {
        out: "active\n".into(),
        ..Default::default()
    };
    start(&p, "worker", &r2).unwrap();
    assert!(status(&p, "worker", &r2).running);
    stop(&p, "worker", &r2).unwrap();
    uninstall(&p, "worker", &r2).unwrap();
    assert!(!file.exists());
    assert_eq!(
        r.ran(),
        [
            "systemctl --user daemon-reload",
            "systemctl --user enable --now telchar-agent-worker.service",
        ]
    );
    assert_eq!(
        r2.ran(),
        [
            "systemctl --user start telchar-agent-worker.service",
            "systemctl --user is-active telchar-agent-worker.service",
            "systemctl --user stop telchar-agent-worker.service",
            "systemctl --user disable --now telchar-agent-worker.service",
            "systemctl --user daemon-reload",
        ]
    );
    // A failing systemctl fails the install (the file stays for a retry).
    let bad = Rec {
        fail: vec!["enable"],
        ..Default::default()
    };
    assert!(install(&p, &spec(), &bad).is_err());
}

#[cfg(unix)]
#[test]
fn the_service_file_is_never_written_through_a_symlink() {
    let d = tempfile::tempdir().unwrap();
    let dir = d.path().join("LaunchAgents");
    std::fs::create_dir_all(&dir).unwrap();
    let victim = d.path().join("victim");
    std::fs::write(&victim, "precious").unwrap();
    let p = places(Os::Mac, &dir);
    std::os::unix::fs::symlink(&victim, p.file("worker")).unwrap();
    install(&p, &spec(), &Rec::default()).unwrap();
    assert_eq!(std::fs::read_to_string(&victim).unwrap(), "precious");
    assert!(!std::fs::symlink_metadata(p.file("worker"))
        .unwrap()
        .file_type()
        .is_symlink());
}

#[test]
fn bad_names_and_settings_never_reach_the_service_manager() {
    let d = tempfile::tempdir().unwrap();
    let p = places(Os::Mac, d.path());
    let r = Rec::default();
    for name in ["", "../x", "a b", "A", "a;rm"] {
        let mut s = spec();
        s.name = name.into();
        assert!(install(&p, &s, &r).is_err(), "{name:?}");
    }
    let mut s = spec();
    s.path = "/bin\n/evil".into();
    assert!(install(&p, &s, &r).is_err());
    let mut s = spec();
    s.user.tailbus = PathBuf::from("/srv/tb\n/evil");
    assert!(install(&p, &s, &r).is_err());
    assert!(r.ran().is_empty());
    assert_eq!(std::fs::read_dir(d.path()).unwrap().count(), 0);
}

/// D126: an agent on tailbus runs with `TAILBUS_AGENT=NAME` in both
/// service files; off, neither has it.
#[test]
fn the_service_sets_tailbus_agent_only_when_the_agent_is_on_tailbus() {
    let off = spec();
    for os in [Os::Mac, Os::Linux] {
        let t = file_text(os, &off);
        assert!(!t.contains("TAILBUS_AGENT"), "{os:?}:\n{t}");
    }
    let mut on = spec();
    on.tailbus = Some("worker".into());
    let plist = file_text(Os::Mac, &on);
    assert!(
        plist.contains("\t\t<key>TAILBUS_AGENT</key>\n\t\t<string>worker</string>\n"),
        "{plist}"
    );
    let unit = file_text(Os::Linux, &on);
    assert!(
        unit.contains("Environment=\"TAILBUS_AGENT=worker\"\n"),
        "{unit}"
    );
    // From the answers: on only when chosen.
    let mut a = crate::agents::Answers::new("worker");
    let layout = crate::agents::Layout::new(Path::new("/tmp/agents"), "worker").unwrap();
    let user = off.user.clone();
    if let Ok(s) = Spec::for_agent(&a, &layout, user.clone()) {
        assert_eq!(s.tailbus, None);
    }
    a.tailbus = true;
    if let Ok(s) = Spec::for_agent(&a, &layout, user) {
        assert_eq!(s.tailbus.as_deref(), Some("worker"));
    }
}

/// D126: turning tailbus on or off rewrites the service file; a running
/// service is restarted to take it (launchd by bootout and bootstrap,
/// systemd by a restart), a stopped one stays stopped.
#[test]
fn rewriting_the_service_restarts_it_only_when_it_runs() {
    for os in [Os::Mac, Os::Linux] {
        let dir = tempfile::tempdir().unwrap();
        let p = places(os, dir.path());
        let mut s = spec();
        s.tailbus = Some("worker".into());
        let r = Rec::default();
        rewrite(&p, &s, &r, false).unwrap();
        let text = std::fs::read_to_string(p.file("worker")).unwrap();
        assert!(text.contains("TAILBUS_AGENT"), "{os:?}");
        let ran = r.ran();
        assert!(
            ran.iter().all(|c| !c.contains("bootstrap")
                && !c.contains("restart")
                && !c.contains("enable")),
            "{os:?} stopped: {ran:?}"
        );
        s.tailbus = None;
        let r = Rec::default();
        rewrite(&p, &s, &r, true).unwrap();
        let text = std::fs::read_to_string(p.file("worker")).unwrap();
        assert!(!text.contains("TAILBUS_AGENT"), "{os:?}");
        let ran = r.ran();
        match os {
            Os::Mac => {
                assert!(
                    ran.iter().any(|c| c.starts_with("launchctl bootout")),
                    "{ran:?}"
                );
                assert!(
                    ran.iter().any(|c| c.starts_with("launchctl bootstrap")),
                    "{ran:?}"
                );
            }
            Os::Linux => assert_eq!(
                ran.last().map(String::as_str),
                Some("systemctl --user restart telchar-agent-worker.service"),
                "{ran:?}"
            ),
        }
    }
}

/// #426: both service files carry the user's tailbus folder, resolved as
/// the user, for the agent's tailbus server: never one in the agent's own
/// home.
#[test]
fn the_service_names_the_users_tailbus_folder() {
    let mut on = spec();
    on.tailbus = Some("worker".into());
    on.user.tailbus = PathBuf::from("/srv/users tailbus");
    let plist = file_text(Os::Mac, &on);
    assert!(
        plist.contains(
            "\t\t<key>TELCHAR_USER_TAILBUS_HOME</key>\n\t\t<string>/srv/users tailbus</string>\n"
        ),
        "{plist}"
    );
    let unit = file_text(Os::Linux, &on);
    assert!(
        unit.contains("TELCHAR_USER_TAILBUS_HOME=/srv/users tailbus"),
        "{unit}"
    );
}
