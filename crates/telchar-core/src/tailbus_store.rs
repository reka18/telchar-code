//! tailbus's store, which the agent can't read ([D70]).
//!
//! [tailbus](https://github.com/reka18/tailbus) carries messages between AI
//! agents on a tailnet. Its daemon keeps every agent's queue, outbox and
//! attachments in one state folder: `bus.db` (SQLite, with its `-wal` and
//! `-shm` files), `bus.sock`, `daemon.log`, `attachments/`, and each
//! bridge's runs under `bridge/<agent>/runs/`, each with the message it
//! was sent and the answer. A worker that reads it reads other agents'
//! mail, so the folder is a secret-file guard
//! ([`crate::permission::secret_guards`]: the agent's reads and edits of
//! it ask) and a protected path of the sandbox ([`crate::sandbox`]).
//!
//! Where tailbus puts it (its `config::Paths`): `$TAILBUS_HOME` when set
//! (or `$ACRBUS_HOME`, which it still reads), else `$XDG_STATE_HOME/tailbus`,
//! else `~/.local/state/tailbus`, the same on macOS and Linux. acrbus, the
//! archived project tailbus came from, used the same rules with `acrbus` in
//! place of `tailbus`, so an old install's store is covered too.
//!
//! A run tailbus starts as a bridge gets `HOME` set to the bridge's own
//! folder, none of the user's variables, and a `TMPDIR` inside the store
//! (`bridge/<agent>/runs/<request>/<try>/tmp`). So the user's own home
//! comes from the user database ([`crate::paths::account_home`]) as well as
//! `$HOME`, and a `TMPDIR` of that shape names the store it is in, wherever
//! `$TAILBUS_HOME` put it. That run's own folder keeps what the run needs:
//! its `TMPDIR` (read and edited; the sandbox's session temp folder is in
//! it) and the attachments the message names, which tailbus copies to the
//! run's `attachments` folder (read).
//!
//! Only the files are guarded. `bus.sock` stays reachable, as the sandbox
//! leaves every Unix socket (connecting to one isn't reading a file), so a
//! `tailbus` command the agent runs still reaches the daemon, which answers
//! only what its own protocol allows. A `tailbus` command that opens the
//! store's files itself fails in the sandbox: `call` printing a reply kept
//! as an attachment (`attachments/<sha256>`), `send`/`call --attach` or a
//! `call` message over 64 KiB, which the command writes to
//! `attachments/incoming/`, and the attachments `inbox` names.
//!
//! A relay bridge (`telchar bus relay`) hands the message to a shared
//! session, which isn't the run: the run's attachments aren't open to it.
//! And the variables are this process's own: a store `tailbus setup` moved
//! with `TAILBUS_HOME`, which it writes only into tailbus's service, is
//! found only inside a bridge run (from its `TMPDIR`). A headless agent's
//! own Telchar, whose `HOME` and variables are the agent's, is also given
//! the user's folder by its service
//! ([`crate::agents::USER_TAILBUS_VAR`], #426).
//!
//! [D70]: ../../../DECISIONLOG.md#d70

use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// The names the store's folder has: tailbus's, and acrbus's before it.
pub const NAMES: [&str; 2] = ["tailbus", "acrbus"];

/// The variables that put the whole store (and tailbus's config) in one
/// folder: tailbus reads `TAILBUS_HOME` first, then `ACRBUS_HOME`.
pub const HOME_VARS: [&str; 2] = ["TAILBUS_HOME", "ACRBUS_HOME"];

/// tailbus's store folders, and what inside them stays open to a run that
/// tailbus itself started.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Store {
    /// Every place the store may be, each as written and resolved.
    pub dirs: Vec<PathBuf>,
    /// Inside them, what the agent may still read: the run's own `TMPDIR`
    /// and attachments, when this process is a bridge's run.
    pub readable: Vec<PathBuf>,
    /// Inside them, what the agent may still edit: the run's own `TMPDIR`.
    pub editable: Vec<PathBuf>,
}

/// The store for this process: its environment, its `HOME` and the
/// account's own home, and its `TMPDIR`. In this crate's unit tests, only
/// the home of [`crate::paths`]'s scratch folder, so they never look at
/// the user's own store.
pub fn find() -> Store {
    #[cfg(test)]
    {
        find_in(&|_| None, &[crate::paths::default_root()], None)
    }
    #[cfg(not(test))]
    find_for_this_process()
}

#[cfg(not(test))]
fn find_for_this_process() -> Store {
    let mut homes: Vec<PathBuf> = dirs::home_dir().into_iter().collect();
    if let Some(h) = crate::paths::account_home() {
        if !homes.contains(&h) {
            homes.push(h);
        }
    }
    find_in(
        &|k| std::env::var_os(k),
        &homes,
        Some(&std::env::temp_dir()),
    )
}

/// [`find`] from the given variables (`var`), home folders and temp folder.
/// A variable that is empty or not an absolute path is passed over, as no
/// folder can be told from it.
pub fn find_in(
    var: &dyn Fn(&str) -> Option<OsString>,
    homes: &[PathBuf],
    tmp: Option<&Path>,
) -> Store {
    let abs = |k: &str| -> Option<PathBuf> {
        var(k)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
    };
    let mut written: Vec<PathBuf> = Vec::new();
    for k in HOME_VARS {
        written.extend(abs(k));
    }
    // A headless agent's own Telchar: the user's store, which its
    // service names (#426), since its `HOME` and variables are its own.
    written.extend(abs(crate::agents::USER_TAILBUS_VAR));
    if let Some(x) = abs("XDG_STATE_HOME") {
        written.extend(NAMES.iter().map(|n| x.join(n)));
    }
    for h in homes.iter().filter(|h| h.is_absolute()) {
        written.extend(NAMES.iter().map(|n| h.join(".local").join("state").join(n)));
    }
    let run = tmp.and_then(bridge_run);
    if let Some((store, _)) = &run {
        written.push(store.clone());
    }
    let dirs = both_forms(&written);
    let mut readable = Vec::new();
    let mut editable = Vec::new();
    if let Some(t) = tmp {
        let forms = both_forms(&[t.to_path_buf()]);
        let inside = forms.iter().any(|f| dirs.iter().any(|d| f.starts_with(d)));
        if inside {
            readable.extend(forms.iter().cloned());
            editable.extend(forms);
            if let Some((_, run_dir)) = &run {
                readable.extend(both_forms(&[run_dir.join("attachments")]));
            }
        }
    }
    Store {
        dirs,
        readable,
        editable,
    }
}

/// The folder tailbus keeps its state in (`bus.sock`, `bus.db`, and its
/// `config.toml` when `TAILBUS_HOME` names it) for a process with
/// variables `var` and home folder `home`, by tailbus's own rules:
/// `$TAILBUS_HOME` when set and not empty; else, when `TAILBUS_HOME` isn't
/// set at all, `$ACRBUS_HOME` when not empty (a set but empty
/// `TAILBUS_HOME` skips it, as tailbus does); else `$XDG_STATE_HOME/tailbus`
/// when not empty; else `~/.local/state/tailbus`.
///
/// One difference: tailbus would take a relative value from where it runs,
/// which a service file can't carry, so a relative value, or one with
/// `..` (which [`crate::agents`] refuses to read back), is passed over as
/// if it weren't set.
///
/// A headless agent's `HOME` and variables are its own, so its service
/// carries the user's folder, resolved by this as the user (#426).
pub fn home_for(var: &dyn Fn(&str) -> Option<OsString>, home: &Path) -> PathBuf {
    let usable = |v: OsString| -> Option<PathBuf> {
        let p = PathBuf::from(v);
        (p.is_absolute() && !p.components().any(|c| c == std::path::Component::ParentDir))
            .then_some(p)
    };
    let set = |k: &str| var(k).filter(|v| !v.is_empty());
    let named = match var(HOME_VARS[0]) {
        Some(v) if v.is_empty() => None,
        Some(v) => usable(v),
        None => set(HOME_VARS[1]).and_then(usable),
    };
    named
        .or_else(|| {
            set("XDG_STATE_HOME")
                .and_then(usable)
                .map(|x| x.join(NAMES[0]))
        })
        .unwrap_or_else(|| home.join(".local").join("state").join(NAMES[0]))
}

/// When `tmp` is a tailbus bridge run's `TMPDIR`
/// (`<store>/bridge/<agent>/runs/<request>/<try>/tmp`, in a store holding
/// tailbus's database or socket): the store and the run's folder.
pub fn bridge_run(tmp: &Path) -> Option<(PathBuf, PathBuf)> {
    let name = |p: &Path| p.file_name().map(|n| n.to_os_string());
    if name(tmp)? != "tmp" {
        return None;
    }
    let run_dir = tmp.parent()?;
    let runs = run_dir.parent()?.parent()?;
    if name(runs)? != "runs" {
        return None;
    }
    let bridge = runs.parent()?.parent()?;
    if name(bridge)? != "bridge" {
        return None;
    }
    let store = bridge.parent()?;
    let holds = ["bus.db", "bus.sock"]
        .iter()
        .any(|f| std::fs::symlink_metadata(store.join(f)).is_ok());
    holds.then(|| (store.to_path_buf(), run_dir.to_path_buf()))
}

/// Each path as written (without a trailing `/`) and with symlinks
/// resolved as far as it exists, once each.
fn both_forms(paths: &[PathBuf]) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    for p in paths {
        let written = PathBuf::from(p.display().to_string().trim_end_matches('/'));
        let real = crate::sandbox::canonical(p);
        for f in [written, real] {
            if !f.as_os_str().is_empty() && !out.contains(&f) {
                out.push(f);
            }
        }
    }
    out
}

/// The secret-file guards for `store` ([`crate::permission::Rule::guard`]),
/// in two parts that go around the other guards: `head` before them (reads
/// and edits of the store ask; the run's own folders are open again), and
/// `tail` after them (a `.env.example` file in the store still asks, as the
/// name-anywhere guards' own carve-out would otherwise open it, while one
/// in the run's own folders reads as anywhere else). The other guards come
/// in between, so a `.env` or `.git-credentials` file in the run's own
/// folders still asks.
pub fn guards(store: &Store) -> (Vec<crate::permission::Rule>, Vec<crate::permission::Rule>) {
    use crate::permission::{Effect, Rule};
    let shown = |p: &Path| p.display().to_string().trim_end_matches('/').to_string();
    let rule = |action: &str, p: &str, e: Effect| Rule::new(action, p, e).into_guard();
    let mut head = Vec::new();
    let mut tail = Vec::new();
    for d in &store.dirs {
        let d = shown(d);
        for action in ["read", "edit"] {
            head.push(rule(action, &d, Effect::Ask));
            head.push(rule(action, &format!("{d}/*"), Effect::Ask));
        }
        tail.push(rule("read", &format!("{d}/*.env.example"), Effect::Ask));
    }
    for (action, open) in [("read", &store.readable), ("edit", &store.editable)] {
        for o in open {
            let o = shown(o);
            head.push(rule(action, &o, Effect::Allow));
            head.push(rule(action, &format!("{o}/*"), Effect::Allow));
            if action == "read" {
                tail.push(rule("read", &format!("{o}/*.env.example"), Effect::Allow));
            }
        }
    }
    (head, tail)
}

#[cfg(test)]
#[path = "tailbus_store_tests.rs"]
mod tests;
