//! An oMLX cluster, set up from `/provider` and its key (D122): the
//! cluster is found from this Mac's own cluster files, its head is reached
//! at the addresses they record, and the key goes only to an address the
//! user confirmed.
//!
//! - **The files.** oMLX keeps `~/.omlx/cluster/` (`$OMLX_BASE_PATH/cluster`
//!   when set, as oMLX itself reads it): `identity.json` (this node's id),
//!   `devices.json` (the paired peers: id, name, `http_port`, `last_addrs`)
//!   and, on the head, `deployments.json` (each deployment's ranks; rank 0
//!   is the head). Telchar reads them and never writes them. A file that is
//!   missing, unreadable, too large or not the shape expected means "no
//!   cluster here", with the reason [`detect`] gives; everything in them is
//!   untrusted input: an address must be an IP literal, a node id has
//!   oMLX's own shape, and names are shown cleaned and capped.
//! - **The role.** This Mac is the head when a deployment file here names
//!   its id as rank 0; a worker when it has peers and isn't the head. The
//!   head is the peer a deployment file names, else the one the user chose
//!   (`settings.head`), else the only peer (*probably* the head), else the
//!   user chooses.
//! - **The route.** The head's `last_addrs` at its `http_port`, all at
//!   once, 2 seconds each; then a tunnel the user already has (a
//!   `LocalForward` in `~/.ssh/config` to the head); then, after a yes, a
//!   tunnel Telchar starts ([`super::omlx_tunnel`]). Only `/health` is
//!   asked on the way, with no key and no proxy.
//! - **The key** (saved as `omlx-cluster` in the auth store) goes only to
//!   an address in `settings.vouched` (confirmed once by the user) or
//!   through Telchar's own tunnel, whose far end ssh checked. The route in
//!   use is kept for the process ([`current_base`]) and is always one of
//!   those.

use serde_json::Value;
use std::collections::BTreeSet;
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// The provider's id.
pub const ID: &str = "omlx-cluster";
/// The provider's name.
pub const NAME: &str = "oMLX cluster";
/// The most of a cluster file read.
pub const MAX_FILE: u64 = 1024 * 1024;
/// The most peers read from `devices.json`, as oMLX's own clusters go.
pub const MAX_PEERS: usize = 64;
/// The most addresses read per peer (oMLX keeps 16).
pub const MAX_ADDRS: usize = 16;
/// The most characters of a name shown.
pub const MAX_NAME: usize = 63;
/// The most addresses kept in `settings.vouched`.
pub const MAX_VOUCHED: usize = 32;
/// oMLX's port when a peer records none.
pub const DEFAULT_HTTP_PORT: u16 = 8000;
/// How long each address gets to answer `/health`.
pub const PROBE_TIMEOUT: Duration = Duration::from_secs(2);

/// A paired peer of this Mac, from `devices.json`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Peer {
    /// Its node id (oMLX's shape: letters, digits, `.`, `_`, `-`).
    pub id: String,
    /// Its name, cleaned and capped.
    pub name: String,
    pub http_port: u16,
    /// Its last addresses that are IP literals, in the file's order.
    pub addrs: Vec<IpAddr>,
    /// The addresses skipped (not IP literals), cleaned and capped, for
    /// `telchar models omlx-cluster`.
    pub skipped: Vec<String>,
}

/// What a deployment file says: the heads (rank 0) and every node ranked.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Deployments {
    pub heads: BTreeSet<String>,
    pub nodes: BTreeSet<String>,
}

/// This Mac's cluster files, as read.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Files {
    /// This node's id: the identity file's, else the one id ranked in the
    /// deployment file that isn't a peer.
    pub own: Option<String>,
    pub peers: Vec<Peer>,
    /// `deployments.json`, when there is one.
    pub deployments: Option<Deployments>,
    /// What was skipped or ignored, said by `telchar models omlx-cluster`.
    pub notes: Vec<String>,
}

/// How this Mac's head was found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// A deployment file here names it.
    Deployment,
    /// The user chose or confirmed it (`settings.head`).
    Saved,
    /// It is the only peer and there is no deployment file: probably the
    /// head, but the head of a two-node cluster sees the same before it
    /// has one.
    Probable,
}

/// What this Mac is in a cluster.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Role {
    /// Not in a cluster, and why (no files, a file not the shape expected).
    Outside(String),
    /// The head: the local server is the cluster.
    Head,
    /// A worker whose head is known.
    Worker(Peer, Source),
    /// A worker whose head the user has to choose among its peers.
    Choose(Vec<Peer>),
}

impl Role {
    /// The name of the `omlx-cluster` row: `oMLX cluster (<head>)`, or
    /// `oMLX cluster (choose the head)`. `None` when the row isn't listed.
    pub fn row_name(&self) -> Option<String> {
        match self {
            Role::Worker(p, _) => Some(format!("{NAME} ({})", p.name)),
            Role::Choose(_) => Some(format!("{NAME} (choose the head)")),
            Role::Head | Role::Outside(_) => None,
        }
    }

    /// Whether this Mac is a worker: `oMLX (local)` is hidden there.
    pub fn worker(&self) -> bool {
        matches!(self, Role::Worker(..) | Role::Choose(_))
    }

    /// The head, when known.
    pub fn head(&self) -> Option<&Peer> {
        match self {
            Role::Worker(p, _) => Some(p),
            _ => None,
        }
    }
}

/// The name the `omlx` row has on the head.
pub const HEAD_ROW: &str = "oMLX cluster (this Mac)";

/// The cluster folder: `$OMLX_BASE_PATH/cluster`, else `~/.omlx/cluster`.
pub fn dir() -> PathBuf {
    // This crate's unit tests never read the real files.
    #[cfg(test)]
    {
        crate::paths::default_root().join(".omlx").join("cluster")
    }
    #[cfg(not(test))]
    std::env::var_os("OMLX_BASE_PATH")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            dirs::home_dir()
                .unwrap_or_else(|| PathBuf::from("."))
                .join(".omlx")
        })
        .join("cluster")
}

/// Text from outside (a name, an address) as it may be shown: control and
/// format characters removed, trimmed and capped.
pub fn clean(s: &str, max: usize) -> String {
    let c: String = s
        .chars()
        .filter(|c| !c.is_control() && !crate::unicode::format_char(*c))
        .collect();
    let t = c.trim();
    let mut out: String = t.chars().take(max).collect();
    if t.chars().count() > max {
        out.push('…');
    }
    out
}

/// Whether `s` is a node id of oMLX's shape: a letter or digit, then up to
/// 127 letters, digits, `.`, `_` or `-`. Safe in a file name.
pub fn valid_node_id(s: &str) -> bool {
    let b = s.as_bytes();
    !b.is_empty()
        && b.len() <= 128
        && b[0].is_ascii_alphanumeric()
        && b.iter()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_' | b'-'))
        && s != "."
        && s != ".."
}

/// An address from the files: an IPv4 or IPv6 literal, nothing else (no
/// name, no leading `-`, no spaces, no zone or port).
pub fn parse_addr(s: &str) -> Option<IpAddr> {
    if s.is_empty() || s.len() > 45 || s != s.trim() {
        return None;
    }
    s.parse::<IpAddr>().ok()
}

fn schema_ok(v: &Value, file: &str) -> Result<(), String> {
    match v.get("schema_version") {
        None => Ok(()),
        Some(Value::Number(n)) if n.as_u64() == Some(1) => Ok(()),
        Some(other) => Err(format!(
            "{file} has schema version {}, which this Telchar doesn't read",
            clean(&other.to_string(), 16)
        )),
    }
}

static LOOPBACK_HEADS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Test seam: take loopback head addresses (`127.0.0.1`), which the files
/// of a real cluster never name for another Mac, so tests can stand a fake
/// head up on this machine. Off unless a test turns it on.
#[doc(hidden)]
pub fn accept_loopback_heads_for_tests() {
    LOOPBACK_HEADS.store(true, std::sync::atomic::Ordering::SeqCst);
}

/// Why `ip` can't be a head's address: loopback (this Mac, not the head),
/// unspecified, multicast or broadcast, also as an IPv4-mapped IPv6
/// address. `None` when it can.
pub fn unusable(ip: IpAddr, loopback_ok: bool) -> Option<&'static str> {
    let v4 = match ip {
        IpAddr::V4(v) => Some(v),
        IpAddr::V6(v) => v.to_ipv4_mapped(),
    };
    let loopback = ip.is_loopback() || v4.is_some_and(|v| v.is_loopback());
    if loopback && !loopback_ok {
        return Some("a loopback address, this Mac's own");
    }
    if ip.is_unspecified() || v4.is_some_and(|v| v.is_unspecified()) {
        return Some("an unspecified address");
    }
    if ip.is_multicast() || v4.is_some_and(|v| v.is_multicast() || v.is_broadcast()) {
        return Some("a multicast or broadcast address");
    }
    None
}

/// `devices.json`: `{"schema_version": 1, "devices": [{"node_id",
/// "friendly_name", "http_port", "last_addrs"}, …]}`. The peers, and what
/// was skipped; an error says why the file isn't one.
pub fn parse_devices(bytes: &[u8]) -> Result<(Vec<Peer>, Vec<String>), String> {
    parse_devices_with(
        bytes,
        LOOPBACK_HEADS.load(std::sync::atomic::Ordering::SeqCst),
    )
}

/// [`parse_devices`], taking loopback addresses when `loopback_ok`.
pub fn parse_devices_with(
    bytes: &[u8],
    loopback_ok: bool,
) -> Result<(Vec<Peer>, Vec<String>), String> {
    let v: Value =
        serde_json::from_slice(bytes).map_err(|_| "devices.json is not JSON".to_string())?;
    if !v.is_object() {
        return Err("devices.json is not a JSON object".into());
    }
    schema_ok(&v, "devices.json")?;
    let list = v["devices"]
        .as_array()
        .ok_or_else(|| "devices.json has no devices list".to_string())?;
    let mut notes = Vec::new();
    let mut peers: Vec<Peer> = Vec::new();
    if list.len() > MAX_PEERS {
        notes.push(format!(
            "devices.json lists {} devices; only the first {MAX_PEERS} are read",
            list.len()
        ));
    }
    for d in list.iter().take(MAX_PEERS) {
        let Some(id) = d["node_id"].as_str().filter(|i| valid_node_id(i)) else {
            notes.push("a device in devices.json without a valid node_id was skipped".into());
            continue;
        };
        if peers.iter().any(|p| p.id == id) {
            return Err(format!("devices.json lists node {id} twice"));
        }
        let name = d["friendly_name"]
            .as_str()
            .map(|n| clean(n, MAX_NAME))
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| id.to_string());
        let http_port = match &d["http_port"] {
            Value::Null => DEFAULT_HTTP_PORT,
            p => match p.as_u64().filter(|n| (1..=65535).contains(n)) {
                Some(n) => n as u16,
                None => {
                    notes.push(format!(
                        "{name}: its http_port in devices.json isn't a port; {DEFAULT_HTTP_PORT} is used"
                    ));
                    DEFAULT_HTTP_PORT
                }
            },
        };
        let mut addrs = Vec::new();
        let mut skipped = Vec::new();
        for a in d["last_addrs"]
            .as_array()
            .into_iter()
            .flatten()
            .take(MAX_ADDRS)
        {
            match a.as_str().and_then(parse_addr) {
                Some(ip) if addrs.contains(&ip) => {}
                Some(ip) => match unusable(ip, loopback_ok) {
                    None => addrs.push(ip),
                    Some(why) => {
                        notes.push(format!("{name}: {ip} in last_addrs is skipped ({why})"))
                    }
                },
                None => skipped.push(clean(a.as_str().unwrap_or("(not text)"), 64)),
            }
        }
        peers.push(Peer {
            id: id.to_string(),
            name,
            http_port,
            addrs,
            skipped,
        });
    }
    Ok((peers, notes))
}

/// `deployments.json`: `{"schema_version", "deployments": [{"hosts":
/// [{"node_id"}], "assignments": [{"node_id", "rank"}]}]}`. Each
/// deployment's head is its rank 0 (else its first host).
pub fn parse_deployments(bytes: &[u8]) -> Result<Deployments, String> {
    let v: Value =
        serde_json::from_slice(bytes).map_err(|_| "deployments.json is not JSON".to_string())?;
    if !v.is_object() {
        return Err("deployments.json is not a JSON object".into());
    }
    // oMLX writes schema 2 and reads 1 too.
    match v.get("schema_version").and_then(Value::as_u64) {
        None | Some(1) | Some(2) => {}
        Some(n) => {
            return Err(format!(
                "deployments.json has schema version {n}, which this Telchar doesn't read"
            ))
        }
    }
    let list = v["deployments"]
        .as_array()
        .ok_or_else(|| "deployments.json has no deployments list".to_string())?;
    let mut out = Deployments::default();
    for d in list.iter().take(MAX_PEERS) {
        let ranked: Vec<(u64, &str)> = d["assignments"]
            .as_array()
            .into_iter()
            .flatten()
            .take(MAX_PEERS)
            .filter_map(|a| {
                let id = a["node_id"].as_str().filter(|i| valid_node_id(i))?;
                Some((a["rank"].as_u64()?, id))
            })
            .collect();
        let hosts: Vec<&str> = d["hosts"]
            .as_array()
            .into_iter()
            .flatten()
            .take(MAX_PEERS)
            .filter_map(|h| h["node_id"].as_str().filter(|i| valid_node_id(i)))
            .collect();
        let head = ranked
            .iter()
            .find(|(r, _)| *r == 0)
            .map(|(_, id)| *id)
            .or(hosts.first().copied());
        if let Some(h) = head {
            out.heads.insert(h.to_string());
        }
        out.nodes
            .extend(ranked.iter().map(|(_, id)| id.to_string()));
        out.nodes.extend(hosts.iter().map(|id| id.to_string()));
    }
    Ok(out)
}

/// `identity.json`'s `node_id`.
pub fn parse_identity(bytes: &[u8]) -> Result<String, String> {
    let v: Value =
        serde_json::from_slice(bytes).map_err(|_| "identity.json is not JSON".to_string())?;
    schema_ok(&v, "identity.json")?;
    v["node_id"]
        .as_str()
        .filter(|i| valid_node_id(i))
        .map(str::to_string)
        .ok_or_else(|| "identity.json has no valid node_id".to_string())
}

/// A cluster file's bytes: `Ok(None)` when it isn't there; an error when
/// it isn't a regular file, can't be read or is larger than [`MAX_FILE`].
/// Never follows into a FIFO or device (it would block or never end).
pub fn read_file(path: &Path) -> Result<Option<Vec<u8>>, String> {
    use std::io::Read;
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut o = std::fs::OpenOptions::new();
    o.read(true);
    // Opening never blocks (a FIFO) and never follows a symlink; what was
    // opened is then checked, so nothing can be swapped in between.
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW);
    }
    let f = match o.open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        #[cfg(unix)]
        Err(e) if e.raw_os_error() == Some(libc::ELOOP) => {
            return Err(format!("{name} is a symlink, which isn't read"))
        }
        Err(e) => return Err(format!("{name} can't be read: {e}")),
    };
    let meta = f
        .metadata()
        .map_err(|e| format!("{name} can't be read: {e}"))?;
    if !meta.is_file() {
        return Err(format!("{name} is not a regular file"));
    }
    if meta.len() > MAX_FILE {
        return Err(format!("{name} is larger than {} KiB", MAX_FILE / 1024));
    }
    let mut buf = Vec::new();
    f.take(MAX_FILE + 1)
        .read_to_end(&mut buf)
        .map_err(|e| format!("{name} can't be read: {e}"))?;
    if buf.len() as u64 > MAX_FILE {
        return Err(format!("{name} is larger than {} KiB", MAX_FILE / 1024));
    }
    Ok(Some(buf))
}

/// Read the cluster files in `dir`. An error says why there is no cluster
/// here; a file that only helps (identity, deployments) and can't be read
/// is a note instead.
pub fn read_files(dir: &Path) -> Result<Files, String> {
    let devices = read_file(&dir.join("devices.json"))?.ok_or_else(|| {
        format!(
            "no cluster files here ({} has no devices.json)",
            dir.display()
        )
    })?;
    let (peers, mut notes) = parse_devices(&devices)?;
    let deployments = match read_file(&dir.join("deployments.json")) {
        Ok(Some(b)) => match parse_deployments(&b) {
            Ok(d) => Some(d),
            Err(e) => {
                notes.push(format!("{e}; it is ignored"));
                None
            }
        },
        Ok(None) => None,
        Err(e) => {
            notes.push(format!("{e}; it is ignored"));
            None
        }
    };
    let mut own = match read_file(&dir.join("identity.json")) {
        Ok(Some(b)) => match parse_identity(&b) {
            Ok(id) => Some(id),
            Err(e) => {
                notes.push(format!("{e}; it is ignored"));
                None
            }
        },
        Ok(None) => None,
        Err(e) => {
            notes.push(format!("{e}; it is ignored"));
            None
        }
    };
    if own.is_none() {
        // A node doesn't list itself among its peers.
        if let Some(d) = &deployments {
            let mut not_peers = d
                .nodes
                .iter()
                .filter(|n| !peers.iter().any(|p| &&p.id == n));
            if let (Some(one), None) = (not_peers.next(), not_peers.next()) {
                own = Some(one.clone());
            }
        }
    }
    Ok(Files {
        own,
        peers,
        deployments,
        notes,
    })
}

/// What this Mac is, from its files and the head saved in config.
pub fn role(files: &Files, saved_head: Option<&str>) -> Role {
    if files.peers.is_empty() {
        return Role::Outside("this Mac has no paired peers in its cluster files".into());
    }
    let peer = |id: &str| files.peers.iter().find(|p| p.id == id).cloned();
    if let Some(d) = &files.deployments {
        if d.heads.len() == 1 {
            let h = d.heads.iter().next().unwrap();
            if files.own.as_deref() == Some(h.as_str()) {
                return Role::Head;
            }
            if let Some(p) = peer(h) {
                return Role::Worker(p, Source::Deployment);
            }
        }
    }
    if let Some(p) = saved_head.and_then(peer) {
        return Role::Worker(p, Source::Saved);
    }
    if files.deployments.is_none() && files.peers.len() == 1 {
        return Role::Worker(files.peers[0].clone(), Source::Probable);
    }
    Role::Choose(files.peers.clone())
}

/// The head saved in config (`settings.head`).
pub fn saved_head(config: &crate::config::Config) -> Option<String> {
    config
        .providers
        .get(ID)
        .and_then(|p| p.settings.plugin.head.clone())
        .filter(|h| valid_node_id(h))
}

/// What this Mac is, read now from [`dir`].
pub fn detect(config: &crate::config::Config) -> Role {
    detect_in(config, &dir())
}

/// What this Mac is, from the cluster files in `dir`.
pub fn detect_in(config: &crate::config::Config, dir: &Path) -> Role {
    match read_files(dir) {
        Ok(f) => role(&f, saved_head(config).as_deref()),
        Err(e) => Role::Outside(e),
    }
}

/// Whether the `omlx-cluster` provider is listed: on a worker, or when the
/// user configured it (a `baseURL` by hand, say).
pub fn listed(config: &crate::config::Config, role: &Role) -> bool {
    role.worker() || configured_base(config).is_some()
}

/// A `baseURL` set by hand, which wins over everything here.
pub fn configured_base(config: &crate::config::Config) -> Option<String> {
    config
        .providers
        .get(ID)
        .and_then(|p| p.settings.base_url.clone())
        .filter(|u| !u.is_empty())
}

// ---------------------------------------------------------------------
// The route.

/// How the head is reached.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Via {
    /// At one of its last addresses.
    Direct,
    /// Through a tunnel the user set up (a `LocalForward`).
    UserTunnel,
    /// Through the tunnel Telchar started, whose far end ssh checked.
    OwnTunnel,
}

/// A way to the head that answered `/health` as oMLX.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Route {
    pub head: Peer,
    /// `ip:port` (`[v6]:port`), as confirmed and saved in `vouched`.
    pub at: String,
    pub via: Via,
    /// Telchar's own tunnel, when `via` is [`Via::OwnTunnel`].
    pub tunnel: Option<super::omlx_tunnel::Registration>,
}

impl Route {
    /// Its base URL, `http://<at>/v1`.
    pub fn base(&self) -> String {
        format!("http://{}/v1", self.at)
    }
}

/// `ip:port`, IPv6 in brackets.
pub fn at(ip: IpAddr, port: u16) -> String {
    SocketAddr::new(ip, port).to_string()
}

/// Why no address of the head answered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Blocked {
    /// The head has no address in the files.
    NoAddresses,
    /// Nothing answered as oMLX at its last known addresses.
    NotAnswering,
    /// macOS blocks Telchar from a private address that Apple's `curl`
    /// reaches.
    LocalNetwork,
}

impl Blocked {
    /// What the row says, in plain words.
    pub fn message(&self, head: &Peer) -> String {
        match self {
            Blocked::NoAddresses => format!(
                "the head ({}) has no usable address in this Mac's cluster files; open oMLX here so it records one",
                head.name
            ),
            Blocked::NotAnswering => format!(
                "the head ({}) isn't answering at its last known addresses; is oMLX running there?",
                head.name
            ),
            Blocked::LocalNetwork => "macOS is blocking Telchar from your local network: System Settings → Privacy & Security → Local Network, turn on your terminal app".into(),
        }
    }
}

/// The one address Apple's `curl` tries to tell whether macOS blocks
/// Telchar from the local network: the first private one that was refused
/// as unreachable.
fn curl_candidate(answers: &[(IpAddr, Answer)]) -> Option<IpAddr> {
    answers
        .iter()
        .find(|(ip, a)| *a == Answer::Unreachable && private(*ip))
        .map(|(ip, _)| *ip)
}

/// How one address answered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Answer {
    Omlx,
    /// Something answered, but not as oMLX.
    Other,
    TimedOut,
    /// `EHOSTUNREACH`.
    Unreachable,
    Refused,
}

/// The client for `/health`: no proxy, no redirects, 2 seconds.
fn client() -> reqwest::Client {
    reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(PROBE_TIMEOUT)
        .timeout(PROBE_TIMEOUT)
        .build()
        .unwrap_or_default()
}

/// Whether an error's causes hold `EHOSTUNREACH`.
fn unreachable(e: &(dyn std::error::Error + 'static)) -> bool {
    let mut s: Option<&(dyn std::error::Error + 'static)> = Some(e);
    while let Some(c) = s {
        if let Some(io) = c.downcast_ref::<std::io::Error>() {
            if io.raw_os_error() == Some(libc::EHOSTUNREACH) {
                return true;
            }
        }
        s = c.source();
    }
    false
}

/// Ask `http://<at>/health`, with no key.
async fn health(client: &reqwest::Client, at: &str) -> Answer {
    let url = format!("http://{at}/health");
    let r = match client
        .get(&url)
        .header("accept", "application/json")
        .send()
        .await
    {
        Ok(r) => r,
        Err(e) if e.is_timeout() => return Answer::TimedOut,
        Err(e) if unreachable(&e) => return Answer::Unreachable,
        Err(e) if e.is_connect() => return Answer::Refused,
        Err(_) => return Answer::Other,
    };
    let mut r = r;
    let mut body = Vec::new();
    loop {
        match tokio::time::timeout(PROBE_TIMEOUT, r.chunk()).await {
            Ok(Ok(Some(c))) => {
                if body.len() + c.len() > 64 * 1024 {
                    return Answer::Other;
                }
                body.extend_from_slice(&c);
            }
            Ok(Ok(None)) => break,
            _ => return Answer::Other,
        }
    }
    if super::local::is_omlx_health(&body) {
        Answer::Omlx
    } else {
        Answer::Other
    }
}

/// Whether an address is on a private network (where macOS's Local Network
/// privacy applies).
pub fn private(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v) => {
            let o = v.octets();
            v.is_private() || v.is_link_local() || (o[0] == 100 && (o[1] & 0xc0) == 64)
        }
        IpAddr::V6(v) => {
            let s = v.segments()[0];
            (s & 0xfe00) == 0xfc00 || (s & 0xffc0) == 0xfe80
        }
    }
}

/// Apple's `curl`, asked for `url` with no `.curlrc` (`-q`), no proxy, no
/// key and no other header: whether it got oMLX's `/health`.
pub async fn curl_reaches(curl: &Path, url: &str) -> bool {
    let out = tokio::process::Command::new(curl)
        .args(["-q", "--noproxy", "*", "--max-time", "2", "--", url])
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true)
        .output();
    match tokio::time::timeout(Duration::from_secs(4), out).await {
        Ok(Ok(o)) => o.status.success() && super::local::is_omlx_health(&o.stdout),
        _ => false,
    }
}

/// A `LocalForward` in an ssh config: the local port, and the target's
/// host and port.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Forward {
    pub local_port: u16,
    pub host: String,
    pub port: u16,
}

fn port_of(s: &str) -> Option<u16> {
    (!s.is_empty() && s.len() <= 5 && s.bytes().all(|b| b.is_ascii_digit()))
        .then(|| s.parse::<u16>().ok())
        .flatten()
        .filter(|p| *p > 0)
}

/// `host:port`, `host/port` or `[v6]:port`.
fn host_port(s: &str) -> Option<(String, u16)> {
    if let Some(rest) = s.strip_prefix('[') {
        let (h, p) = rest.split_once("]:")?;
        return Some((h.to_string(), port_of(p)?));
    }
    let (h, p) = s.rsplit_once('/').or_else(|| s.rsplit_once(':'))?;
    (!h.is_empty()).then(|| Some((h.to_string(), port_of(p)?)))?
}

/// The `LocalForward`s of an ssh config's text (any `Host` block) that
/// listen on this machine's loopback. `Include` isn't followed.
pub fn forwards(text: &str) -> Vec<Forward> {
    let mut out = Vec::new();
    for line in text.lines().take(10_000) {
        let line = line.trim();
        let mut parts = line
            .split(|c: char| c.is_whitespace() || c == '=')
            .filter(|p| !p.is_empty());
        if !parts
            .next()
            .is_some_and(|k| k.eq_ignore_ascii_case("localforward"))
        {
            continue;
        }
        let (Some(listen), Some(target)) = (parts.next(), parts.next()) else {
            continue;
        };
        // [bind:]port, the bind on this machine's loopback or every address.
        let local = match listen.rsplit_once(':') {
            None => port_of(listen),
            Some((bind, p)) => {
                let bind = bind.trim_start_matches('[').trim_end_matches(']');
                matches!(bind, "" | "localhost" | "127.0.0.1" | "*" | "0.0.0.0")
                    .then(|| port_of(p))
                    .flatten()
            }
        };
        let (Some(local_port), Some((host, port))) = (local, host_port(target)) else {
            continue;
        };
        out.push(Forward {
            local_port,
            host,
            port,
        });
        if out.len() >= 64 {
            break;
        }
    }
    out
}

/// The forwards that go to `head`: to one of its addresses or its name, at
/// its `http_port`.
pub fn forwards_to<'a>(fw: &'a [Forward], head: &Peer) -> Vec<&'a Forward> {
    fw.iter()
        .filter(|f| f.port == head.http_port)
        .filter(|f| {
            f.host
                .parse::<IpAddr>()
                .is_ok_and(|ip| head.addrs.contains(&ip))
                || f.host.eq_ignore_ascii_case(&head.name)
                || f.host
                    .strip_suffix(".local")
                    .is_some_and(|h| h.eq_ignore_ascii_case(&head.name))
        })
        .collect()
}

/// Where the route search looks besides the network.
#[derive(Debug, Clone)]
pub struct Places {
    /// The cluster folder.
    pub cluster: PathBuf,
    /// The user's ssh config (`~/.ssh/config`), if any.
    pub ssh_config: Option<PathBuf>,
    /// Telchar's state folder (the tunnel registrations).
    pub state: PathBuf,
    /// Apple's `curl`, for telling Local Network privacy apart.
    pub curl: Option<PathBuf>,
    /// Apple's `ssh`, for Telchar's own tunnel.
    pub ssh: Option<PathBuf>,
}

impl Places {
    /// This user's.
    pub fn real() -> Places {
        // This crate's unit tests never read the user's ssh config or run
        // ssh or curl.
        #[cfg(test)]
        {
            Places {
                cluster: dir(),
                ssh_config: None,
                state: crate::paths::state_dir(),
                curl: None,
                ssh: None,
            }
        }
        #[cfg(not(test))]
        {
            let home = dirs::home_dir();
            let apple = |p: &str| {
                let p = PathBuf::from(p);
                (cfg!(target_os = "macos") && p.is_file()).then_some(p)
            };
            Places {
                cluster: dir(),
                ssh_config: home.map(|h| h.join(".ssh").join("config")),
                state: crate::paths::state_dir(),
                curl: apple("/usr/bin/curl"),
                ssh: apple("/usr/bin/ssh"),
            }
        }
    }
}

/// Find a route to `head`: its last addresses at its `http_port`, all at
/// once, the first to answer `/health` as oMLX; then a `LocalForward` to it
/// in `ssh_config`. Nothing is sent but `GET /health` without a key.
pub async fn find(head: &Peer, places: &Places) -> Result<Route, Blocked> {
    use futures_util::stream::{FuturesUnordered, StreamExt};
    let client = client();
    let mut asks: FuturesUnordered<_> = head
        .addrs
        .iter()
        .map(|ip| {
            let (client, ip) = (client.clone(), *ip);
            let at = at(ip, head.http_port);
            async move { (ip, at.clone(), health(&client, &at).await) }
        })
        .collect();
    let mut answers = Vec::new();
    while let Some((ip, at, a)) = asks.next().await {
        if a == Answer::Omlx {
            return Ok(Route {
                head: head.clone(),
                at,
                via: Via::Direct,
                tunnel: None,
            });
        }
        answers.push((ip, a));
    }
    if let Some(text) = places
        .ssh_config
        .as_deref()
        .and_then(|p| read_file(p).ok().flatten())
    {
        let fw = forwards(&String::from_utf8_lossy(&text));
        for f in forwards_to(&fw, head) {
            let at = at(IpAddr::from([127, 0, 0, 1]), f.local_port);
            if health(&client, &at).await == Answer::Omlx {
                return Ok(Route {
                    head: head.clone(),
                    at,
                    via: Via::UserTunnel,
                    tunnel: None,
                });
            }
        }
    }
    if head.addrs.is_empty() {
        return Err(Blocked::NoAddresses);
    }
    // Only the first private address macOS refused is tried with curl
    // (bounded by its own time cap): one is enough to tell.
    if let Some(curl) = &places.curl {
        if let Some(ip) = curl_candidate(&answers) {
            let url = format!("http://{}/health", at(ip, head.http_port));
            if curl_reaches(curl, &url).await {
                return Err(Blocked::LocalNetwork);
            }
        }
    }
    Err(Blocked::NotAnswering)
}

// ---------------------------------------------------------------------
// Vouching, and the route in use.

/// The addresses the user confirmed (`settings.vouched`).
pub fn vouched_list(config: &crate::config::Config) -> Vec<String> {
    config
        .providers
        .get(ID)
        .map(|p| p.settings.plugin.vouched.clone())
        .unwrap_or_default()
}

/// Whether the key may go to `route` without asking: Telchar's own tunnel,
/// or an address the user confirmed.
pub fn vouched(config: &crate::config::Config, route: &Route) -> bool {
    match route.via {
        Via::OwnTunnel => route.tunnel.is_some(),
        _ => vouched_list(config).iter().any(|v| v == &route.at),
    }
}

/// What the confirmation asks.
pub fn confirm_text(route: &Route, source: Source) -> String {
    let mut s = format!(
        "Send the cluster's key to {} (the head, {})?",
        route.at, route.head.name
    );
    if route.via == Via::UserTunnel {
        s.push_str(" It's your ssh tunnel to the head.");
    }
    if source == Source::Probable {
        s.push_str(&format!(
            " Telchar thinks {} is the head; this Mac has no deployment file.",
            route.head.name
        ));
    }
    s
}

/// What the tunnel offer asks.
pub fn tunnel_text(head: &Peer) -> String {
    let ip = head
        .addrs
        .first()
        .map(|a| a.to_string())
        .unwrap_or_default();
    format!(
        "Start an ssh tunnel to the head ({}, {ip})? Telchar runs /usr/bin/ssh, which checks the head's host key; it stops when Telchar quits.",
        head.name
    )
}

#[derive(Debug, Clone)]
struct Current {
    base: String,
    /// Telchar's own tunnel it goes through, checked before each use.
    tunnel: Option<super::omlx_tunnel::Registration>,
}

static CURRENT: std::sync::Mutex<Option<Current>> = std::sync::Mutex::new(None);

/// The base URL of the route in use, if one was found this run. It is
/// always vouched for: [`use_route`] takes no other.
pub fn current_base() -> Option<String> {
    CURRENT
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .map(|c| c.base.clone())
}

/// A route that isn't vouched for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotVouched(pub Box<Route>);

/// Use `route` from now on, if the user vouched for it; else nothing
/// changes and the key isn't sent there.
pub fn use_route(config: &crate::config::Config, route: &Route) -> Result<String, NotVouched> {
    if !vouched(config, route) {
        return Err(NotVouched(Box::new(route.clone())));
    }
    let base = route.base();
    *CURRENT.lock().unwrap_or_else(|e| e.into_inner()) = Some(Current {
        base: base.clone(),
        tunnel: route.tunnel.clone(),
    });
    Ok(base)
}

/// Whether the route in use may still carry the key: through Telchar's own
/// tunnel, only while its ssh runs as started and alone listens on its
/// port. One that may not is forgotten (the next use finds a route again).
/// So is one whose check couldn't tell (lsof failed or was too slow): the
/// route in use is also read unchecked (the provider's base URL, the key
/// sent unprompted), so it can't stay while it isn't known good. Its ssh
/// keeps running, and the next search reuses it once a check answers.
pub fn check_current() -> bool {
    let tunnel = {
        let c = CURRENT.lock().unwrap_or_else(|e| e.into_inner());
        match c.as_ref() {
            None => return false,
            Some(c) => c.tunnel.clone(),
        }
    };
    match tunnel {
        None => true,
        Some(reg) if super::omlx_tunnel::still_good(&reg) => true,
        Some(_) => {
            forget_route();
            false
        }
    }
}

/// Forget the route in use (it failed, or the head changed).
pub fn forget_route() {
    *CURRENT.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

/// `address` added to `config`'s vouched list in memory (the global
/// config's is saved by [`save_vouched`]).
pub fn vouch_in_memory(config: &mut crate::config::Config, address: &str) {
    let v = &mut config
        .providers
        .entry(ID.to_string())
        .or_default()
        .settings
        .plugin
        .vouched;
    if !v.iter().any(|a| a == address) {
        v.push(address.to_string());
    }
    let excess = v.len().saturating_sub(MAX_VOUCHED);
    v.drain(..excess);
}

/// Save `address` as vouched in the global config file in `dir`: under a
/// lock, the list in the file now (another Telchar may have added to it)
/// with `address` added. The file written.
pub fn save_vouched(dir: &Path, address: &str) -> anyhow::Result<PathBuf> {
    crate::paths::owned_private_dir(dir)?;
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join(".omlx-cluster.lock"))?;
    #[cfg(unix)]
    {
        use std::os::fd::AsRawFd;
        // SAFETY: flock on a descriptor this function owns; released
        // when it is closed.
        if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX) } != 0 {
            anyhow::bail!("can't lock {}", dir.display());
        }
    }
    let file = crate::remote::settings::global_files(dir)
        .into_iter()
        .next();
    let now: Vec<String> = file
        .and_then(|f| std::fs::read_to_string(f).ok())
        .and_then(|t| serde_json::from_str::<Value>(&crate::config::strip_jsonc(&t)).ok())
        .and_then(|v| {
            v["providers"][ID]["settings"]["vouched"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|x| x.as_str().map(str::to_string))
                        .collect()
                })
        })
        .unwrap_or_default();
    let mut c = crate::config::Config::default();
    for a in &now {
        vouch_in_memory(&mut c, a);
    }
    vouch_in_memory(&mut c, address);
    let r = super::local::save_setting(dir, ID, &["vouched"], serde_json::json!(vouched_list(&c)));
    drop(lock);
    r
}

/// Save the head's node id (`settings.head`) in the global config in `dir`.
pub fn save_head(dir: &Path, id: &str) -> anyhow::Result<PathBuf> {
    anyhow::ensure!(valid_node_id(id), "{id:?} is not a node id");
    super::local::save_setting(dir, ID, &["head"], serde_json::json!(id))
}

/// Save the yes to Telchar's own tunnel (`settings.tunnel: true`).
pub fn save_tunnel(dir: &Path) -> anyhow::Result<PathBuf> {
    super::local::save_setting(dir, ID, &["tunnel"], serde_json::json!(true))
}

/// Whether the user said yes to Telchar's own tunnel.
pub fn tunnel_allowed(config: &crate::config::Config) -> bool {
    config
        .providers
        .get(ID)
        .and_then(|p| p.settings.plugin.tunnel)
        .unwrap_or(false)
}

/// What [`prepare`] found when it couldn't use a route on its own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Needs {
    /// This Mac isn't a worker of a cluster: why.
    NoCluster(String),
    /// The user has to choose the head among these peers.
    ChooseHead(Vec<Peer>),
    /// A route was found at an address the user hasn't confirmed.
    Confirm(Box<Route>, Source),
    /// Nothing answered; Telchar's own tunnel may be offered.
    Blocked(Box<Peer>, Blocked),
    /// Telchar's own tunnel didn't start: why.
    Tunnel(Box<Peer>, String),
}

impl Needs {
    /// What it says to someone who can't answer a question here
    /// (`telchar run`, `telchar models omlx-cluster`).
    pub fn message(&self) -> String {
        match self {
            Needs::NoCluster(why) => format!("{NAME}: {why}"),
            Needs::ChooseHead(_) => format!(
                "{NAME}: this Mac's cluster files don't say which peer is the head: choose it in /provider"
            ),
            Needs::Confirm(r, _) => format!(
                "{NAME}: the head ({}) answers at {}, which you haven't confirmed yet, so its key wasn't sent there: choose {NAME} in /provider to confirm it",
                r.head.name, r.at
            ),
            Needs::Blocked(head, b) => format!("{NAME}: {}", b.message(head)),
            Needs::Tunnel(_, why) => format!("{NAME}: {why}"),
        }
    }
}

/// Find the head and a route to it, and use the route when the key may go
/// there without asking: a confirmed address, or Telchar's own tunnel when
/// the user said yes to it before. Otherwise what's needed. A `baseURL` set
/// by hand wins: nothing is looked for.
pub async fn prepare(
    config: &crate::config::Config,
    places: &Places,
) -> Result<Option<Route>, Needs> {
    if configured_base(config).is_some() {
        return Ok(None);
    }
    let (head, source) =
        match detect_in(config, &places.cluster) {
            Role::Worker(p, s) => (p, s),
            Role::Choose(peers) => return Err(Needs::ChooseHead(peers)),
            Role::Outside(why) => return Err(Needs::NoCluster(why)),
            Role::Head => return Err(Needs::NoCluster(
                "this Mac is the cluster's head: use oMLX cluster (this Mac), the omlx provider"
                    .into(),
            )),
        };
    route_to(config, places, head, source).await.map(Some)
}

/// [`prepare`] for a known head.
pub async fn route_to(
    config: &crate::config::Config,
    places: &Places,
    head: Peer,
    source: Source,
) -> Result<Route, Needs> {
    match find(&head, places).await {
        Ok(r) => match use_route(config, &r) {
            Ok(_) => Ok(r),
            Err(NotVouched(r)) => Err(Needs::Confirm(r, source)),
        },
        Err(b) if tunnel_allowed(config) => match own_tunnel(config, places, &head).await {
            Ok(r) => Ok(r),
            Err(why) => {
                let m = format!("{}; {why}", b.message(&head));
                Err(Needs::Tunnel(Box::new(head), m))
            }
        },
        Err(b) => Err(Needs::Blocked(Box::new(head), b)),
    }
}

/// Start (or reuse) Telchar's own tunnel to `head` and use it.
pub async fn own_tunnel(
    config: &crate::config::Config,
    places: &Places,
    head: &Peer,
) -> Result<Route, String> {
    let ssh = places
        .ssh
        .clone()
        .ok_or_else(|| "Telchar's own tunnel needs Apple's ssh (/usr/bin/ssh)".to_string())?;
    let ip = *head
        .addrs
        .first()
        .ok_or_else(|| format!("the head ({}) has no address to tunnel to", head.name))?;
    let reg = super::omlx_tunnel::ensure(&ssh, &places.state, head, ip).await?;
    let r = Route {
        head: head.clone(),
        at: at(IpAddr::from([127, 0, 0, 1]), reg.local_port),
        via: Via::OwnTunnel,
        tunnel: Some(reg),
    };
    use_route(config, &r).map_err(|_| "the tunnel can't be used".to_string())?;
    Ok(r)
}

/// When a turn's request to the head fails to connect: find the route
/// again, once, without asking. The new base URL, or why there is none.
/// It never falls back to this Mac's own server.
pub async fn reroute(config: &crate::config::Config) -> Result<String, String> {
    forget_route();
    super::omlx_tunnel::prune();
    match prepare(config, &Places::real()).await {
        Ok(Some(r)) => Ok(r.base()),
        Ok(None) => configured_base(config).ok_or_else(|| format!("{NAME} has no address")),
        Err(n) => Err(n.message()),
    }
}

static DOUBTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Whether a 507 cast doubt on a head no deployment file named: choosing
/// the cluster in `/provider` then lists the peers again.
pub fn head_doubted() -> bool {
    DOUBTED.load(std::sync::atomic::Ordering::SeqCst)
}

/// The peers to offer again after a 507 cast doubt on the head, when no
/// deployment file named it and there is another to choose; `None` to go
/// on with the head as found.
pub fn rechoose(config: &crate::config::Config) -> Option<Vec<Peer>> {
    rechoose_in(config, &dir())
}

/// [`rechoose`], from the cluster files in `dir`.
pub fn rechoose_in(config: &crate::config::Config, dir: &Path) -> Option<Vec<Peer>> {
    if !head_doubted() {
        return None;
    }
    let f = read_files(dir).ok()?;
    match role(&f, saved_head(config).as_deref()) {
        Role::Worker(_, s) if s != Source::Deployment && f.peers.len() > 1 => Some(f.peers),
        _ => None,
    }
}

/// The head was chosen again.
pub fn clear_doubt() {
    DOUBTED.store(false, std::sync::atomic::Ordering::SeqCst);
}

/// A 507 from the head: when no deployment file named it, it may not be
/// the head. The sentence to add, if any. Nothing saved is erased (a head
/// the user chose stays chosen); choosing the cluster in `/provider` next
/// offers the peers again.
pub fn on_insufficient_storage(config: &crate::config::Config) -> Option<String> {
    let Role::Worker(p, source) = detect(config) else {
        return None;
    };
    if source == Source::Deployment {
        return None;
    }
    DOUBTED.store(true, std::sync::atomic::Ordering::SeqCst);
    Some(format!(
        "{} may not be the head: choose again (choose {NAME} in /provider)",
        p.name
    ))
}

/// What `telchar models omlx-cluster` says about the files, on stderr.
pub fn describe(config: &crate::config::Config, dir: &Path) -> Vec<String> {
    let files = match read_files(dir) {
        Ok(f) => f,
        Err(e) => return vec![format!("no cluster: {e}")],
    };
    let mut out = files.notes.clone();
    for p in &files.peers {
        for s in &p.skipped {
            out.push(format!(
                "{}: skipped {s:?} in last_addrs (not an IP address)",
                p.name
            ));
        }
    }
    out.push(match role(&files, saved_head(config).as_deref()) {
        Role::Head => "this Mac is the head".into(),
        Role::Worker(p, Source::Deployment) => {
            format!("the head is {} (from the deployment file)", p.name)
        }
        Role::Worker(p, Source::Saved) => format!("the head is {} (as you chose)", p.name),
        Role::Worker(p, Source::Probable) => format!(
            "the head is probably {} (the only peer; this Mac has no deployment file)",
            p.name
        ),
        Role::Choose(_) => "the head isn't known: choose it in /provider".into(),
        Role::Outside(why) => format!("no cluster: {why}"),
    });
    out
}

#[cfg(test)]
#[path = "omlx_cluster_tests.rs"]
pub(crate) mod tests;
