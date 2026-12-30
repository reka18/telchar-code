//! The dashboard's keys over real agents' folders in a temporary data
//! folder, with a service runner that only records (and answers the status
//! question as a service manager would): never the real launchd or
//! systemd.

use super::super::save::tests::{answers, dirs, user, world, World};
use super::*;
use ratatui::crossterm::event::{KeyEventKind, KeyEventState};
use std::sync::Mutex;
use telchar_core::agent_service::{Cmd, Os};
use telchar_core::agents::{Mode as SaveMode, Signing};

/// Records every command; the agents named in `running` run.
#[derive(Default)]
struct Manager {
    cmds: Mutex<Vec<String>>,
    running: Mutex<Vec<String>>,
}

impl Runner for Manager {
    fn run(&self, c: &Cmd) -> Result<String, String> {
        let line = c.join(" ");
        self.cmds.lock().unwrap().push(line.clone());
        let is_status = line.contains("launchctl print") || line.contains("is-active");
        if is_status {
            let r = self.running.lock().unwrap();
            if r.iter().any(|n| {
                line.ends_with(&agent_service::label(n))
                    || line.ends_with(&agent_service::unit_name(n))
            }) {
                return Ok(match Os::here() {
                    Os::Mac => "\tstate = running\n".into(),
                    Os::Linux => "active\n".into(),
                });
            }
            return Err("not running".into());
        }
        Ok(String::new())
    }
}

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent {
        code,
        modifiers: KeyModifiers::NONE,
        kind: KeyEventKind::Press,
        state: KeyEventState::NONE,
    }
}

fn agents_in<'a>(w: &World, m: &'a Manager) -> Agents<'a> {
    Agents {
        root: w.root.clone(),
        places: w.places.clone(),
        runner: m,
        user_dirs: dirs(w),
        homes: vec![w.home.clone()],
        requests: no_requests,
        tailbus: no_tailbus,
    }
}

fn no_tailbus() -> Option<telchar_core::tailbus_peer::Here> {
    None
}

fn tailbus_here() -> Option<telchar_core::tailbus_peer::Here> {
    Some(telchar_core::tailbus_peer::Here {
        machine: "this-mac".into(),
        live: vec!["taken".into()],
        ..Default::default()
    })
}

/// tailbus 1.1.0 here, with nobody exempt from its handoff limit (#505).
fn tailbus_110() -> Option<telchar_core::tailbus_peer::Here> {
    Some(telchar_core::tailbus_peer::Here {
        version: Some("1.1.0".into()),
        ..tailbus_here().unwrap()
    })
}

/// tailbus 1.1.0 here, with `worker` exempt (#505).
fn tailbus_110_exempt() -> Option<telchar_core::tailbus_peer::Here> {
    Some(telchar_core::tailbus_peer::Here {
        exempt: vec!["worker".into()],
        ..tailbus_110().unwrap()
    })
}

/// tailbus 1.0.1 here, from before the setting (#505).
fn tailbus_101() -> Option<telchar_core::tailbus_peer::Here> {
    Some(telchar_core::tailbus_peer::Here {
        version: Some("1.0.1".into()),
        ..tailbus_here().unwrap()
    })
}

fn no_requests() -> std::collections::HashMap<String, (u32, u32)> {
    Default::default()
}

fn some_requests() -> std::collections::HashMap<String, (u32, u32)> {
    [
        ("worker".to_string(), (2, 1)),
        ("keyed".to_string(), (5, 0)),
    ]
    .into_iter()
    .collect()
}

/// D110 stage 3: a running agent's row shows how many of its requests run
/// and wait, a count without its limit; a stopped one's shows none, and
/// the bus isn't asked when nothing runs.
#[test]
fn rows_show_how_many_requests_run_and_wait() {
    let w = world();
    let m = Manager::default();
    saved(&w, "keyed");
    saved(&w, "worker");
    m.running.lock().unwrap().push("worker".into());
    std::fs::create_dir_all(&w.places.dir).unwrap();
    std::fs::write(w.places.file("worker"), "x").unwrap();
    let mut sys = agents_in(&w, &m);
    sys.requests = some_requests;
    let d = Dash::new(&sys);
    let worker = d.rows.iter().find(|r| r.name == "worker").unwrap();
    assert_eq!(worker.requests, (2, 1));
    // Not running: whatever the bus says, nothing.
    let keyed = d.rows.iter().find(|r| r.name == "keyed").unwrap();
    assert_eq!(keyed.requests, (0, 0));
    let shown = text(&d);
    assert!(shown.contains("working · 2 running · 1 queued"), "{shown}");
    assert!(!shown.contains("5 running"), "{shown}");
    assert!(!shown.contains("2/"), "no N/LIMIT: {shown}");
    assert!(!shown.contains("busy"), "{shown}");
    assert_eq!(requests_shown((0, 0)), "idle");
    assert_eq!(requests_shown((3, 0)), "working · 3 running");
    // Nothing runs: the bus isn't asked.
    m.running.lock().unwrap().clear();
    sys.requests = || panic!("asked the bus with nothing running");
    let d = Dash::new(&sys);
    assert!(d.rows.iter().all(|r| r.requests == (0, 0)));
}

fn saved(w: &World, name: &str) {
    let mut a = answers(w, name);
    a.effort = Some("high".into());
    if name == "keyed" {
        a.signing = Signing::Agent {
            subkey: "0123456789ABCDEF0123456789ABCDEF01234567".into(),
        };
    }
    agents::save(&w.root, &a, SaveMode::New, &user(w)).unwrap();
}

fn text(d: &Dash) -> String {
    d.lines(40)
        .iter()
        .map(|l| {
            l.spans
                .iter()
                .map(|s| s.content.as_ref())
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn take(m: &Manager) -> Vec<String> {
    std::mem::take(&mut *m.cmds.lock().unwrap())
        .into_iter()
        .filter(|c| !c.contains("launchctl print") && !c.contains("is-active"))
        .collect()
}

fn joined(cmds: Vec<Cmd>) -> Vec<String> {
    cmds.iter().map(|c| c.join(" ")).collect()
}

#[test]
fn rows_show_state_model_folder_and_signing() {
    let w = world();
    let m = Manager::default();
    saved(&w, "keyed");
    saved(&w, "worker");
    // One whose answers can't be read.
    std::fs::create_dir_all(w.root.join("broken")).unwrap();
    std::fs::write(w.root.join("broken/agent.json"), "{").unwrap();
    m.running.lock().unwrap().push("worker".into());
    std::fs::create_dir_all(&w.places.dir).unwrap();
    std::fs::write(w.places.file("worker"), "x").unwrap();
    let sys = agents_in(&w, &m);
    let d = Dash::new(&sys);
    let names: Vec<&str> = d.rows.iter().map(|r| r.name.as_str()).collect();
    assert_eq!(names, ["broken", "keyed", "worker"]);
    let worker = &d.rows[2];
    assert!(worker.running && worker.installed);
    assert_eq!(worker.model, "gateway/model#high");
    assert_eq!(worker.folder, "app");
    assert!(worker.warnings.is_empty(), "{:?}", worker.warnings);
    assert_eq!(worker.signing, "unsigned, you sign");
    assert_eq!(
        d.rows[1].signing,
        "0123456789ABCDEF0123456789ABCDEF01234567"
    );
    assert!(!d.rows[1].running && !d.rows[1].installed);
    assert!(d.rows[0].error.is_some());
    let shown = text(&d);
    assert!(
        shown.contains("running") && shown.contains("no service"),
        "{shown}"
    );
    assert!(shown.contains("unsigned, you sign"));
}

#[test]
fn enter_edits_n_makes_one_and_q_quits() {
    let w = world();
    let m = Manager::default();
    saved(&w, "worker");
    let mut sys = agents_in(&w, &m);
    let mut d = Dash::new(&sys);
    assert_eq!(
        d.key(key(KeyCode::Enter), &mut sys),
        Action::Edit("worker".into())
    );
    assert_eq!(d.key(key(KeyCode::Char('n')), &mut sys), Action::New);
    assert_eq!(d.key(key(KeyCode::Char('q')), &mut sys), Action::Quit);
    assert_eq!(d.key(key(KeyCode::Esc), &mut sys), Action::Quit);
    // An agent whose answers can't be read isn't opened.
    std::fs::write(w.root.join("worker/agent.json"), "{").unwrap();
    d.refresh(&sys);
    assert_eq!(d.key(key(KeyCode::Enter), &mut sys), Action::None);
    assert!(d.note.contains("can't be changed"), "{}", d.note);
    // No agents: n still makes one.
    let w2 = world();
    let mut sys2 = agents_in(&w2, &m);
    let mut d2 = Dash::new(&sys2);
    assert!(text(&d2).contains("No agents yet"));
    assert_eq!(d2.key(key(KeyCode::Enter), &mut sys2), Action::None);
    assert_eq!(d2.key(key(KeyCode::Char('n')), &mut sys2), Action::New);
}

#[test]
fn s_starts_and_stops_and_installs_a_missing_service() {
    let w = world();
    let m = Manager::default();
    saved(&w, "worker");
    let mut sys = agents_in(&w, &m);
    let mut d = Dash::new(&sys);
    take(&m);
    // No service yet: s installs it.
    d.key(key(KeyCode::Char('s')), &mut sys);
    assert!(d.note.contains("Started worker"), "{}", d.note);
    assert_eq!(take(&m), joined(w.places.install_cmds("worker")));
    assert!(w.places.file("worker").is_file());
    // Installed and stopped: s starts it.
    d.key(key(KeyCode::Char('s')), &mut sys);
    assert_eq!(take(&m), joined(w.places.start_cmds("worker")));
    // Running: s stops it.
    m.running.lock().unwrap().push("worker".into());
    d.refresh(&sys);
    assert!(d.rows[0].running);
    take(&m);
    d.key(key(KeyCode::Char('s')), &mut sys);
    assert!(d.note.contains("Stopped worker"), "{}", d.note);
    assert_eq!(take(&m), joined(w.places.stop_cmds("worker")));
}

#[test]
fn l_shows_the_log_scrolling_and_esc_comes_back() {
    let w = world();
    let m = Manager::default();
    saved(&w, "worker");
    let log = agents::Layout::new(&w.root, "worker").unwrap().log();
    let lines: String = (0..100).map(|i| format!("log line {i}\n")).collect();
    std::fs::write(&log, lines).unwrap();
    let mut sys = agents_in(&w, &m);
    let mut d = Dash::new(&sys);
    d.page = 10;
    d.key(key(KeyCode::Char('l')), &mut sys);
    let shown = text(&d);
    assert!(shown.contains("worker's log"), "{shown}");
    assert!(
        shown.contains("log line 99") && !shown.contains("log line 10\n"),
        "{shown}"
    );
    d.key(key(KeyCode::PageUp), &mut sys);
    let Mode::Log { scroll, .. } = &d.mode else {
        panic!()
    };
    assert_eq!(*scroll, 10);
    assert!(!text(&d).contains("log line 99"));
    d.key(key(KeyCode::Char('g')), &mut sys);
    assert!(text(&d).contains("log line 0"));
    d.key(key(KeyCode::Char('G')), &mut sys);
    assert!(text(&d).contains("log line 99"));
    // More is logged; r reloads.
    std::fs::write(&log, "fresh line\n").unwrap();
    d.key(key(KeyCode::Char('r')), &mut sys);
    assert!(text(&d).contains("fresh line"));
    d.key(key(KeyCode::Esc), &mut sys);
    assert_eq!(d.mode, Mode::Normal);
    assert_eq!(
        Dash::log_window("a\nb\nc\nd", 1, 2),
        vec!["b".to_string(), "c".to_string()]
    );
    assert!(Dash::log_window("", 5, 2).is_empty());
}

#[test]
fn u_removes_the_service_and_keeps_the_folder_unless_told() {
    let w = world();
    let m = Manager::default();
    saved(&w, "keep");
    saved(&w, "gone");
    let mut sys = agents_in(&w, &m);
    sys.start("keep").unwrap();
    sys.start("gone").unwrap();
    let mut d = Dash::new(&sys);
    // "gone" sorts first. A no changes nothing.
    d.key(key(KeyCode::Char('u')), &mut sys);
    assert!(text(&d).contains("Remove gone?"));
    take(&m);
    d.key(key(KeyCode::Char('n')), &mut sys);
    assert!(take(&m).is_empty());
    assert!(w.places.file("gone").is_file());
    assert!(d.note.contains("wasn't removed"));
    // d: its service and its folder.
    d.key(key(KeyCode::Char('u')), &mut sys);
    d.key(key(KeyCode::Char('d')), &mut sys);
    assert!(d.note.contains("its folder"), "{}", d.note);
    assert!(!w.places.file("gone").exists());
    assert!(!w.root.join("gone").exists());
    let cmds = take(&m);
    assert!(
        cmds.starts_with(&joined(w.places.uninstall_cmds("gone"))),
        "{cmds:?}"
    );
    // y: its service only; the folder stays.
    d.select("keep");
    d.key(key(KeyCode::Char('u')), &mut sys);
    d.key(key(KeyCode::Char('y')), &mut sys);
    assert!(d.note.contains("folder is kept"), "{}", d.note);
    assert!(!w.places.file("keep").exists());
    assert!(w.root.join("keep/agent.json").is_file());
    assert_eq!(d.rows.len(), 1);
    assert!(!d.rows[0].installed);
    // Another key keeps asking.
    d.key(key(KeyCode::Char('u')), &mut sys);
    d.key(key(KeyCode::Char('x')), &mut sys);
    assert_eq!(d.mode, Mode::Remove("keep".into()));
}

#[test]
fn removing_never_follows_a_linked_folder() {
    let w = world();
    let m = Manager::default();
    saved(&w, "real");
    let target = w.base.join("elsewhere");
    std::fs::create_dir_all(&target).unwrap();
    std::fs::write(target.join("precious"), "x").unwrap();
    std::os::unix::fs::symlink(&target, w.root.join("linked")).unwrap();
    let mut sys = agents_in(&w, &m);
    let e = sys.remove("linked", true).unwrap_err();
    assert!(e.contains("isn't a folder"), "{e}");
    assert!(target.join("precious").is_file());
    assert!(sys.remove("../real", true).is_err());
    assert!(w.root.join("real").is_dir());
}

// ---------------------------------------------------------------------------
// D110: repositories on the dashboard
// ---------------------------------------------------------------------------

/// Run git in `dir`, kept away from the user's git config.
fn git(dir: &std::path::Path, args: &[&str]) -> String {
    let o = telchar_core::git::fixture()
        .args(args)
        .current_dir(dir)
        .env("GIT_AUTHOR_NAME", "T")
        .env("GIT_AUTHOR_EMAIL", "t@example.invalid")
        .env("GIT_COMMITTER_NAME", "T")
        .env("GIT_COMMITTER_EMAIL", "t@example.invalid")
        .output()
        .unwrap();
    assert!(
        o.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&o.stderr)
    );
    String::from_utf8_lossy(&o.stdout).into_owned()
}

/// A real git repository with one commit at `dir`, its real path.
pub(crate) fn real_repo(dir: &std::path::Path) -> std::path::PathBuf {
    std::fs::create_dir_all(dir).unwrap();
    git(dir, &["init", "-q", "-b", "main"]);
    std::fs::write(dir.join("f"), "x").unwrap();
    git(dir, &["add", "f"]);
    git(dir, &["commit", "-q", "-m", "one", "--no-gpg-sign"]);
    dir.canonicalize().unwrap()
}

#[test]
fn rows_show_the_default_and_how_many_more_and_warn_of_a_missing_one() {
    let w = world();
    let m = Manager::default();
    let lib = w.home.join("code/lib");
    std::fs::create_dir_all(lib.join(".git")).unwrap();
    let mut a = answers(&w, "multi");
    a.add_repository(agents::Repository::named_from(lib.canonicalize().unwrap()));
    agents::save(&w.root, &a, SaveMode::New, &user(&w)).unwrap();
    saved(&w, "solo");
    let mut none = answers(&w, "plain");
    none.repositories.clear();
    none.default_repository = None;
    agents::save(&w.root, &none, SaveMode::New, &user(&w)).unwrap();
    let sys = agents_in(&w, &m);
    let mut d = Dash::new(&sys);
    let row = |d: &Dash, n: &str| d.rows.iter().find(|r| r.name == n).unwrap().clone();
    assert_eq!(row(&d, "multi").folder, "app +1");
    assert_eq!(row(&d, "solo").folder, "app");
    assert_eq!(row(&d, "plain").folder, "workspace");
    assert!(row(&d, "multi").warnings.is_empty());
    assert!(text(&d).contains("WORKS IN"));
    // A listed folder gone: a warning on the row; the agent is still there.
    std::fs::remove_dir_all(&lib).unwrap();
    d.refresh(&sys);
    assert_eq!(row(&d, "multi").warnings, ["lib missing"]);
    assert!(row(&d, "multi").error.is_none());
    assert!(text(&d).contains("! lib missing"), "{}", text(&d));
    // Replaced by a symlink to the home folder: it no longer passes.
    std::os::unix::fs::symlink(&w.home, &lib).unwrap();
    d.refresh(&sys);
    let warn = row(&d, "multi").warnings.join("; ");
    assert!(
        warn.starts_with("lib: ") && warn.contains("home folder"),
        "{warn}"
    );
}

#[test]
fn r_opens_its_repositories_and_shift_r_refreshes() {
    let w = world();
    let m = Manager::default();
    saved(&w, "worker");
    let mut sys = agents_in(&w, &m);
    let mut d = Dash::new(&sys);
    assert_eq!(
        d.key(key(KeyCode::Char('r')), &mut sys),
        Action::Repos("worker".into())
    );
    saved(&w, "later");
    assert_eq!(d.rows.len(), 1);
    d.note = "old".into();
    assert_eq!(d.key(key(KeyCode::Char('R')), &mut sys), Action::None);
    assert_eq!(d.rows.len(), 2);
    assert!(d.note.is_empty());
    assert!(text(&d).contains("r repositories") && text(&d).contains("R refresh"));
    // One whose answers can't be read isn't opened.
    std::fs::write(w.root.join("later/agent.json"), "{").unwrap();
    d.refresh(&sys);
    d.select("later");
    assert_eq!(d.key(key(KeyCode::Char('r')), &mut sys), Action::None);
    assert!(d.note.contains("can't be changed"), "{}", d.note);
}

#[test]
fn removing_an_agent_with_its_folder_prunes_every_repositorys_worktrees() {
    let w = world();
    let m = Manager::default();
    let one = real_repo(&w.home.join("code/one"));
    let two = real_repo(&w.home.join("code/two"));
    let mut a = answers(&w, "multi");
    a.repositories.clear();
    a.default_repository = None;
    a.add_repository(agents::Repository::named_from(one.clone()));
    a.add_repository(agents::Repository::named_from(two.clone()));
    let l = agents::save(&w.root, &a, SaveMode::New, &user(&w)).unwrap();
    for (repo, name) in [(&one, "one"), (&two, "two")] {
        let wt = l.repo_worktrees(name).join("task");
        git(
            repo,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "multi/task",
                &wt.display().to_string(),
            ],
        );
        assert!(git(repo, &["worktree", "list"]).contains("task"));
    }
    let mut sys = agents_in(&w, &m);
    sys.remove("multi", true).unwrap();
    for repo in [&one, &two] {
        let list = git(repo, &["worktree", "list"]);
        assert!(!list.contains("task"), "{list}");
        // Its branch stays.
        assert!(git(repo, &["branch", "--list", "multi/task"]).contains("multi/task"));
    }
}

/// D126: `t` puts an agent on tailbus too, or takes it off: its answers
/// are saved, its service file rewritten with or without
/// `TAILBUS_AGENT=NAME`, and a running service restarted. Without tailbus
/// here, or with its name held by a live tailbus session, it refuses and
/// changes nothing.
#[test]
fn t_turns_tailbus_on_and_off_rewriting_and_restarting_the_service() {
    let w = world();
    let m = Manager::default();
    saved(&w, "worker");
    saved(&w, "taken");
    let mut sys = agents_in(&w, &m);
    // Installed and running, as the wizard leaves it.
    let a = agents::load(&w.root, "worker").unwrap();
    let layout = Layout::new(&w.root, "worker").unwrap();
    let spec = agent_service::Spec::for_agent(&a, &layout, dirs(&w)).unwrap();
    agent_service::install(&w.places, &spec, &m).unwrap();
    m.running.lock().unwrap().push("worker".into());
    let mut d = Dash::new(&sys);
    d.select("worker");

    // No tailbus here: refused, nothing changed.
    press_t(&mut d, &mut sys);
    assert!(d.note.contains("tailbus isn't running here"), "{}", d.note);
    assert!(!agents::load(&w.root, "worker").unwrap().tailbus);

    sys.tailbus = tailbus_here;
    m.cmds.lock().unwrap().clear();
    press_t(&mut d, &mut sys);
    assert!(
        d.note
            .contains("worker joins tailbus too, restarted: its row shows whether it got on"),
        "{}",
        d.note
    );
    assert!(agents::load(&w.root, "worker").unwrap().tailbus);
    let file = std::fs::read_to_string(w.places.file("worker")).unwrap();
    assert!(file.contains("TAILBUS_AGENT"), "{file}");
    let ran = m.cmds.lock().unwrap().clone();
    let restarted = match w.places.os {
        Os::Mac => ran.iter().any(|c| c.starts_with("launchctl bootstrap")),
        Os::Linux => ran.iter().any(|c| c.contains("systemctl --user restart")),
    };
    assert!(restarted, "{ran:?}");
    // Until it says, it's joining: never "on tailbus" on the toggle's say-so.
    assert!(text(&d).contains("· joining tailbus…"), "{}", text(&d));
    assert!(!text(&d).contains("· on tailbus"), "{}", text(&d));

    press_t(&mut d, &mut sys);
    assert!(d.note.contains("worker is off tailbus"), "{}", d.note);
    assert!(!agents::load(&w.root, "worker").unwrap().tailbus);
    let file = std::fs::read_to_string(w.places.file("worker")).unwrap();
    assert!(!file.contains("TAILBUS_AGENT"), "{file}");

    // A name a live tailbus session holds: refused.
    d.select("taken");
    press_t(&mut d, &mut sys);
    assert!(d.note.contains("taken@this-mac is taken"), "{}", d.note);
    assert!(!agents::load(&w.root, "taken").unwrap().tailbus);
}

/// `t`, as the terminal loop runs it: turning it on asks first and is
/// answered yes; then "Checking tailbus…", then the change.
fn press_t(d: &mut Dash, sys: &mut Agents) {
    let mut a = d.key(key(KeyCode::Char('t')), sys);
    if let Mode::TailbusOn(_) = d.mode {
        assert_eq!(a, Action::None);
        a = d.key(key(KeyCode::Char('y')), sys);
    }
    match a {
        Action::Tailbus(name, on) => {
            assert_eq!(d.note, "Checking tailbus…");
            d.tailbus(&name, on, sys);
        }
        a => panic!("{a:?}"),
    }
}

/// #426: `t` on an agent off tailbus asks first, saying who may then send
/// it work and who answers its asks, as the wizard's step does; no is the
/// default (`n`, Esc, Enter), other keys keep asking, and nothing changes
/// until `y`. Turning it off asks nothing.
#[test]
fn t_asks_before_turning_tailbus_on_and_no_leaves_it_off() {
    let w = world();
    let m = Manager::default();
    saved(&w, "worker");
    let mut sys = agents_in(&w, &m);
    sys.tailbus = tailbus_here;
    let mut d = Dash::new(&sys);
    d.select("worker");
    for no in [KeyCode::Char('n'), KeyCode::Esc, KeyCode::Enter] {
        assert_eq!(d.key(key(KeyCode::Char('t')), &mut sys), Action::None);
        assert_eq!(d.mode, Mode::TailbusOn("worker".into()));
        let shown = text(&d);
        assert!(shown.contains("Put worker on tailbus too?"), "{shown}");
        assert!(
            shown.contains(super::super::wizard::TAILBUS_RISK),
            "{shown}"
        );
        assert!(
            shown.contains(
                "any peer on your tailnet can send it work, and that sender answers its asks"
            ),
            "{shown}"
        );
        assert!(shown.contains("n: no (the default)"), "{shown}");
        // Another key keeps asking.
        assert_eq!(d.key(key(KeyCode::Char('x')), &mut sys), Action::None);
        assert_eq!(d.mode, Mode::TailbusOn("worker".into()));
        assert_eq!(d.key(key(no), &mut sys), Action::None);
        assert_eq!(d.mode, Mode::Normal);
        assert_eq!(d.note, "worker stays off tailbus.");
        assert!(!agents::load(&w.root, "worker").unwrap().tailbus);
    }
    // y: on.
    press_t(&mut d, &mut sys);
    assert!(agents::load(&w.root, "worker").unwrap().tailbus);
    // Applied again (the row already on), it's still what was asked for:
    // on, never flipped off.
    d.tailbus("worker", true, &mut sys);
    assert!(agents::load(&w.root, "worker").unwrap().tailbus);
    // Off: no question.
    match d.key(key(KeyCode::Char('t')), &mut sys) {
        Action::Tailbus(name, on) => {
            assert!(!on);
            d.tailbus(&name, on, &mut sys)
        }
        a => panic!("{a:?}"),
    }
    assert!(!agents::load(&w.root, "worker").unwrap().tailbus);
    assert!(d.note.contains("worker is off tailbus"), "{}", d.note);
}

/// #505: putting an agent on tailbus with `t` says what to do about
/// tailbus's handoff limit, with the line to add and the restart command,
/// on a tailbus that has the setting; that it needs 1.1.0 on an older
/// one; nothing when tailbus marks the agent exempt already. The config
/// file is never touched.
#[test]
fn t_says_how_to_exempt_the_agent_from_the_handoff_limit() {
    for (here, expect) in [
        (
            tailbus_110 as fn() -> Option<telchar_core::tailbus_peer::Here>,
            Some("add handoff_limit_exempt = [\"worker\"] to tailbus's config.toml"),
        ),
        (
            tailbus_101,
            Some("needs tailbus 1.1.0 or later (this one is 1.0.1)"),
        ),
        (tailbus_110_exempt, None),
    ] {
        let w = world();
        let m = Manager::default();
        saved(&w, "worker");
        let mut sys = agents_in(&w, &m);
        sys.tailbus = here;
        let mut d = Dash::new(&sys);
        d.select("worker");
        press_t(&mut d, &mut sys);
        assert!(agents::load(&w.root, "worker").unwrap().tailbus);
        assert!(
            d.note
                .starts_with("worker joins tailbus too when it starts"),
            "{}",
            d.note
        );
        match expect {
            Some(e) => {
                assert!(d.note.contains(e), "{}", d.note);
                assert!(d.note.contains("`tailbus service install`"), "{}", d.note);
            }
            None => assert!(!d.note.contains("handoff_limit_exempt"), "{}", d.note),
        }
        // Off says nothing of it.
        press_t(&mut d, &mut sys);
        assert!(!d.note.contains("handoff"), "{}", d.note);
    }
}

/// #505: a running agent tailbus paused shows it on its row, pointing at
/// its log for what ends it; back on, it's "on tailbus" again.
#[test]
fn rows_show_an_agent_tailbus_paused() {
    let w = world();
    let m = Manager::default();
    let mut a = answers(&w, "worker");
    a.tailbus = true;
    agents::save(&w.root, &a, SaveMode::New, &user(&w)).unwrap();
    let layout = Layout::new(&w.root, "worker").unwrap();
    let spec = agent_service::Spec::for_agent(&a, &layout, dirs(&w)).unwrap();
    agent_service::install(&w.places, &spec, &m).unwrap();
    m.running.lock().unwrap().push("worker".into());
    let sys = agents_in(&w, &m);
    let status = layout.tailbus_status();
    agents::write_tailbus_status(&status, &agents::TailbusStatus::Paused).unwrap();
    let shown = text(&Dash::new(&sys));
    assert!(
        shown.contains(
            "· on tailbus, paused by tailbus's handoff limit (l: its log says what ends it)"
        ),
        "{shown}"
    );
    agents::write_tailbus_status(&status, &agents::TailbusStatus::On).unwrap();
    let shown = text(&Dash::new(&sys));
    assert!(
        shown.contains("· on tailbus") && !shown.contains("paused"),
        "{shown}"
    );
}

/// #426: a running agent on tailbus shows what it said when it started:
/// on, or not on and why (its control characters made safe); nothing said
/// yet is "joining"; a stopped one's old status isn't shown; turning it on
/// or starting it forgets the old one.
#[test]
fn rows_show_whether_an_agent_got_on_tailbus_and_why_not() {
    let w = world();
    let m = Manager::default();
    let mut a = answers(&w, "worker");
    a.tailbus = true;
    agents::save(&w.root, &a, SaveMode::New, &user(&w)).unwrap();
    let layout = Layout::new(&w.root, "worker").unwrap();
    let spec = agent_service::Spec::for_agent(&a, &layout, dirs(&w)).unwrap();
    agent_service::install(&w.places, &spec, &m).unwrap();
    let sys = agents_in(&w, &m);
    let status = layout.tailbus_status();
    let why = "tailbus refused worker: the tailbus daemon isn't running (No such file or directory (os error 2) at /x/bus.sock)\n\x1b[31m";
    agents::write_tailbus_status(&status, &agents::TailbusStatus::Off { reason: why.into() })
        .unwrap();
    // Stopped: what it said last time is old news.
    let d = Dash::new(&sys);
    assert!(text(&d).contains("· tailbus when it runs"), "{}", text(&d));
    assert!(!text(&d).contains("not on tailbus"), "{}", text(&d));
    m.running.lock().unwrap().push("worker".into());
    let d = Dash::new(&sys);
    let shown = text(&d);
    assert!(
        shown
            .contains("· not on tailbus: tailbus refused worker: the tailbus daemon isn't running"),
        "{shown}"
    );
    assert!(!shown.contains("· on tailbus"), "{shown}");
    assert!(!shown.contains('\x1b'), "{shown}");
    // A long reason is cut short on the row; the log has all of it.
    agents::write_tailbus_status(
        &status,
        &agents::TailbusStatus::Off {
            reason: format!("tailbus refused worker: {}", "x".repeat(500)),
        },
    )
    .unwrap();
    let d = Dash::new(&sys);
    let row = text(&d)
        .lines()
        .find(|l| l.contains("not on tailbus:"))
        .unwrap()
        .to_string();
    let reason = row.split("not on tailbus: ").nth(1).unwrap();
    assert!(reason.ends_with('…'), "{row}");
    assert_eq!(reason.chars().count(), REASON_CHARS + 1, "{row}");
    agents::write_tailbus_status(&status, &agents::TailbusStatus::On).unwrap();
    let d = Dash::new(&sys);
    assert!(text(&d).contains("· on tailbus"), "{}", text(&d));
    agents::clear_tailbus_status(&status);
    let d = Dash::new(&sys);
    assert!(text(&d).contains("· joining tailbus…"), "{}", text(&d));
    // Starting it forgets what it said.
    agents::write_tailbus_status(&status, &agents::TailbusStatus::On).unwrap();
    m.running.lock().unwrap().clear();
    let mut sys = agents_in(&w, &m);
    sys.start("worker").unwrap();
    assert_eq!(agents::read_tailbus_status(&status), None);
}

/// #451: what last went wrong for an agent shows on its row, not only in
/// agent.log: a request whose model the gateway refused (its control
/// characters made safe, cut short), or why it stopped; nothing said is
/// nothing shown, and starting it forgets it.
#[test]
fn rows_show_why_a_request_failed_or_the_agent_stopped() {
    let w = world();
    let m = Manager::default();
    let a = answers(&w, "worker");
    agents::save(&w.root, &a, SaveMode::New, &user(&w)).unwrap();
    let layout = Layout::new(&w.root, "worker").unwrap();
    let spec = agent_service::Spec::for_agent(&a, &layout, dirs(&w)).unwrap();
    agent_service::install(&w.places, &spec, &m).unwrap();
    m.running.lock().unwrap().push("worker".into());
    let sys = agents_in(&w, &m);
    assert!(!text(&Dash::new(&sys)).contains("failed"));
    let file = layout.last_failure();
    let refused = "msg_1 from asker: HTTP 403: Model 'fireworks/glm-5.3fireworks/glm-5.3' is not allowed for this key\n\x1b[31m";
    agents::write_failure(
        &file,
        &agents::Failure::Request {
            reason: refused.into(),
        },
    )
    .unwrap();
    let shown = text(&Dash::new(&sys));
    let row = shown.lines().find(|l| l.contains("worker")).unwrap();
    assert!(
        row.contains("! a request failed: msg_1 from asker: HTTP 403: Model 'fireworks/glm-5.3fireworks/glm-5.3' is not allowed"),
        "{shown}"
    );
    assert!(row.contains("(l shows its log)"), "{row}");
    assert!(!shown.contains('\x1b'), "{shown}");
    // Cut short on the row.
    agents::write_failure(
        &file,
        &agents::Failure::Request {
            reason: "y".repeat(500),
        },
    )
    .unwrap();
    let shown = text(&Dash::new(&sys));
    let row = shown
        .lines()
        .find(|l| l.contains("a request failed"))
        .unwrap();
    let reason = row
        .split("a request failed: ")
        .nth(1)
        .unwrap()
        .trim_end_matches(" (l shows its log)");
    assert_eq!(reason.chars().count(), REASON_CHARS + 1, "{row}");
    assert!(reason.ends_with('…'), "{row}");
    // A stopped agent says why it stopped.
    m.running.lock().unwrap().clear();
    agents::write_failure(
        &file,
        &agents::Failure::Stopped {
            reason: "unknown model bifrost/nope".into(),
        },
    )
    .unwrap();
    let shown = text(&Dash::new(&sys));
    assert!(
        shown.contains("! it stopped: unknown model bifrost/nope"),
        "{shown}"
    );
    // Starting it forgets it.
    let mut sys = agents_in(&w, &m);
    sys.start("worker").unwrap();
    assert_eq!(agents::read_failure(&file), None);
}
