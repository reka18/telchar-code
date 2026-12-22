//! The gateway (`telchar __remoted --dir DIR`): one per user per machine.
//! It holds `remote.lock` in its 0700 directory for its whole life, so only
//! one runs, and makes way for a newer Telchar as the bus broker does.
//!
//! It binds one iroh endpoint, keyed by the machine key, that accepts the
//! ALPNs `telchar/pair/1` and `telchar/remote/1`, and opens no
//! listening TCP port. It runs while a device is paired (or a pairing
//! dialog is open) and `remote.enabled` is on; `telchar remote stop`
//! ends it.
//!
//! # Pairing
//!
//! A dialog (`/mobile` in a session, D81) asks for a code over the
//! control socket. The code lasts [`Options::code_ttl`] and is replaced
//! when it runs out, until the dialog closes; one dialog at a time. A
//! phone's `POST /v1/pair/claim` with the live code burns it and is held
//! while the dialog asks the terminal, for at most
//! [`Options::confirm_timeout`].
//!
//! # Connections
//!
//! On `telchar/remote/1` only a paired, unrevoked device is accepted;
//! revoking closes its connections at once. Its routes are in
//! [`super::routes`]: the machine, the sessions it has grants for, their
//! snapshots and messages, and their event streams.
//!
//! # Owners
//!
//! The TUI, `telchar serve` and ACP register the sessions they hold over
//! the control socket (I9), authenticated as every control connection is:
//! the registration's token, and the peer's uid. Their events come in on
//! it, and the gateway fans them out to the devices granted each session
//! ([`super::owners`]).

use super::control::{
    self, Answer, Asking, Frame, Hello, PairRequest, Registration, Request, Status,
};
use super::guard::{Refusal, Source};
use super::gwlog::PathTrack;
use super::http::{self, Request as HttpRequest, Response};
use super::link::{self, Link};
use super::routes::Reply;
use super::settings::Relay;
use super::store::{self, Store};
use super::{close, PAIR_ALPN, REMOTE_ALPN};
use crate::daemon::fs;
use iroh::endpoint::{presets, Connection};
use iroh::{Endpoint, RelayMap, RelayMode, SecretKey, Watcher};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet, VecDeque};
use std::io;
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::time::Instant;

/// How many bad claims a device key may make in [`Limits::window`].
#[derive(Debug, Clone)]
pub struct Limits {
    pub bad_claims: usize,
    pub window: Duration,
    pub lockout: Duration,
    /// Connections open at once, of every kind.
    pub connections: usize,
    /// A paired device's requests, per device (D124).
    pub requests: super::ratelimit::Limits,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            bad_claims: 5,
            window: Duration::from_secs(60),
            lockout: Duration::from_secs(300),
            connections: 256,
            requests: Default::default(),
        }
    }
}

/// Tests only: how far the rate limit's clock (D124) runs ahead of the
/// real one, moved forward by the test so nothing sleeps.
#[derive(Clone, Default)]
pub struct TestClock(Arc<std::sync::atomic::AtomicU64>);

impl TestClock {
    /// Move the clock `by` forward.
    pub fn advance(&self, by: Duration) {
        self.0
            .fetch_add(by.as_millis() as u64, std::sync::atomic::Ordering::SeqCst);
    }

    fn ahead(&self) -> Duration {
        Duration::from_millis(self.0.load(std::sync::atomic::Ordering::SeqCst))
    }
}

impl std::fmt::Debug for TestClock {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "TestClock({:?})", self.ahead())
    }
}

/// See [`Options::disconnect_hold_for_tests`]: the sender gets the
/// connection's protocol (`remote`, `pair`).
pub type TestHold = (
    tokio::sync::mpsc::UnboundedSender<String>,
    watch::Receiver<bool>,
);

#[derive(Debug, Clone)]
pub struct Options {
    pub dir: PathBuf,
    pub key: PathBuf,
    pub db: PathBuf,
    /// The global config folder, re-read to see `remote.enabled` turned
    /// off; `None` to run regardless (tests).
    pub config_dir: Option<PathBuf>,
    pub relay: Relay,
    /// Bind loopback only (tests) instead of every interface.
    pub loopback: bool,
    pub code_ttl: Duration,
    pub confirm_timeout: Duration,
    /// How long a dialog waits for the home relay before showing its first
    /// code ([`ONLINE_WAIT`]), so the link names it (D85).
    pub online_wait: Duration,
    /// How long it runs with nothing paired and no dialog open.
    pub idle: Duration,
    pub version: String,
    /// The machine's name, as the link shows it.
    pub machine: String,
    pub limits: Limits,
    /// The session store, read for snapshots and closed sessions (none:
    /// no stored sessions are shown).
    pub sessions_db: Option<PathBuf>,
    /// How often an event stream sends `: ping` (S8).
    pub ping: Duration,
    /// The uid a control connection's peer must have (this user's;
    /// another only in tests).
    pub uid: u32,
    /// A device's control request must be taken by the session's owner
    /// within this, or it's refused unrun (503); the gateway waits
    /// `control_grace` longer for the answer before saying the outcome
    /// is unknown (504).
    pub control_deadline: Duration,
    pub control_grace: Duration,
    /// Where photos wait for their message: `remote-uploads` beside the
    /// database when `None`.
    pub uploads: Option<PathBuf>,
    pub upload_limits: super::uploads::Limits,
    /// Where files shared from a phone arrive (D105): `remote-shares`
    /// beside `remote.db` when `None`.
    pub shares: Option<PathBuf>,
    pub share_limits: super::shares::Limits,
    /// Where the turns' file checkpoints are, read for a session's
    /// changes: `file-history` beside the database when `None`.
    pub snapshots: Option<PathBuf>,
    /// Tests only: stands in for the endpoint's home relay (the URL once
    /// it has one), so a test needs no relay server. `None` reads the
    /// endpoint.
    pub home_relay_for_tests: Option<watch::Receiver<Option<String>>>,
    /// Tests only: a logged connection that has ended says so on the
    /// sender, then waits for `true` before it writes its `disconnect`
    /// line, so a test can stop the gateway in between (#357). `None`
    /// waits for nothing.
    pub disconnect_hold_for_tests: Option<TestHold>,
    /// Tests only: likewise, an accepted connection waits here before its
    /// `connect` line, once its handshake is done.
    pub accept_hold_for_tests: Option<TestHold>,
    /// Tests only: a connection's task panics once it's past
    /// [`Options::disconnect_hold_for_tests`].
    pub panic_after_hold_for_tests: bool,
    /// Where the UDP ports are kept across restarts (D94); `None` takes
    /// fresh ones every start. Never used with `loopback`.
    pub ports: Option<PathBuf>,
    /// How long to wait for the saved ports to be let go before taking new
    /// ones ([`PORT_WAIT`]).
    pub port_wait: Duration,
    /// The connection log ([`super::gwlog`]); `None` logs nothing.
    pub log: Option<PathBuf>,
    /// What protects the port ([`super::guard`]).
    pub guard: super::guard::Limits,
    /// The host of background sessions' folder (D92), asked over its
    /// socket; `None` offers no hosting.
    pub host_dir: Option<PathBuf>,
    /// How long a session a phone started or reopened may take to come up.
    pub start_wait: Duration,
    /// The sessions' buckets (D105): `sessions` beside the session store
    /// when `None`.
    pub buckets: Option<PathBuf>,
    /// How long a file's transfer may send nothing before it's reset
    /// ([`super::session_files::STALL`]).
    pub stall: Duration,
    /// How often it refreshes its files' times and checks its
    /// registration is still there (#427): [`fs::FRESH_EVERY`].
    pub fresh_every: Duration,
    /// Tests only: the rate limit's clock runs this far ahead (D124);
    /// `None` is the real clock.
    pub clock_for_tests: Option<TestClock>,
}

/// How long a pairing dialog waits for the home relay at most (D85): short,
/// since the code shows only after it.
pub const ONLINE_WAIT: Duration = Duration::from_secs(3);

/// How often a running gateway reads the settings, to stop when
/// `remote.enabled` is turned off.
pub const SETTINGS_EVERY: Duration = Duration::from_secs(2);

/// How long the control socket rests after an accept that failed, before
/// it tries again.
pub const ACCEPT_PAUSE: Duration = Duration::from_millis(100);

/// How long a gateway waits for its saved ports to be let go (by the
/// gateway it replaces, still closing) before it takes new ones (#413).
pub const PORT_WAIT: Duration = Duration::from_secs(5);

/// The soft limit on open files a gateway raises its own to, at most
/// (#413): its hard limit when that's lower. On macOS that's `OPEN_MAX`
/// (10240): the hard limit is often unlimited there, which macOS refuses as
/// a soft limit, and 10240 is plenty (#438).
#[cfg(target_os = "macos")]
pub const FILES_LIMIT: u64 = 10240;
/// See the macOS one.
#[cfg(not(target_os = "macos"))]
pub const FILES_LIMIT: u64 = 4096;

/// What [`raise_files_limit`] tries when the system refuses its first
/// choice: the limit before #438.
const FILES_FALLBACK: u64 = 4096;

/// Overrides of [`Options`] for tests, in milliseconds.
pub const IDLE_VAR: &str = "TELCHAR_REMOTE_IDLE_MS";
pub const CODE_TTL_VAR: &str = "TELCHAR_REMOTE_CODE_TTL_MS";
pub const CONFIRM_VAR: &str = "TELCHAR_REMOTE_CONFIRM_MS";

fn ms_var(name: &str, default: Duration) -> Duration {
    std::env::var(name)
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .map(Duration::from_millis)
        .unwrap_or(default)
}

impl Options {
    /// The gateway's options for `dir`, from the environment and settings.
    pub fn new(dir: PathBuf, relay: Relay) -> Options {
        Options {
            dir,
            key: super::key_path(),
            db: super::db_path(),
            config_dir: Some(crate::paths::config_dir()),
            relay,
            loopback: false,
            code_ttl: ms_var(CODE_TTL_VAR, Duration::from_secs(180)),
            confirm_timeout: ms_var(CONFIRM_VAR, Duration::from_secs(90)),
            online_wait: ONLINE_WAIT,
            idle: ms_var(IDLE_VAR, Duration::from_secs(60)),
            version: env!("CARGO_PKG_VERSION").to_string(),
            machine: machine_name(),
            limits: Limits::default(),
            sessions_db: Some(crate::store::default_path()),
            ping: Duration::from_secs(15),
            uid: fs::euid(),
            control_deadline: super::tap::CONTROL_DEADLINE,
            control_grace: Duration::from_secs(20),
            uploads: None,
            upload_limits: Default::default(),
            shares: None,
            share_limits: Default::default(),
            snapshots: None,
            home_relay_for_tests: None,
            disconnect_hold_for_tests: None,
            accept_hold_for_tests: None,
            panic_after_hold_for_tests: false,
            ports: Some(super::ports::default_path()),
            port_wait: PORT_WAIT,
            log: Some(super::gwlog::default_path()),
            guard: Default::default(),
            host_dir: crate::host::dir().ok(),
            start_wait: Duration::from_secs(20),
            buckets: None,
            stall: super::session_files::STALL,
            fresh_every: fs::FRESH_EVERY,
            clock_for_tests: None,
        }
    }

    /// The sessions' buckets this gateway serves.
    pub fn buckets(&self) -> crate::session_bucket::Buckets {
        match (&self.buckets, &self.sessions_db) {
            (Some(b), _) => crate::session_bucket::Buckets::new(b),
            (None, Some(db)) => crate::session_bucket::Buckets::beside(db),
            (None, None) => crate::session_bucket::Buckets::here(),
        }
    }
}

/// This machine's name: its host name without `.local`.
pub fn machine_name() -> String {
    let mut buf = vec![0u8; 256];
    // SAFETY: `buf` is valid for writes of its length.
    let r = unsafe { libc::gethostname(buf.as_mut_ptr() as *mut libc::c_char, buf.len()) };
    let name = if r == 0 {
        let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
        String::from_utf8_lossy(&buf[..end]).into_owned()
    } else {
        String::new()
    };
    let name = link::printable(name.trim_end_matches(".local").trim());
    if name.is_empty() {
        "this machine".into()
    } else {
        name.chars().take(64).collect()
    }
}

/// `telchar __remoted --dir DIR`.
pub fn main(args: &[String]) -> ! {
    let mut dir = None;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        if a == "--dir" {
            dir = it.next().cloned();
        }
    }
    let Some(dir) = dir.filter(|d| Path::new(d).is_absolute()) else {
        eprintln!("usage: telchar __remoted --dir DIR");
        std::process::exit(2);
    };
    let _ = std::env::set_current_dir("/");
    // A network outage has it open many sockets at once (#413, #438).
    let _ = raise_files_limit(FILES_LIMIT);
    let dir = PathBuf::from(dir);
    let code = match super::settings::load()
        .map_err(io::Error::other)
        .and_then(|s| run(Options::new(dir.clone(), s.relay)))
    {
        Ok(()) => 0,
        Err(e) => {
            let _ = crate::paths::write_private(
                &dir.join(control::ERROR_FILE),
                e.to_string().as_bytes(),
            );
            eprintln!("telchar __remoted: {e}");
            1
        }
    };
    std::process::exit(code)
}

/// The soft limit on open files a process with limits `soft` and `hard`
/// raises it to, to have up to `cap`: `None` when it has that already.
pub fn files_target(soft: u64, hard: u64, cap: u64) -> Option<u64> {
    let want = cap.min(hard);
    (want > soft).then_some(want)
}

/// This process's soft and hard limits on open files.
pub fn files_limit() -> io::Result<(u64, u64)> {
    let mut r = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    // SAFETY: getrlimit only writes the struct it's given.
    if unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut r) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok((r.rlim_cur, r.rlim_max))
}

/// Raise this process's soft limit on open files towards `cap` (never past
/// its hard limit, and never lower it). The soft limit it has after. When
/// the system refuses `cap` (a lower per-process maximum, say), it tries
/// [`FILES_FALLBACK`].
pub fn raise_files_limit(cap: u64) -> io::Result<u64> {
    let (soft, hard) = files_limit()?;
    let mut last = None;
    for cap in [cap, FILES_FALLBACK.min(cap)] {
        let Some(want) = files_target(soft, hard, cap) else {
            return Ok(soft);
        };
        let r = libc::rlimit {
            rlim_cur: want as libc::rlim_t,
            rlim_max: hard as libc::rlim_t,
        };
        // SAFETY: setrlimit only reads the struct it's given.
        if unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &r) } == 0 {
            // The system may have set less than asked (macOS caps it at
            // kern.maxfilesperproc).
            return Ok(files_limit().map(|(s, _)| s).unwrap_or(want));
        }
        last = Some(io::Error::last_os_error());
    }
    Err(last.unwrap_or_else(|| io::Error::other("the limit couldn't be raised")))
}

/// Run a gateway until it's told to stop or has nothing to do. Returns at
/// once if another gateway holds the lock.
pub fn run(opts: Options) -> io::Result<()> {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    let r = rt.block_on(serve(opts, None));
    rt.shutdown_timeout(Duration::from_secs(2));
    r
}

/// What a started gateway tells an in-process caller.
#[derive(Debug, Clone)]
pub struct Ready {
    pub node_id: String,
    pub addrs: Vec<std::net::SocketAddr>,
    pub stop: watch::Sender<bool>,
    /// Its places to send media from.
    pub places: super::light::Places,
    /// Tests only: what the gateway counts per connection, now.
    #[cfg(test)]
    pub entries_for_tests: EntriesForTests,
    /// Tests only: the rate limit's state (D124).
    #[cfg(test)]
    pub limiter_for_tests: LimiterForTests,
    /// Tests only: how many control connections couldn't be accepted.
    #[cfg(test)]
    pub accept_errors_for_tests: Arc<std::sync::atomic::AtomicUsize>,
}

/// See [`Ready::limiter_for_tests`].
#[cfg(test)]
#[derive(Clone)]
pub struct LimiterForTests {
    /// Drop the entries no different from a new device's, now (as the
    /// minute's tick does), and say how many devices are left.
    pub devices: Arc<dyn Fn() -> usize + Send + Sync>,
    /// A device's requests in flight, by its id.
    pub in_flight: Arc<dyn Fn(&str) -> usize + Send + Sync>,
}

#[cfg(test)]
impl std::fmt::Debug for LimiterForTests {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("LimiterForTests")
    }
}

/// See [`Ready::entries_for_tests`].
#[cfg(test)]
#[derive(Clone)]
pub struct EntriesForTests(pub Arc<dyn Fn() -> CountsForTests + Send + Sync>);

/// What the gateway holds per connection: its maps' entries (`live`,
/// `closed_why`, the devices' `conns`), its count of open connections,
/// and its handshakes in flight.
#[cfg(test)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CountsForTests {
    pub live: usize,
    pub closed_why: usize,
    pub conns: usize,
    pub open: usize,
    pub handshakes: usize,
}

#[cfg(test)]
impl std::fmt::Debug for EntriesForTests {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("EntriesForTests")
    }
}

/// The relays `relay` names, as iroh takes them.
fn relay_mode(relay: &Relay) -> io::Result<Option<RelayMode>> {
    Ok(match relay {
        Relay::None => Some(RelayMode::Disabled),
        Relay::N0 => None,
        r => {
            let urls = r.urls();
            let map = RelayMap::try_from_iter(urls.iter().map(String::as_str))
                .map_err(|e| io::Error::other(format!("remote.relay: {e}")))?;
            Some(RelayMode::Custom(map))
        }
    })
}

/// Bind the endpoint: on the saved ports when there are some (D94), else,
/// or when they're taken, on fresh ones. Also says why it couldn't use the
/// saved ones, when it couldn't.
async fn bind(opts: &Options, key: SecretKey) -> io::Result<(Endpoint, Option<String>)> {
    let saved = match (&opts.ports, opts.loopback) {
        (Some(p), false) => super::ports::load(p),
        _ => super::ports::Ports::default(),
    };
    if saved.is_empty() {
        return Ok((bind_on(opts, key, saved).await?, None));
    }
    // The gateway this one replaces may still be letting them go.
    let _ = super::ports::wait_free(saved, opts.port_wait, Duration::from_millis(100)).await;
    let first = match bind_on(opts, key.clone(), saved).await {
        Ok(e) => return Ok((e, None)),
        Err(e) => e,
    };
    // IPv6 may be gone (or its port taken): keep IPv4's port at least.
    if saved.v4 != 0 && saved.v6 != 0 {
        let v4 = super::ports::Ports {
            v4: saved.v4,
            v6: 0,
        };
        if let Ok(e) = bind_on(opts, key.clone(), v4).await {
            return Ok((
                e,
                Some(format!("IPv6 port {} unavailable: {first}", saved.v6)),
            ));
        }
    }
    let e = bind_on(opts, key, super::ports::Ports::default()).await?;
    Ok((e, Some(format!("saved ports unavailable: {first}"))))
}

/// Bind the endpoint on `ports` (`0`: any free port for that family).
async fn bind_on(
    opts: &Options,
    key: SecretKey,
    ports: super::ports::Ports,
) -> io::Result<Endpoint> {
    let mode = relay_mode(&opts.relay)?;
    // No address lookup: n0's DNS and pkarr servers are never contacted.
    // The phone dials the node id with the relay and addresses from the QR.
    let mut b = match mode {
        Some(_) => Endpoint::builder(presets::Minimal),
        None => Endpoint::builder(presets::N0),
    }
    .secret_key(key)
    // Lookups bounded, and a failed one not repeated at once: offline, the
    // relay's dials and the network probes otherwise hold sockets by the
    // hundred (#413).
    .dns_resolver(super::dns::resolver())
    .alpns(vec![PAIR_ALPN.to_vec(), REMOTE_ALPN.to_vec()])
    // Never ask the router to forward the port (UPnP, NAT-PMP, PCP): a
    // phone reaches it over the network or tailnet, or through the relay
    // (D94).
    .portmapper_config(iroh::endpoint::PortmapperConfig::Disabled);
    if let Some(m) = mode {
        b = b.relay_mode(m);
    }
    let bad = |e: iroh::endpoint::InvalidSocketAddr| io::Error::other(e.to_string());
    if opts.loopback {
        b = b
            .clear_ip_transports()
            .bind_addr("127.0.0.1:0")
            .map_err(bad)?;
    } else {
        if ports.v4 != 0 {
            b = b
                .bind_addr(format!("0.0.0.0:{}", ports.v4).as_str())
                .map_err(bad)?;
        }
        if ports.v6 != 0 {
            b = b
                .bind_addr(format!("[::]:{}", ports.v6).as_str())
                .map_err(bad)?;
        }
    }
    b.bind()
        .await
        .map_err(|e| io::Error::other(format!("starting the endpoint: {e}")))
}

/// A device key's recent bad claims.
#[derive(Default)]
struct Attempts {
    bad: VecDeque<Instant>,
    locked_until: Option<Instant>,
}

struct Pending {
    id: u64,
    tx: oneshot::Sender<Answer>,
}

struct Pairing {
    dialog: u64,
    tx: mpsc::UnboundedSender<Frame>,
    request: PairRequest,
    /// The live code and when it runs out; `None` while a claim of it is
    /// being confirmed.
    code: Option<(String, Instant)>,
    pending: Option<Pending>,
}

struct State {
    opts: Options,
    store: Store,
    node_id: String,
    started: i64,
    pairing: Option<Pairing>,
    /// Each paired device's open connections.
    conns: HashMap<String, Vec<Connection>>,
    attempts: HashMap<String, Attempts>,
    open: usize,
    next: u64,
    /// When there was last something to do, for the idle exit.
    busy_at: Instant,
    /// The owners and the devices following their sessions.
    owners: Arc<super::owners::Owners>,
    /// What the owners were last told devices have control of.
    control_grants: Option<(bool, Vec<String>)>,
    /// Photos devices uploaded and haven't sent yet.
    uploads: Arc<super::uploads::Uploads>,
    /// Files devices are sharing, kept across restarts (D105).
    shares: Arc<super::shares::Shares>,
    /// Where media fetches are sent from, [`super::light::AT_ONCE`] at once.
    places: super::light::Places,
    /// The connection log (D94).
    log: Arc<super::gwlog::Log>,
    /// What protects the fixed port (D94).
    guard: super::guard::Guard,
    /// Why a stop request came, for the audit log's `gateway_stopped`.
    stop_reason: Option<String>,
    /// The gateway is stopping: what it closes now ends `end=stopping`.
    stopping: bool,
    /// Why the gateway closed a connection, by its stable id, for its
    /// `disconnect` line (D121). Recorded before the close, and only while
    /// the connection is still open: what the transport says afterwards
    /// never replaces it (#357).
    closed_why: HashMap<usize, &'static str>,
    /// The connections that get a `disconnect` line, by stable id, until
    /// they've had it: the ones a stop records `stopping` for. Its entry,
    /// and its `closed_why` one, go when its task ends, even by a panic
    /// ([`Entries`]); the entry's strong handle keeps its stable id from
    /// being reused until then.
    live: HashMap<usize, Connection>,
    /// The revoked devices' ids, so a refused key is told apart from an
    /// unknown one without a database read (D121).
    revoked: HashSet<String>,
    /// When each short id last got a `refused` line (one a minute).
    refused_at: HashMap<String, std::time::Instant>,
    /// `refused` lines for keys the pairings couldn't be read for, this
    /// minute: they share the summary's cap ([`SUMMARY_LINES`]).
    minute_lines: usize,
    /// Each paired device's request limits (D124).
    limiter: super::ratelimit::Limiter,
    /// Sessions their owner let go saying they were never saved (#448): a
    /// late follow of one is refused. At most [`MAX_UNSAVED`].
    unsaved: HashSet<String>,
}

/// The most [`State::unsaved`] sessions remembered; past it, all are
/// forgotten.
const MAX_UNSAVED: usize = 4096;

impl State {
    /// The time for the rate limit (D124): the real clock, or a test's.
    fn now(&self) -> std::time::Instant {
        let now = std::time::Instant::now();
        match &self.opts.clock_for_tests {
            Some(c) => now + c.ahead(),
            None => now,
        }
    }
}

/// The most `refusals` lines a minute (D121); past it, one `refusals_more`.
const SUMMARY_LINES: usize = 50;

type Shared = Arc<Mutex<State>>;

/// Open (creating) the gateway's lock file in `dir`, refusing a symlink.
fn open_lock(dir: &Path) -> io::Result<std::fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(dir.join(super::LOCK))
}

/// Write this process's pid into the lock it holds (best effort): what
/// [`super::holder::lock_pid`] reads.
fn write_lock_pid(lock: &std::fs::File) {
    fs::write_pid(lock);
}

/// Bind the control socket at `path` (any file there goes first), 0600.
fn bind_control(path: &Path) -> io::Result<UnixListener> {
    use std::os::unix::fs::PermissionsExt;
    let _ = std::fs::remove_file(path);
    let listener = UnixListener::bind(path)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    Ok(listener)
}

/// Keep the gateway's files in `dir` from looking unused (#427): macOS
/// deletes files in the per-user temporary folder nothing has touched for
/// 3 days, a running gateway's included. Their times are set to now (the
/// lock's through the descriptor held); a registration that's gone, or
/// isn't this gateway's (`token`), is written again (`body`, as at start),
/// since this gateway holds the lock. True when the control socket must be
/// bound again: it's gone, or another gateway's registration stood there,
/// so the socket at its path may be that gateway's.
pub(crate) fn keep_fresh(
    dir: &Path,
    lock: &std::fs::File,
    token: &str,
    body: &[u8],
    log: &super::gwlog::Log,
) -> bool {
    let _ = fs::touch_file(lock);
    let _ = fs::touch(dir);
    let registration = dir.join(super::REGISTRATION);
    let mut foreign = false;
    if control::read_registration(dir).is_ok_and(|r| r.token == token) {
        let _ = fs::touch(&registration);
    } else {
        foreign = std::fs::symlink_metadata(&registration).is_ok();
        let why = if foreign { "not_ours" } else { "missing" };
        match crate::paths::write_private(&registration, body) {
            Ok(()) => log.line("registration_restored", &[("was", why.into())]),
            Err(e) => log.line(
                "registration_unwritable",
                &[("was", why.into()), ("why", e.to_string())],
            ),
        }
    }
    for f in [super::START_LOCK, control::ERROR_FILE] {
        let _ = fs::touch(&dir.join(f));
    }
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

/// Run a gateway: see [`run`]. `ready` gets its node id and addresses once
/// it serves.
pub async fn serve(opts: Options, ready: Option<oneshot::Sender<Ready>>) -> io::Result<()> {
    fs::secure_dir(&opts.dir)?;
    let mut lock = open_lock(&opts.dir)?;
    if !fs::try_lock(&lock) {
        // Another gateway runs; it serves.
        return Ok(());
    }
    // Its pid in the lock, so a gateway nothing can reach any more (its
    // registration gone) can still be found and replaced (#427).
    write_lock_pid(&lock);
    let _ = std::fs::remove_file(opts.dir.join(control::ERROR_FILE));
    let key =
        super::key::load_or_create(&opts.key).map_err(|e| io::Error::other(format!("{e:#}")))?;
    let node_id = super::key::node_id(&key);
    let store = Store::open(&opts.db).map_err(|e| io::Error::other(format!("{e:#}")))?;
    // Photos waiting for a message: what an earlier gateway kept goes.
    let uploads_dir = opts.uploads.clone().unwrap_or_else(|| {
        opts.db
            .parent()
            .unwrap_or(Path::new("."))
            .join(super::uploads::DIR)
    });
    let uploads = Arc::new(super::uploads::Uploads::open(
        &uploads_dir,
        opts.upload_limits.clone(),
    )?);
    // Files being shared: what an earlier gateway kept carries on.
    let shares_dir = opts.shares.clone().unwrap_or_else(|| {
        opts.db
            .parent()
            .unwrap_or(Path::new("."))
            .join(super::shares::DIR)
    });
    let shares = Arc::new(super::shares::Shares::open(
        &shares_dir,
        opts.share_limits.clone(),
    )?);
    // The sessions' buckets expire on their own clock (D105, D106).
    crate::session_bucket::housekeeping(opts.buckets());
    let log = Arc::new(super::gwlog::Log::new(opts.log.clone()));
    // Nothing older than the log keeps (D121).
    log.prune();
    let revoked: HashSet<String> = store
        .devices(true)
        .unwrap_or_default()
        .into_iter()
        .filter(|d| d.revoked.is_some())
        .map(|d| d.id)
        .collect();
    let (endpoint, fell_back) = bind(&opts, key).await?;
    let bound = endpoint.bound_sockets();
    let now = super::ports::Ports::of(&bound);
    if let (Some(p), false) = (&opts.ports, opts.loopback) {
        let saved = super::ports::load(p);
        if saved != now {
            let _ = super::ports::save(p, now);
            if !saved.is_empty() {
                let detail = format!(
                    "{}/{} -> {}/{}{}",
                    saved.v4,
                    saved.v6,
                    now.v4,
                    now.v6,
                    fell_back
                        .as_deref()
                        .map(|w| format!(": {w}"))
                        .unwrap_or_default()
                );
                let _ = store.audit(None, "port_changed", None, Some(&detail));
                log.line("port_changed", &[("detail", detail)]);
            }
        }
    }
    log.line(
        "started",
        &[
            ("version", opts.version.clone()),
            (
                "files",
                files_limit()
                    .map(|(soft, _)| soft.to_string())
                    .unwrap_or_else(|_| "unknown".into()),
            ),
            (
                "bound",
                bound
                    .iter()
                    .map(|a| a.to_string())
                    .collect::<Vec<_>>()
                    .join(","),
            ),
        ],
    );
    let socket = opts.dir.join(super::SOCKET);
    let mut listener = bind_control(&socket)?;
    let token = crate::paths::random_token(32);
    let reg = Registration {
        pid: std::process::id(),
        protocol: control::PROTOCOL,
        version: opts.version.clone(),
        token: token.clone(),
        node_id: node_id.clone(),
        started: store::now_ms(),
    };
    let reg_body = serde_json::to_vec(&reg).map_err(io::Error::other)?;
    crate::paths::write_private(&opts.dir.join(super::REGISTRATION), &reg_body)?;
    let (stop_tx, mut stop) = watch::channel(false);
    let places = super::light::Places::default();
    let state: Shared = Arc::new(Mutex::new(State {
        opts: opts.clone(),
        store,
        node_id: node_id.clone(),
        started: reg.started,
        pairing: None,
        conns: HashMap::new(),
        attempts: HashMap::new(),
        open: 0,
        next: 1,
        busy_at: Instant::now(),
        owners: Default::default(),
        control_grants: None,
        uploads: uploads.clone(),
        shares: shares.clone(),
        places: places.clone(),
        stop_reason: None,
        log: log.clone(),
        guard: super::guard::Guard::new(opts.guard.clone()),
        stopping: false,
        closed_why: HashMap::new(),
        live: HashMap::new(),
        revoked,
        refused_at: HashMap::new(),
        minute_lines: 0,
        limiter: super::ratelimit::Limiter::new(opts.limits.requests.clone()),
        unsaved: HashSet::new(),
    }));
    {
        // A session no process holds any more takes its photos with it,
        // and, never saved, its grants (#448).
        let u = Arc::downgrade(&uploads);
        let s = Arc::downgrade(&state);
        state
            .lock()
            .unwrap()
            .owners
            .on_release(Box::new(move |session: &str, how| {
                if let Some(u) = u.upgrade() {
                    u.drop_session(session);
                }
                if let Some(s) = s.upgrade() {
                    drop_unsaved_grants(&s, session, how);
                }
            }));
    }
    let accept_errors = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let mut relay_logged = logged_relay(&endpoint, &opts);
    {
        let mut st = state.lock().unwrap();
        // The home relay, or "none" until it's known; each later change
        // is a `relay_changed` (D85).
        let _ = st
            .store
            .audit(None, "gateway_started", None, Some(&relay_logged));
        st.log.line("relay", &[("home", relay_logged.clone())]);
        control_grants(&mut st);
    }
    if let Some(r) = ready {
        let _ = r.send(Ready {
            node_id: node_id.clone(),
            addrs: endpoint.bound_sockets(),
            stop: stop_tx.clone(),
            places,
            #[cfg(test)]
            entries_for_tests: {
                let state = state.clone();
                EntriesForTests(Arc::new(move || {
                    let st = state.lock().unwrap_or_else(|e| e.into_inner());
                    CountsForTests {
                        live: st.live.len(),
                        closed_why: st.closed_why.len(),
                        conns: st.conns.values().map(Vec::len).sum(),
                        open: st.open,
                        handshakes: st.guard.in_flight(),
                    }
                }))
            },
            #[cfg(test)]
            accept_errors_for_tests: accept_errors.clone(),
            #[cfg(test)]
            limiter_for_tests: {
                let (a, b) = (state.clone(), state.clone());
                LimiterForTests {
                    devices: Arc::new(move || {
                        let mut st = a.lock().unwrap_or_else(|e| e.into_inner());
                        let now = st.now();
                        st.limiter.forget(now);
                        st.limiter.len()
                    }),
                    in_flight: Arc::new(move |device: &str| {
                        b.lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .limiter
                            .in_flight(device)
                    }),
                }
            },
        });
    }
    let mut tick = tokio::time::interval(Duration::from_millis(250));
    let mut last_settings = Instant::now();
    // Why the settings last couldn't be read, while they can't (#413).
    let mut settings_failed: Option<String> = None;
    let mut last_grants = Instant::now();
    let mut last_summary = Instant::now();
    let mut last_prune = Instant::now();
    let mut last_fresh = Instant::now();
    // Why the lock file couldn't be put back, while it can't: tried again
    // at every tick, and logged once.
    let mut relock_failed: Option<String> = None;
    // Why it stopped, for the audit log (D85): a gateway that stops on its
    // own says why, so a phone that finds nothing can be explained.
    let why: String = loop {
        tokio::select! {
            _ = stop.changed() => {
                break state
                    .lock()
                    .unwrap()
                    .stop_reason
                    .take()
                    .unwrap_or_else(|| "asked to stop".into());
            }
            _ = tick.tick() => {
                if idle(&state) {
                    break "idle: no device paired, no pairing dialog and no connection".into();
                }
                let relay = logged_relay(&endpoint, &opts);
                if relay != relay_logged {
                    let _ = state.lock().unwrap().store.audit(
                        None,
                        "relay_changed",
                        None,
                        Some(&relay),
                    );
                    log.line("relay", &[("home", relay.clone())]);
                    relay_logged = relay;
                }
                if last_summary.elapsed() >= Duration::from_secs(60) {
                    last_summary = Instant::now();
                    summarise(&state);
                }
                if last_prune.elapsed() >= Duration::from_secs(24 * 60 * 60) {
                    last_prune = Instant::now();
                    let log = log.clone();
                    tokio::task::spawn_blocking(move || log.prune());
                }
                if last_fresh.elapsed() >= opts.fresh_every || relock_failed.is_some() {
                    last_fresh = Instant::now();
                    // The lock first: only while it's still this gateway's
                    // may it put its registration back.
                    let path = opts.dir.join(super::LOCK);
                    let held = fs::same_file(&lock, &path)
                        || match fs::relock(&path) {
                            fs::Relock::Taken(l) => {
                                lock = l;
                                relock_failed = None;
                                log.line("lock_restored", &[]);
                                true
                            }
                            fs::Relock::TakenOver(p) => {
                                break format!("its lock file was removed, and another gateway (pid {p}) holds the new one");
                            }
                            fs::Relock::Retry(why) => {
                                if relock_failed.is_none() {
                                    log.line("lock_restore_failed", &[("why", why.clone())]);
                                }
                                relock_failed = Some(why);
                                false
                            }
                        };
                    if held && keep_fresh(&opts.dir, &lock, &token, &reg_body, &log) {
                        match bind_control(&socket) {
                            Ok(l) => {
                                listener = l;
                                log.line("socket_restored", &[]);
                            }
                            Err(e) => {
                                break format!("its control socket was removed and couldn't be made again: {e}");
                            }
                        }
                    }
                }
                if last_grants.elapsed() >= Duration::from_secs(1) {
                    last_grants = Instant::now();
                    control_grants(&mut state.lock().unwrap());
                    let (u, s) = (uploads.clone(), shares.clone());
                    tokio::task::spawn_blocking(move || {
                        u.sweep();
                        s.sweep();
                    });
                }
                if let Some(dir) = &opts.config_dir {
                    if last_settings.elapsed() >= SETTINGS_EVERY {
                        last_settings = Instant::now();
                        // Turned off, or wrong: stop. A read that fails
                        // for the moment (#413: out of file descriptors
                        // while the network was down) leaves the last
                        // settings read standing, and it's read again at
                        // the next check.
                        match super::settings::load_checked(dir) {
                            Ok(s) if s.enabled => {
                                if settings_failed.take().is_some() {
                                    log.line("settings_read", &[]);
                                }
                            }
                            Ok(_) => break "remote.enabled was turned off".into(),
                            Err(e) if e.transient() => {
                                if settings_failed.is_none() {
                                    let e = e.to_string();
                                    log.line("settings_unreadable", &[("why", e.clone())]);
                                    settings_failed = Some(e);
                                }
                            }
                            Err(e) => break format!("the settings couldn't be read: {e}"),
                        }
                    }
                }
            }
            incoming = endpoint.accept() => {
                let Some(incoming) = incoming else {
                    break "the network endpoint closed".into();
                };
                let state = state.clone();
                let endpoint = endpoint.clone();
                tokio::spawn(async move {
                    accept(state, endpoint, incoming).await;
                });
            }
            accepted = listener.accept() => {
                let stream = match accepted {
                    Ok((stream, _)) => stream,
                    Err(_) => {
                        // Out of descriptors (#413), say: the connection
                        // waits, and the socket stays ready, so trying
                        // again at once would spin. A pause, then again.
                        accept_errors.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        tokio::time::sleep(ACCEPT_PAUSE).await;
                        continue;
                    }
                };
                let (state, token, stop_tx, endpoint) =
                    (state.clone(), token.clone(), stop_tx.clone(), endpoint.clone());
                tokio::spawn(async move {
                    let _ = control_conn(stream, state, endpoint, token, stop_tx).await;
                });
            }
        }
    };
    // Leave: our files only, so a gateway that replaced us keeps its own.
    if control::read_registration(&opts.dir).is_ok_and(|r| r.token == token) {
        let _ = std::fs::remove_file(&socket);
        let _ = std::fs::remove_file(opts.dir.join(super::REGISTRATION));
    }
    {
        let mut st = state.lock().unwrap();
        if let Some(p) = st.pairing.take() {
            let _ = p.tx.send(Frame::Refused {
                reason: "the gateway stopped".into(),
            });
        }
        st.stopping = true;
        // Each connection still open ends because the gateway stops,
        // whatever its transport says once the endpoint closes under it
        // (#357): recorded before anything is closed.
        let open: Vec<usize> = st
            .live
            .iter()
            .filter(|(_, c)| c.close_reason().is_none())
            .map(|(id, _)| *id)
            .collect();
        for id in open {
            st.closed_why.entry(id).or_insert("stopping");
        }
        for c in st.conns.values().flatten() {
            c.close(close::STOPPING.into(), b"the gateway is stopping");
        }
        st.owners.close();
        let _ = st.store.audit(None, "gateway_stopped", None, Some(&why));
        drop(st);
        summarise(&state);
        state
            .lock()
            .unwrap()
            .log
            .line("stopped", &[("why", why.clone())]);
    }
    let _ = tokio::time::timeout(Duration::from_secs(2), endpoint.close()).await;
    uploads.drop_all();
    drop(lock);
    Ok(())
}

/// Whether the gateway has had nothing to do for its idle time: no paired
/// device, no dialog, no connection.
fn idle(state: &Shared) -> bool {
    let mut st = state.lock().unwrap();
    let paired = st
        .store
        .devices(false)
        .map(|d| !d.is_empty())
        .unwrap_or(true);
    if paired || st.pairing.is_some() || st.open > 0 {
        st.busy_at = Instant::now();
        return false;
    }
    st.busy_at.elapsed() >= st.opts.idle
}

/// The gateway's home relay: its URL, and whether it's connected to it.
/// The relay it's connected to, else the one it chose (the endpoint's
/// address names it before it's reached); `None` until it has one, and
/// never an empty URL.
/// `stand_in` is [`Options::home_relay_for_tests`].
pub(super) fn home_relay(
    endpoint: &Endpoint,
    stand_in: &Option<watch::Receiver<Option<String>>>,
) -> Option<(String, bool)> {
    let home = match stand_in {
        Some(rx) => rx.borrow().clone().map(|u| (u, true)),
        None => {
            let status = endpoint.home_relay_status().get();
            status
                .iter()
                .find(|s| s.is_connected())
                .map(|s| (s.url().to_string(), true))
                .or_else(|| {
                    endpoint
                        .addr()
                        .relay_urls()
                        .next()
                        .map(|u| (u.to_string(), false))
                })
        }
    };
    home.filter(|(u, _)| !u.trim().is_empty())
}

/// The relay a link names (its `r`): the home relay, else the first one
/// `remote.relay` names; `None` (no `r`) with neither. Never empty.
pub(super) fn link_relay(home: Option<&str>, configured: &[String]) -> Option<String> {
    home.into_iter()
        .chain(configured.iter().map(String::as_str))
        .find(|u| !u.trim().is_empty())
        .map(str::to_string)
}

/// Wait for the home relay before a dialog's first code, for at most
/// `opts.online_wait` (D85), so the link names it whenever there is one.
/// With relays off (`remote.relay` `"none"`) there's none to wait for, so
/// it returns at once.
pub(super) async fn wait_for_home_relay(endpoint: &Endpoint, opts: &Options) {
    if opts.relay == Relay::None || opts.online_wait.is_zero() {
        return;
    }
    let online = async {
        match &opts.home_relay_for_tests {
            Some(rx) => {
                let mut rx = rx.clone();
                // A closed sender has nothing more to say: stop waiting.
                let _ = rx
                    .wait_for(|u| u.as_deref().is_some_and(|u| !u.trim().is_empty()))
                    .await;
            }
            None => endpoint.online().await,
        }
    };
    let _ = tokio::time::timeout(opts.online_wait, online).await;
}

/// Where a phone can reach the machine now (D85): its home relay (`None`
/// until it has one) and every direct address, as the claim's
/// `machine.addrs` (D80) lists them.
pub(super) fn reach(
    endpoint: &Endpoint,
    stand_in: &Option<watch::Receiver<Option<String>>>,
) -> super::routes::Reach {
    let relay = home_relay(endpoint, stand_in).map(|(u, _)| u);
    let addrs = super::addrs::direct_addrs(&super::addrs::candidates(
        endpoint.addr().ip_addrs().copied(),
    ));
    (relay, addrs)
}

/// The home relay as the audit log records it (D85): its URL, or `none`.
fn logged_relay(endpoint: &Endpoint, opts: &Options) -> String {
    home_relay(endpoint, &opts.home_relay_for_tests)
        .map(|(u, _)| u)
        .unwrap_or_else(|| "none".into())
}

/// The link for `code`, from the endpoint's current addresses.
fn link_for(endpoint: &Endpoint, st: &State, code: &str) -> (Link, Option<String>, bool) {
    let addr = endpoint.addr();
    let home = home_relay(endpoint, &st.opts.home_relay_for_tests);
    let connected = home.as_ref().is_some_and(|(_, c)| *c);
    let relay = link_relay(
        home.as_ref().map(|(u, _)| u.as_str()),
        &st.opts.relay.urls(),
    );
    let addrs = super::addrs::link_addrs(&super::addrs::candidates(addr.ip_addrs().copied()));
    let l = Link {
        node_id: st.node_id.clone(),
        relay: relay.clone(),
        addrs,
        machine: st.opts.machine.clone(),
        session: st.pairing.as_ref().and_then(|p| p.request.session.clone()),
        code: code.to_string(),
    };
    (l, relay, connected)
}

/// Give the dialog `dialog` a new code, if it's still the one open.
fn new_code(state: &Shared, endpoint: &Endpoint, dialog: u64) {
    let mut st = state.lock().unwrap();
    let ttl = st.opts.code_ttl;
    if !st.pairing.as_ref().is_some_and(|p| p.dialog == dialog) {
        return;
    }
    let code = link::new_code();
    let (l, relay, connected) = link_for(endpoint, &st, &code);
    let machine = st.opts.machine.clone();
    let p = st.pairing.as_mut().unwrap();
    p.code = Some((code.clone(), Instant::now() + ttl));
    let _ = p.tx.send(Frame::Code {
        link: l.url(),
        code,
        expires_in_ms: ttl.as_millis() as u64,
        machine,
        relay,
        relay_connected: connected,
    });
}

async fn control_conn(
    stream: UnixStream,
    state: Shared,
    endpoint: Endpoint,
    token: String,
    stop: watch::Sender<bool>,
) -> io::Result<()> {
    let uid = state.lock().unwrap().opts.uid;
    if fs::peer_uid(stream.as_raw_fd())? != uid {
        return Ok(());
    }
    let (r, mut w) = stream.into_split();
    let mut r = BufReader::new(r);
    let first = match tokio::time::timeout(Duration::from_secs(5), control::read_line(&mut r)).await
    {
        Ok(Ok(Some(l))) => l,
        _ => return Ok(()),
    };
    let err = |m: &str| {
        control::line(&Frame::Error {
            message: m.to_string(),
        })
    };
    let v: Value = match serde_json::from_str(&first) {
        Ok(v) => v,
        Err(_) => return w.write_all(err("bad request").as_bytes()).await,
    };
    let theirs = v.get("token").and_then(Value::as_str).unwrap_or("");
    if !fs::constant_eq(theirs.as_bytes(), token.as_bytes()) {
        return w.write_all(err("authentication failed").as_bytes()).await;
    }
    let hello: Hello = match serde_json::from_value(v) {
        Ok(h) => h,
        Err(_) => return w.write_all(err("bad request").as_bytes()).await,
    };
    if hello.protocol != control::PROTOCOL {
        return w
            .write_all(
                err(&format!(
                    "this gateway speaks protocol {}, not {}",
                    control::PROTOCOL,
                    hello.protocol
                ))
                .as_bytes(),
            )
            .await;
    }
    let reply = match hello.request {
        Request::Status => Frame::Status(status(&state, &endpoint)),
        Request::Stop { version } => {
            let ours = state.lock().unwrap().opts.version.clone();
            match version {
                Some(v) if !crate::bus::protocol::newer(&v, &ours) => Frame::Error {
                    message: "only a newer Telchar may replace the gateway".into(),
                },
                _ => {
                    state.lock().unwrap().stop_reason = Some(match version {
                        Some(v) => format!("replaced by Telchar {v}"),
                        None => "telchar remote stop".into(),
                    });
                    let _ = stop.send(true);
                    Frame::Ok
                }
            }
        }
        Request::Revoke { device } => match revoke(&state, &device) {
            Ok(()) => Frame::Ok,
            Err(e) => Frame::Error { message: e },
        },
        Request::Pair(req) => return dialog(r, w, state, endpoint, req).await,
        Request::Share { session } => match share(&state, &session, None) {
            Ok(devices) => Frame::Shared { devices },
            Err(e) => Frame::Error { message: e },
        },
        Request::Follow { session, devices } => match follow(&state, &session, &devices) {
            Ok(devices) => Frame::Shared { devices },
            Err(e) => Frame::Error { message: e },
        },
        Request::Owner { kind, .. } => {
            let owners = state.lock().unwrap().owners.clone();
            return owner_conn(r, w, owners, kind).await;
        }
    };
    w.write_all(control::line(&reply).as_bytes()).await
}

fn status(state: &Shared, endpoint: &Endpoint) -> Status {
    let st = state.lock().unwrap();
    let home = endpoint
        .home_relay_status()
        .get()
        .into_iter()
        .find(|s| s.is_connected())
        .map(|s| s.url().to_string());
    Status {
        pid: std::process::id(),
        version: st.opts.version.clone(),
        node_id: st.node_id.clone(),
        relay: match &st.opts.relay {
            Relay::Default => "default".into(),
            Relay::None => "none".into(),
            Relay::N0 => "n0".into(),
            Relay::Url(u) => u.clone(),
        },
        home_relay: home,
        addrs: endpoint.addr().ip_addrs().map(|a| a.to_string()).collect(),
        devices: st.store.devices(false).map(|d| d.len()).unwrap_or(0),
        connections: st.open,
        pairing: st.pairing.is_some(),
        started: st.started,
        owners: st.owners.count(),
    }
}

/// An owner's connection (I9): its lines in, the gateway's out, until it
/// closes; its sessions are closed then.
async fn owner_conn(
    mut r: BufReader<tokio::net::unix::OwnedReadHalf>,
    mut w: tokio::net::unix::OwnedWriteHalf,
    owners: Arc<super::owners::Owners>,
    kind: String,
) -> io::Result<()> {
    w.write_all(control::line(&Frame::Ok).as_bytes()).await?;
    let (tx, mut rx) = mpsc::unbounded_channel::<String>();
    let id = owners.connect(&kind, tx);
    let writer = tokio::spawn(async move {
        while let Some(l) = rx.recv().await {
            if w.write_all(l.as_bytes()).await.is_err() {
                break;
            }
        }
    });
    loop {
        let l = tokio::select! {
            l = control::read_line_max(&mut r, control::MAX_OWNER_LINE) => l,
            _ = owners.closed() => break,
        };
        let Ok(Some(l)) = l else { break };
        if let Ok(v) = serde_json::from_str::<Value>(&l) {
            owners.handle(id, &v);
        }
    }
    owners.disconnect(id);
    writer.abort();
    Ok(())
}

/// Give every paired, unrevoked device a grant on `session` at once
/// (`/mobile` in another session, D81: typing it at the terminal is the
/// consent, so nothing is asked on the phone). Each device's event streams
/// on `GET /v1/events` follow the session from now on and get a
/// `session_granted`; one that already had it is left as it is. The names
/// of the devices it shows on.
///
/// With `only`, just those devices (#448: the ones following the terminal
/// tab that now shows `session`); one that isn't paired and unrevoked, or
/// was paired again since it started following, is passed over.
fn share(
    state: &Shared,
    session: &str,
    only: Option<&[control::Follower]>,
) -> Result<Vec<String>, String> {
    if !super::owners::valid_id(session) || session == store::ALL_SESSIONS {
        return Err("a bad session id".into());
    }
    let mut st = state.lock().unwrap();
    let devices = st.store.devices(false).map_err(|e| e.to_string())?;
    let mut names = Vec::new();
    let chosen = |d: &store::Device| {
        only.is_none_or(|o| o.iter().any(|f| f.id == d.id && f.paired == d.paired))
    };
    for d in devices.iter().filter(|d| d.revoked.is_none() && chosen(d)) {
        match st.store.grant(&d.id, session).map_err(|e| e.to_string())? {
            store::GrantResult::NotPaired => continue,
            // Shown there already: nothing to audit or announce.
            store::GrantResult::Already => {}
            store::GrantResult::Added => {
                // A follow is automatic, not typed at the terminal (#448).
                let action = if only.is_some() {
                    "grant_followed"
                } else {
                    "grant_added"
                };
                let detail = format!("{} {session}", store::Control::NAME);
                let _ = st
                    .store
                    .audit(Some(&d.id), action, Some(session), Some(&detail));
                st.owners.granted(&d.id, session);
            }
        }
        names.push(d.name.clone());
    }
    control_grants(&mut st);
    Ok(names)
}

/// Grant the device `device` the session `session` it started (D92, the
/// D81 amendment: a phone sees the sessions it started itself, and no
/// other device until `/mobile` there). Its event streams get
/// `session_granted`. Whether it has the grant now.
fn grant_started(state: &Shared, device: &str, session: &str) -> bool {
    if !super::owners::valid_id(session) || session == store::ALL_SESSIONS {
        return false;
    }
    let mut st = state.lock().unwrap();
    // A device revoked meanwhile gets nothing.
    if !matches!(st.store.device(device), Ok(Some(d)) if d.revoked.is_none()) {
        return false;
    }
    let ok = match st.store.grant(device, session) {
        Ok(store::GrantResult::Added) => {
            // The device's own act, not the owner's: capped with its other
            // rows (D124).
            let detail = format!("{} {session} started", store::Control::NAME);
            let _ = st
                .store
                .audit(Some(device), "grant_started", Some(session), Some(&detail));
            st.owners.granted(device, session);
            true
        }
        Ok(store::GrantResult::Already) => true,
        Ok(store::GrantResult::NotPaired) | Err(_) => false,
    };
    control_grants(&mut st);
    ok
}

/// The terminal tab `devices` follow now shows `session` (#448): granted
/// to them as [`share`] does, while some process holds the session or it
/// was saved. One its owner let go unsaved (a follow that came late) is
/// refused.
fn follow(
    state: &Shared,
    session: &str,
    devices: &[control::Follower],
) -> Result<Vec<String>, String> {
    let (held, unsaved, db) = {
        let st = state.lock().unwrap();
        (
            st.owners.held(session).is_some(),
            st.unsaved.contains(session),
            st.opts.sessions_db.clone(),
        )
    };
    if !held {
        let saved = !unsaved
            && db.filter(|p| p.exists()).is_some_and(|p| {
                crate::store::Store::open(&p)
                    .ok()
                    .and_then(|s| s.get(session).ok().flatten())
                    .is_some()
            });
        if !saved {
            return Err("that session isn't open anywhere, and was never saved".into());
        }
    }
    share(state, session, Some(devices))
}

/// `session` was let go by the process that held it, which said it was
/// never saved (nothing was sent in it): its grants go from every device,
/// so it doesn't linger on a phone it was shown on (#448: a following
/// tab's `/new` grants a session before anything is in it). Nothing goes
/// while the gateway stops, or once another process holds it again.
fn drop_unsaved_grants(state: &Shared, session: &str, how: super::owners::Released) {
    let mut st = state.lock().unwrap();
    let stopping = st.stopping || st.stop_reason.is_some();
    if !drops_grants(how, stopping, st.owners.held(session).is_some()) {
        return;
    }
    // A late follow of it is refused.
    if st.unsaved.len() >= MAX_UNSAVED {
        st.unsaved.clear();
    }
    st.unsaved.insert(session.to_string());
    let Ok(devices) = st.store.drop_grants_on(session) else {
        return;
    };
    if devices.is_empty() {
        return;
    }
    let detail = format!("{} {session}", store::Control::NAME);
    for d in &devices {
        let _ = st.store.audit(
            Some(d),
            "grant_dropped_unsaved",
            Some(session),
            Some(&detail),
        );
    }
    control_grants(&mut st);
}

/// Whether a session let go `how` loses its grants (#448): only when its
/// owner let it go saying it isn't in its session store; never on a
/// disconnect (the owner gone, the link or the gateway down), while the
/// gateway stops, or once another process holds it again.
fn drops_grants(how: super::owners::Released, stopping: bool, held_again: bool) -> bool {
    how == (super::owners::Released::ByOwner {
        stored: Some(false),
    }) && !stopping
        && !held_again
}

/// Revoke the device `query` names and close its connections.
fn revoke(state: &Shared, query: &str) -> Result<(), String> {
    let mut st = state.lock().unwrap();
    let d = st.store.find(query).map_err(|e| e.to_string())?;
    st.store.revoke(&d.id).map_err(|e| e.to_string())?;
    let _ = st.store.audit(Some(&d.id), "revoked", None, None);
    st.uploads.drop_device(&d.id);
    st.shares.drop_device(&d.id);
    st.revoked.insert(d.id.clone());
    for c in st.conns.remove(&d.id).unwrap_or_default() {
        // One its device closed first keeps that as its end.
        if c.close_reason().is_none() {
            st.closed_why.entry(c.stable_id()).or_insert("revoked");
        }
        c.close(close::UNPAIRED.into(), b"revoked");
    }
    control_grants(&mut st);
    Ok(())
}

/// Tell the owners which sessions some unrevoked device has a grant on
/// (for `remote.prompt_timeout`, C7), when that changed. Read from the
/// store, so a grant `telchar remote` changes is seen too.
fn control_grants(st: &mut State) {
    let devices = st.store.devices(false).unwrap_or_default();
    let grants = devices
        .iter()
        .filter(|d| d.revoked.is_none())
        .flat_map(|d| d.grants.iter());
    // `all` stays on the owners' wire, always false: there's no
    // all-sessions grant (D81).
    let all = false;
    let mut sessions: Vec<String> = Vec::new();
    for g in grants {
        if !sessions.contains(&g.session) {
            sessions.push(g.session.clone());
        }
    }
    sessions.sort();
    let now = (all, sessions);
    if st.control_grants.as_ref() != Some(&now) {
        st.owners.set_control_grants(now.0, &now.1);
        st.control_grants = Some(now);
    }
}

/// A dialog's answer line. One that names a `confirm` but doesn't parse
/// (an older dialog's `watch` grant, D62) refuses it at once, rather than
/// leaving the claim to run out of time or reading it as anything more.
fn answer_line(l: &str) -> Option<Answer> {
    if let Ok(a) = serde_json::from_str::<Answer>(l) {
        return Some(a);
    }
    let id = serde_json::from_str::<Value>(l).ok()?.get("id")?.as_u64()?;
    Some(Answer {
        id,
        allow: false,
        grant: None,
    })
}

/// The pairing dialog: codes out, answers in, until it closes.
async fn dialog(
    mut r: BufReader<tokio::net::unix::OwnedReadHalf>,
    mut w: tokio::net::unix::OwnedWriteHalf,
    state: Shared,
    endpoint: Endpoint,
    req: PairRequest,
) -> io::Result<()> {
    // Pairing happens from a session (D81): the phone gets that session.
    let bad = match &req.session {
        None => Some("pairing needs a session: run /mobile in the session you want on the phone"),
        Some(s) if s == store::ALL_SESSIONS || !super::owners::valid_id(s) => {
            Some("a bad session id")
        }
        Some(_) => None,
    };
    if let Some(message) = bad {
        return w
            .write_all(
                control::line(&Frame::Error {
                    message: message.into(),
                })
                .as_bytes(),
            )
            .await;
    }
    let (tx, mut rx) = mpsc::unbounded_channel::<Frame>();
    let (me, opts) = {
        let mut st = state.lock().unwrap();
        let me = st.next;
        st.next += 1;
        if let Some(old) = st.pairing.take() {
            let _ = old.tx.send(Frame::Replaced);
        }
        st.pairing = Some(Pairing {
            dialog: me,
            tx: tx.clone(),
            request: req,
            code: None,
            pending: None,
        });
        (me, st.opts.clone())
    };
    // The home relay first, briefly, so the link names it (D85).
    wait_for_home_relay(&endpoint, &opts).await;
    new_code(&state, &endpoint, me);
    let result: io::Result<()> = async {
        loop {
            let expires = {
                let st = state.lock().unwrap();
                st.pairing
                    .as_ref()
                    .filter(|p| p.dialog == me)
                    .map(|p| p.code.as_ref().map(|(_, at)| *at))
            };
            let Some(expires) = expires else {
                // Replaced or ended: say what's queued, then close.
                while let Ok(f) = rx.try_recv() {
                    w.write_all(control::line(&f).as_bytes()).await?;
                }
                return Ok(());
            };
            let far = Instant::now() + Duration::from_secs(3600);
            tokio::select! {
                l = control::read_line(&mut r) => {
                    let Some(l) = l? else { return Ok(()) };
                    if let Some(a) = answer_line(&l) {
                        let mut st = state.lock().unwrap();
                        if let Some(p) = st.pairing.as_mut().filter(|p| p.dialog == me) {
                            if p.pending.as_ref().is_some_and(|q| q.id == a.id) {
                                let q = p.pending.take().unwrap();
                                let _ = q.tx.send(a);
                            }
                        }
                    }
                }
                f = rx.recv() => {
                    let Some(f) = f else { return Ok(()) };
                    let last = matches!(f, Frame::Replaced | Frame::Paired { .. });
                    w.write_all(control::line(&f).as_bytes()).await?;
                    if last {
                        return Ok(());
                    }
                }
                _ = tokio::time::sleep_until(expires.unwrap_or(far)) => {
                    let still = {
                        let st = state.lock().unwrap();
                        st.pairing.as_ref().is_some_and(|p| {
                            p.dialog == me
                                && p.code.as_ref().is_some_and(|(_, at)| *at <= Instant::now())
                        })
                    };
                    if still {
                        new_code(&state, &endpoint, me);
                    }
                }
            }
        }
    }
    .await;
    let mut st = state.lock().unwrap();
    if st.pairing.as_ref().is_some_and(|p| p.dialog == me) {
        st.pairing = None;
    }
    result
}

/// Accept one connection and serve it by its ALPN.
async fn accept(state: Shared, endpoint: Endpoint, incoming: iroh::endpoint::Incoming) {
    let remote = incoming.remote_addr();
    let path = path_of(&remote);
    let from = match &remote {
        iroh::endpoint::IncomingAddr::Ip(a) => Source::Ip(a.ip()),
        // Through a relay: summed under it for the log, never rate limited
        // or backed off (D121).
        _ => Source::Relay(path.clone()),
    };
    // Decided before any handshake work (D94).
    let verdict = {
        let validated = incoming.remote_addr_validated();
        state
            .lock()
            .unwrap()
            .guard
            .check(&from, validated, std::time::Instant::now())
    };
    match verdict {
        super::guard::Verdict::Accept => {}
        super::guard::Verdict::Retry => {
            if let Err(e) = incoming.retry() {
                // Already validated: retry can't apply; drop it.
                drop(e);
            }
            return;
        }
        super::guard::Verdict::Ignore => {
            incoming.ignore();
            return;
        }
    }
    // Counted in flight by the guard's check: uncounted however the
    // handshake ends, even by a panic.
    let handshake = InFlight(state.clone());
    let accepted = match incoming.accept() {
        Ok(accepting) => match tokio::time::timeout(Duration::from_secs(30), accepting).await {
            Err(_) => Err(Refusal::HandshakeTimeout),
            Ok(Err(e)) => Err(handshake_refusal(&e)),
            Ok(Ok(c)) => Ok(c),
        },
        Err(e) => Err(connection_refusal(&e)),
    };
    drop(handshake);
    let conn = {
        let mut st = state.lock().unwrap();
        match accepted {
            Ok(c) => c,
            Err(why) => {
                st.guard.failed(&from, why, true, std::time::Instant::now());
                return;
            }
        }
    };
    let alpn = conn.alpn().to_vec();
    let id = conn.remote_id().to_string();
    let short = super::gwlog::short(&id);
    // How the connection first ended. Its `close_reason` can change after
    // that: a close, the endpoint's or the gateway's, replaces the
    // device's, and once the endpoint's driver is gone a connection still
    // closing is said to have failed with an internal error (#357).
    let hold = state.lock().unwrap().opts.accept_hold_for_tests.clone();
    if let Some((reached, mut go)) = hold {
        let _ = reached.send(alpn_name(&alpn));
        let _ = go.wait_for(|go| *go).await;
    }
    let first_end = Box::pin(conn.weak_handle().closed());
    // Declared after `conn`, so dropped before it: the stable id is still
    // this connection's when its entries go.
    let mut entries = Entries {
        state: state.clone(),
        id: conn.stable_id(),
        device: id.clone(),
        counted: false,
    };
    // Subscribed before the path is read, so no change falls between the
    // two. The path carrying data now, which the handshake may have moved
    // from the first packet's (D121).
    let events = conn.path_events();
    let current = selected_path(&conn).unwrap_or_else(|| path.clone());
    // Lines for paired devices and live pairings, and a `refused` line for
    // a device the machine knows; other refusals go into the minute's
    // summary (D94, D121).
    let logged = {
        let mut st = state.lock().unwrap();
        let now = std::time::Instant::now();
        if st.open >= st.opts.limits.connections {
            let paired = alpn == REMOTE_ALPN && st.store.is_paired(&id).unwrap_or(false);
            let lined = paired && refused_line(&mut st, &short, "too_many", &path, false);
            st.guard.failed(&from, Refusal::TooMany, !lined, now);
            conn.close(close::STOPPING.into(), b"too many connections");
            return;
        }
        st.open += 1;
        // Uncounted when the task ends, however it ends (#361).
        entries.counted = true;
        let logged = if alpn == REMOTE_ALPN {
            match st.store.is_paired(&id) {
                Ok(true) => {
                    st.guard.paired(&from, now);
                    // Refused here, before its `connect` line (D124): a
                    // device reconnecting while held off, or with as many
                    // open as it may, gets a `refused` line at most once
                    // a minute, never a pair of lines per attempt. Its
                    // address isn't backed off: a shared one serves other
                    // phones too. `remote_conn` checks again, for two
                    // connections that come at once.
                    let at = st.now();
                    if st.limiter.held(&id, at) {
                        refused_line(&mut st, &short, "flood", &path, false);
                        conn.close(close::FLOOD.into(), FLOOD_REASON);
                        return;
                    }
                    let open = st.conns.get(&id).map_or(0, Vec::len);
                    if open >= st.limiter.limits().connections {
                        let v = st.limiter.refuse_connection(&id, at);
                        limit_refused(&mut st, &id, v);
                        refused_line(&mut st, &short, "too_many", &path, false);
                        conn.close(
                            close::STOPPING.into(),
                            b"too many connections from this device",
                        );
                        return;
                    }
                    true
                }
                Ok(false) if st.revoked.contains(&id) => {
                    let lined = refused_line(&mut st, &short, "revoked", &path, false);
                    st.guard.failed(&from, Refusal::RevokedKey, !lined, now);
                    false
                }
                Ok(false) => {
                    st.guard.failed(&from, Refusal::UnknownKey, true, now);
                    false
                }
                // Paired or not can't be told: every key gets a line,
                // within the cap; none is held against its address.
                Err(_) => {
                    let lined = refused_line(&mut st, &short, "pairings_unreadable", &path, true);
                    st.guard
                        .failed(&from, Refusal::PairingsUnreadable, !lined, now);
                    false
                }
            }
        } else if alpn == PAIR_ALPN {
            let live = st.pairing.as_ref().is_some_and(|p| p.code.is_some());
            if !live {
                st.guard.failed(&from, Refusal::NoCode, true, now);
            }
            live
        } else {
            st.guard.failed(&from, Refusal::ProtocolMismatch, true, now);
            false
        };
        if logged {
            // Accepted after the stop recorded its reasons: it ends for
            // the stop too, with the code the endpoint's close would give
            // it (#357).
            if st.stopping {
                st.closed_why.entry(conn.stable_id()).or_insert("stopping");
                conn.close(close::STOPPING.into(), b"the gateway is stopping");
            }
            st.live.insert(conn.stable_id(), conn.clone());
            st.log.line(
                "connect",
                &[
                    ("id", short.clone()),
                    ("alpn", alpn_name(&alpn)),
                    ("path", current.clone()),
                ],
            );
        }
        logged
    };
    let started = std::time::Instant::now();
    // The path it moves to, for the log (D121).
    let track = logged.then(|| {
        Arc::new(Mutex::new(PathTrack::new(
            short.clone(),
            current.clone(),
            started,
        )))
    });
    let watcher = track.as_ref().map(|t| {
        let log = state.lock().unwrap().log.clone();
        tokio::spawn(watch_paths(events, conn.weak_handle(), t.clone(), log))
    });
    let closing = if alpn == PAIR_ALPN {
        pair_conn(&state, &endpoint, conn.clone()).await
    } else if alpn == REMOTE_ALPN {
        remote_conn(&state, &endpoint, conn.clone()).await
    } else {
        conn.close(close::ALPN.into(), b"unknown protocol");
        None
    };
    if let Some(w) = watcher {
        w.abort();
    }
    let (hold, panic) = {
        let st = state.lock().unwrap();
        (
            st.opts.disconnect_hold_for_tests.clone(),
            st.opts.panic_after_hold_for_tests,
        )
    };
    if let (true, Some((reached, mut go))) = (logged, hold) {
        let _ = reached.send(alpn_name(&alpn));
        let _ = go.wait_for(|go| *go).await;
        assert!(!panic, "a connection's task panics, for a test");
    }
    // Closed by now: its first end is in.
    let end = {
        use futures_util::FutureExt;
        first_end.now_or_never().flatten().map(|c| c.reason)
    }
    .or_else(|| conn.close_reason());
    let mut st = state.lock().unwrap();
    let why = st.closed_why.remove(&conn.stable_id());
    st.live.remove(&conn.stable_id());
    if logged {
        let (end, code) = disconnect_end(why, closing, st.stopping, end.as_ref());
        let on = match &track {
            Some(t) => {
                let mut t = t.lock().unwrap();
                t.flush(&st.log);
                t.current().to_string()
            }
            None => current.clone(),
        };
        let mut fields = vec![
            ("id", short.clone()),
            ("alpn", alpn_name(&alpn)),
            ("end", end),
        ];
        if let Some(c) = code {
            fields.push(("code", c.to_string()));
        }
        fields.push(("after", super::gwlog::duration(started.elapsed())));
        fields.push(("path", on));
        st.log.line("disconnect", &fields);
    }
    // `open` goes down with `entries`, after this lock is let go.
}

/// A `refused` line for the device `short` (D121), at most one a minute
/// for each; `capped` ones (keys the pairings couldn't be read for) also
/// share the minute's [`SUMMARY_LINES`]. Whether it was written.
fn refused_line(st: &mut State, short: &str, why: &str, path: &str, capped: bool) -> bool {
    let now = std::time::Instant::now();
    if st
        .refused_at
        .get(short)
        .is_some_and(|t| now.duration_since(*t) < Duration::from_secs(60))
    {
        return false;
    }
    if capped {
        if st.minute_lines >= SUMMARY_LINES {
            return false;
        }
        st.minute_lines += 1;
    }
    st.refused_at.insert(short.to_string(), now);
    st.log.line(
        "refused",
        &[
            ("id", short.to_string()),
            ("why", why.to_string()),
            ("path", path.to_string()),
        ],
    );
    true
}

/// Follow a logged connection's path (D121): a `path` line when the path
/// carrying data changes, within [`super::gwlog::PATH_LINES`] a minute.
/// Paths opened and closed while holepunching aren't logged.
async fn watch_paths(
    mut events: iroh::endpoint::PathEventStream,
    weak: iroh::endpoint::WeakConnectionHandle,
    track: Arc<Mutex<PathTrack>>,
    log: Arc<super::gwlog::Log>,
) {
    use futures_util::StreamExt;
    use iroh::endpoint::PathEvent;
    loop {
        let due = track.lock().unwrap().due();
        let event = match due {
            Some(at) => tokio::select! {
                e = events.next() => e,
                _ = tokio::time::sleep_until(Instant::from_std(at)) => {
                    track.lock().unwrap().roll(&log, std::time::Instant::now());
                    continue;
                }
            },
            None => events.next().await,
        };
        let Some(event) = event else { break };
        let now = std::time::Instant::now();
        match event {
            PathEvent::Selected { remote_addr, .. } => {
                track
                    .lock()
                    .unwrap()
                    .selected(&log, addr_path(&remote_addr), now);
            }
            PathEvent::Lagged { missed, .. } => {
                let selected = weak.upgrade().and_then(|c| selected_path(&c));
                track.lock().unwrap().lagged(&log, missed, selected, now);
            }
            _ => {}
        }
    }
}

/// The path carrying `conn`'s data now, as the log shows it.
fn selected_path(conn: &Connection) -> Option<String> {
    conn.paths()
        .iter()
        .find(|p| p.is_selected())
        .map(|p| addr_path(p.remote_addr()))
}

/// A path's address as the log shows it, as [`path_of`] does.
fn addr_path(a: &iroh::TransportAddr) -> String {
    match a {
        iroh::TransportAddr::Ip(ip) => format!("direct:{ip}"),
        iroh::TransportAddr::Relay(url) => format!("relay:{url}"),
        other => format!("{other:?}"),
    }
}

/// Log the minute's refusals, one line per address (D94) with each kind's
/// count (D121), at most [`SUMMARY_LINES`] (less the `refused` lines that
/// share them), then one `refusals_more` line for the rest.
fn summarise(state: &Shared) {
    let mut st = state.lock().unwrap();
    let budget = SUMMARY_LINES.saturating_sub(std::mem::take(&mut st.minute_lines));
    let now = std::time::Instant::now();
    st.refused_at
        .retain(|_, t| now.duration_since(*t) < Duration::from_secs(60));
    let sums = st.guard.summaries();
    // Then a line per device a request limit refused (D124), in what's
    // left of the same cap.
    let limited = st.limiter.summaries();
    for (event, fields) in summary_lines(sums, limited, budget) {
        st.log.line(event, &fields);
    }
    let now = st.now();
    st.limiter.forget(now);
}

type Fields = Vec<(&'static str, String)>;

/// The minute's summary lines: one `refusals` per address, then one
/// `limited` per device a request limit refused (D124), `budget` at most
/// in all, then one `refusals_more` for the addresses (and, when there
/// are any, the devices) left over.
fn summary_lines(
    sums: Vec<(Source, super::guard::Counts)>,
    limited: Vec<(String, super::ratelimit::Counts)>,
    budget: usize,
) -> Vec<(&'static str, Fields)> {
    let more = sums.len().saturating_sub(budget);
    let room = budget.saturating_sub(sums.len());
    let more_devices = limited.len().saturating_sub(room);
    let mut out: Vec<(&'static str, Fields)> = sums
        .into_iter()
        .take(budget)
        .map(|(from, c)| {
            let mut fields = vec![("from", from.text())];
            fields.extend(c.fields().iter().map(|(k, v)| (*k, v.to_string())));
            fields.push(("window", "60s".into()));
            ("refusals", fields)
        })
        .collect();
    out.extend(limited.into_iter().take(room).map(|(device, c)| {
        let mut fields = vec![("id", super::gwlog::short(&device))];
        fields.extend(c.fields().iter().map(|(k, v)| (*k, v.to_string())));
        ("limited", fields)
    }));
    if more > 0 || more_devices > 0 {
        let mut fields = vec![("addresses", more.to_string())];
        if more_devices > 0 {
            fields.push(("devices", more_devices.to_string()));
        }
        fields.push(("window", "60s".into()));
        out.push(("refusals_more", fields));
    }
    out
}

/// A connection's path, as the log shows it: `direct:<address>` or
/// `relay:<url>`.
fn path_of(a: &iroh::endpoint::IncomingAddr) -> String {
    match a {
        iroh::endpoint::IncomingAddr::Ip(ip) => format!("direct:{ip}"),
        iroh::endpoint::IncomingAddr::Relay { url, .. } => format!("relay:{url}"),
        other => format!("{other:?}"),
    }
}

/// A protocol's name in the log: `remote`, `pair`, or what it was.
fn alpn_name(alpn: &[u8]) -> String {
    if alpn == REMOTE_ALPN {
        "remote".into()
    } else if alpn == PAIR_ALPN {
        "pair".into()
    } else {
        String::from_utf8_lossy(alpn).into_owned()
    }
}

/// The TLS alert `no_application_protocol` (120) as a QUIC error code.
const NO_APPLICATION_PROTOCOL: u64 = 0x100 | 120;

/// Why a handshake failed, as the minute's summary counts it (D121).
fn handshake_refusal(e: &iroh::endpoint::ConnectingError) -> Refusal {
    match e {
        iroh::endpoint::ConnectingError::ConnectionError { source, .. } => {
            connection_refusal(source)
        }
        _ => Refusal::TlsFailed,
    }
}

fn connection_refusal(e: &iroh::endpoint::ConnectionError) -> Refusal {
    use iroh::endpoint::ConnectionError as C;
    match e {
        C::TransportError(t) if u64::from(t.code) == NO_APPLICATION_PROTOCOL => {
            Refusal::ProtocolMismatch
        }
        C::ConnectionClosed(c) if u64::from(c.error_code) == NO_APPLICATION_PROTOCOL => {
            Refusal::ProtocolMismatch
        }
        C::TimedOut => Refusal::HandshakeTimeout,
        _ => Refusal::TlsFailed,
    }
}

/// A connection's entries in [`State::live`], `closed_why` and its
/// device's [`State::conns`], and its place in [`State::open`] once
/// `counted`, all given back when its task ends, however it ends: a panic
/// in its handler leaves no entry, no connection kept alive, and no count
/// held against the connection limit (#361).
struct Entries {
    state: Shared,
    id: usize,
    device: String,
    counted: bool,
}

impl Drop for Entries {
    fn drop(&mut self) {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.live.remove(&self.id);
        st.closed_why.remove(&self.id);
        if let Some(v) = st.conns.get_mut(&self.device) {
            v.retain(|c| c.stable_id() != self.id);
            if v.is_empty() {
                st.conns.remove(&self.device);
            }
        }
        if self.counted {
            st.open = st.open.saturating_sub(1);
        }
    }
}

/// A handshake the guard let through ([`super::guard::Verdict::Accept`]),
/// in flight until this is dropped, however the handshake ends (#361).
struct InFlight(Shared);

impl Drop for InFlight {
    fn drop(&mut self) {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .guard
            .done();
    }
}

/// A `disconnect` line's `end=` and `code=` (D121): `why`, the reason
/// the gateway recorded before it closed the connection (a stop, a
/// revoke); `closing`, the reason its protocol's handler closed it for;
/// `stopping`, whether the gateway is stopping; `end`, how the connection
/// first ended. The gateway's reason holds whatever the transport says
/// after it (#357).
fn disconnect_end(
    why: Option<&'static str>,
    closing: Option<&'static str>,
    stopping: bool,
    end: Option<&iroh::endpoint::ConnectionError>,
) -> (String, Option<u64>) {
    use iroh::endpoint::ConnectionError as C;
    match (why.or(closing), end) {
        (Some(why), _) => (why.to_string(), None),
        // Closed by the endpoint, not by any reason of the gateway's own.
        (None, Some(C::LocallyClosed)) => (
            if stopping {
                "stopping"
            } else {
                "closed_by_gateway"
            }
            .to_string(),
            None,
        ),
        (None, Some(e)) => ended(e),
        (None, None) => ("open".into(), None),
    }
}

/// How a connection ended, as the log's `end=` says it, with the code when
/// there is one: only the device's numeric code, never its reason's text
/// (D94, D121).
fn ended(e: &iroh::endpoint::ConnectionError) -> (String, Option<u64>) {
    use iroh::endpoint::ConnectionError as C;
    let (end, code) = match e {
        C::ApplicationClosed(c) => ("closed_by_device", Some(c.error_code.into_inner())),
        C::LocallyClosed => ("closed_by_gateway", None),
        C::TimedOut => ("idle_timeout", None),
        C::Reset => ("reset", None),
        C::VersionMismatch => ("error: version_mismatch", None),
        C::TransportError(t) => ("error: transport", Some(u64::from(t.code))),
        C::ConnectionClosed(c) => ("error: transport_closed", Some(u64::from(c.error_code))),
        C::CidsExhausted => ("error: cids_exhausted", None),
    };
    (end.to_string(), code)
}

/// A connection on `telchar/pair/1`: claims only, and only while a code
/// is live.
/// The gateway's reason when it closed the connection (D121).
async fn pair_conn(state: &Shared, endpoint: &Endpoint, conn: Connection) -> Option<&'static str> {
    let live = {
        let st = state.lock().unwrap();
        st.pairing.as_ref().is_some_and(|p| p.code.is_some())
    };
    if !live {
        conn.close(close::NO_CODE.into(), b"no pairing code is live");
        return Some("no_code");
    }
    let device = conn.remote_id().to_string();
    // A pairing connection lasts long enough for a claim and its
    // confirmation, no longer.
    let limit = state.lock().unwrap().opts.confirm_timeout + Duration::from_secs(60);
    // Whether a claim succeeded, for the log's `end=` (D121).
    let claimed = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let serve = async {
        let mut tasks = tokio::task::JoinSet::new();
        while let Ok((mut send, mut recv)) = conn.accept_bi().await {
            if tasks.len() >= 4 {
                let _ = http::write_response(
                    &mut send,
                    &Response::error(429, "rate_limited", "too many requests at once"),
                )
                .await;
                let _ = send.finish();
                continue;
            }
            let (state, endpoint, device) = (state.clone(), endpoint.clone(), device.clone());
            let claimed = claimed.clone();
            tasks.spawn(async move {
                let resp = match tokio::time::timeout(
                    Duration::from_secs(10),
                    http::read_request(&mut recv),
                )
                .await
                {
                    Err(_) => Response::error(400, "bad_request", "the request took too long"),
                    Ok(Err(http::ReadError::Closed)) => return,
                    Ok(Err(e)) => e.into(),
                    Ok(Ok(req)) => pair_route(&state, &endpoint, &device, req).await,
                };
                if resp.status == 200 {
                    claimed.store(true, std::sync::atomic::Ordering::SeqCst);
                }
                let _ = http::write_response(&mut send, &resp).await;
                let _ = send.finish();
                let _ = send.stopped().await;
            });
            while tasks.try_join_next().is_some() {}
        }
        while tasks.join_next().await.is_some() {}
    };
    let timed_out = tokio::time::timeout(limit, serve).await.is_err();
    conn.close(close::STOPPING.into(), b"done");
    Some(pairing_end(
        claimed.load(std::sync::atomic::Ordering::SeqCst),
        timed_out,
    ))
}

/// How a pairing connection the gateway closed ended (D121): with a
/// pairing made, out of time, or with none made.
fn pairing_end(claimed: bool, timed_out: bool) -> &'static str {
    match (claimed, timed_out) {
        (true, _) => "pairing_done",
        (false, true) => "pairing_timeout",
        (false, false) => "pairing_failed",
    }
}

async fn pair_route(
    state: &Shared,
    endpoint: &Endpoint,
    device: &str,
    req: HttpRequest,
) -> Response {
    if req.header("origin").is_some() {
        return Response::error(
            400,
            "bad_request",
            "requests with an Origin header are refused",
        );
    }
    match (req.method.as_str(), req.path.as_str()) {
        ("POST", "/v1/pair/claim") => claim(state, endpoint, device, &req.body).await,
        _ => Response::error(404, "not_found", "no such route"),
    }
}

#[derive(Deserialize)]
struct ClaimBody {
    code: String,
    device: ClaimDevice,
    #[serde(default)]
    push: Option<ClaimPush>,
    #[serde(default)]
    unlock_key: Option<ClaimUnlockKey>,
}

#[derive(Deserialize)]
struct ClaimDevice {
    name: String,
    platform: String,
}

#[derive(Deserialize)]
struct ClaimPush {
    kind: String,
    token: String,
}

#[derive(Deserialize)]
struct ClaimUnlockKey {
    alg: String,
    spki: String,
}

/// A P-256 SubjectPublicKeyInfo's DER prefix (id-ecPublicKey, prime256v1,
/// an uncompressed point follows).
const P256_SPKI_PREFIX: [u8; 27] = [
    0x30, 0x59, 0x30, 0x13, 0x06, 0x07, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01, 0x06, 0x08, 0x2a,
    0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07, 0x03, 0x42, 0x00, 0x04,
];

/// Whether `spki` (standard base64 with padding) is a P-256 public key's
/// DER SubjectPublicKeyInfo.
pub fn valid_spki(spki: &str) -> bool {
    use base64::Engine;
    let Ok(der) = base64::engine::general_purpose::STANDARD.decode(spki) else {
        return false;
    };
    der.len() == 91 && der.starts_with(&P256_SPKI_PREFIX)
}

/// `s` cleaned for showing: no control or bidi characters, trimmed, cut
/// to `max` characters.
fn clean(s: &str, max: usize) -> String {
    link::printable(s)
        .trim()
        .chars()
        .take(max)
        .collect::<String>()
        .trim()
        .to_string()
}

/// Record a bad claim by `device`; whether it's now locked out.
fn bad_claim(st: &mut State, device: &str) -> bool {
    let limits = st.opts.limits.clone();
    let now = Instant::now();
    if st.attempts.len() > 4096 {
        st.attempts.retain(|_, a| {
            a.locked_until.is_some_and(|t| t > now)
                || a.bad
                    .back()
                    .is_some_and(|t| now.duration_since(*t) < limits.window)
        });
    }
    let a = st.attempts.entry(device.to_string()).or_default();
    a.bad.push_back(now);
    while a
        .bad
        .front()
        .is_some_and(|t| now.duration_since(*t) >= limits.window)
    {
        a.bad.pop_front();
    }
    if a.bad.len() > limits.bad_claims {
        a.locked_until = Some(now + limits.lockout);
        a.bad.clear();
        true
    } else {
        false
    }
}

fn locked(st: &State, device: &str) -> bool {
    st.attempts
        .get(device)
        .and_then(|a| a.locked_until)
        .is_some_and(|t| t > Instant::now())
}

fn rate_limited() -> Response {
    Response::error(
        429,
        "rate_limited",
        "too many bad claims from this device; try again in a few minutes",
    )
}

fn expired() -> Response {
    Response::error(
        410,
        "code_expired",
        "that pairing code is wrong, used or expired; scan the QR code again",
    )
}

fn refused() -> Response {
    Response::error(
        403,
        "pairing_refused",
        "the pairing was refused at the terminal",
    )
}

/// `POST /v1/pair/claim`.
async fn claim(state: &Shared, endpoint: &Endpoint, device: &str, body: &[u8]) -> Response {
    // A locked key's claims are refused before the code is looked at, so
    // they can't burn it.
    if locked(&state.lock().unwrap(), device) {
        return rate_limited();
    }
    let parsed: ClaimBody = match serde_json::from_slice(body) {
        Ok(b) => b,
        Err(e) => return Response::error(400, "bad_request", &format!("a bad claim: {e}")),
    };
    let name = clean(&parsed.device.name, 64);
    let platform = clean(&parsed.device.platform, 32);
    if name.is_empty() || platform.is_empty() {
        return Response::error(
            400,
            "bad_request",
            "device.name and device.platform must not be empty",
        );
    }
    let unlock_key =
        match parsed.unlock_key {
            None => None,
            Some(k) if k.alg == "ES256" && valid_spki(&k.spki) => Some(store::UnlockKey {
                alg: k.alg,
                spki: k.spki,
            }),
            Some(_) => return Response::error(
                400,
                "bad_request",
                "unlock_key must be {alg: \"ES256\", spki: base64 of a P-256 SubjectPublicKeyInfo}",
            ),
        };
    let push = match parsed.push {
        None => None,
        Some(p)
            if !p.kind.is_empty()
                && p.kind.len() <= 32
                && p.kind
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
                && !p.token.is_empty()
                && p.token.len() <= 4096 =>
        {
            Some(store::Push {
                kind: p.kind,
                token: p.token,
            })
        }
        Some(_) => return Response::error(400, "bad_request", "a bad push token"),
    };
    // Check and burn the code, and ask the dialog.
    let (rx, request, check, dialog, timeout) = {
        let mut guard = state.lock().unwrap();
        let st = &mut *guard;
        if locked(st, device) {
            return rate_limited();
        }
        let live = st
            .pairing
            .as_ref()
            .and_then(|p| p.code.as_ref())
            .filter(|(_, at)| *at > Instant::now())
            .map(|(c, _)| c.clone());
        let Some(code) = live.filter(|c| fs::constant_eq(c.as_bytes(), parsed.code.as_bytes()))
        else {
            let _ = st.store.audit(Some(device), "claim_failed", None, None);
            return if bad_claim(st, device) {
                let _ = st.store.audit(Some(device), "claim_locked", None, None);
                rate_limited()
            } else {
                expired()
            };
        };
        let check = link::check_code(&code, &st.node_id, device);
        let paired = st.store.is_paired(device).unwrap_or(false);
        let id = st.next;
        st.next += 1;
        let timeout = st.opts.confirm_timeout;
        let p = st.pairing.as_mut().unwrap();
        p.code = None;
        let (tx, rx) = oneshot::channel();
        p.pending = Some(Pending { id, tx });
        let _ = p.tx.send(Frame::Confirm {
            id,
            device: Asking {
                id: device.to_string(),
                name: name.clone(),
                platform: platform.clone(),
                paired,
            },
            check: check.clone(),
            expires_in_ms: timeout.as_millis() as u64,
        });
        (rx, p.request.clone(), check, p.dialog, timeout)
    };
    let _ = check;
    let answer = tokio::time::timeout(timeout, rx).await;
    let asking = |paired| Asking {
        id: device.to_string(),
        name: name.clone(),
        platform: platform.clone(),
        paired,
    };
    let refuse = |reason: &str| {
        let st = state.lock().unwrap();
        let _ = st.store.audit(
            Some(device),
            "pairing_refused",
            request.session.as_deref(),
            Some(reason),
        );
        if let Some(p) = st.pairing.as_ref().filter(|p| p.dialog == dialog) {
            let _ = p.tx.send(Frame::Refused {
                reason: reason.to_string(),
            });
        }
    };
    let a = match answer {
        Ok(Ok(a)) => a,
        Ok(Err(_)) => {
            refuse("the dialog closed");
            return refused();
        }
        Err(_) => {
            {
                let mut st = state.lock().unwrap();
                if let Some(p) = st.pairing.as_mut().filter(|p| p.dialog == dialog) {
                    p.pending = None;
                }
            }
            refuse("no answer in time");
            new_code(state, endpoint, dialog);
            return refused();
        }
    };
    // The grant must be the dialog's session (D81: never all sessions, and
    // never none).
    let grant_ok = a
        .grant
        .as_ref()
        .is_some_and(|g| request.session.as_ref() == Some(&g.session));
    if !a.allow || !grant_ok {
        refuse("refused at the terminal");
        new_code(state, endpoint, dialog);
        return refused();
    }
    let mut st = state.lock().unwrap();
    let paired_before = st.store.is_paired(device).unwrap_or(false);
    if let Err(e) = st.store.pair(
        device,
        &name,
        &platform,
        unlock_key.as_ref(),
        push.as_ref(),
        a.grant.as_ref().map(|g| g.session.as_str()),
    ) {
        return Response::error(
            500,
            "internal",
            &format!("couldn't save the pairing: {e:#}"),
        );
    }
    // Paired again: no longer a revoked key (D121).
    st.revoked.remove(device);
    let detail = a
        .grant
        .as_ref()
        .map(|g| format!("{} {}", store::Control::NAME, g.session));
    let _ = st.store.audit(
        Some(device),
        if paired_before {
            "grant_added"
        } else {
            "paired"
        },
        a.grant.as_ref().map(|g| g.session.as_str()),
        detail.as_deref(),
    );
    control_grants(&mut st);
    if let Some(p) = st.pairing.as_ref().filter(|p| p.dialog == dialog) {
        let _ = p.tx.send(Frame::Paired {
            device: asking(paired_before),
            grant: a.grant.clone(),
        });
    }
    let grants: Vec<Value> = st
        .store
        .device(device)
        .ok()
        .flatten()
        .map(|d| d.grants)
        .unwrap_or_default()
        .into_iter()
        // `scope` is always `control` (D62), kept for the apps.
        .map(|g| json!({"session": g.session, "scope": g.scope}))
        .collect();
    // The full list of direct addresses (D80): the phone keeps it in place
    // of the link's few. And the home relay, null until there is one
    // (D85), for a link that had no `r`.
    let (relay, addrs) = reach(endpoint, &st.opts.home_relay_for_tests);
    Response::ok(json!({
        "machine": {"id": st.node_id, "name": st.opts.machine, "relay": relay, "addrs": addrs},
        "device": {"id": device, "name": name, "platform": platform},
        "grants": grants,
    }))
}

/// A connection on `telchar/remote/1`: paired, unrevoked devices only. The
/// gateway's reason when it closed the connection itself (D121).
async fn remote_conn(
    state: &Shared,
    endpoint: &Endpoint,
    conn: Connection,
) -> Option<&'static str> {
    let device = conn.remote_id().to_string();
    {
        // Checked and registered under one lock, so a revoke can't fall
        // between the two.
        let mut st = state.lock().unwrap();
        match st.store.is_paired(&device) {
            Ok(true) => {}
            Ok(false) => {
                drop(st);
                conn.close(close::UNPAIRED.into(), b"this device isn't paired");
                return Some("revoked");
            }
            // Not knowing isn't "not paired": the apps forget a machine
            // that says that, so this one says to try again.
            Err(e) => {
                drop(st);
                eprintln!("telchar __remoted: couldn't read the pairings: {e:#}");
                conn.close(close::STOPPING.into(), b"try again");
                return Some("pairings_unreadable");
            }
        }
        // Held off after a flood (D124): closed at once, still paired.
        let now = st.now();
        if st.limiter.held(&device, now) {
            drop(st);
            conn.close(close::FLOOD.into(), FLOOD_REASON);
            return Some("flood");
        }
        // As many open as one device may: the newest goes (D124).
        let open = st.conns.get(&device).map_or(0, Vec::len);
        if open >= st.limiter.limits().connections {
            let v = st.limiter.refuse_connection(&device, now);
            limit_refused(&mut st, &device, v);
            drop(st);
            conn.close(
                close::STOPPING.into(),
                b"too many connections from this device",
            );
            return Some("too_many");
        }
        st.conns
            .entry(device.clone())
            .or_default()
            .push(conn.clone());
        let _ = st.store.audit(Some(&device), "connected", None, None);
    }
    while let Ok((mut send, mut recv)) = conn.accept_bi().await {
        let (state, device, endpoint) = (state.clone(), device.clone(), endpoint.clone());
        tokio::spawn(async move {
            // Refused before the whole body was read (a 413 or 429 from
            // the head alone, say): the rest is never wanted.
            let mut unread = false;
            // Held while the answer goes out, so it counts as in flight
            // (or as an open stream) until then (D124).
            let mut _permit = None;
            let reply = match read(&state, &device, &mut recv).await {
                Err(None) => return,
                Err(Some(r)) => {
                    unread = true;
                    r
                }
                Ok((req, ticket, permit)) => {
                    _permit = Some(permit);
                    route(&state, &endpoint, &device, req, ticket).await
                }
            };
            match reply {
                Reply::Json(resp) => {
                    let _ = http::write_response(&mut send, &resp).await;
                }
                Reply::Stream(rx) => {
                    let ping = state.lock().unwrap().opts.ping;
                    stream(&mut send, rx, ping).await;
                }
                Reply::Media(m) => send_media(&mut send, m).await,
                Reply::Frames(rx) => {
                    let ping = state.lock().unwrap().opts.ping;
                    frames(&mut send, rx, ping).await;
                }
                Reply::Encoded(e) => {
                    let _ = send.write_all(e.head().as_bytes()).await;
                    let _ = send.write_all(&e.body).await;
                }
                Reply::File(f) => {
                    // Stalled, or cut short: reset, so the device never
                    // takes a cut body for a whole one.
                    if super::session_files::pump(&mut send, f).await.is_err() {
                        let _ = send.reset(0u32.into());
                    }
                }
                Reply::Raw(bytes) => {
                    let _ = send.write_all(&bytes).await;
                }
            }
            let _ = send.finish();
            // The answer is never reset: the device has all of it before
            // its request stream is stopped.
            let _ = send.stopped().await;
            if unread {
                // STOP_SENDING: the device's write of the rest fails with
                // this code, after its answer arrived (D61).
                let _ = recv.stop(STOP_UNREAD.into());
            }
        });
    }
    let mut guard = state.lock().unwrap();
    let st = &mut *guard;
    let id = conn.stable_id();
    if let Some(v) = st.conns.get_mut(&device) {
        v.retain(|c| c.stable_id() != id);
        if v.is_empty() {
            st.conns.remove(&device);
        }
    }
    None
}

/// The code a request stream is stopped with (QUIC `STOP_SENDING`) when
/// the machine answered it without reading all of its body.
pub const STOP_UNREAD: u32 = 0;

/// Send one media item: its head, then its bytes a piece at a time, within
/// [`super::light::SEND_TIME`]; a device too slow for that gets the stream
/// reset (its body is incomplete, and says so).
async fn send_media(send: &mut iroh::endpoint::SendStream, m: super::light::Sending) {
    let sent = tokio::time::timeout(super::light::SEND_TIME, async {
        send.write_all(m.head().as_bytes()).await?;
        for piece in m.bytes.chunks(64 * 1024) {
            send.write_all(piece).await?;
        }
        Ok::<_, iroh::endpoint::WriteError>(())
    })
    .await;
    if sent.is_err() {
        let _ = send.reset(0u32.into());
    }
}

/// Close code 4's reason (D124).
const FLOOD_REASON: &[u8] = b"this device sent too many requests";

/// A request a device's limits admitted (D124): in flight, or an open
/// event stream, until this is dropped, however its task ends.
struct Permit {
    state: Shared,
    device: String,
    cost: super::route_table::Cost,
}

impl Drop for Permit {
    fn drop(&mut self) {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .limiter
            .release(&self.device, self.cost);
    }
}

/// What a refusal of `device`'s limits leads to (D124): a `rate_limited`
/// audit row, the first in an hour; and on a flood, its connections
/// closed with code 4 and a `closed` line.
fn limit_refused(st: &mut State, device: &str, v: super::ratelimit::Verdict) {
    let super::ratelimit::Verdict::Refused {
        limit,
        audit,
        flood,
        ..
    } = v
    else {
        return;
    };
    if audit {
        let _ = st
            .store
            .audit(Some(device), "rate_limited", None, Some(limit.name()));
    }
    if flood {
        // Within the minute's cap of lines (D121): a device is held off
        // for a minute after a flood, so it has at most one a minute.
        if st.minute_lines < SUMMARY_LINES {
            st.minute_lines += 1;
            st.log.line(
                "closed",
                &[
                    ("id", super::gwlog::short(device)),
                    ("why", "flood".to_string()),
                ],
            );
        }
        for c in st.conns.remove(device).unwrap_or_default() {
            if c.close_reason().is_none() {
                st.closed_why.entry(c.stable_id()).or_insert("flood");
            }
            c.close(close::FLOOD.into(), FLOOD_REASON);
        }
    }
}

/// The 429 for a request a device's limits refused (D124): `limit` says
/// which, and the device may try again after `retry`. Its head alone for
/// a `HEAD`.
fn limited(limit: super::ratelimit::Limit, retry: Duration, head: bool) -> Reply {
    let ms = (retry.as_millis() as u64).max(1);
    let secs = ms.div_ceil(1000);
    let mut r = Response::error(
        429,
        "rate_limited",
        &format!(
            "this device sent too many requests; try again in {secs} second{}",
            if secs == 1 { "" } else { "s" }
        ),
    );
    r.body["error"]["class"] = json!(limit.name());
    r.body["error"]["retry_after_ms"] = json!(ms);
    let headers = [("retry-after", secs.to_string())];
    let mut bytes = r.bytes_with(&headers);
    if head {
        if let Some(end) = bytes.windows(4).position(|w| w == b"\r\n\r\n") {
            bytes.truncate(end + 4);
        }
    }
    Reply::Raw(bytes)
}

/// How long a request may take to arrive, and a photo's upload.
const REQUEST_TIME: Duration = Duration::from_secs(30);
const UPLOAD_TIME: Duration = Duration::from_secs(120);

/// Read a device's request: its head, then, once the device's limits
/// admit it (D124, else 429 from the head alone), its body, at most 64
/// KiB, for a photo's upload 5 MiB (only with room for it in the device's
/// quota, else 429), and for a piece of a shared file 1 MiB
/// ([`super::shares::CHUNK`]), refused (413) from its `Content-Length`
/// before it's read. `Err(None)`: the stream ended with no request.
async fn read(
    state: &Shared,
    device: &str,
    recv: &mut iroh::endpoint::RecvStream,
) -> Result<(HttpRequest, Option<super::uploads::Ticket>, Permit), Option<Reply>> {
    let started = Instant::now();
    let slow = || {
        Some(Reply::Json(Response::error(
            400,
            "bad_request",
            "the request took too long",
        )))
    };
    let err = |r: Response| Some(Reply::Json(r));
    let head = match tokio::time::timeout(REQUEST_TIME, http::read_head(recv)).await {
        Err(_) => return Err(slow()),
        Ok(Err(http::ReadError::Closed)) => return Err(None),
        Ok(Err(e)) => return Err(err(e.into())),
        Ok(Ok(h)) => h,
    };
    // The device's limits, from the head alone (D124): a shared file's
    // piece is free only for one of its own shares (#393).
    let shares = state.lock().unwrap().shares.clone();
    let cost = super::route_table::cost_of(&head.request.method, &head.request.path, |s, u| {
        shares.owns_piece(device, s, u)
    });
    let permit = {
        let mut st = state.lock().unwrap();
        let now = st.now();
        match st.limiter.admit(device, cost, now) {
            super::ratelimit::Verdict::Admit => Permit {
                state: state.clone(),
                device: device.to_string(),
                cost,
            },
            v @ super::ratelimit::Verdict::Refused { limit, retry, .. } => {
                limit_refused(&mut st, device, v);
                return Err(Some(limited(limit, retry, head.request.method == "HEAD")));
            }
        }
    };
    let upload = super::routes::is_upload(&head.request.method, &head.request.path);
    let (max, time, ticket) = if upload {
        if head.length > http::MAX_UPLOAD {
            return Err(err(http::ReadError::TooLarge.into()));
        }
        let u = state.lock().unwrap().uploads.clone();
        match u.begin(device, head.length) {
            Ok(t) => (http::MAX_UPLOAD, UPLOAD_TIME, Some(t)),
            Err(super::uploads::Refusal::Full(m)) => {
                return Err(err(Response::error(429, "too_many_uploads", &m)))
            }
            Err(_) => return Err(err(Response::error(500, "internal", "no room"))),
        }
    } else if super::routes::is_share_piece(&head.request.method, &head.request.path) {
        if head.length > super::shares::CHUNK {
            return Err(err(http::ReadError::TooLarge.into()));
        }
        (super::shares::CHUNK, UPLOAD_TIME, None)
    } else {
        (http::MAX_BODY, REQUEST_TIME, None)
    };
    let left = time.saturating_sub(started.elapsed());
    match tokio::time::timeout(left, http::read_body(recv, head, max)).await {
        Err(_) => Err(slow()),
        Ok(Err(http::ReadError::Closed)) => Err(None),
        Ok(Err(e)) => Err(err(e.into())),
        Ok(Ok(req)) => Ok((req, ticket, permit)),
    }
}

/// A paired device's request: see [`super::routes`].
async fn route(
    state: &Shared,
    endpoint: &Endpoint,
    device: &str,
    req: HttpRequest,
    ticket: Option<super::uploads::Ticket>,
) -> Reply {
    if req.header("origin").is_some() {
        return Reply::Json(Response::error(
            400,
            "bad_request",
            "requests with an Origin header are refused",
        ));
    }
    let ctx = {
        let st = state.lock().unwrap();
        // Revoked while the connection was opening: nothing more.
        let Some(d) = st
            .store
            .device(device)
            .ok()
            .flatten()
            .filter(|d| d.revoked.is_none())
        else {
            return Reply::Json(Response::error(404, "not_found", "no such route"));
        };
        let (recheck, audit) = {
            let (a, b) = (Arc::downgrade(state), Arc::downgrade(state));
            let (da, db) = (device.to_string(), device.to_string());
            let recheck = move || {
                let st = a.upgrade()?;
                let st = st.lock().unwrap();
                st.store
                    .device(&da)
                    .ok()
                    .flatten()
                    .filter(|d| d.revoked.is_none())
                    .map(|d| d.grants)
            };
            let audit = move |action: &str, session: Option<&str>, detail: Option<&str>| {
                if let Some(st) = b.upgrade() {
                    let _ = st
                        .lock()
                        .unwrap()
                        .store
                        .audit(Some(&db), action, session, detail);
                }
            };
            (Arc::new(recheck), Arc::new(audit))
        };
        let (mark_read, read_marks) = {
            let (a, b) = (Arc::downgrade(state), Arc::downgrade(state));
            let (da, db) = (device.to_string(), device.to_string());
            let mark = move |session: &str, seq: i64| -> Option<i64> {
                let st = a.upgrade()?;
                let st = st.lock().unwrap();
                st.store.mark_read(&da, session, seq).ok()
            };
            let marks = move || {
                b.upgrade()
                    .and_then(|st| st.lock().unwrap().store.read_marks(&db).ok())
                    .unwrap_or_default()
            };
            (
                Arc::new(mark) as super::routes::MarkRead,
                Arc::new(marks) as super::routes::ReadMarks,
            )
        };
        // Read when asked (`GET /v1/machine`), not for every request.
        let here = {
            let (endpoint, stand_in) = (endpoint.clone(), st.opts.home_relay_for_tests.clone());
            Arc::new(move || reach(&endpoint, &stand_in)) as super::routes::Here
        };
        Arc::new(super::routes::Ctx {
            node_id: st.node_id.clone(),
            here,
            machine: st.opts.machine.clone(),
            version: st.opts.version.clone(),
            grants: d.grants,
            owners: st.owners.clone(),
            sessions_db: st.opts.sessions_db.clone(),
            device: device.to_string(),
            device_name: d.name,
            recheck,
            audit,
            deadline: st.opts.control_deadline,
            grace: st.opts.control_grace,
            uploads: st.uploads.clone(),
            shares: st.shares.clone(),
            places: st.places.clone(),
            snapshots: st.opts.snapshots.clone().unwrap_or_else(|| {
                st.opts
                    .db
                    .parent()
                    .unwrap_or(Path::new("."))
                    .join("file-history")
            }),
            mark_read,
            read_marks,
            hosting: st.opts.host_dir.clone().map(|dir| {
                Arc::new(super::hosting::Socket { dir }) as Arc<dyn super::hosting::Hosting>
            }),
            grant: {
                let (a, dev) = (Arc::downgrade(state), device.to_string());
                Arc::new(move |session: &str| {
                    a.upgrade()
                        .is_some_and(|st| grant_started(&st, &dev, session))
                })
            },
            start_wait: st.opts.start_wait,
            buckets: st.opts.buckets(),
            stall: st.opts.stall,
        })
    };
    super::routes::route_with(ctx, &req, ticket).await
}

/// Write an event stream: its frames as they come, and `: ping` while
/// there are none, until it ends or the device goes.
async fn stream(
    send: &mut iroh::endpoint::SendStream,
    mut rx: mpsc::Receiver<super::owners::Item>,
    ping: Duration,
) {
    use super::owners::Item;
    let head = "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncache-control: no-store\r\nconnection: close\r\n\r\n";
    if send.write_all(head.as_bytes()).await.is_err() {
        return;
    }
    let mut tick = tokio::time::interval_at(Instant::now() + ping, ping);
    loop {
        let bytes: std::borrow::Cow<'_, [u8]> = tokio::select! {
            item = rx.recv() => match item {
                Some(Item::Frame(f)) => std::borrow::Cow::Owned(f.as_bytes().to_vec()),
                Some(Item::End) | None => return,
            },
            _ = tick.tick() => std::borrow::Cow::Borrowed(b": ping\n\n"),
            // The device closed its side.
            _ = send.stopped() => return,
        };
        if send.write_all(&bytes).await.is_err() {
            return;
        }
    }
}

/// [`stream`] as frames (D64): each event compressed on its own, a ping
/// an empty frame. A stream whose encoder can't be made ends at once.
async fn frames(
    send: &mut iroh::endpoint::SendStream,
    mut rx: mpsc::Receiver<super::owners::Item>,
    ping: Duration,
) {
    use super::owners::Item;
    let Ok(mut encoder) = super::frames::Encoder::new() else {
        return;
    };
    let head = format!(
        "HTTP/1.1 200 OK\r\ncontent-type: {}\r\ncache-control: no-store\r\nconnection: close\r\n\r\n",
        super::frames::MEDIA_TYPE
    );
    if send.write_all(head.as_bytes()).await.is_err() {
        return;
    }
    let mut tick = tokio::time::interval_at(Instant::now() + ping, ping);
    loop {
        let bytes = tokio::select! {
            item = rx.recv() => match item {
                Some(Item::Frame(f)) => match encoder.sse(&f) {
                    Some(b) => b,
                    None => continue,
                },
                Some(Item::End) | None => return,
            },
            _ = tick.tick() => super::frames::PING.to_vec(),
            // The device closed its side.
            _ = send.stopped() => return,
        };
        if send.write_all(&bytes).await.is_err() {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // #448: only the owner letting a session go, saying it isn't saved,
    // takes its grants away; never a disconnect or a release that doesn't
    // say, while the gateway stops, or once another process holds it again.
    #[test]
    fn only_an_owners_unsaved_release_drops_grants() {
        use super::super::owners::Released::{ByOwner, Disconnected};
        let unsaved = ByOwner {
            stored: Some(false),
        };
        assert!(drops_grants(unsaved, false, false));
        assert!(!drops_grants(unsaved, true, false), "stopping");
        assert!(!drops_grants(unsaved, false, true), "held again");
        for how in [
            Disconnected,
            ByOwner { stored: None },
            ByOwner { stored: Some(true) },
        ] {
            assert!(!drops_grants(how, false, false), "{how:?}");
        }
    }

    #[test]
    fn only_a_p256_spki_is_an_unlock_key() {
        use base64::Engine;
        let b64 = |b: &[u8]| base64::engine::general_purpose::STANDARD.encode(b);
        let mut good = P256_SPKI_PREFIX.to_vec();
        good.extend([1u8; 64]);
        assert!(valid_spki(&b64(&good)));
        assert!(!valid_spki(&b64(&good[..90])), "short");
        let mut other_curve = good.clone();
        other_curve[20] ^= 1;
        assert!(!valid_spki(&b64(&other_curve)));
        assert!(!valid_spki(
            &base64::engine::general_purpose::URL_SAFE_NO_PAD
                .encode(&good[..])
                .replace('A', "-")
        ));
        assert!(!valid_spki("not base64"));
    }

    #[test]
    fn a_device_key_is_locked_out_after_more_than_five_bad_claims() {
        // The counting itself, without a network: see remote_tests for
        // the claims end to end.
        let limits = Limits::default();
        assert_eq!(limits.bad_claims, 5);
        assert_eq!(limits.window, Duration::from_secs(60));
        assert_eq!(limits.lockout, Duration::from_secs(300));
    }

    /// What the transport says of a connection still closing once the
    /// endpoint's driver is gone (#357).
    fn driver_gone() -> iroh::endpoint::ConnectionError {
        iroh::endpoint::ConnectionError::TransportError(iroh::endpoint::TransportError::new(
            iroh::endpoint::TransportErrorCode::INTERNAL_ERROR,
            "endpoint driver future was dropped".into(),
        ))
    }

    // #357: stopped, then the endpoint's driver went under it.
    #[test]
    fn a_stop_s_reason_holds_whatever_the_transport_says_after() {
        assert_eq!(
            disconnect_end(Some("stopping"), None, true, Some(&driver_gone())),
            ("stopping".to_string(), None)
        );
    }

    #[test]
    fn a_revoke_s_reason_holds_whatever_the_transport_says_after() {
        assert_eq!(
            disconnect_end(Some("revoked"), None, true, Some(&driver_gone())),
            ("revoked".to_string(), None)
        );
    }

    // A pairing open when the gateway stops: the stop's reason, recorded
    // first, over what its handler makes of the close.
    #[test]
    fn a_stop_s_reason_holds_over_a_handler_s_own() {
        let closed = iroh::endpoint::ConnectionError::LocallyClosed;
        assert_eq!(
            disconnect_end(
                Some("stopping"),
                Some("pairing_failed"),
                true,
                Some(&closed)
            ),
            ("stopping".to_string(), None)
        );
    }

    // A pairing that ended before the stop keeps its own end.
    #[test]
    fn a_pairing_that_ended_before_a_stop_keeps_its_end() {
        let closed = iroh::endpoint::ConnectionError::LocallyClosed;
        assert_eq!(
            disconnect_end(None, Some("pairing_failed"), true, Some(&closed)),
            ("pairing_failed".to_string(), None)
        );
        assert_eq!(
            disconnect_end(None, Some("pairing_done"), true, Some(&driver_gone())),
            ("pairing_done".to_string(), None)
        );
    }

    // Nothing the gateway recorded: what the transport said.
    #[test]
    fn with_no_reason_of_the_gateway_s_the_transport_s_end_is_said() {
        let closed = iroh::endpoint::ConnectionError::LocallyClosed;
        assert_eq!(
            disconnect_end(None, None, false, Some(&closed)),
            ("closed_by_gateway".to_string(), None)
        );
        assert_eq!(
            disconnect_end(None, None, true, Some(&closed)),
            ("stopping".to_string(), None)
        );
        assert_eq!(
            disconnect_end(None, None, false, Some(&driver_gone())),
            ("error: transport".to_string(), Some(1))
        );
        assert_eq!(
            disconnect_end(None, None, false, None),
            ("open".to_string(), None)
        );
    }

    #[test]
    fn a_pairing_connection_says_how_it_ended() {
        assert_eq!(pairing_end(true, false), "pairing_done");
        assert_eq!(pairing_end(true, true), "pairing_done");
        assert_eq!(pairing_end(false, true), "pairing_timeout");
        assert_eq!(pairing_end(false, false), "pairing_failed");
    }

    #[test]
    fn the_summary_stops_at_its_cap_with_one_line_for_the_rest() {
        use super::super::guard::Counts;
        let sums: Vec<(Source, Counts)> = (0..120u32)
            .map(|n| {
                (
                    Source::Ip(std::net::Ipv4Addr::from(0x0a00_0000 + n).into()),
                    Counts {
                        unknown_key: n + 1,
                        ..Default::default()
                    },
                )
            })
            .chain([(
                Source::Relay("relay:https://r.example/".into()),
                Counts::default(),
            )])
            .collect();
        let lines = summary_lines(sums.clone(), vec![], SUMMARY_LINES);
        assert_eq!(lines.len(), SUMMARY_LINES + 1);
        assert!(lines[..SUMMARY_LINES].iter().all(|l| l.0 == "refusals"));
        assert_eq!(lines[0].1[0], ("from", "10.0.0.0".to_string()));
        assert_eq!(lines[0].1[1], ("unknown_key", "1".to_string()));
        assert_eq!(lines[0].1.last().unwrap().0, "window");
        assert_eq!(
            lines[SUMMARY_LINES],
            (
                "refusals_more",
                vec![("addresses", "71".to_string()), ("window", "60s".into())]
            )
        );
        // `refused` lines this minute leave less room.
        let lines = summary_lines(sums.clone(), vec![], 10);
        assert_eq!(lines.len(), 11);
        assert_eq!(lines[10].1[0].1, "111");
        assert_eq!(summary_lines(sums, vec![], 0).len(), 1);
        // Few addresses: no `refusals_more`.
        let few = vec![(
            Source::Relay("relay:https://r.example/".into()),
            Counts::default(),
        )];
        let lines = summary_lines(few, vec![], SUMMARY_LINES);
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].1[0].1, "relay:https://r.example/");
    }

    // D124: the `limited` lines share the minute's cap with `refusals`;
    // the devices past it are counted on the one `refusals_more` line.
    #[test]
    fn limited_lines_share_the_cap_and_the_rest_go_in_refusals_more() {
        use super::super::ratelimit::Counts as Limited;
        let addrs: Vec<(Source, super::super::guard::Counts)> = (0..40u8)
            .map(|n| {
                (
                    Source::Ip(std::net::IpAddr::from([10, 0, 0, n])),
                    Default::default(),
                )
            })
            .collect();
        let devices: Vec<(String, Limited)> = (0..15)
            .map(|n| {
                (
                    format!("{n:02}{}", "a".repeat(62)),
                    Limited {
                        read: n + 1,
                        ..Default::default()
                    },
                )
            })
            .collect();
        let lines = summary_lines(addrs.clone(), devices.clone(), SUMMARY_LINES);
        assert_eq!(lines.len(), SUMMARY_LINES + 1, "the cap, then one more");
        assert!(lines[..40].iter().all(|l| l.0 == "refusals"));
        assert!(lines[40..SUMMARY_LINES].iter().all(|l| l.0 == "limited"));
        assert_eq!(lines[40].1[0], ("id", "00aaaaaaaa".to_string()));
        assert_eq!(lines[40].1[1], ("read", "1".to_string()));
        assert_eq!(
            lines[SUMMARY_LINES],
            (
                "refusals_more",
                vec![
                    ("addresses", "0".to_string()),
                    ("devices", "5".to_string()),
                    ("window", "60s".into())
                ]
            )
        );
        // Room for every device: no `refusals_more`.
        let lines = summary_lines(addrs[..5].to_vec(), devices, SUMMARY_LINES);
        assert_eq!(lines.len(), 20);
        assert!(lines.iter().all(|l| l.0 != "refusals_more"));
    }

    #[test]
    fn names_are_cleaned_and_cut() {
        assert_eq!(clean("  \u{1b}[1mMac\u{202e}  ", 64), "[1mMac");
        assert_eq!(clean(&"é".repeat(100), 64).chars().count(), 64);
        assert_eq!(clean("\u{7}\u{7}", 64), "");
    }
}
