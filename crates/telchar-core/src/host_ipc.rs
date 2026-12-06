//! The host's socket (D92): how the gateway asks the host to start, reopen
//! and stop background sessions for a phone, and what it may offer.
//!
//! `<host dir>/host.sock`, in the host's own folder (0700); the host
//! answers only its own user (the peer's uid). Each connection sends one
//! JSON line, a [`Req`], and reads one JSON line back: `{"ok": true, …}`
//! or `{"ok": false, "code", "message"}` with the remote protocol's error
//! codes. The host makes every decision (the allowed folders, the limit),
//! so a session always starts the same way, with the host's environment.

use crate::host::{self, Entry, Host};
use crate::hosting::{self, Refusal, Settings};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

/// The socket's name in the host's folder.
pub const SOCKET: &str = "host.sock";
/// The most folders one listing gives.
pub const MAX_FOLDERS: usize = 500;
/// The longest device name kept (it's shown in notifications).
const MAX_BY: usize = 100;

/// What the gateway asks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Req {
    /// The hosting settings and how many run, or `hosting_off`.
    Status,
    /// The folders directly inside `path` (as shown, `~/…`).
    Folders { path: String },
    /// Start a new background session in `directory` (as shown) for the
    /// device named `by`.
    Start { directory: String, by: String },
    /// Reopen the closed session `session` for `by`.
    Open { session: String, by: String },
    /// Stop the background session `session`.
    Stop { session: String },
}

/// A refusal, in the remote protocol's terms.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refused {
    pub code: &'static str,
    pub status: u16,
    pub message: String,
}

impl Refused {
    pub fn new(code: &'static str, message: impl Into<String>) -> Refused {
        let status = match code {
            "hosting_off" | "not_background" => 409,
            "folder_not_allowed" => 403,
            "folder_gone" => 410,
            "limit_reached" => 429,
            "not_found" => 404,
            "bad_request" => 400,
            _ => 500,
        };
        Refused {
            code,
            status,
            message: message.into(),
        }
    }

    fn json(&self) -> Value {
        json!({"ok": false, "code": self.code, "message": self.message})
    }
}

/// Every code the host answers with (and the gateway passes on).
pub const CODES: &[&str] = &[
    "hosting_off",
    "folder_not_allowed",
    "folder_gone",
    "limit_reached",
    "not_background",
    "not_found",
    "bad_request",
    "host_failed",
];

fn off() -> Refused {
    Refused::new(
        "hosting_off",
        "background sessions aren't set up on this machine: run `telchar configure` there",
    )
}

fn refusal(r: Refusal) -> Refused {
    match r {
        Refusal::Gone(p) => Refused::new("folder_gone", format!("{p} isn't a folder (any more)")),
        Refusal::OutsideHome(p) | Refusal::NotAllowed(p) => Refused::new(
            "folder_not_allowed",
            format!("{p} isn't an allowed folder or under one"),
        ),
    }
}

/// The device name as kept: one line, at most [`MAX_BY`] characters.
fn clean_by(by: &str) -> String {
    let one: String = by
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(MAX_BY)
        .collect();
    let t = one.trim();
    if t.is_empty() {
        "a phone".into()
    } else {
        t.to_string()
    }
}

/// What the host's answers need besides the host itself.
pub struct World {
    pub home: PathBuf,
    /// `hosting.json`.
    pub settings: PathBuf,
    /// The session store.
    pub store: PathBuf,
    /// Says a phone started or reopened a session (the Mac notification).
    pub notify: Box<dyn Fn(&str) + Send + Sync>,
    /// Now, in milliseconds.
    pub now: fn() -> i64,
}

impl World {
    /// The settings, or `hosting_off` when `telchar configure` never ran.
    fn settings(&self) -> Result<Settings, Refused> {
        match hosting::load(&self.settings) {
            (s, true) => Ok(s),
            (_, false) => Err(off()),
        }
    }

    fn shown(&self, p: &Path) -> String {
        hosting::shown(&p.display().to_string(), &self.home)
    }
}

/// Answer one request.
pub fn answer(host: &Host, w: &World, req: Req) -> Result<Value, Refused> {
    match req {
        Req::Status => {
            let s = w.settings()?;
            let folders: Vec<String> = s
                .folders
                .iter()
                .map(|f| hosting::shown(f, &w.home))
                .collect();
            Ok(json!({
                "ok": true,
                "folders": folders,
                "limit": s.limit,
                "running": host.running().len(),
                "model": s.model,
                "agent": s.agent,
                "sessions": host.running().into_iter().map(|e| e.session).collect::<Vec<_>>(),
            }))
        }
        Req::Folders { path } => {
            let s = w.settings()?;
            let dir = s
                .allows(&hosting::expand(&path, &w.home), &w.home)
                .map_err(refusal)?;
            let mut names: Vec<String> = Vec::new();
            let mut truncated = false;
            let mut entries: Vec<_> = std::fs::read_dir(&dir)
                .map_err(|e| Refused::new("folder_gone", format!("{path}: {e}")))?
                .flatten()
                .filter_map(|e| e.file_name().into_string().ok().map(|n| (n, e.path())))
                .filter(|(n, _)| !n.starts_with('.'))
                .collect();
            entries.sort_by(|a, b| a.0.cmp(&b.0));
            for (name, p) in entries {
                // A folder, possibly by a symlink that stays inside an
                // allowed folder.
                if !p.is_dir() || s.allows(&p, &w.home).is_err() {
                    continue;
                }
                if names.len() == MAX_FOLDERS {
                    truncated = true;
                    break;
                }
                names.push(name);
            }
            let mut out = json!({"ok": true, "path": w.shown(&dir), "folders": names});
            if truncated {
                out["truncated"] = json!(true);
            }
            Ok(out)
        }
        Req::Start { directory, by } => {
            let s = w.settings()?;
            let dir = s
                .allows(&hosting::expand(&directory, &w.home), &w.home)
                .map_err(refusal)?;
            room(host, &s)?;
            let by = clean_by(&by);
            let id = crate::session::new_id();
            let now = (w.now)();
            // The session's record first, with the defaults (empty is the
            // default model and agent), so the UI continues it.
            let store = crate::store::Store::open(&w.store)
                .map_err(|e| Refused::new("host_failed", format!("the session store: {e}")))?;
            store
                .create(&crate::store::Info {
                    id: id.clone(),
                    directory: dir.display().to_string(),
                    title: None,
                    agent: s.agent.clone().unwrap_or_default(),
                    model: s.model.clone().unwrap_or_default(),
                    parent_id: None,
                    created: now,
                    updated: now,
                    usage: Default::default(),
                })
                .map_err(|e| Refused::new("host_failed", format!("the session store: {e}")))?;
            host.start(Entry {
                session: id.clone(),
                directory: dir.display().to_string(),
                by: Some(by.clone()),
                started: now,
            })
            .map_err(|e| Refused::new("host_failed", e))?;
            (w.notify)(&format!("{by} started a session in {}", w.shown(&dir)));
            Ok(json!({"ok": true, "session": id, "directory": dir.display().to_string()}))
        }
        Req::Open { session, by } => {
            let s = w.settings()?;
            if !host::valid_session(&session) {
                return Err(Refused::new("not_found", "no such session"));
            }
            if host.tmux.running(&session) {
                return Ok(json!({"ok": true, "session": session, "already": true}));
            }
            let store = crate::store::Store::open(&w.store)
                .map_err(|e| Refused::new("host_failed", format!("the session store: {e}")))?;
            let info = store
                .get(&session)
                .ok()
                .flatten()
                .ok_or_else(|| Refused::new("not_found", "no such session"))?;
            let dir = PathBuf::from(&info.directory);
            if !dir.is_dir() {
                return Err(Refused::new(
                    "folder_gone",
                    format!("the session's folder {} is gone", w.shown(&dir)),
                ));
            }
            room(host, &s)?;
            let by = clean_by(&by);
            host.start(Entry {
                session: session.clone(),
                directory: info.directory.clone(),
                by: Some(format!("{by} (reopened)")),
                started: (w.now)(),
            })
            .map_err(|e| Refused::new("host_failed", e))?;
            let title = info.title.unwrap_or_else(|| "a session".into());
            (w.notify)(&format!("{by} reopened \"{title}\" in {}", w.shown(&dir)));
            Ok(json!({"ok": true, "session": session}))
        }
        Req::Stop { session } => {
            if !host::valid_session(&session) || !host.tmux.running(&session) {
                return Err(Refused::new(
                    "not_background",
                    "that session isn't running in the background; it's stopped where it's open",
                ));
            }
            host.stop(&session)
                .map_err(|e| Refused::new("host_failed", e))?;
            Ok(json!({"ok": true, "session": session}))
        }
    }
}

/// `limit_reached` when the host already runs its limit.
fn room(host: &Host, s: &Settings) -> Result<(), Refused> {
    let n = host.running().len();
    if n as u32 >= s.limit {
        return Err(Refused::new(
            "limit_reached",
            format!(
                "this machine already runs {n} background session{}, its limit; stop one first",
                if n == 1 { "" } else { "s" }
            ),
        ));
    }
    Ok(())
}

/// One JSON line in, one out. A bad line is `bad_request`.
pub fn answer_line(host: &Host, w: &World, line: &str) -> String {
    let v = match serde_json::from_str::<Req>(line.trim()) {
        Ok(req) => answer(host, w, req).unwrap_or_else(|e| e.json()),
        Err(e) => Refused::new("bad_request", e.to_string()).json(),
    };
    let mut s = v.to_string();
    s.push('\n');
    s
}

/// Ask the host at `dir` (its folder). A host that isn't running (no
/// socket, or nobody answering) is `hosting_off`.
#[cfg(unix)]
pub fn call(dir: &Path, req: &Req, timeout: std::time::Duration) -> Result<Value, Refused> {
    use std::io::{BufRead, BufReader, Write};
    let mut s = std::os::unix::net::UnixStream::connect(dir.join(SOCKET)).map_err(|_| {
        Refused::new(
            "hosting_off",
            "the host of background sessions isn't running on this machine: `telchar configure` there installs it",
        )
    })?;
    let _ = s.set_read_timeout(Some(timeout));
    let _ = s.set_write_timeout(Some(timeout));
    let mut line =
        serde_json::to_string(req).map_err(|e| Refused::new("bad_request", e.to_string()))?;
    line.push('\n');
    s.write_all(line.as_bytes())
        .map_err(|e| Refused::new("host_failed", format!("asking the host: {e}")))?;
    let mut back = String::new();
    BufReader::new(s.take_limit())
        .read_line(&mut back)
        .map_err(|e| Refused::new("host_failed", format!("the host's answer: {e}")))?;
    let v: Value = serde_json::from_str(back.trim())
        .map_err(|_| Refused::new("host_failed", "the host gave no answer"))?;
    if v["ok"] == json!(true) {
        return Ok(v);
    }
    let code = v["code"].as_str().unwrap_or("host_failed");
    let code = CODES
        .iter()
        .find(|c| **c == code)
        .copied()
        .unwrap_or("host_failed");
    Err(Refused::new(
        code,
        v["message"]
            .as_str()
            .unwrap_or("the host refused")
            .to_string(),
    ))
}

/// The most an answer may be.
#[cfg(unix)]
const MAX_ANSWER: u64 = 256 * 1024;

#[cfg(unix)]
trait TakeLimit {
    fn take_limit(self) -> std::io::Take<std::os::unix::net::UnixStream>;
}

#[cfg(unix)]
impl TakeLimit for std::os::unix::net::UnixStream {
    fn take_limit(self) -> std::io::Take<std::os::unix::net::UnixStream> {
        use std::io::Read;
        self.take(MAX_ANSWER)
    }
}

/// Serve the socket at `dir` until the process ends: each connection in
/// turn, from this user only. `host` is shared with the host's own loop.
#[cfg(unix)]
pub fn serve(
    dir: &Path,
    host: std::sync::Arc<std::sync::Mutex<Host>>,
    w: World,
) -> std::io::Result<std::thread::JoinHandle<()>> {
    use std::io::{BufRead, BufReader, Read, Write};
    use std::os::fd::AsRawFd;
    let path = dir.join(SOCKET);
    // Only one host runs (it holds the lock), so a socket left here is a
    // dead host's.
    let _ = std::fs::remove_file(&path);
    let listener = std::os::unix::net::UnixListener::bind(&path)?;
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
    }
    let me = crate::daemon::fs::euid();
    Ok(std::thread::spawn(move || {
        for conn in listener.incoming() {
            let Ok(mut conn) = conn else { continue };
            if crate::daemon::fs::peer_uid(conn.as_raw_fd()).ok() != Some(me) {
                continue;
            }
            let _ = conn.set_read_timeout(Some(std::time::Duration::from_secs(5)));
            let mut line = String::new();
            let read = BufReader::new((&conn).take(64 * 1024)).read_line(&mut line);
            if read.is_err() || line.is_empty() {
                continue;
            }
            let out = {
                let host = host.lock().unwrap_or_else(|p| p.into_inner());
                answer_line(&host, &w, &line)
            };
            let _ = conn.write_all(out.as_bytes());
        }
    }))
}

/// Whether [`notify`] posts anything. `TELCHAR_NO_NOTIFY` set to anything
/// but an empty value turns notifications off. The repo's cargo config sets
/// it for every process cargo runs, so tests that start a real host never
/// post to the developer's Notification Center.
pub fn notifications_on() -> bool {
    std::env::var_os(NO_NOTIFY).is_none_or(|v| v.is_empty())
}

/// The variable that turns [`notify`] off.
pub const NO_NOTIFY: &str = "TELCHAR_NO_NOTIFY";

/// Post a notification on this machine: Notification Center on macOS,
/// `notify-send` on Linux where it's installed. Best effort.
pub fn notify(text: &str) {
    if !notifications_on() {
        return;
    }
    let text: String = text.chars().filter(|c| !c.is_control()).collect();
    if cfg!(target_os = "macos") {
        // Passed as an argument, never spliced into the script.
        let _ = std::process::Command::new("osascript")
            .args([
                "-e",
                "on run argv\ndisplay notification (item 1 of argv) with title \"Telchar\"\nend run",
                &text,
            ])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
    } else {
        let _ = std::process::Command::new("notify-send")
            .args(["Telchar", &text])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
    }
}

#[cfg(test)]
#[path = "host_ipc_tests.rs"]
mod tests;
