//! The broker (`telchar __busd --dir DIR`): one per user, started by the
//! first member that finds none, gone [`super::idle`] after the last
//! leaves. It holds `bus.lock` for its whole life, so only one runs, and
//! writes every message to its [`Mailbox`] before it acknowledges it.

use super::mailbox::{Mailbox, State as MsgState};
use super::protocol::{
    self, new_id, now_ms, valid_name, Envelope, Frame, Hello, Kind, Member, Message, Peer,
    Registration, Reply, Request, Role, MAX_BODY, MAX_FRAME, MAX_HOPS, PROTOCOL,
};
use crate::daemon::fs;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io;
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{mpsc, watch};

/// What bounds a broker.
#[derive(Clone, Debug)]
pub struct Limits {
    pub connections: usize,
    /// Messages not yet handled, across every session.
    pub unhandled: i64,
    /// Requests one session may send in a minute.
    pub per_minute: i64,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            connections: 128,
            unhandled: 10_000,
            per_minute: 30,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Options {
    pub dir: PathBuf,
    pub mailbox: PathBuf,
    pub idle: Duration,
    pub limits: Limits,
    pub version: String,
    /// How often it refreshes its files' times and puts back its
    /// registration if it's gone (#427): [`fs::FRESH_EVERY`].
    pub fresh_every: Duration,
}

impl Options {
    pub fn new(dir: PathBuf) -> Options {
        Options {
            mailbox: crate::paths::state_dir().join("bus").join("mailbox.db"),
            dir,
            idle: super::idle(),
            limits: Limits::default(),
            version: env!("CARGO_PKG_VERSION").to_string(),
            fresh_every: fs::FRESH_EVERY,
        }
    }
}

/// Where a broker records the mailbox it uses, in the bus directory.
pub const MAILBOX_POINTER: &str = "mailbox.path";

/// The mailbox the pointer in `dir` names: this user's own file (0600, no
/// symlink), absolute, existing.
pub fn mailbox_pointer(dir: &Path) -> Option<PathBuf> {
    use std::io::Read;
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    let mut f = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(dir.join(MAILBOX_POINTER))
        .ok()?;
    let m = f.metadata().ok()?;
    if !m.is_file() || m.uid() != fs::euid() || m.mode() & 0o077 != 0 {
        return None;
    }
    let mut s = String::new();
    f.by_ref().take(4096).read_to_string(&mut s).ok()?;
    let p = PathBuf::from(s.trim());
    let pm = std::fs::symlink_metadata(&p).ok()?;
    (p.is_absolute() && pm.is_file() && pm.uid() == fs::euid()).then_some(p)
}

/// How long a connection may take to send its first line.
const FIRST_LINE: Duration = Duration::from_secs(5);

pub fn main(args: &[String]) -> ! {
    let mut dir = None;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        if a == "--dir" {
            dir = it.next().cloned();
        }
    }
    let Some(dir) = dir.filter(|d| Path::new(d).is_absolute()) else {
        eprintln!("usage: telchar __busd --dir DIR");
        std::process::exit(2);
    };
    let _ = std::env::set_current_dir("/");
    let mut opts = Options::new(PathBuf::from(dir));
    // The mailbox the last broker here used, so one started by a process
    // with another HOME (a headless agent's) keeps the sessions' mailbox.
    if let Some(p) = mailbox_pointer(&opts.dir) {
        opts.mailbox = p;
    }
    let code = match run(opts) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("telchar __busd: {e}");
            1
        }
    };
    std::process::exit(code)
}

/// Run a broker until it is idle for `opts.idle` or told to shut down.
/// Returns at once if another broker holds the lock.
pub fn run(opts: Options) -> io::Result<()> {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    let r = rt.block_on(serve(opts));
    rt.shutdown_timeout(Duration::from_secs(1));
    r
}

struct Conn {
    member: Member,
    name: String,
    joined: i64,
    paused: bool,
    tx: mpsc::UnboundedSender<String>,
}

struct State {
    mailbox: Mailbox,
    conns: HashMap<u64, Conn>,
    next: u64,
    /// When the broker last had no members (for the idle exit).
    empty_since: Option<Instant>,
    opts: Options,
}

type Shared = Arc<Mutex<State>>;

/// Read one line of at most [`MAX_FRAME`] bytes; `None` at the end.
async fn read_line<R: tokio::io::AsyncBufRead + Unpin>(r: &mut R) -> io::Result<Option<String>> {
    let mut buf = Vec::new();
    let n = (&mut *r)
        .take(MAX_FRAME as u64 + 1)
        .read_until(b'\n', &mut buf)
        .await?;
    if n == 0 {
        return Ok(None);
    }
    if buf.len() > MAX_FRAME {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "line too long"));
    }
    String::from_utf8(buf)
        .map(|s| Some(s.trim_end_matches(['\n', '\r']).to_string()))
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "not UTF-8"))
}

fn line(f: &Frame) -> String {
    let mut s = serde_json::to_string(f).unwrap_or_default();
    s.push('\n');
    s
}

/// Read a registration, refusing one that is a symlink, isn't this
/// user's, or that others could have written.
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
            format!("untrusted bus registration: {}", path.display()),
        ));
    }
    let mut body = String::new();
    f.by_ref().take(64 * 1024).read_to_string(&mut body)?;
    serde_json::from_str(&body).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

pub async fn serve(opts: Options) -> io::Result<()> {
    fs::secure_dir(&opts.dir)?;
    let mut lock = open_lock(&opts.dir)?;
    if !fs::try_lock(&lock) {
        // Another broker runs; it serves.
        return Ok(());
    }
    fs::write_pid(&lock);
    let mailbox = Mailbox::open(&opts.mailbox).map_err(|e| io::Error::other(format!("{e:#}")))?;
    let _ = crate::paths::write_private(
        &opts.dir.join(MAILBOX_POINTER),
        opts.mailbox.display().to_string().as_bytes(),
    );
    let _ = mailbox.prune(now_ms());
    let socket = opts.dir.join(super::SOCKET);
    let mut listener = bind(&socket)?;
    let token = crate::paths::random_token(32);
    let reg = Registration {
        pid: std::process::id(),
        protocol: PROTOCOL,
        version: opts.version.clone(),
        socket: socket.display().to_string(),
        token: token.clone(),
        started: now_ms(),
    };
    let reg_body = serde_json::to_vec(&reg).map_err(io::Error::other)?;
    crate::paths::write_private(&opts.dir.join(super::REGISTRATION), &reg_body)?;
    let (stop_tx, mut stop) = watch::channel(false);
    let state: Shared = Arc::new(Mutex::new(State {
        mailbox,
        conns: HashMap::new(),
        next: 1,
        empty_since: Some(Instant::now()),
        opts: opts.clone(),
    }));
    let idle = opts.idle;
    let mut tick =
        tokio::time::interval(Duration::from_millis(250).min(idle.max(Duration::from_millis(10))));
    let mut last_prune = Instant::now();
    let mut last_fresh = Instant::now();
    // Why the lock file couldn't be put back, while it can't: tried again
    // at every tick, and said once.
    let mut relock_failed: Option<String> = None;
    loop {
        tokio::select! {
            _ = stop.changed() => break,
            _ = tick.tick() => {
                if last_fresh.elapsed() >= opts.fresh_every || relock_failed.is_some() {
                    last_fresh = Instant::now();
                    // The lock first: only while it's still this broker's
                    // may it put its files back.
                    let path = opts.dir.join(super::LOCK);
                    let held = fs::same_file(&lock, &path)
                        || match fs::relock(&path) {
                            fs::Relock::Taken(l) => {
                                lock = l;
                                relock_failed = None;
                                eprintln!("telchar __busd: its lock file was removed; put back");
                                true
                            }
                            fs::Relock::TakenOver(p) => {
                                eprintln!("telchar __busd: its lock file was removed, and another broker (pid {p}) holds the new one; stopping");
                                break;
                            }
                            fs::Relock::Retry(why) => {
                                if relock_failed.is_none() {
                                    eprintln!("telchar __busd: its lock file was removed and couldn't be put back yet: {why}");
                                }
                                relock_failed = Some(why);
                                false
                            }
                        };
                    if held && keep_fresh(&opts.dir, &lock, &token, &reg_body, &opts.mailbox) {
                        match bind(&socket) {
                            Ok(l) => listener = l,
                            Err(e) => {
                                eprintln!("telchar __busd: its socket was removed and couldn't be made again: {e}; stopping");
                                break;
                            }
                        }
                    }
                }
                let idle_now = {
                    let st = state.lock().unwrap();
                    if last_prune.elapsed() >= Duration::from_secs(3600) {
                        last_prune = Instant::now();
                        let _ = st.mailbox.prune(now_ms());
                    }
                    st.conns.is_empty() && st.empty_since.is_some_and(|t| t.elapsed() >= idle)
                };
                if idle_now {
                    break;
                }
            }
            accepted = listener.accept() => {
                let Ok((stream, _)) = accepted else { continue };
                let (state, token, stop_tx) = (state.clone(), token.clone(), stop_tx.clone());
                tokio::spawn(async move {
                    let _ = connection(stream, state, token, stop_tx).await;
                });
            }
        }
    }
    // Leave: our files only, so a broker that replaced us keeps its own.
    // The socket goes first, so a registration that's gone means the
    // broker is gone entirely; one left without its socket reads as a
    // dead broker's, which members already handle.
    if read_registration(&opts.dir).is_ok_and(|r| r.token == token) {
        let _ = std::fs::remove_file(&socket);
        let _ = std::fs::remove_file(opts.dir.join(super::REGISTRATION));
    }
    {
        let st = state.lock().unwrap();
        for c in st.conns.values() {
            let _ = c.tx.send(line(&Frame::Bye {
                reason: "the bus is stopping".into(),
            }));
        }
    }
    tokio::time::sleep(Duration::from_millis(50)).await;
    drop(lock);
    Ok(())
}

/// Open (creating) the broker's lock file in `dir`, refusing a symlink.
fn open_lock(dir: &Path) -> io::Result<std::fs::File> {
    std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .custom_flags_private()
        .open(dir.join(super::LOCK))
}

/// Bind the broker's socket at `path` (any file there goes first), 0600.
fn bind(path: &Path) -> io::Result<UnixListener> {
    use std::os::unix::fs::PermissionsExt;
    let _ = std::fs::remove_file(path);
    let listener = UnixListener::bind(path)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    Ok(listener)
}

/// Keep the broker's files in `dir` from looking unused (#427): macOS
/// deletes files in the per-user temporary folder nothing has touched for
/// 3 days, and a broker serving a long-lived member (a headless agent's)
/// runs for longer. Their times are set to now (the lock's through the
/// descriptor held); the registration (`body`, with `token`) and the
/// mailbox pointer are written again if they're gone or aren't this
/// broker's. True when the socket is gone and must be bound again.
pub(crate) fn keep_fresh(
    dir: &Path,
    lock: &std::fs::File,
    token: &str,
    body: &[u8],
    mailbox: &Path,
) -> bool {
    let _ = fs::touch_file(lock);
    let _ = fs::touch(dir);
    let registration = dir.join(super::REGISTRATION);
    let mut foreign = false;
    if read_registration(dir).is_ok_and(|r| r.token == token) {
        let _ = fs::touch(&registration);
    } else {
        // Another broker's stood there: the socket at its path may be
        // that broker's, so it's bound again too.
        foreign = std::fs::symlink_metadata(&registration).is_ok();
        let _ = crate::paths::write_private(&registration, body);
    }
    let pointer = dir.join(MAILBOX_POINTER);
    if mailbox_pointer(dir).as_deref() == Some(mailbox) {
        let _ = fs::touch(&pointer);
    } else {
        let _ = crate::paths::write_private(&pointer, mailbox.display().to_string().as_bytes());
    }
    let _ = fs::touch(&dir.join(super::START_LOCK));
    let socket = dir.join(super::SOCKET);
    use std::os::unix::fs::FileTypeExt;
    match std::fs::symlink_metadata(&socket) {
        Ok(m) if m.file_type().is_socket() && !foreign => {
            let _ = fs::touch(&socket);
            false
        }
        _ => true,
    }
}

trait PrivateOpen {
    fn custom_flags_private(&mut self) -> &mut Self;
}

impl PrivateOpen for std::fs::OpenOptions {
    fn custom_flags_private(&mut self) -> &mut Self {
        use std::os::unix::fs::OpenOptionsExt;
        self.mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
    }
}

async fn connection(
    stream: UnixStream,
    state: Shared,
    token: String,
    stop: watch::Sender<bool>,
) -> io::Result<()> {
    if fs::peer_uid(stream.as_raw_fd())? != fs::euid() {
        return Ok(());
    }
    let (r, mut w) = stream.into_split();
    let mut r = BufReader::new(r);
    let first = match tokio::time::timeout(FIRST_LINE, read_line(&mut r)).await {
        Ok(Ok(Some(l))) => l,
        _ => return Ok(()),
    };
    let bye = |reason: &str| {
        line(&Frame::Bye {
            reason: reason.into(),
        })
    };
    let v: Value = match serde_json::from_str(&first) {
        Ok(v) => v,
        Err(_) => {
            w.write_all(bye("bad request").as_bytes()).await?;
            return Ok(());
        }
    };
    let theirs = v.get("token").and_then(Value::as_str).unwrap_or("");
    if !fs::constant_eq(theirs.as_bytes(), token.as_bytes()) {
        w.write_all(bye("authentication failed").as_bytes()).await?;
        return Ok(());
    }
    if v.get("op").and_then(Value::as_str) == Some("shutdown") {
        let version = v.get("version").and_then(Value::as_str).unwrap_or("");
        let ours = state.lock().unwrap().opts.version.clone();
        if protocol::newer(version, &ours) {
            w.write_all(bye("stopping for a newer Telchar").as_bytes())
                .await?;
            let _ = stop.send(true);
        } else {
            w.write_all(bye("only a newer Telchar may stop the bus").as_bytes())
                .await?;
        }
        return Ok(());
    }
    let hello: Hello = match serde_json::from_value(v) {
        Ok(h) => h,
        Err(_) => {
            w.write_all(bye("bad hello").as_bytes()).await?;
            return Ok(());
        }
    };
    if hello.protocol != PROTOCOL {
        w.write_all(bye(&format!("protocol {} is not {PROTOCOL}", hello.protocol)).as_bytes())
            .await?;
        return Ok(());
    }
    let (tx, mut rx) = mpsc::unbounded_channel::<String>();
    let id = match join(&state, hello.member, tx.clone()) {
        Ok(id) => id,
        Err(why) => {
            w.write_all(bye(&why).as_bytes()).await?;
            return Ok(());
        }
    };
    let writer = tokio::spawn(async move {
        while let Some(l) = rx.recv().await {
            if w.write_all(l.as_bytes()).await.is_err() {
                break;
            }
        }
    });
    let result = async {
        while let Some(l) = read_line(&mut r).await? {
            let env = match serde_json::from_str::<Envelope>(&l) {
                Ok(env) => env,
                Err(_) => match unknown_request(&l) {
                    // An op this broker doesn't know (an older Telchar's
                    // `share` or `relay`, D101): an error reply, and the
                    // connection stays.
                    Some(reply) => {
                        if tx.send(line(&Frame::Reply(reply))).is_err() {
                            break;
                        }
                        continue;
                    }
                    None => {
                        let _ = tx.send(line(&Frame::Bye {
                            reason: "bad request".into(),
                        }));
                        break;
                    }
                },
            };
            if let Request::Shutdown { version, .. } = &env.request {
                let ours = state.lock().unwrap().opts.version.clone();
                if protocol::newer(version, &ours) {
                    let _ = stop.send(true);
                }
            }
            let reply = handle(&state, id, env.rid, env.request);
            if tx.send(line(&Frame::Reply(reply))).is_err() {
                break;
            }
        }
        io::Result::Ok(())
    }
    .await;
    leave(&state, id);
    drop(tx);
    let _ = tokio::time::timeout(Duration::from_secs(1), writer).await;
    result
}

/// Take a member in: its name, its welcome and what was waiting for it.
fn join(state: &Shared, member: Member, tx: mpsc::UnboundedSender<String>) -> Result<u64, String> {
    let mut st = state.lock().unwrap();
    if st.conns.len() >= st.opts.limits.connections {
        return Err("the bus has too many connections".into());
    }
    if member.session.is_empty() || member.session.len() > 128 {
        return Err("a member needs a session id".into());
    }
    if member.role == Role::Session {
        if let Some((&old, c)) = st
            .conns
            .iter()
            .find(|(_, c)| c.member.role == Role::Session && c.member.session == member.session)
        {
            if c.member.pid != member.pid && fs::alive(c.member.pid) {
                return Err(format!(
                    "session {} is already on the bus (process {})",
                    member.session, c.member.pid
                ));
            }
            st.conns.remove(&old);
        }
    }
    let name = match member.role {
        Role::Session => assign_name(
            &st,
            &member.session,
            member.name.as_deref(),
            member.title.as_deref(),
            true,
        )?,
        Role::Observer => "observer".into(),
    };
    if member.role == Role::Session {
        let now = now_ms();
        st.mailbox
            .set_name(&member.session, &name, &member.project, now)
            .map_err(|e| format!("{e:#}"))?;
    }
    let id = st.next;
    st.next += 1;
    let _ = tx.send(line(&Frame::Welcome {
        name: name.clone(),
        version: st.opts.version.clone(),
        protocol: PROTOCOL,
    }));
    let session = member.session.clone();
    let deliver_requests = member.role == Role::Session && member.accepts;
    st.conns.insert(
        id,
        Conn {
            member,
            name,
            joined: now_ms(),
            paused: false,
            tx,
        },
    );
    st.empty_since = None;
    flush(&st, id, &session, deliver_requests);
    Ok(id)
}

fn leave(state: &Shared, id: u64) {
    let mut st = state.lock().unwrap();
    if let Some(c) = st.conns.remove(&id) {
        if c.member.role == Role::Session {
            let _ = st.mailbox.touch_name(&c.member.session, now_ms());
        }
    }
    if st.conns.is_empty() {
        st.empty_since = Some(Instant::now());
    }
}

/// The messages waiting for `session` that the broker may deliver: none
/// whose names, id or `reply_to` aren't in their plain form
/// ([`protocol::sound`], #327), such as a request an older Telchar's
/// tailbus relay left (D101). With `set_aside` (delivering, not listing),
/// each of those is handled (acknowledged) unread, and the broker's log
/// says so: its id and why, never its text. Nor any request answered
/// already, which delivering marks handled (#518).
fn pending(
    st: &State,
    session: &str,
    requests: bool,
    set_aside: bool,
) -> anyhow::Result<Vec<Message>> {
    // A request answered already (by the session asked, or called off by
    // its sender) is done: one whose acknowledgement was lost, as Telchar
    // closed, say, isn't run again (#518). One never answered still comes,
    // however often.
    let (done, waiting): (Vec<_>, Vec<_>) = st
        .mailbox
        .pending(session, requests)?
        .into_iter()
        .partition(|m| m.kind == Kind::Request && st.mailbox.answered(&m.id).unwrap_or(false));
    if set_aside {
        for m in done {
            let _ = st.mailbox.set_state(&m.id, MsgState::Acked);
        }
    }
    let (keep, drop): (Vec<_>, Vec<_>) = waiting.into_iter().partition(protocol::sound);
    if set_aside {
        for m in drop {
            let why = protocol::not_plain(&m).unwrap_or_default();
            let id: String = m.id.chars().take(protocol::MAX_ID).collect();
            eprintln!("telchar __busd: set aside message {id:?} unread: {why}");
            let _ = st.mailbox.set_state(&m.id, MsgState::Acked);
        }
    }
    Ok(keep)
}

/// `Ok` when `m`, a message an answer, note, ask or cancel refers to, has
/// its names and ids in their plain forms, so the one sent about it can
/// have them too: checked before it's marked answered (#327).
fn answerable(m: &Message) -> Result<(), String> {
    match protocol::not_plain(m) {
        None => Ok(()),
        Some(why) => Err(format!(
            "message {} can't be answered: {why} (such as a request an older Telchar's tailbus relay left)",
            m.id.chars().take(protocol::MAX_ID).collect::<String>()
        )),
    }
}

/// Send `id` (a member of `session`) every message waiting for it.
fn flush(st: &State, id: u64, session: &str, requests: bool) {
    let Some(c) = st.conns.get(&id) else { return };
    let Ok(pending) = pending(st, session, requests, true) else {
        return;
    };
    for m in pending {
        if c.tx
            .send(line(&Frame::Deliver { message: m.clone() }))
            .is_ok()
        {
            let _ = st.mailbox.set_state(&m.id, MsgState::Delivered);
        }
    }
}

/// The live connection of session `session`.
fn live(st: &State, session: &str) -> Option<u64> {
    st.conns
        .iter()
        .find(|(_, c)| c.member.session == session && c.member.role != Role::Observer)
        .map(|(id, _)| *id)
}

/// The name a session gets: the one asked for when it's free (or held by a
/// session that isn't running), else the one it had, else one made from
/// its title with a number added until it's free.
fn assign_name(
    st: &State,
    session: &str,
    wanted: Option<&str>,
    title: Option<&str>,
    fallback: bool,
) -> Result<String, String> {
    let free = |n: &str, take_offline: bool| -> bool {
        match st.mailbox.name_owner(n).ok().flatten() {
            None => true,
            Some(s) if s == session => true,
            Some(s) => take_offline && live(st, &s).is_none(),
        }
    };
    if let Some(w) = wanted {
        if !valid_name(w) {
            return Err(format!(
                "{w:?} isn't a session name: use lowercase letters, digits and single dashes, starting with a letter"
            ));
        }
        if free(w, true) {
            return Ok(w.to_string());
        }
        if !fallback {
            return Err(format!("another running session is called {w}"));
        }
    }
    // A kept name only in its plain form (#327).
    if let Some(n) = st.mailbox.name_of(session).ok().flatten() {
        if valid_name(&n) {
            return Ok(n);
        }
    }
    Ok(derived_name(st, session, title))
}

/// A free name from `title` (or `session`), numbered until it's free.
fn derived_name(st: &State, session: &str, title: Option<&str>) -> String {
    let free = |n: &str| match st.mailbox.name_owner(n).ok().flatten() {
        None => true,
        Some(s) => s == session,
    };
    let base = protocol::slug(title.unwrap_or("session"));
    for i in 1..1000 {
        let n = if i == 1 {
            base.clone()
        } else {
            let suffix = format!("-{i}");
            let keep = base.len().min(protocol::MAX_NAME - suffix.len());
            format!("{}{suffix}", base[..keep].trim_end_matches('-'))
        };
        if free(&n) {
            return n;
        }
    }
    format!("session-{}", new_id()[16..].to_ascii_lowercase())
}

fn ok(rid: u64, data: Value) -> Reply {
    Reply {
        rid,
        ok: true,
        data,
        error: None,
    }
}

fn err(rid: u64, e: impl Into<String>) -> Reply {
    Reply {
        rid,
        ok: false,
        data: Value::Null,
        error: Some(e.into()),
    }
}

/// The error reply to a well-formed request whose `op` this broker doesn't
/// know; `None` when the line isn't a request at all.
fn unknown_request(l: &str) -> Option<Reply> {
    let v: Value = serde_json::from_str(l).ok()?;
    let rid = v.get("rid")?.as_u64()?;
    let op = v.get("op")?.as_str()?;
    Some(err(
        rid,
        format!(
            "this bus can't take a {:?} request",
            op.chars()
                .filter(|c| !c.is_control())
                .take(40)
                .collect::<String>()
        ),
    ))
}

fn handle(state: &Shared, id: u64, rid: u64, req: Request) -> Reply {
    let mut st = state.lock().unwrap();
    let Some(me) = st
        .conns
        .get(&id)
        .map(|c| (c.member.clone(), c.name.clone()))
    else {
        return err(rid, "not on the bus");
    };
    let (member, my_name) = me;
    let r = match req {
        Request::Peers => Ok(json!(peers(&st))),
        Request::Inbox { session } => {
            let s = match (member.role, session) {
                (Role::Observer, Some(s)) => s,
                (_, _) => member.session.clone(),
            };
            // Listing only: nothing is set aside, nothing written.
            pending(&st, &s, true, false)
                .map(|p| json!(p))
                .map_err(|e| format!("{e:#}"))
        }
        Request::Ack { id: mid } => match st.mailbox.get(&mid) {
            Ok(Some(m)) if m.to == member.session => st
                .mailbox
                .set_state(&mid, MsgState::Acked)
                .map(|_| Value::Null)
                .map_err(|e| format!("{e:#}")),
            Ok(_) => Err(format!("no message {mid} to this session")),
            Err(e) => Err(format!("{e:#}")),
        },
        Request::Status { id: mid } => match st.mailbox.get(&mid) {
            Ok(Some(m)) if m.to == member.session || m.from == member.session => {
                let state = st.mailbox.state_of(&mid).ok().flatten();
                let answered = st.mailbox.answered(&mid).unwrap_or(false);
                Ok(json!(protocol::Status {
                    id: m.id,
                    kind: m.kind,
                    to_name: m.to_name,
                    from_name: m.from_name,
                    state: state.map_or("acked", MsgState::as_str).to_string(),
                    answered,
                }))
            }
            Ok(_) => Err(format!(
                "no message {} from or to this session (messages are kept 7 days)",
                mid.chars().take(protocol::MAX_ID).collect::<String>()
            )),
            Err(e) => Err(format!("{e:#}")),
        },
        Request::Pause { on } => {
            if let Some(c) = st.conns.get_mut(&id) {
                c.paused = on;
            }
            if !on && member.accepts {
                flush(&st, id, &member.session, true);
            }
            Ok(Value::Null)
        }
        Request::Update {
            session,
            name,
            title,
            project,
            agent,
            model,
            busy,
            running,
            queued,
        } => update(
            &mut st,
            id,
            &member,
            Change {
                session,
                name,
                title,
                project,
                agent,
                model,
                busy,
                running,
                queued,
            },
        ),
        Request::Send {
            to,
            kind,
            body,
            reply_to,
            hop,
            repo,
            task,
        } => send(
            &st,
            &member,
            &my_name,
            &to,
            kind,
            body,
            reply_to,
            hop,
            Target { repo, task },
        ),
        Request::Shutdown { .. } => Ok(Value::Null),
    };
    match r {
        Ok(v) => ok(rid, v),
        Err(e) => err(rid, e),
    }
}

fn peers(st: &State) -> Vec<Peer> {
    let mut out: Vec<Peer> = st
        .conns
        .values()
        .filter(|c| c.member.role == Role::Session)
        .map(|c| Peer {
            name: c.name.clone(),
            session: c.member.session.clone(),
            project: c.member.project.clone(),
            agent: c.member.agent.clone(),
            model: c.member.model.clone(),
            busy: c.member.busy,
            accepts: c.member.accepts,
            paused: c.paused,
            joined: c.joined,
            kind: c.member.kind,
            repositories: c.member.repositories.clone(),
            running: c.member.running,
            queued: c.member.queued,
        })
        .collect();
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

/// What an `update` changes.
struct Change {
    session: Option<String>,
    name: Option<String>,
    title: Option<String>,
    project: Option<String>,
    agent: Option<String>,
    model: Option<String>,
    busy: Option<bool>,
    running: Option<u32>,
    queued: Option<u32>,
}

fn update(st: &mut State, id: u64, member: &Member, change: Change) -> Result<Value, String> {
    let Change {
        session,
        name,
        title,
        project,
        agent,
        model,
        busy,
        running,
        queued,
    } = change;
    if member.role != Role::Session {
        return Err("only a session can change".into());
    }
    let new_session = session.clone().unwrap_or_else(|| member.session.clone());
    if new_session.is_empty() || new_session.len() > 128 {
        return Err("a member needs a session id".into());
    }
    if new_session != member.session {
        if let Some(other) = live(st, &new_session).filter(|o| *o != id) {
            let pid = st.conns.get(&other).map(|c| c.member.pid).unwrap_or(0);
            if fs::alive(pid) {
                return Err(format!("session {new_session} is already on the bus"));
            }
            st.conns.remove(&other);
        }
        let _ = st.mailbox.touch_name(&member.session, now_ms());
    }
    // The session's name: the one asked for, else its own, else from its
    // (new) title. A session first named before it had a title (`session`,
    // `session-2`) takes one from the title it gets.
    let titled = title.is_some() && title != member.title;
    let title = title.or_else(|| member.title.clone());
    let changed_session = new_session != member.session;
    let current = st
        .conns
        .get(&id)
        .map(|c| c.name.clone())
        .unwrap_or_default();
    let untitled_name =
        member.name.is_none() && (current == "session" || current.starts_with("session-"));
    let explicit = name.is_some();
    let new_name = if name.is_some() || changed_session {
        let fallback = name.is_none();
        Some(assign_name(
            st,
            &new_session,
            name.as_deref(),
            title.as_deref(),
            fallback,
        )?)
    } else if titled && untitled_name {
        Some(derived_name(st, &new_session, title.as_deref()))
    } else {
        None
    };
    let project = project.unwrap_or_else(|| member.project.clone());
    if let Some(n) = &new_name {
        st.mailbox
            .set_name(&new_session, n, &project, now_ms())
            .map_err(|e| format!("{e:#}"))?;
    }
    let accepts;
    let current_name;
    {
        let c = st.conns.get_mut(&id).ok_or("not on the bus")?;
        c.member.session = new_session.clone();
        c.member.title = title;
        c.member.project = project;
        if let Some(a) = agent {
            c.member.agent = a;
        }
        if let Some(m) = model {
            c.member.model = m;
        }
        if let Some(b) = busy {
            c.member.busy = b;
        }
        // Request counts are a headless agent's (D110): anyone else's
        // are ignored.
        if c.member.kind == Some(super::SessionKind::Headless) {
            if let Some(n) = running {
                c.member.running = n;
            }
            if let Some(n) = queued {
                c.member.queued = n;
            }
        }
        if let Some(n) = new_name {
            c.name = n;
        }
        if explicit {
            c.member.name = Some(c.name.clone());
        } else if changed_session {
            c.member.name = None;
        }
        accepts = c.member.accepts && !c.paused;
        current_name = c.name.clone();
    }
    if changed_session {
        flush(st, id, &new_session, accepts);
    }
    Ok(json!({"name": current_name}))
}

/// A request's repository and worktree (D110), as the sender gave them.
struct Target {
    repo: Option<String>,
    task: Option<String>,
}

#[allow(clippy::too_many_arguments)]
fn send(
    st: &State,
    member: &Member,
    my_name: &str,
    to: &str,
    kind: Kind,
    body: String,
    reply_to: Option<String>,
    hop: u32,
    target: Target,
) -> Result<Value, String> {
    if member.role == Role::Observer {
        return Err("an observer can't send".into());
    }
    // Only an id the broker made can be answered (#327). A request has
    // no reply_to: one it's sent with is ignored, as before.
    if let Some(r) = reply_to
        .as_deref()
        .filter(|r| kind != Kind::Request && !protocol::valid_id(r))
    {
        return Err(format!("{r:?} isn't a message id"));
    }
    // Only a request names a repository or worktree; the agent checks
    // what they name.
    protocol::check_target(kind, target.repo.as_deref(), target.task.as_deref())?;
    if to == "*" && (target.repo.is_some() || target.task.is_some()) {
        return Err("a request to \"*\" can't name a repo or task: send it to one agent".into());
    }
    if body.len() > MAX_BODY {
        return Err(format!(
            "the message is {} bytes; the most is {MAX_BODY}",
            body.len()
        ));
    }
    let now = now_ms();
    let unhandled = st.mailbox.unhandled().map_err(|e| format!("{e:#}"))?;
    if unhandled >= st.opts.limits.unhandled {
        return Err("the bus is full: too many messages are waiting to be handled".into());
    }
    match kind {
        Kind::Request => {
            if hop >= MAX_HOPS {
                return Err(format!(
                    "refused: this request would be the {}th in a chain of requests between agents (the most is {MAX_HOPS}), which looks like a loop",
                    hop.saturating_add(1)
                ));
            }
            let sent = st
                .mailbox
                .requests_since(&member.session, now - 60_000)
                .map_err(|e| format!("{e:#}"))?;
            if sent >= st.opts.limits.per_minute {
                return Err(format!(
                    "refused: this session sent {sent} requests in the last minute (the most is {})",
                    st.opts.limits.per_minute
                ));
            }
            let targets: Vec<(String, String)> = if to == "*" {
                let t: Vec<(String, String)> = st
                    .conns
                    .values()
                    .filter(|c| {
                        c.member.role == Role::Session
                            && c.member.accepts
                            && c.member.session != member.session
                            && c.member.project == member.project
                    })
                    .map(|c| (c.member.session.clone(), c.name.clone()))
                    .collect();
                if t.is_empty() {
                    return Err("no other session in this project is on the bus".into());
                }
                t
            } else {
                let (session, name) = resolve(st, to)?;
                if session == member.session {
                    return Err("a session can't send a request to itself".into());
                }
                vec![(session, name)]
            };
            let mut out = Vec::new();
            for (session, name) in targets {
                let m = Message {
                    id: new_id(),
                    kind,
                    from: member.session.clone(),
                    from_name: my_name.to_string(),
                    to: session.clone(),
                    to_name: name.clone(),
                    reply_to: None,
                    body: body.clone(),
                    sent: now,
                    hop,
                    project: member.project.clone(),
                    via: None,
                    from_kind: member.kind,
                    repo: target.repo.clone(),
                    task: target.task.clone(),
                };
                let delivered = store_and_deliver(st, &m)?;
                // What the recipient is, when it's on the bus: a sender
                // cancels a headless agent's request when it stops waiting.
                let kind = st
                    .conns
                    .values()
                    .find(|c| c.member.session == session)
                    .and_then(|c| c.member.kind);
                out.push(json!({"id": m.id, "to": name, "delivered": delivered, "kind": kind}));
            }
            Ok(json!(out))
        }
        Kind::Progress | Kind::Response => {
            let Some(rid) = reply_to else {
                return Err(format!(
                    "a {} needs reply_to: the request it answers",
                    kind.as_str()
                ));
            };
            let req = st
                .mailbox
                .get(&rid)
                .map_err(|e| format!("{e:#}"))?
                .filter(|r| r.kind == Kind::Request && r.to == member.session)
                .ok_or_else(|| format!("no request {rid} was sent to this session"))?;
            answerable(&req)?;
            if kind == Kind::Response {
                if !st
                    .mailbox
                    .mark_answered(&rid)
                    .map_err(|e| format!("{e:#}"))?
                {
                    return Err(format!("request {rid} is already answered"));
                }
            } else if st.mailbox.answered(&rid).unwrap_or(false) {
                return Err(format!("request {rid} is already answered"));
            }
            let m = Message {
                id: new_id(),
                kind,
                from: member.session.clone(),
                from_name: my_name.to_string(),
                to: req.from.clone(),
                to_name: req.from_name.clone(),
                reply_to: Some(rid),
                body,
                sent: now,
                hop: req.hop,
                project: member.project.clone(),
                via: None,
                from_kind: member.kind,
                repo: None,
                task: None,
            };
            let delivered = store_and_deliver(st, &m)?;
            Ok(json!([{"id": m.id, "to": m.to_name, "delivered": delivered}]))
        }
        Kind::Ask => {
            // About a request this member was sent and hasn't answered: to
            // the session that sent it, whoever `to` names.
            let Some(rid) = reply_to else {
                return Err("an ask needs reply_to: the request it's about".into());
            };
            let req = st
                .mailbox
                .get(&rid)
                .map_err(|e| format!("{e:#}"))?
                .filter(|r| r.kind == Kind::Request && r.to == member.session)
                .ok_or_else(|| format!("no request {rid} was sent to this session"))?;
            answerable(&req)?;
            if st.mailbox.answered(&rid).unwrap_or(false) {
                return Err(format!("request {rid} is already answered"));
            }
            let m = Message {
                id: new_id(),
                kind,
                from: member.session.clone(),
                from_name: my_name.to_string(),
                to: req.from.clone(),
                to_name: req.from_name.clone(),
                reply_to: Some(rid),
                body,
                sent: now,
                hop: req.hop,
                project: member.project.clone(),
                via: None,
                from_kind: member.kind,
                repo: None,
                task: None,
            };
            let delivered = store_and_deliver(st, &m)?;
            Ok(json!([{"id": m.id, "to": m.to_name, "delivered": delivered}]))
        }
        Kind::Cancel => {
            // Only a request's sender calls it off, and only before it's
            // answered: it's answered by the cancel, so the receiver's
            // answer is refused. One never delivered is dropped with it.
            let Some(rid) = reply_to else {
                return Err("a cancel needs reply_to: the request it cancels".into());
            };
            let req = st
                .mailbox
                .get(&rid)
                .map_err(|e| format!("{e:#}"))?
                .filter(|r| r.kind == Kind::Request && r.from == member.session)
                .ok_or_else(|| format!("no request {rid} was sent by this session"))?;
            answerable(&req)?;
            if !st
                .mailbox
                .mark_answered(&rid)
                .map_err(|e| format!("{e:#}"))?
            {
                return Err(format!("request {rid} is already answered"));
            }
            if st.mailbox.state_of(&rid).ok().flatten() == Some(MsgState::Queued) {
                let _ = st.mailbox.set_state(&rid, MsgState::Acked);
                return Ok(
                    json!([{"id": null, "to": req.to_name, "delivered": false, "dropped": true}]),
                );
            }
            let m = Message {
                id: new_id(),
                kind,
                from: member.session.clone(),
                from_name: my_name.to_string(),
                to: req.to.clone(),
                to_name: req.to_name.clone(),
                reply_to: Some(rid),
                body,
                sent: now,
                hop: req.hop,
                project: member.project.clone(),
                via: None,
                from_kind: member.kind,
                repo: None,
                task: None,
            };
            let delivered = store_and_deliver(st, &m)?;
            Ok(json!([{"id": m.id, "to": m.to_name, "delivered": delivered}]))
        }
        Kind::Answer => {
            // To an ask: from the session asked, its answer, to the asker;
            // from the asker, its withdrawal, to the session asked. Once.
            // After the answer, the asker may take it back, once.
            let Some(aid) = reply_to else {
                return Err("an answer needs reply_to: the ask it answers".into());
            };
            let ask = st
                .mailbox
                .get(&aid)
                .map_err(|e| format!("{e:#}"))?
                .filter(|a| a.kind == Kind::Ask)
                .ok_or_else(|| format!("there's no ask {aid}"))?;
            answerable(&ask)?;
            let (to, to_name) = if ask.to == member.session {
                (ask.from.clone(), ask.from_name.clone())
            } else if ask.from == member.session {
                (ask.to.clone(), ask.to_name.clone())
            } else {
                return Err(format!("ask {aid} isn't this session's"));
            };
            // The asker taking back the answer it was given (it wasn't
            // used, #245): once, after the session asked answered.
            let revokes = ask.from == member.session
                && serde_json::from_str::<Value>(&body)
                    .is_ok_and(|b| b.get("revoked").is_some_and(Value::is_string));
            if revokes {
                if !st
                    .mailbox
                    .mark_revoked(&aid, &ask.to)
                    .map_err(|e| format!("{e:#}"))?
                {
                    return Err(format!("ask {aid} has no answer to take back"));
                }
            } else if !st
                .mailbox
                .mark_answered(&aid)
                .map_err(|e| format!("{e:#}"))?
            {
                return Err(format!("ask {aid} is already answered"));
            }
            // A withdrawal of an ask never delivered: it's dropped with it.
            let queued = st.mailbox.state_of(&aid).ok().flatten() == Some(MsgState::Queued);
            if ask.from == member.session && queued {
                let _ = st.mailbox.set_state(&aid, MsgState::Acked);
                return Ok(json!([{"id": null, "to": to_name, "delivered": false}]));
            }
            let m = Message {
                id: new_id(),
                kind,
                from: member.session.clone(),
                from_name: my_name.to_string(),
                to,
                to_name,
                reply_to: Some(aid),
                body,
                sent: now,
                hop: ask.hop,
                project: member.project.clone(),
                via: None,
                from_kind: member.kind,
                repo: None,
                task: None,
            };
            let delivered = store_and_deliver(st, &m)?;
            Ok(json!([{"id": m.id, "to": m.to_name, "delivered": delivered}]))
        }
    }
}

/// The session `to` names: a name, else a session id that has one.
fn resolve(st: &State, to: &str) -> Result<(String, String), String> {
    if let Some(s) = st.mailbox.name_owner(to).ok().flatten() {
        return Ok((s, to.to_string()));
    }
    if let Some(n) = st.mailbox.name_of(to).ok().flatten() {
        return Ok((to.to_string(), n));
    }
    Err(format!("no session is called {to}"))
}

/// Keep `m`, and send it at once if its recipient is running and takes it.
fn store_and_deliver(st: &State, m: &Message) -> Result<bool, String> {
    // Names and ids only in their plain forms (#327). `send` checks
    // what each message takes from another before this (`answerable`),
    // so this is the last line, not reached from there.
    if !protocol::sound(m) {
        return Err("the message's names or ids aren't in their plain form".into());
    }
    st.mailbox
        .insert(m, MsgState::Queued)
        .map_err(|e| format!("{e:#}"))?;
    let target = st.conns.values().find(|c| {
        c.member.session == m.to
            && c.member.role != Role::Observer
            && (m.kind != Kind::Request || (c.member.accepts && !c.paused))
    });
    if let Some(c) = target {
        if c.tx
            .send(line(&Frame::Deliver { message: m.clone() }))
            .is_ok()
        {
            let _ = st.mailbox.set_state(&m.id, MsgState::Delivered);
            return Ok(true);
        }
    }
    Ok(false)
}
