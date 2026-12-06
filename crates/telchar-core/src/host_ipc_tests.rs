//! Tests for the host's socket (D92), with a stand-in tmux that keeps its
//! session list in a file.

use super::*;
use std::sync::{Arc, Mutex};

/// A tmux stand-in: `list-sessions`, `new-session -d -s ID` and
/// `kill-session -t =ID`, kept in `list` beside it.
const FAKE_TMUX: &str = r#"#!/bin/sh
D="$(dirname "$0")"
shift 4
case "$1" in
  list-sessions) cat "$D/list" 2>/dev/null || exit 1 ;;
  new-session) echo "$4 0" >> "$D/list" ;;
  kill-session) t="${3#=}"; grep -v "^$t " "$D/list" > "$D/list.tmp"; mv "$D/list.tmp" "$D/list" ;;
esac
"#;

struct T {
    _dir: tempfile::TempDir,
    home: PathBuf,
    host: Host,
    world: World,
    notes: Arc<Mutex<Vec<String>>>,
    tmux_dir: PathBuf,
}

fn t() -> T {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let home = root.join("home");
    for d in ["code/app/src", "code/app/.git", "code/site", "notes"] {
        std::fs::create_dir_all(home.join(d)).unwrap();
    }
    let tmux_dir = root.join("bin");
    std::fs::create_dir_all(&tmux_dir).unwrap();
    let program = tmux_dir.join("tmux");
    std::fs::write(&program, FAKE_TMUX).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let tmux = host::Tmux::in_dir(program, &root.join("h")).unwrap();
    let host = Host {
        tmux,
        state: root.join("state/sessions.json"),
        program: PathBuf::from("/bin/true"),
    };
    let notes = Arc::new(Mutex::new(Vec::new()));
    let n = notes.clone();
    let world = World {
        home: home.clone(),
        settings: root.join("data/hosting.json"),
        store: root.join("data/telchar.db"),
        notify: Box::new(move |s| n.lock().unwrap().push(s.to_string())),
        now: || 1_000,
    };
    T {
        _dir: dir,
        home,
        host,
        world,
        notes,
        tmux_dir,
    }
}

impl T {
    fn configure(&self, folders: &[&str], limit: u32) {
        let mut s = Settings::default();
        for f in folders {
            s.add(f, &self.home).unwrap();
        }
        s.set_limit(limit);
        s.model = Some("prov/m1".into());
        hosting::save(&self.world.settings, &s).unwrap();
    }

    fn ask(&self, req: Req) -> Result<Value, Refused> {
        answer(&self.host, &self.world, req)
    }

    fn start(&self, dir: &str) -> Result<Value, Refused> {
        self.ask(Req::Start {
            directory: dir.into(),
            by: "My Phone".into(),
        })
    }

    fn store(&self) -> crate::store::Store {
        crate::store::Store::open(&self.world.store).unwrap()
    }
}

fn code(r: Result<Value, Refused>) -> &'static str {
    r.unwrap_err().code
}

#[test]
fn nothing_is_offered_until_configure_has_run() {
    let t = t();
    assert_eq!(code(t.ask(Req::Status)), "hosting_off");
    assert_eq!(code(t.start("~/code/app")), "hosting_off");
    assert_eq!(
        code(t.ask(Req::Folders {
            path: "~/code/app".into()
        })),
        "hosting_off"
    );
    assert_eq!(
        code(t.ask(Req::Open {
            session: "ses_x1".into(),
            by: "p".into()
        })),
        "hosting_off"
    );
    // Run once with nothing listed: on, but nowhere to start.
    t.configure(&[], 5);
    let s = t.ask(Req::Status).unwrap();
    assert_eq!(s["folders"], json!([]));
    assert_eq!(code(t.start("~/code/app")), "folder_not_allowed");
}

#[test]
fn status_gives_the_settings_as_shown_and_what_runs() {
    let t = t();
    t.configure(&["~/code/app", "~/code/site"], 3);
    let s = t.ask(Req::Status).unwrap();
    assert_eq!(s["folders"], json!(["~/code/app", "~/code/site"]));
    assert_eq!(s["limit"], 3);
    assert_eq!(s["running"], 0);
    assert_eq!(s["model"], "prov/m1");
    assert_eq!(s["agent"], Value::Null);
    t.start("~/code/app").unwrap();
    let s = t.ask(Req::Status).unwrap();
    assert_eq!(s["running"], 1);
    assert_eq!(s["sessions"].as_array().unwrap().len(), 1);
}

#[test]
fn a_start_creates_the_session_with_the_defaults_and_says_so() {
    let t = t();
    t.configure(&["~/code/app"], 5);
    let v = t.start("~/code/app/src").unwrap();
    let id = v["session"].as_str().unwrap().to_string();
    assert!(host::valid_session(&id), "{id}");
    let src = t.home.join("code/app/src").display().to_string();
    assert_eq!(v["directory"], json!(src));
    let info = t.store().get(&id).unwrap().unwrap();
    assert_eq!(info.directory, src);
    assert_eq!(info.model, "prov/m1");
    // No agent set: the default.
    assert_eq!(info.agent, "");
    // The host keeps it (a reboot reopens it) and runs it.
    let kept = host::load(&t.host.state);
    assert_eq!(kept.len(), 1);
    assert_eq!(kept[0].by.as_deref(), Some("My Phone"));
    assert!(t.host.tmux.running(&id));
    assert_eq!(
        *t.notes.lock().unwrap(),
        vec!["My Phone started a session in ~/code/app/src".to_string()]
    );
}

#[test]
fn a_start_outside_the_folders_is_refused_and_nothing_is_made() {
    let t = t();
    t.configure(&["~/code/app"], 5);
    for (dir, want) in [
        ("~/code/site", "folder_not_allowed"),
        ("~/code", "folder_not_allowed"),
        ("~", "folder_not_allowed"),
        ("/", "folder_not_allowed"),
        ("~/code/app/../site", "folder_not_allowed"),
        ("~/code/app/nope", "folder_gone"),
    ] {
        assert_eq!(code(t.start(dir)), want, "{dir}");
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(t.home.join("notes"), t.home.join("code/app/out")).unwrap();
        assert_eq!(code(t.start("~/code/app/out")), "folder_not_allowed");
    }
    assert!(host::load(&t.host.state).is_empty());
    assert!(t.notes.lock().unwrap().is_empty());
    assert!(!t.world.store.exists() || t.store().list(None, true).unwrap().is_empty());
}

#[test]
fn the_limit_is_kept_for_starts_and_reopens() {
    let t = t();
    t.configure(&["~/code/app"], 2);
    let a = t.start("~/code/app").unwrap();
    t.start("~/code/app").unwrap();
    let r = t.start("~/code/app").unwrap_err();
    assert_eq!(r.code, "limit_reached");
    assert_eq!(r.status, 429);
    assert!(
        r.message.contains("already runs 2 background sessions"),
        "{}",
        r.message
    );
    // Stopping one makes room.
    let id = a["session"].as_str().unwrap().to_string();
    t.ask(Req::Stop {
        session: id.clone(),
    })
    .unwrap();
    // Reopening it counts too, and fills the room again.
    t.ask(Req::Open {
        session: id,
        by: "My Phone".into(),
    })
    .unwrap();
    assert_eq!(code(t.start("~/code/app")), "limit_reached");
}

#[test]
fn reopening_a_closed_session_runs_it_again_whatever_its_folder() {
    let t = t();
    t.configure(&["~/code/app"], 5);
    // A session from a terminal, in a folder that isn't listed.
    let notes = t.home.join("notes").display().to_string();
    t.store()
        .create(&crate::store::Info {
            id: "ses_old1".into(),
            directory: notes,
            title: Some("old work".into()),
            agent: "build".into(),
            model: "prov/m2".into(),
            parent_id: None,
            created: 1,
            updated: 1,
            usage: Default::default(),
        })
        .unwrap();
    let open = |s: &str| {
        t.ask(Req::Open {
            session: s.into(),
            by: "My Phone".into(),
        })
    };
    open("ses_old1").unwrap();
    assert!(t.host.tmux.running("ses_old1"));
    assert_eq!(
        t.notes.lock().unwrap().last().unwrap(),
        "My Phone reopened \"old work\" in ~/notes"
    );
    assert_eq!(
        host::load(&t.host.state)[0].by.as_deref(),
        Some("My Phone (reopened)")
    );
    // Already running: nothing changes.
    let again = open("ses_old1").unwrap();
    assert_eq!(again["already"], true);
    assert_eq!(host::load(&t.host.state).len(), 1);
    // Unknown, or not an id at all.
    assert_eq!(code(open("ses_nope9")), "not_found");
    assert_eq!(code(open("../etc")), "not_found");
    assert_eq!(code(open("")), "not_found");
}

#[test]
fn reopening_a_session_whose_folder_went_away_is_folder_gone() {
    let t = t();
    t.configure(&["~/code/app"], 5);
    let v = t.start("~/code/app/src").unwrap();
    let id = v["session"].as_str().unwrap().to_string();
    t.ask(Req::Stop {
        session: id.clone(),
    })
    .unwrap();
    std::fs::remove_dir_all(t.home.join("code/app/src")).unwrap();
    let r = t
        .ask(Req::Open {
            session: id,
            by: "p".into(),
        })
        .unwrap_err();
    assert_eq!((r.code, r.status), ("folder_gone", 410));
}

#[test]
fn only_background_sessions_are_stopped() {
    let t = t();
    t.configure(&["~/code/app"], 5);
    let r = t
        .ask(Req::Stop {
            session: "ses_term1".into(),
        })
        .unwrap_err();
    assert_eq!((r.code, r.status), ("not_background", 409));
    assert_eq!(
        code(t.ask(Req::Stop {
            session: "-t evil".into()
        })),
        "not_background"
    );
    let id = t.start("~/code/app").unwrap()["session"]
        .as_str()
        .unwrap()
        .to_string();
    t.ask(Req::Stop {
        session: id.clone(),
    })
    .unwrap();
    assert!(!t.host.tmux.running(&id));
    // A stopped session stays stopped: it's not kept for a reboot.
    assert!(host::load(&t.host.state).is_empty());
}

#[test]
fn folders_lists_whats_inside_an_allowed_folder_only() {
    let t = t();
    t.configure(&["~/code/app"], 5);
    std::fs::create_dir_all(t.home.join("code/app/docs")).unwrap();
    std::fs::write(t.home.join("code/app/README.md"), "x").unwrap();
    #[cfg(unix)]
    {
        // A symlink inside stays; one leading out is left out.
        std::os::unix::fs::symlink(t.home.join("code/app/src"), t.home.join("code/app/z-in"))
            .unwrap();
        std::os::unix::fs::symlink(t.home.join("notes"), t.home.join("code/app/z-out")).unwrap();
    }
    let v = t
        .ask(Req::Folders {
            path: "~/code/app".into(),
        })
        .unwrap();
    assert_eq!(v["path"], "~/code/app");
    let want: Vec<&str> = if cfg!(unix) {
        vec!["docs", "src", "z-in"]
    } else {
        vec!["docs", "src"]
    };
    assert_eq!(v["folders"], json!(want));
    assert!(v.get("truncated").is_none());
    let sub = t
        .ask(Req::Folders {
            path: "~/code/app/src".into(),
        })
        .unwrap();
    assert_eq!(sub["folders"], json!([]));
    for (p, want) in [
        ("~/code", "folder_not_allowed"),
        ("~/notes", "folder_not_allowed"),
        ("~/code/app/gone", "folder_gone"),
    ] {
        assert_eq!(code(t.ask(Req::Folders { path: p.into() })), want, "{p}");
    }
}

#[test]
fn a_long_folder_listing_stops_at_the_most_and_says_so() {
    let t = t();
    t.configure(&["~/code/site"], 5);
    for i in 0..(MAX_FOLDERS + 20) {
        std::fs::create_dir(t.home.join(format!("code/site/d{i:04}"))).unwrap();
    }
    let v = t
        .ask(Req::Folders {
            path: "~/code/site".into(),
        })
        .unwrap();
    assert_eq!(v["folders"].as_array().unwrap().len(), MAX_FOLDERS);
    assert_eq!(v["folders"][0], "d0000");
    assert_eq!(v["truncated"], true);
}

#[test]
fn device_names_are_one_short_line() {
    assert_eq!(clean_by("My\nPhone\u{7}"), "My Phone");
    assert_eq!(clean_by("   "), "a phone");
    assert_eq!(clean_by(&"x".repeat(500)).len(), MAX_BY);
}

#[test]
fn a_bad_line_is_a_bad_request_and_codes_map_to_statuses() {
    let t = t();
    let out: Value = serde_json::from_str(&answer_line(&t.host, &t.world, "{nope")).unwrap();
    assert_eq!(out["ok"], false);
    assert_eq!(out["code"], "bad_request");
    let out: Value =
        serde_json::from_str(&answer_line(&t.host, &t.world, r#"{"op":"launch"}"#)).unwrap();
    assert_eq!(out["code"], "bad_request");
    for (c, s) in [
        ("hosting_off", 409),
        ("folder_not_allowed", 403),
        ("folder_gone", 410),
        ("limit_reached", 429),
        ("not_background", 409),
        ("not_found", 404),
        ("bad_request", 400),
        ("host_failed", 500),
    ] {
        assert_eq!(Refused::new(c, "").status, s, "{c}");
        assert!(CODES.contains(&c));
    }
}

#[cfg(unix)]
#[test]
fn the_socket_answers_this_user_and_a_missing_host_is_hosting_off() {
    let t = t();
    t.configure(&["~/code/app"], 5);
    let sock_dir = tempfile::tempdir_in("/tmp").unwrap();
    let d = std::time::Duration::from_secs(5);
    let r = call(sock_dir.path(), &Req::Status, d).unwrap_err();
    assert_eq!(r.code, "hosting_off");
    let T {
        host,
        world,
        tmux_dir,
        ..
    } = t;
    let _keep = tmux_dir;
    serve(sock_dir.path(), Arc::new(Mutex::new(host)), world).unwrap();
    let v = call(sock_dir.path(), &Req::Status, d).unwrap();
    assert_eq!(v["folders"], json!(["~/code/app"]));
    let r = call(
        sock_dir.path(),
        &Req::Start {
            directory: "~/nope".into(),
            by: "p".into(),
        },
        d,
    )
    .unwrap_err();
    assert_eq!(r.code, "folder_gone");
    let v = call(
        sock_dir.path(),
        &Req::Start {
            directory: "~/code/app".into(),
            by: "p".into(),
        },
        d,
    )
    .unwrap();
    assert!(v["session"].as_str().unwrap().starts_with("ses_"));
    // Many callers in turn: each gets its answer.
    let handles: Vec<_> = (0..8)
        .map(|_| {
            let p = sock_dir.path().to_path_buf();
            std::thread::spawn(move || call(&p, &Req::Status, d).unwrap()["running"].clone())
        })
        .collect();
    for h in handles {
        assert_eq!(h.join().unwrap(), 1);
    }
    use std::os::unix::fs::PermissionsExt;
    let mode = std::fs::metadata(sock_dir.path().join(SOCKET))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600);
}

/// Tests never post to the developer's Notification Center: the repo's
/// cargo config turns notifications off for every process cargo runs.
#[test]
fn notifications_are_off_under_cargo() {
    assert!(
        !super::notifications_on(),
        "set {} in .cargo/config.toml",
        super::NO_NOTIFY
    );
}
