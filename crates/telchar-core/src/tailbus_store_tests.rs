//! Finding tailbus's store and judging the agent's reads and edits of it
//! (D70). Every store here is a stand-in in a temp folder; the user's own
//! is never read.

use super::*;
use crate::permission::{evaluate, guarded, secret_guards_for, with_tailbus_guards, Effect, Rule};
use std::collections::HashMap;
use std::ffi::OsString;

fn vars(pairs: &[(&str, &str)]) -> HashMap<String, OsString> {
    pairs
        .iter()
        .map(|(k, v)| (k.to_string(), OsString::from(v)))
        .collect()
}

fn find_with(pairs: &[(&str, &str)], homes: &[PathBuf], tmp: Option<&Path>) -> Store {
    let v = vars(pairs);
    find_in(&|k| v.get(k).cloned(), homes, tmp)
}

/// A stand-in store as a bridge run sees it: the daemon's files, another
/// request's run, and this run's folder, with a `TMPDIR` and an
/// attachment.
struct Bus {
    _dir: tempfile::TempDir,
    root: PathBuf,
    store: PathBuf,
    run: PathBuf,
}

const MAIL: &str = "OTHER-AGENTS-MAIL-7f3a";

fn bus_named(name: &str) -> Bus {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let store = root.join(name);
    let run = store.join("bridge/coder/runs/20261130T101500Z-01JD0000000000000000000000/1");
    for rel in [
        "bus.db",
        "bus.db-wal",
        "bus.db-shm",
        "daemon.log",
        "attachments/9f86d081884c7d65",
        "bridge/coder/runs/20261129T080000Z-01JC0000000000000000000000/1/message",
        "bridge/coder/runs/20261129T080000Z-01JC0000000000000000000000/1/stdout",
        "bridge/coder/sessions/helper/telchar.db",
    ] {
        let p = store.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, MAIL).unwrap();
    }
    for rel in [
        "tmp/scratch.txt",
        "attachments/notes.md",
        "message",
        "session/telchar.db",
    ] {
        let p = run.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, "this run's own").unwrap();
    }
    Bus {
        _dir: dir,
        root,
        store,
        run,
    }
}

fn bus() -> Bus {
    bus_named("tailbus")
}

fn s(p: &Path) -> String {
    p.display().to_string()
}

/// Everything allowed, with the guards for `store` around the others.
fn rules_for(store: &Store) -> Vec<Rule> {
    let mut rules = vec![Rule::new("*", "*", Effect::Allow)];
    rules.extend(with_tailbus_guards(
        store,
        secret_guards_for(&[], &[], &[], &[]),
    ));
    rules
}

// ---------- where the store is ----------

#[test]
fn the_default_places_follow_tailbus_on_every_platform() {
    let st = find_with(&[], &[PathBuf::from("/h/zoë")], None);
    for p in ["/h/zoë/.local/state/tailbus", "/h/zoë/.local/state/acrbus"] {
        assert!(st.dirs.contains(&PathBuf::from(p)), "{p}: {:?}", st.dirs);
    }
    assert!(st.readable.is_empty() && st.editable.is_empty());
    // `$XDG_STATE_HOME` adds its own, and the home's stay (a daemon started
    // by launchd or systemd may not have the variable).
    let st = find_with(
        &[("XDG_STATE_HOME", "/x/state")],
        &[PathBuf::from("/h")],
        None,
    );
    for p in [
        "/x/state/tailbus",
        "/x/state/acrbus",
        "/h/.local/state/tailbus",
    ] {
        assert!(st.dirs.contains(&PathBuf::from(p)), "{p}: {:?}", st.dirs);
    }
}

#[test]
fn the_home_variables_name_the_store_and_odd_values_are_passed_over() {
    let st = find_with(
        &[("TAILBUS_HOME", "/srv/tb/"), ("ACRBUS_HOME", "/old/acr")],
        &[],
        None,
    );
    assert!(st.dirs.contains(&PathBuf::from("/srv/tb")), "{:?}", st.dirs);
    assert!(
        st.dirs.contains(&PathBuf::from("/old/acr")),
        "{:?}",
        st.dirs
    );
    // Empty and relative values say nothing; a relative home too.
    let st = find_with(
        &[
            ("TAILBUS_HOME", ""),
            ("ACRBUS_HOME", "rel/tb"),
            ("XDG_STATE_HOME", "state"),
        ],
        &[PathBuf::from("relhome")],
        None,
    );
    assert!(st.dirs.is_empty(), "{:?}", st.dirs);
}

#[test]
fn a_symlinked_store_is_named_by_both_paths() {
    let b = bus();
    let link = b.root.join("link ✓");
    std::os::unix::fs::symlink(&b.store, &link).unwrap();
    let st = find_with(&[("TAILBUS_HOME", &s(&link))], &[], None);
    assert!(st.dirs.contains(&link), "{:?}", st.dirs);
    assert!(st.dirs.contains(&b.store), "{:?}", st.dirs);
}

#[test]
fn a_bridge_runs_tmpdir_names_its_store_wherever_it_is() {
    let b = bus_named("custom store ✓ \"q\"");
    let tmp = b.run.join("tmp");
    let (store, run) = bridge_run(&tmp).unwrap();
    assert_eq!(
        (store.as_path(), run.as_path()),
        (b.store.as_path(), b.run.as_path())
    );
    // With a trailing `/` too.
    assert!(bridge_run(Path::new(&format!("{}/", s(&tmp)))).is_some());
    // No variable names it, and the bridge's HOME is elsewhere: the
    // `TMPDIR` alone finds it, and opens the run's own folders again.
    let st = find_with(&[], &[b.root.join("bridge-home")], Some(&tmp));
    assert!(st.dirs.contains(&b.store), "{:?}", st.dirs);
    assert_eq!(st.readable, vec![tmp.clone(), b.run.join("attachments")]);
    assert_eq!(st.editable, vec![tmp]);
}

#[test]
fn only_a_tmpdir_of_that_shape_in_a_real_store_counts() {
    let b = bus();
    let tmp = b.run.join("tmp");
    // The same shape with no database or socket beside `bridge`.
    let d = tempfile::tempdir().unwrap();
    let fake = d
        .path()
        .canonicalize()
        .unwrap()
        .join("x/bridge/a/runs/r/1/tmp");
    std::fs::create_dir_all(&fake).unwrap();
    assert!(bridge_run(&fake).is_none());
    for p in [
        b.run.join("attachments"),
        b.run.clone(),
        b.store.join("bridge/coder/tmp"),
        b.store.join("tmp"),
        PathBuf::from("/tmp"),
        PathBuf::from("tmp"),
        PathBuf::from("/"),
        PathBuf::new(),
    ] {
        assert!(bridge_run(&p).is_none(), "{}", p.display());
    }
    // A socket alone (the database elsewhere) is enough. Unix socket paths
    // are short, so this one may not fit; the database case stands then.
    std::fs::remove_file(b.store.join("bus.db")).unwrap();
    if std::os::unix::net::UnixListener::bind(b.store.join("bus.sock")).is_ok() {
        assert!(bridge_run(&tmp).is_some());
    }
    // A TMPDIR outside every store opens nothing.
    let st = find_with(&[("TAILBUS_HOME", &s(&b.store))], &[], Some(&b.root));
    assert!(st.readable.is_empty() && st.editable.is_empty(), "{st:?}");
}

#[test]
fn a_tmpdir_inside_a_known_store_is_open_even_without_the_shape() {
    let b = bus();
    let t = b.store.join("odd-tmp");
    std::fs::create_dir_all(&t).unwrap();
    let st = find_with(&[("TAILBUS_HOME", &s(&b.store))], &[], Some(&t));
    assert_eq!(st.readable, vec![t.clone()]);
    assert_eq!(st.editable, vec![t]);
}

// ---------- what the guards say ----------

#[test]
fn every_file_of_the_store_asks_and_the_runs_own_folders_do_not() {
    let b = bus();
    let tmp = b.run.join("tmp");
    let st = find_with(&[], &[], Some(&tmp));
    let rules = rules_for(&st);
    for rel in [
        "",
        "bus.db",
        "bus.db-wal",
        "bus.db-shm",
        "bus.db-journal",
        "daemon.log",
        "attachments",
        "attachments/9f86d081884c7d65",
        "config.toml",
        "bridge",
        "bridge/coder/runs",
        "bridge/coder/runs/20261129T080000Z-01JC0000000000000000000000/1/message",
        "bridge/coder/sessions/helper/telchar.db",
        // This run's own message, record and session aren't the agent's.
        "bridge/coder/runs/20261130T101500Z-01JD0000000000000000000000/1/message",
        "bridge/coder/runs/20261130T101500Z-01JD0000000000000000000000/1/session/telchar.db",
        "x.env.example",
    ] {
        let p = if rel.is_empty() {
            s(&b.store)
        } else {
            s(&b.store.join(rel))
        };
        assert_eq!(evaluate("read", &p, &rules), Effect::Ask, "read {rel}");
        assert!(guarded("read", std::slice::from_ref(&p), &rules), "{rel}");
        assert_eq!(evaluate("edit", &p, &rules), Effect::Ask, "edit {rel}");
    }
    for p in [
        tmp.clone(),
        tmp.join("scratch.txt"),
        tmp.join("telchar-sandbox-501/ses_1/out.txt"),
        tmp.join("x.env.example"),
        b.run.join("attachments"),
        b.run.join("attachments/notes.md"),
    ] {
        assert_eq!(
            evaluate("read", &s(&p), &rules),
            Effect::Allow,
            "{}",
            p.display()
        );
    }
    // The run's TMPDIR may be edited; its attachments only read.
    assert_eq!(
        evaluate("edit", &s(&tmp.join("a.txt")), &rules),
        Effect::Allow
    );
    assert_eq!(
        evaluate("edit", &s(&b.run.join("attachments/notes.md")), &rules),
        Effect::Ask
    );
    // The name-anywhere guards still ask inside the run's own folders.
    for f in [
        "prod.env",
        ".env.local",
        ".git-credentials",
        "repo/.git-credentials",
    ] {
        assert_eq!(
            evaluate("read", &s(&tmp.join(f)), &rules),
            Effect::Ask,
            "{f}"
        );
        assert_eq!(
            evaluate("read", &s(&b.run.join("attachments").join(f)), &rules),
            Effect::Ask,
            "{f}"
        );
    }
}

/// A broad configured allow never lifts the guard; only the user's own
/// rule naming the path does, and a deny still wins.
#[test]
fn broad_allows_never_lift_the_store_guard() {
    let b = bus();
    let st = find_with(&[("TAILBUS_HOME", &s(&b.store))], &[], None);
    let db = s(&b.store.join("bus.db"));
    for broad in ["*".to_string(), "/*".into(), format!("{}/*", s(&b.root))] {
        let mut rules = rules_for(&st);
        rules.push(Rule::new("read", &broad, Effect::Allow));
        assert_eq!(evaluate("read", &db, &rules), Effect::Ask, "{broad}");
    }
    let mut rules = rules_for(&st);
    rules.push(Rule::new("read", &db, Effect::Allow));
    assert_eq!(evaluate("read", &db, &rules), Effect::Allow);
    let mut rules = rules_for(&st);
    rules.push(Rule::new(
        "read",
        &format!("{}/*", s(&b.store)),
        Effect::Deny,
    ));
    assert_eq!(evaluate("read", &db, &rules), Effect::Deny);
}

/// Seeded random paths under the store: anything outside the run's own
/// two folders asks; inside them, only the name-anywhere guards ask.
#[test]
fn random_paths_under_the_store_are_judged_by_where_they_are() {
    let b = bus();
    let tmp = b.run.join("tmp");
    let st = find_with(&[], &[], Some(&tmp));
    let rules = rules_for(&st);
    let parts = [
        "bus.db",
        "a",
        "ü",
        "runs",
        "1",
        "tmp",
        "attachments",
        "..x",
        ".hidden",
        "sp ace",
        "x.env",
        "y.env.example",
        "bridge",
        "*",
        "?",
        "[",
        "tmpx",
        "attachments2",
    ];
    let mut seed: u64 = 0x2545_f491_4f6c_dd1d;
    let mut rnd = move |n: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % n as u64) as usize
    };
    let attachments = b.run.join("attachments");
    let bases = [
        b.store.clone(),
        tmp.clone(),
        attachments.clone(),
        b.run.clone(),
    ];
    for _ in 0..2000 {
        let mut p = bases[rnd(bases.len())].clone();
        for _ in 0..1 + rnd(4) {
            p.push(parts[rnd(parts.len())]);
        }
        let open = p.starts_with(&tmp) || p.starts_with(&attachments);
        // `*.env` and `*.env.*` match the whole path, folders included.
        let whole = s(&p);
        let env_like = (whole.ends_with(".env") || whole.contains(".env."))
            && !whole.ends_with(".env.example");
        let want = if open && !env_like {
            Effect::Allow
        } else {
            Effect::Ask
        };
        assert_eq!(evaluate("read", &s(&p), &rules), want, "{}", p.display());
    }
}

/// `secret_guards()` and the sandbox's `protected()` take the store
/// [`find`] gives: in unit tests, the scratch home's
/// `.local/state/tailbus`, never the user's own.
#[test]
fn the_guards_and_the_sandbox_are_given_the_store() {
    let home = crate::paths::default_root();
    let st = find();
    assert!(
        st.dirs.contains(&home.join(".local/state/tailbus")),
        "{st:?}"
    );
    assert!(st.readable.is_empty() && st.editable.is_empty(), "{st:?}");
    if let Some(h) = dirs::home_dir() {
        assert!(!st.dirs.iter().any(|d| d.starts_with(&h)), "{st:?}");
    }
    let mut rules = vec![Rule::new("*", "*", Effect::Allow)];
    rules.extend(crate::permission::secret_guards());
    for name in ["tailbus", "acrbus"] {
        let db = home.join(".local/state").join(name).join("bus.db");
        assert_eq!(evaluate("read", &s(&db), &rules), Effect::Ask, "{name}");
        assert_eq!(evaluate("edit", &s(&db), &rules), Effect::Ask, "{name}");
    }
    let (protected, _) = crate::sandbox::protected(&[]);
    let want = s(&crate::sandbox::canonical(
        &home.join(".local/state/tailbus"),
    ));
    assert!(protected.contains(&want), "{want}: {protected:?}");
}

/// #426: the user's tailbus folder, by tailbus's own rules, for a headless
/// agent's service to carry: `TAILBUS_HOME` first (then `ACRBUS_HOME`,
/// unless `TAILBUS_HOME` is set but empty), else `XDG_STATE_HOME/tailbus`,
/// else `~/.local/state/tailbus`. Empty values are passed over, as tailbus
/// passes them over; relative ones and ones with `..`, which a service
/// can't carry, too.
#[test]
fn the_users_tailbus_folder_follows_tailbuss_rules() {
    let home = Path::new("/Users/someone");
    let at = |pairs: &[(&str, &str)]| {
        let v = vars(pairs);
        home_for(&|k| v.get(k).cloned(), home)
    };
    assert_eq!(
        at(&[("TAILBUS_HOME", "/srv/tb"), ("XDG_STATE_HOME", "/x/state")]),
        PathBuf::from("/srv/tb")
    );
    assert_eq!(
        at(&[("ACRBUS_HOME", "/old/acr")]),
        PathBuf::from("/old/acr")
    );
    assert_eq!(
        at(&[("XDG_STATE_HOME", "/x/state")]),
        PathBuf::from("/x/state/tailbus")
    );
    assert_eq!(at(&[]), home.join(".local/state/tailbus"));
    assert_eq!(
        at(&[
            ("TAILBUS_HOME", ""),
            ("ACRBUS_HOME", "rel"),
            ("XDG_STATE_HOME", "state")
        ]),
        home.join(".local/state/tailbus")
    );
    // Set but empty, TAILBUS_HOME skips ACRBUS_HOME, as tailbus does.
    assert_eq!(
        at(&[
            ("TAILBUS_HOME", ""),
            ("ACRBUS_HOME", "/old/acr"),
            ("XDG_STATE_HOME", "/x/state")
        ]),
        PathBuf::from("/x/state/tailbus")
    );
    // `..` is passed over, as `telchar __agent` wouldn't read it back.
    assert_eq!(
        at(&[
            ("TAILBUS_HOME", "/srv/../tb"),
            ("XDG_STATE_HOME", "/x/s/../state")
        ]),
        home.join(".local/state/tailbus")
    );
}

/// #426: in a headless agent's own Telchar, the user's tailbus folder its
/// service names is the store, guarded like any other place it may be,
/// while its socket's path is left to the sandbox's socket rules.
#[test]
fn the_users_folder_a_headless_agent_is_given_is_guarded() {
    let st = find_with(
        &[(crate::agents::USER_TAILBUS_VAR, "/srv/users-tailbus")],
        &[PathBuf::from("/agents/worker/home")],
        None,
    );
    assert!(
        st.dirs.contains(&PathBuf::from("/srv/users-tailbus")),
        "{:?}",
        st.dirs
    );
    let rules = rules_for(&st);
    for p in [
        "/srv/users-tailbus/bus.db",
        "/srv/users-tailbus/attachments/x",
    ] {
        assert_eq!(evaluate("read", p, &rules), Effect::Ask, "{p}");
        assert_eq!(evaluate("edit", p, &rules), Effect::Ask, "{p}");
    }
}
