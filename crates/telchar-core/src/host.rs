//! The host of background sessions (D92): Telchar's own tmux
//! ([`crate::tmux`]) on a private socket with Telchar's own config, each
//! background session a tmux session (named by its Telchar session id)
//! running the ordinary Telchar UI, and the list of them kept across
//! restarts, so a reboot or logout reopens the ones that were running.
//!
//! The UI inside knows it's a background session by [`BACKGROUND_ENV`]:
//! it registers with the gateway as owner `background`, and its footer
//! says how to detach (Ctrl-]).

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::process::Command;

/// Set in a background session's UI.
pub const BACKGROUND_ENV: &str = "TELCHAR_BACKGROUND";

/// Overrides the host's folder (tests).
pub const DIR_VAR: &str = "TELCHAR_HOST_DIR";

/// The key that detaches from `telchar attach` (tmux's name for it).
pub const DETACH_KEY: &str = "C-]";

/// How the UI names the detach key.
pub const DETACH_HINT: &str = "ctrl+] detach";

/// The host's private folder: the tmux socket and config. Under the same
/// base as the local bus and the gateway, owner-only.
pub fn dir() -> std::io::Result<PathBuf> {
    match std::env::var_os(DIR_VAR).filter(|v| !v.is_empty()) {
        Some(v) => {
            let p = PathBuf::from(v);
            if !p.is_absolute() || p.components().any(|c| c == std::path::Component::ParentDir) {
                return Err(std::io::Error::other(format!(
                    "{DIR_VAR} must be an absolute path without .."
                )));
            }
            Ok(p)
        }
        #[cfg(unix)]
        None => {
            use crate::daemon::fs;
            Ok(fs::pick_base(&crate::bus::bases()).join(format!("telchar-host-{}", fs::euid())))
        }
        #[cfg(not(unix))]
        None => Err(std::io::Error::other(
            "background sessions need macOS or Linux",
        )),
    }
}

/// Where the list of background sessions is kept (the state folder, which
/// survives a reboot).
pub fn state_path() -> PathBuf {
    crate::paths::state_dir().join("host").join("sessions.json")
}

/// Telchar's tmux config: nothing of tmux shows, every Telchar key reaches
/// the UI, Ctrl-] detaches. Mouse on, so the UI inside gets the wheel and
/// drags (it asks for them; tmux passes them on).
pub fn conf() -> String {
    [
        "# Telchar's own tmux config (background sessions, D92). Written by",
        "# Telchar; your own ~/.tmux.conf is never read.",
        "set -g status off",
        "set -g prefix None",
        "set -g prefix2 None",
        "unbind -a",
        "unbind -a -T copy-mode",
        "unbind -a -T copy-mode-vi",
        &format!("bind -n {DETACH_KEY} detach-client"),
        "set -g mouse on",
        "set -g default-terminal tmux-256color",
        "set -ga terminal-overrides ',*:RGB'",
        "set -g focus-events on",
        "set -g extended-keys on",
        "set -g set-clipboard on",
        "set -g allow-passthrough on",
        "set -g escape-time 0",
        "set -g history-limit 50000",
        "set -g destroy-unattached off",
        "set -g exit-empty off",
        "set -g remain-on-exit off",
        "set -g set-titles on",
        "set -g set-titles-string '#{pane_title}'",
        "",
    ]
    .join("\n")
}

/// A background session the host keeps.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    /// The Telchar session id (and the tmux session's name).
    pub session: String,
    pub directory: String,
    /// The device that started or reopened it, when a phone did.
    #[serde(default)]
    pub by: Option<String>,
    /// When it was started, in milliseconds.
    pub started: i64,
}

/// The background sessions kept at `path`; none when it's missing or
/// unreadable.
pub fn load(path: &Path) -> Vec<Entry> {
    std::fs::read(path)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

/// Keep `entries` at `path` (only readable by you).
pub fn save(path: &Path, entries: &[Entry]) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        #[cfg(unix)]
        crate::daemon::fs::secure_dir(dir)?;
        #[cfg(not(unix))]
        std::fs::create_dir_all(dir)?;
    }
    crate::paths::write_private(
        path,
        &serde_json::to_vec_pretty(entries).map_err(std::io::Error::other)?,
    )
}

/// Whether `name` could be a Telchar session id (what the host names tmux
/// sessions after): `ses_` and letters, digits.
pub fn valid_session(name: &str) -> bool {
    name.strip_prefix("ses_").is_some_and(|rest| {
        !rest.is_empty() && rest.len() <= 64 && rest.bytes().all(|b| b.is_ascii_alphanumeric())
    })
}

/// The host's tmux: `tmux` on the private socket with Telchar's config,
/// never seeing a tmux the user runs (`TMUX` and `TMUX_PANE` removed).
#[derive(Debug, Clone)]
pub struct Tmux {
    pub program: PathBuf,
    pub socket: PathBuf,
    pub conf: PathBuf,
}

impl Tmux {
    /// Telchar's tmux on the host's folder, its config written there.
    pub fn open() -> Result<Tmux, String> {
        let program = crate::tmux::locate()?;
        let dir = dir().map_err(|e| e.to_string())?;
        Tmux::in_dir(program, &dir)
    }

    /// The same, for `program` in `dir` (tests).
    pub fn in_dir(program: PathBuf, dir: &Path) -> Result<Tmux, String> {
        #[cfg(unix)]
        crate::daemon::fs::secure_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        let path = dir.join("tmux.conf");
        crate::paths::write_private(&path, conf().as_bytes())
            .map_err(|e| format!("{}: {e}", path.display()))?;
        Ok(Tmux {
            program,
            socket: dir.join("tmux.sock"),
            conf: path,
        })
    }

    /// A tmux command on the private socket.
    pub fn command(&self) -> Command {
        let mut c = Command::new(&self.program);
        c.arg("-S")
            .arg(&self.socket)
            .arg("-f")
            .arg(&self.conf)
            .env_remove("TMUX")
            .env_remove("TMUX_PANE");
        c
    }

    fn run(&self, args: &[&str]) -> Result<String, String> {
        let out = self
            .command()
            .args(args)
            .output()
            .map_err(|e| format!("running tmux: {e}"))?;
        if out.status.success() {
            Ok(String::from_utf8_lossy(&out.stdout).into_owned())
        } else {
            Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
        }
    }

    /// The background sessions running now: `(session id, attached clients)`.
    /// None when the tmux server isn't running.
    pub fn list(&self) -> Vec<(String, u32)> {
        // A space between them, not a tab: without a UTF-8 locale (under
        // launchd, say) tmux turns control characters into `_`. Session ids
        // have no spaces.
        let Ok(out) = self.run(&["list-sessions", "-F", "#{session_name} #{session_attached}"])
        else {
            return vec![];
        };
        out.lines()
            .filter_map(|l| {
                let (name, att) = l.split_once(' ')?;
                valid_session(name).then(|| (name.to_string(), att.trim().parse().unwrap_or(0)))
            })
            .collect()
    }

    /// Whether background session `id` is running.
    pub fn running(&self, id: &str) -> bool {
        self.list().iter().any(|(s, _)| s == id)
    }

    /// Start `program args…` in `directory` as background session `id`
    /// (its UI told it's a background session).
    pub fn start(
        &self,
        id: &str,
        directory: &Path,
        program: &Path,
        args: &[String],
    ) -> Result<(), String> {
        if !valid_session(id) {
            return Err(format!("{id:?} isn't a session id"));
        }
        let mut c = self.command();
        c.args(["new-session", "-d", "-s", id, "-x", "200", "-y", "50", "-c"])
            .arg(directory)
            .args(["-e", &format!("{BACKGROUND_ENV}=1"), "--"])
            .arg(program)
            .args(args);
        let out = c.output().map_err(|e| format!("running tmux: {e}"))?;
        if out.status.success() {
            Ok(())
        } else {
            Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
        }
    }

    /// Stop background session `id`: its UI gets a hangup and saves.
    pub fn stop(&self, id: &str) -> Result<(), String> {
        if !valid_session(id) {
            return Err(format!("{id:?} isn't a session id"));
        }
        self.run(&["kill-session", "-t", &format!("={id}")])
            .map(|_| ())
    }

    /// The command that attaches this terminal to background session `id`.
    pub fn attach_command(&self, id: &str) -> Command {
        let mut c = self.command();
        c.args(["attach-session", "-t", &format!("={id}")]);
        c
    }
}

/// The arguments that run session `id` in the host: the ordinary UI,
/// continuing it.
pub fn ui_args(id: &str) -> Vec<String> {
    vec!["--session".into(), id.into(), "--any-folder".into()]
}

/// The host's work: its tmux, the kept list, and the Telchar it runs.
pub struct Host {
    pub tmux: Tmux,
    pub state: PathBuf,
    /// The Telchar each background session runs.
    pub program: PathBuf,
}

impl Host {
    /// Start background session `e`: kept in the list first, so a reboot
    /// reopens it, then run.
    pub fn start(&self, e: Entry) -> Result<(), String> {
        if !valid_session(&e.session) {
            return Err(format!("{:?} isn't a session id", e.session));
        }
        if !Path::new(&e.directory).is_dir() {
            return Err(format!("{} isn't a folder", e.directory));
        }
        let mut list = load(&self.state);
        list.retain(|x| x.session != e.session);
        list.push(e.clone());
        save(&self.state, &list).map_err(|err| err.to_string())?;
        if self.tmux.running(&e.session) {
            return Ok(());
        }
        self.tmux.start(
            &e.session,
            Path::new(&e.directory),
            &self.program,
            &ui_args(&e.session),
        )
    }

    /// Stop background session `id`, and drop it from the list (a stopped
    /// session stays stopped).
    pub fn stop(&self, id: &str) -> Result<(), String> {
        let mut list = load(&self.state);
        list.retain(|x| x.session != id);
        save(&self.state, &list).map_err(|err| err.to_string())?;
        if self.tmux.running(id) {
            self.tmux.stop(id)?;
        }
        Ok(())
    }

    /// Reopen every kept session that isn't running (after a reboot or a
    /// logout): what each start said, in order. One whose folder is gone
    /// is dropped from the list.
    pub fn restore(&self) -> Vec<(String, Result<(), String>)> {
        let list = load(&self.state);
        let mut kept = Vec::new();
        let mut out = Vec::new();
        for e in list {
            if self.tmux.running(&e.session) {
                kept.push(e);
                continue;
            }
            if !Path::new(&e.directory).is_dir() {
                out.push((e.session.clone(), Err(format!("{} is gone", e.directory))));
                continue;
            }
            let r = self.tmux.start(
                &e.session,
                Path::new(&e.directory),
                &self.program,
                &ui_args(&e.session),
            );
            out.push((e.session.clone(), r));
            kept.push(e);
        }
        let _ = save(&self.state, &kept);
        out
    }

    /// Drop from the list the sessions that aren't running any more: their
    /// UI was exited from inside (`/exit`, `exit`). What was dropped.
    pub fn sync(&self) -> Vec<String> {
        let running: Vec<String> = self.tmux.list().into_iter().map(|(s, _)| s).collect();
        let list = load(&self.state);
        let (alive, gone): (Vec<Entry>, Vec<Entry>) =
            list.into_iter().partition(|e| running.contains(&e.session));
        if !gone.is_empty() {
            let _ = save(&self.state, &alive);
        }
        gone.into_iter().map(|e| e.session).collect()
    }

    /// The background sessions running now, as the list keeps them.
    pub fn running(&self) -> Vec<Entry> {
        let running: Vec<String> = self.tmux.list().into_iter().map(|(s, _)| s).collect();
        load(&self.state)
            .into_iter()
            .filter(|e| running.contains(&e.session))
            .collect()
    }
}

/// The login service's file: a launchd agent on macOS, a systemd user
/// unit on Linux.
pub fn service_path() -> Option<PathBuf> {
    let home = dirs::home_dir()?;
    Some(if cfg!(target_os = "macos") {
        home.join("Library/LaunchAgents/com.skepticdogsoftware.telchar.host.plist")
    } else {
        std::env::var_os("XDG_CONFIG_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".config"))
            .join("systemd/user/telchar-host.service")
    })
}

/// The hosting settings (`telchar configure` writes them).
pub fn settings_path() -> PathBuf {
    crate::paths::data_dir().join("hosting.json")
}

/// What no agent may change, even with approval (D92): the hosting
/// settings, the host's list and folder, its login service, and Telchar's
/// own tmux. Asking isn't enough, since a phone-started session's prompts
/// are answered from the phone, which could then widen its own reach.
/// Each as a path, and its contents as `<path>/*` where it's a folder.
///
/// And the headless agents' (D101, [`crate::agents::protected_paths`]):
/// the agents' folder (but each agent's `workspace/*` and `worktrees/*`,
/// written `!<path>/*`) and their login services (a file name pattern).
/// An agent's own Telchar runs with the agent's `HOME`, so the user's own
/// folders, which `telchar __agent` passes on, are protected too.
///
/// And the sessions' buckets (D105, [`crate::session_bucket`]): the folder
/// that holds each session's shared files.
pub fn protected_paths() -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut push = |s: String| {
        if !out.contains(&s) {
            out.push(s);
        }
    };
    for settings in [
        settings_path(),
        crate::agents::user_data_dir().join("hosting.json"),
    ] {
        push(settings.display().to_string());
    }
    for state in [
        state_path(),
        crate::agents::user_state_dir()
            .join("host")
            .join("sessions.json"),
    ] {
        if let Some(d) = state.parent() {
            push(d.display().to_string());
            push(format!("{}/*", d.display()));
        }
    }
    if let Ok(d) = dir() {
        push(d.display().to_string());
        push(format!("{}/*", d.display()));
    }
    for s in service_paths() {
        push(s.display().to_string());
    }
    if let Some(t) = std::env::current_exe()
        .ok()
        .and_then(|e| e.canonicalize().ok())
        .and_then(|e| crate::tmux::installed_path(&e))
    {
        push(t.display().to_string());
    }
    for p in crate::agents::protected_paths() {
        push(p);
    }
    // The sessions' buckets (D105): the files shared from the phone. Each
    // session's agent may read its own shared folder (see
    // [`crate::session_bucket`]), but no agent changes any of them.
    for p in crate::session_bucket::protected_entries(&crate::session_bucket::root()) {
        push(p);
    }
    out
}

/// The host's login service file in each of the user's service folders
/// ([`service_path`], and the account's own where `HOME` differs).
fn service_paths() -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = service_path().into_iter().collect();
    let name = service_path().and_then(|p| p.file_name().map(|n| n.to_os_string()));
    if let Some(name) = name {
        for d in crate::agent_service::user_dirs() {
            let p = d.join(&name);
            if !out.contains(&p) {
                out.push(p);
            }
        }
    }
    out
}

/// The argument that runs the host daemon, `telchar __host` (what the
/// login service runs).
pub const CHILD_ARG: &str = "__host";

/// How often the host looks for sessions exited from inside.
const SYNC_EVERY: std::time::Duration = std::time::Duration::from_secs(2);

/// Run the host daemon instead of Telchar when asked (`telchar __host`),
/// and exit.
#[cfg(unix)]
pub fn child_main_if_requested() {
    if std::env::args_os().nth(1).as_deref() != Some(std::ffi::OsStr::new(CHILD_ARG)) {
        return;
    }
    std::process::exit(match serve() {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("telchar {CHILD_ARG}: {e}");
            1
        }
    });
}

/// The host daemon: one per user (a lock in its folder; another already
/// running means this one leaves). It reopens the kept sessions, then
/// keeps the list in step. Background sessions live in tmux's own server,
/// so they keep running when the host stops.
#[cfg(unix)]
fn serve() -> Result<(), String> {
    use std::os::unix::fs::OpenOptionsExt;
    let dir = dir().map_err(|e| e.to_string())?;
    crate::daemon::fs::secure_dir(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let lock = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(dir.join("host.lock"))
        .map_err(|e| format!("host.lock: {e}"))?;
    if !crate::daemon::fs::try_lock(&lock) {
        return Ok(());
    }
    let tmux = Tmux::open()?;
    let program = std::env::current_exe().map_err(|e| format!("finding Telchar: {e}"))?;
    let host = Host {
        tmux,
        state: state_path(),
        program,
    };
    eprintln!("telchar {CHILD_ARG}: started (pid {})", std::process::id());
    for (id, r) in host.restore() {
        match r {
            Ok(()) => eprintln!("telchar {CHILD_ARG}: reopened {id}"),
            Err(e) => eprintln!("telchar {CHILD_ARG}: couldn't reopen {id}: {e}"),
        }
    }
    let host = std::sync::Arc::new(std::sync::Mutex::new(host));
    // The gateway's way in (stage 4): start, reopen and stop for a phone.
    let world = crate::host_ipc::World {
        home: dirs::home_dir().ok_or("no home folder")?,
        settings: settings_path(),
        store: crate::store::default_path(),
        notify: Box::new(crate::host_ipc::notify),
        now: crate::store::now,
    };
    crate::host_ipc::serve(&dir, host.clone(), world)
        .map_err(|e| format!("{}: {e}", dir.join(crate::host_ipc::SOCKET).display()))?;
    loop {
        std::thread::sleep(SYNC_EVERY);
        let gone = host.lock().unwrap_or_else(|p| p.into_inner()).sync();
        for id in gone {
            eprintln!("telchar {CHILD_ARG}: {id} ended");
        }
    }
}

#[cfg(test)]
#[path = "host_tests.rs"]
mod tests;
