//! The gateway's local control socket: what `telchar remote …` and
//! `/mobile` say to `telchar __remoted`, and the client side of it.
//!
//! Each connection sends one line, a [`Hello`] carrying the registration's
//! token and one [`Request`], and reads JSON lines of [`Frame`]s back. A
//! `pair` connection stays open as the pairing dialog: it gets the live
//! code (again each time it's replaced), a `confirm` for each claim, and
//! answers with [`Answer`] lines. Closing it ends the pairing.
//!
//! An `owner` connection (I9) stays open too: the TUI, `telchar serve`
//! or ACP registers its sessions and sends their events on it, and the
//! gateway asks it for snapshots and resumes.

use super::store::Control;
use crate::daemon::fs;
use serde::{Deserialize, Serialize};
use std::io;
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;

pub const PROTOCOL: u32 = 1;
/// The longest line either side sends.
pub const MAX_LINE: usize = 64 * 1024;
/// How long a starting gateway may take to answer.
pub const START_TIMEOUT: Duration = Duration::from_secs(10);

/// What the gateway publishes in its directory (0600).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Registration {
    pub pid: u32,
    pub protocol: u32,
    pub version: String,
    pub token: String,
    pub node_id: String,
    pub started: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Hello {
    pub token: String,
    pub protocol: u32,
    pub version: String,
    pub request: Request,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Request {
    /// What the gateway is doing.
    Status,
    /// Stop. With `version`, only for a newer Telchar taking over.
    Stop {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        version: Option<String>,
    },
    /// Revoke a device and close its connections.
    Revoke { device: String },
    /// Open the pairing dialog, from a session (D81).
    Pair(PairRequest),
    /// Show a session on every paired device at once, with no pairing
    /// (`/mobile` in another session, D81): each gets a grant on it.
    Share { session: String },
    /// Show a session on these devices, the ones following the terminal
    /// tab that now shows it (#448): each paired, unrevoked one gets a
    /// grant on it, as with [`Request::Share`]. Answered with
    /// [`Frame::Shared`].
    Follow {
        session: String,
        devices: Vec<Follower>,
    },
    /// An owning process (the TUI, `telchar serve`, ACP) registering
    /// the sessions it holds (I9). After the gateway's `ok`, the
    /// connection carries the owner protocol's JSON lines both ways (see
    /// [`super::tap`] and the gateway).
    Owner { kind: String, pid: u32 },
}

/// A device following a terminal tab (#448): its id, and when it was
/// paired. One paired again since (after a revoke) isn't granted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Follower {
    pub id: String,
    pub paired: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairRequest {
    /// The session the dialog offers. Required since D81: a dialog
    /// without one is refused.
    #[serde(default)]
    pub session: Option<String>,
    /// The session's title, shown in the prompt.
    #[serde(default)]
    pub title: Option<String>,
}

/// The dialog's answer to a `confirm`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Answer {
    /// The `confirm` it answers; any other is ignored.
    pub id: u64,
    /// Whether the terminal allowed it, and the grant: the dialog's
    /// session. An allow with no grant, or one on another session or on
    /// `*`, refuses (D81).
    pub allow: bool,
    #[serde(default)]
    pub grant: Option<GrantAnswer>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GrantAnswer {
    /// The dialog's session (`*`, every session, is no longer allowed,
    /// D81).
    pub session: String,
    /// Always `control` (D62), and sent, so an older gateway still reads
    /// the answer. An older dialog's `watch` doesn't parse, and the gateway
    /// refuses the claim.
    #[serde(default)]
    pub scope: Control,
}

impl GrantAnswer {
    pub fn new(session: impl Into<String>) -> GrantAnswer {
        GrantAnswer {
            session: session.into(),
            scope: Control,
        }
    }
}

/// The device asking, as the confirmation shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Asking {
    /// Its node id.
    pub id: String,
    pub name: String,
    pub platform: String,
    /// Whether it's already paired (it then gets only the new grant).
    pub paired: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Frame {
    Error {
        message: String,
    },
    Ok,
    Status(Status),
    /// The live code, its link and how long it lasts.
    Code {
        link: String,
        code: String,
        expires_in_ms: u64,
        machine: String,
        relay: Option<String>,
        relay_connected: bool,
    },
    /// A phone claimed the code: ask the terminal.
    Confirm {
        id: u64,
        device: Asking,
        check: String,
        expires_in_ms: u64,
    },
    /// The terminal allowed it.
    Paired {
        device: Asking,
        grant: Option<GrantAnswer>,
    },
    /// The claim was refused (by the terminal, or as its time ran out).
    Refused {
        reason: String,
    },
    /// Another dialog opened elsewhere and took over the pairing.
    Replaced,
    /// A `share` was done: the names of the devices the session now shows
    /// on (none when no device is paired).
    Shared {
        devices: Vec<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Status {
    pub pid: u32,
    pub version: String,
    pub node_id: String,
    /// What `remote.relay` names, as the gateway uses it.
    pub relay: String,
    /// The home relay, when one is connected.
    pub home_relay: Option<String>,
    pub addrs: Vec<String>,
    pub devices: usize,
    pub connections: usize,
    pub pairing: bool,
    pub started: i64,
    /// Owner processes (TUI, serve, ACP) registered.
    #[serde(default)]
    pub owners: usize,
}

/// The longest line an owner sends: an event is at most 1 MiB, but a
/// resume's replay (up to 12 MiB of events) or a large turn's partial
/// transcript is one line.
pub const MAX_OWNER_LINE: usize = 64 << 20;

/// Read one line of at most [`MAX_LINE`] bytes; `None` at the end.
pub async fn read_line<R: AsyncBufRead + Unpin>(r: &mut R) -> io::Result<Option<String>> {
    read_line_max(r, MAX_LINE).await
}

/// Read one line of at most `max` bytes; `None` at the end.
pub async fn read_line_max<R: AsyncBufRead + Unpin>(
    r: &mut R,
    max: usize,
) -> io::Result<Option<String>> {
    let mut buf = Vec::new();
    let n = (&mut *r)
        .take(max as u64 + 1)
        .read_until(b'\n', &mut buf)
        .await?;
    if n == 0 {
        return Ok(None);
    }
    if buf.len() > max {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "line too long"));
    }
    String::from_utf8(buf)
        .map(|s| Some(s.trim_end_matches(['\n', '\r']).to_string()))
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "not UTF-8"))
}

pub fn line<T: Serialize>(v: &T) -> String {
    let mut s = serde_json::to_string(v).unwrap_or_default();
    s.push('\n');
    s
}

/// Read a registration, refusing one that is a symlink, isn't this
/// user's, or that others could read or have written.
pub fn read_registration(dir: &Path) -> io::Result<Registration> {
    use std::io::Read;
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    let path = dir.join(super::REGISTRATION);
    let mut f = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(&path)?;
    let m = f.metadata()?;
    if !m.is_file() || m.uid() != fs::euid() || m.mode() & 0o077 != 0 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("untrusted gateway registration: {}", path.display()),
        ));
    }
    let mut body = String::new();
    f.by_ref().take(64 * 1024).read_to_string(&mut body)?;
    serde_json::from_str(&body).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

/// Where a gateway that couldn't start says why, in its directory.
pub const ERROR_FILE: &str = "error.txt";

/// What the last gateway in `dir` that failed to start said.
pub fn last_error(dir: &Path) -> Option<String> {
    use std::io::Read;
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    let mut f = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(dir.join(ERROR_FILE))
        .ok()?;
    let m = f.metadata().ok()?;
    if !m.is_file() || m.uid() != fs::euid() {
        return None;
    }
    let mut s = String::new();
    f.by_ref().take(4096).read_to_string(&mut s).ok()?;
    let s = super::link::printable(s.trim());
    (!s.is_empty()).then_some(s)
}

/// A connection to the gateway in `dir`, after one request.
pub struct Conn {
    pub reader: BufReader<tokio::net::unix::OwnedReadHalf>,
    pub writer: tokio::net::unix::OwnedWriteHalf,
    pub registration: Registration,
}

impl Conn {
    /// The next frame; `None` when the gateway closed the connection.
    pub async fn next(&mut self) -> io::Result<Option<Frame>> {
        match read_line(&mut self.reader).await? {
            None => Ok(None),
            Some(l) => serde_json::from_str(&l)
                .map(Some)
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e)),
        }
    }

    pub async fn send<T: Serialize>(&mut self, v: &T) -> io::Result<()> {
        self.writer.write_all(line(v).as_bytes()).await
    }
}

/// Connect to the gateway in `dir` (checking it's this user's) and send
/// `request`. Errors when no gateway runs there.
pub async fn connect(dir: &Path, request: Request) -> io::Result<Conn> {
    let reg = read_registration(dir)?;
    let stream = UnixStream::connect(dir.join(super::SOCKET)).await?;
    if fs::peer_uid(stream.as_raw_fd())? != fs::euid() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "the gateway's socket belongs to another user",
        ));
    }
    let (r, mut w) = stream.into_split();
    let hello = Hello {
        token: reg.token.clone(),
        protocol: PROTOCOL,
        version: env!("CARGO_PKG_VERSION").to_string(),
        request,
    };
    w.write_all(line(&hello).as_bytes()).await?;
    Ok(Conn {
        reader: BufReader::new(r),
        writer: w,
        registration: reg,
    })
}

/// Send `request` and read the one frame that answers it.
pub async fn call(dir: &Path, request: Request) -> io::Result<Frame> {
    let mut c = connect(dir, request).await?;
    tokio::time::timeout(Duration::from_secs(10), c.next())
        .await
        .map_err(|_| io::Error::other("the gateway didn't answer"))??
        .ok_or_else(|| io::Error::other("the gateway closed the connection"))
}

/// The running gateway's status, or `None` when none runs (never starts
/// one).
pub async fn status(dir: &Path) -> Option<Status> {
    match call(dir, Request::Status).await {
        Ok(Frame::Status(s)) => Some(s),
        _ => None,
    }
}

/// How to start a gateway.
#[derive(Debug, Clone)]
pub struct Launch {
    /// This program (`telchar`), run as `telchar __remoted --dir DIR`.
    pub program: PathBuf,
    /// This program's version: an older gateway makes way for it.
    pub version: String,
    /// The gateway's log ([`super::gwlog::default_path`]), where replacing
    /// a gateway nothing could reach is noted; `None` notes nothing.
    pub log: Option<PathBuf>,
    /// How old a gateway nothing can reach must be to be replaced
    /// ([`replace_age`]).
    pub replace_age: Duration,
}

/// Make sure a gateway runs in `dir`, starting one when none answers, and
/// replacing one older than `launch.version`. Only an opt-in calls this.
/// What to say when the gateway isn't running though remote access is on
/// and `devices` are paired (D85): the phones can't reach this machine, and
/// how to fix it. `None` otherwise, so it stays quiet.
pub fn not_running_notice(enabled: bool, not_running: bool, devices: usize) -> Option<String> {
    (enabled && not_running && devices > 0).then(|| {
        let phones = if devices == 1 { "Your paired phone can't" } else { "Your paired phones can't" };
        format!(
            "Remote access: the gateway isn't running. {phones} reach this machine until it is: run /mobile in a session, or `telchar remote start`."
        )
    })
}

pub async fn ensure(dir: &Path, launch: &Launch) -> io::Result<Registration> {
    if let Ok(reg) = read_registration(dir) {
        if status(dir).await.is_some() {
            if !crate::bus::protocol::newer(&launch.version, &reg.version) {
                return Ok(reg);
            }
            // An older gateway makes way for this newer Telchar.
            let _ = call(
                dir,
                Request::Stop {
                    version: Some(launch.version.clone()),
                },
            )
            .await;
            let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
            while read_registration(dir).is_ok_and(|r| r.token == reg.token)
                && tokio::time::Instant::now() < deadline
            {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }
    }
    start(dir, launch).await
}

/// Wait, up to `wait`, until no process holds the gateway's lock in `dir`:
/// taking it and letting it go at once (closing the file releases it)
/// proves a gateway started now can take it. False when it's still held.
async fn wait_gateway_lock_free(dir: &Path, wait: Duration) -> io::Result<bool> {
    let path = dir.join(super::LOCK);
    tokio::task::spawn_blocking(move || -> io::Result<bool> {
        use std::os::unix::fs::OpenOptionsExt;
        let f = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(&path)?;
        let deadline = std::time::Instant::now() + wait;
        while !fs::try_lock(&f) {
            if std::time::Instant::now() >= deadline {
                return Ok(false);
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        drop(f);
        Ok(true)
    })
    .await
    .map_err(io::Error::other)?
}

/// How old a gateway holding the lock must be before it's replaced when
/// no gateway answers: three times [`START_TIMEOUT`], so one still starting
/// (slowly, on a machine just woken) is left to finish.
/// `TELCHAR_REMOTE_REPLACE_AGE_MS` changes it (tests).
pub fn replace_age() -> Duration {
    std::env::var("TELCHAR_REMOTE_REPLACE_AGE_MS")
        .ok()
        .and_then(|v| v.parse().ok())
        .map(Duration::from_millis)
        .unwrap_or(START_TIMEOUT * 3)
}

/// What to do about this user's gateways holding the lock in a folder
/// where none answers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Verdict {
    /// Stop them: nothing can reach them (no registration, or one that
    /// names another process), or they're older than this Telchar.
    Replace,
    /// This one started less than [`Launch::replace_age`] ago: it may
    /// still be starting.
    Starting(u32),
    /// The registration names this one, at this Telchar's version or a
    /// newer one: it's only slow to answer, or this Telchar is the older
    /// one, so it's left alone (never a war between versions).
    Registered(u32),
}

/// The [`Verdict`] on `holders` (each with how long ago it started, when
/// known), given the registration there is (`reg`) and this Telchar's
/// `version`.
pub(crate) fn verdict(
    reg: Option<&Registration>,
    holders: &[(u32, Option<Duration>)],
    version: &str,
    replace_age: Duration,
) -> Verdict {
    if let Some(&(p, _)) = holders
        .iter()
        .find(|(_, age)| age.is_some_and(|a| a < replace_age))
    {
        return Verdict::Starting(p);
    }
    if let Some(r) = reg {
        if holders.iter().any(|&(p, _)| p == r.pid)
            && !crate::bus::protocol::newer(version, &r.version)
        {
            return Verdict::Registered(r.pid);
        }
    }
    Verdict::Replace
}

/// Why the lock in a folder where no gateway answers wasn't freed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Stuck {
    /// Not a process that's verifiably this user's gateway for the
    /// folder: the live pid the lock names, if any (maybe stale).
    Unverified(Option<u32>),
    /// This gateway was told to stop, then killed, and still holds it.
    Unstoppable(u32),
    /// See [`Verdict::Starting`].
    Starting(u32),
    /// See [`Verdict::Registered`].
    Registered(u32),
}

/// Stop the process holding the gateway's lock in `dir` while no gateway
/// answers there (#427): a gateway whose registration macOS deleted, an
/// older one included, which nothing can reach to ask to stop. Only this
/// user's `telchar __remoted --dir <dir>` is stopped, and only as
/// [`verdict`] says: SIGTERM, then SIGKILL if it still holds the lock after
/// [`START_TIMEOUT`], each noted in the gateway's log. Any other holder is
/// left alone and named.
async fn replace_unreachable(dir: &Path, launch: &Launch) -> io::Result<()> {
    use super::holder::{self, Holder};
    let log = super::gwlog::Log::new(launch.log.clone());
    let reg = read_registration(dir).ok();
    let d = dir.to_path_buf();
    let found = tokio::task::spawn_blocking(move || match holder::find(&d) {
        Holder::Gateways(p) => Ok(p.into_iter().map(|p| (p, holder::age(p))).collect()),
        Holder::Unknown(p) => Err(p),
    })
    .await
    .map_err(io::Error::other)?;
    let registered = reg.is_some();
    let holders: Vec<(u32, Option<Duration>)> = match found {
        Ok(h) => h,
        Err(pid) => {
            return Err(io::Error::other(stuck_message(
                dir,
                registered,
                Stuck::Unverified(pid),
            )))
        }
    };
    match verdict(reg.as_ref(), &holders, &launch.version, launch.replace_age) {
        Verdict::Replace => {}
        Verdict::Starting(p) => {
            return Err(io::Error::other(stuck_message(
                dir,
                registered,
                Stuck::Starting(p),
            )))
        }
        Verdict::Registered(p) => {
            return Err(io::Error::other(stuck_message(
                dir,
                registered,
                Stuck::Registered(p),
            )))
        }
    }
    let registration = match &reg {
        None => "missing",
        Some(_) => "unanswered",
    };
    let signal = |sig: libc::c_int, event: &str| {
        for &(p, _) in &holders {
            // Checked again as it's signalled: a pid isn't signalled once
            // it's no longer this folder's gateway.
            if holder::signal(p, dir, sig) {
                log.line(
                    event,
                    &[
                        ("pid", p.to_string()),
                        ("registration", registration.into()),
                    ],
                );
            }
        }
    };
    signal(libc::SIGTERM, "replaced_unreachable");
    if wait_gateway_lock_free(dir, START_TIMEOUT).await? {
        return Ok(());
    }
    signal(libc::SIGKILL, "killed_unreachable");
    if wait_gateway_lock_free(dir, START_TIMEOUT).await? {
        return Ok(());
    }
    Err(io::Error::other(stuck_message(
        dir,
        registered,
        Stuck::Unstoppable(holders[0].0),
    )))
}

/// What to say when a process holds the gateway's lock in `dir`, no
/// gateway answers, and it wasn't freed (`why`): which process, and what
/// to do. A bare kill command only for a pid verified as this folder's
/// gateway.
pub(crate) fn stuck_message(dir: &Path, registered: bool, why: Stuck) -> String {
    let lock = dir.join(super::LOCK);
    let lock = lock.display();
    let gone = if registered {
        ""
    } else {
        ", and its registration (remote.json) is gone"
    };
    let start = format!("a process holds the gateway's lock ({lock}) but no gateway answers{gone}");
    match why {
        Stuck::Unstoppable(p) => format!(
            "{start}: pid {p}, a Telchar gateway for this folder, didn't stop when told to. Stop it with `kill -9 {p}`, then try again"
        ),
        Stuck::Unverified(Some(p)) => format!(
            "{start}. The lock names pid {p}, which may be stale (`lsof {lock}` shows the process that holds it); it can't be verified as a Telchar gateway for this folder, so nothing was stopped. Stop the process that holds it, then try again"
        ),
        Stuck::Unverified(None) => format!(
            "{start}, and which process it is couldn't be told, so nothing was stopped. `lsof {lock}` names it; stop it, then try again"
        ),
        Stuck::Starting(p) => format!(
            "the gateway (pid {p}) holds its lock ({lock}) but doesn't answer yet: it started moments ago and may still be starting, so it was left alone. Try again in a moment"
        ),
        Stuck::Registered(p) => format!(
            "the gateway (pid {p}) holds its lock ({lock}) and is registered, at this Telchar's version or a newer one, but doesn't answer, so it was left alone. Try again in a moment; if it stays like this, stop it with `kill {p}`"
        ),
    }
}

/// Start a gateway in `dir` unless one starts meanwhile, and wait until it
/// answers.
async fn start(dir: &Path, launch: &Launch) -> io::Result<Registration> {
    let lock_path = dir.join(super::START_LOCK);
    let lock = tokio::task::spawn_blocking(move || -> io::Result<std::fs::File> {
        use std::os::unix::fs::OpenOptionsExt;
        let f = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(&lock_path)?;
        let deadline = std::time::Instant::now() + START_TIMEOUT;
        while !fs::try_lock(&f) {
            if std::time::Instant::now() >= deadline {
                return Err(io::Error::other("another process is starting the gateway"));
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        Ok(f)
    })
    .await
    .map_err(io::Error::other)??;
    if status(dir).await.is_some() {
        drop(lock);
        return read_registration(dir);
    }
    // A gateway that was just told to stop (`telchar remote stop`, or an
    // older one making way) can still hold its lock while it shuts down; a
    // new one started then finds the lock taken and exits at once. Wait for
    // the lock to be free first. Held past that, the holder is a gateway
    // nothing can reach (#427): replaced when it's verifiably ours.
    let free = match wait_gateway_lock_free(dir, START_TIMEOUT).await {
        Ok(true) => Ok(()),
        Ok(false) => replace_unreachable(dir, launch).await,
        Err(e) => Err(e),
    };
    if let Err(e) = free {
        drop(lock);
        return Err(e);
    }
    let mut cmd = std::process::Command::new(&launch.program);
    cmd.arg(super::CHILD_ARG)
        .arg("--dir")
        .arg(dir)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .env_remove(crate::SERVER_TOKEN_VAR);
    {
        use std::os::unix::process::CommandExt;
        // Its own session: no terminal's signals reach it, and it has no
        // controlling terminal.
        // SAFETY: setsid is async-signal-safe.
        unsafe {
            cmd.pre_exec(|| {
                libc::setsid();
                Ok(())
            });
        }
    }
    let mut child = cmd.spawn()?;
    let deadline = tokio::time::Instant::now() + START_TIMEOUT;
    let r = loop {
        if status(dir).await.is_some() {
            break read_registration(dir);
        }
        if let Ok(Some(st)) = child.try_wait() {
            if status(dir).await.is_some() {
                break read_registration(dir);
            }
            let why = last_error(dir).unwrap_or_else(|| st.to_string());
            break Err(io::Error::other(format!("the gateway stopped: {why}")));
        }
        if tokio::time::Instant::now() >= deadline {
            break Err(io::Error::other("the gateway didn't start in time"));
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    // Reap it when it exits, so it never lingers as a zombie.
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    drop(lock);
    r
}
