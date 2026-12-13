//! The ssh tunnel Telchar starts to an oMLX cluster's head (D122, option
//! B), after the user said yes to it: Apple's `ssh`, no shell, forwarding a
//! free port on this Mac's `127.0.0.1` to the head's oMLX on its own
//! loopback, with the head's host key checked (`StrictHostKeyChecking=yes`).
//!
//! - **One tunnel per head, shared** by every Telchar of the user's: a
//!   registration (`<state>/omlx/tunnel-<head id>.json`, 0600: the ssh
//!   pid and start time, the local port, the owning Telchar's pid and start
//!   time), written under a lock. Another Telchar reuses a registered
//!   tunnel that is alive and answers `/health`.
//! - **It dies with its owner:** ssh runs in its own process group,
//!   stopped by [`stop_owned`] when Telchar exits.
//! - **Orphans are stopped** ([`clean_orphans`]): a registration whose
//!   owner is gone has its ssh stopped, only after its start time and
//!   command line still match, so a reused pid is never killed.

use serde::{Deserialize, Serialize};
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::time::Duration;

use super::omlx_cluster::{self, Peer};

/// How long ssh gets to open the tunnel (this crate's tests wait less).
pub const START_TIMEOUT: Duration = Duration::from_secs(if cfg!(test) { 3 } else { 20 });

/// ssh's arguments (after the program): a forward of `127.0.0.1:<local>`
/// to the head's `127.0.0.1:<http_port>`, the address after `--`.
pub fn command(ip: IpAddr, http_port: u16, local_port: u16) -> Vec<String> {
    let mut a: Vec<String> = ["-N"].iter().map(|s| s.to_string()).collect();
    for o in [
        "BatchMode=yes",
        "ExitOnForwardFailure=yes",
        "StrictHostKeyChecking=yes",
        "ControlMaster=no",
        "ControlPath=none",
        "ServerAliveInterval=15",
        "ServerAliveCountMax=3",
    ] {
        a.push("-o".into());
        a.push(o.into());
    }
    a.push("-L".into());
    a.push(forward_spec(local_port, http_port));
    a.push("--".into());
    a.push(ip.to_string());
    a
}

fn forward_spec(local_port: u16, http_port: u16) -> String {
    format!("127.0.0.1:{local_port}:127.0.0.1:{http_port}")
}

/// A tunnel, as registered.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Registration {
    pub ssh_pid: u32,
    pub ssh_start: i64,
    pub local_port: u16,
    pub http_port: u16,
    pub owner_pid: u32,
    pub owner_start: i64,
}

/// The folder of the registrations.
pub fn folder(state: &Path) -> PathBuf {
    state.join("omlx")
}

/// The registration of `head`'s tunnel (its id has oMLX's shape, so it is
/// safe in a file name).
pub fn registration_path(state: &Path, head: &str) -> Option<PathBuf> {
    omlx_cluster::valid_node_id(head).then(|| folder(state).join(format!("tunnel-{head}.json")))
}

/// Whether process `pid` exists.
fn exists(pid: u32) -> bool {
    if pid <= 1 || pid > i32::MAX as u32 {
        return false;
    }
    #[cfg(unix)]
    {
        // SAFETY: signal 0 only checks for the process.
        let r = unsafe { libc::kill(pid as i32, 0) };
        r == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
    }
    #[cfg(not(unix))]
    {
        false
    }
}

/// Whether `pid` runs and started at `start`. A start time that wasn't
/// recorded or can't be read now doesn't match: a reused pid is never
/// taken for the process registered.
fn alive(pid: u32, start: i64) -> bool {
    start != 0 && exists(pid) && crate::claude_agents::start_time(pid).is_some_and(|s| s == start)
}

/// Process `pid`'s command line, from `ps`.
fn command_line(pid: u32) -> Option<String> {
    let o = std::process::Command::new("/bin/ps")
        .args(["-o", "command=", "-p", &pid.to_string()])
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    o.status
        .success()
        .then(|| String::from_utf8_lossy(&o.stdout).trim().to_string())
}

/// Whether `reg`'s ssh still runs as the tunnel it registered: same pid,
/// same start time, and a command line that is ssh forwarding its port.
pub fn ssh_matches(reg: &Registration) -> bool {
    if !alive(reg.ssh_pid, reg.ssh_start) {
        return false;
    }
    command_line(reg.ssh_pid).is_some_and(|c| {
        c.contains("ssh") && c.contains(&forward_spec(reg.local_port, reg.http_port))
    })
}

/// Stop process group `pid` (ssh leads its own).
fn stop_group(pid: u32) {
    #[cfg(unix)]
    if pid > 1 && pid <= i32::MAX as u32 {
        // SAFETY: a signal to a process group Telchar started.
        unsafe { libc::killpg(pid as i32, libc::SIGTERM) };
    }
}

fn read_registration(path: &Path) -> Option<Registration> {
    let b = omlx_cluster::read_file(path).ok()??;
    serde_json::from_slice(&b).ok()
}

/// How long one `lsof` gets before it counts as "couldn't tell" (it is
/// stopped then). Seconds even on a busy Mac; it never waits unbounded.
pub const LSOF_TIMEOUT: Duration = Duration::from_secs(5);

/// The pause before the one retry of an `lsof` that couldn't tell.
const LSOF_RETRY_AFTER: Duration = Duration::from_millis(200);

/// What listens on `127.0.0.1:<port>`, as `lsof` says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Listener {
    /// The process asked about, and no other.
    Is,
    /// Nothing, or another process (also): these pids. Never retried
    /// into a yes.
    Other(Vec<u32>),
    /// `lsof` couldn't tell (missing, failed, too slow, unreadable): why.
    Unknown(String),
}

#[cfg(test)]
thread_local! {
    /// This thread's `lsof` and its timeout, for this crate's tests.
    static TEST_LSOF: std::cell::RefCell<Option<(PathBuf, Duration)>> =
        const { std::cell::RefCell::new(None) };
}

/// Run `lsof` as `path`, with `timeout`, on this thread until `None`
/// (this crate's tests).
#[cfg(test)]
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(crate) fn test_lsof(fake: Option<(PathBuf, Duration)>) {
    TEST_LSOF.with(|t| *t.borrow_mut() = fake);
}

/// `lsof`, where the system keeps it, and how long it gets.
fn lsof() -> Option<(PathBuf, Duration)> {
    #[cfg(test)]
    if let Some(f) = TEST_LSOF.with(|t| t.borrow().clone()) {
        return Some(f);
    }
    ["/usr/sbin/lsof", "/usr/bin/lsof"]
        .into_iter()
        .map(PathBuf::from)
        .find(|p| p.is_file())
        .map(|p| (p, LSOF_TIMEOUT))
}

/// Whether what listens on `127.0.0.1:<port>` is process `pid` and
/// nothing else. Only a [`Listener::Is`] is yes: the key never goes to a
/// port whose listener isn't known to be the tunnel.
pub fn listener_is(port: u16, pid: u32) -> bool {
    listener(port, pid) == Listener::Is
}

/// What listens on `127.0.0.1:<port>`, asked of `lsof`; asked once more
/// when it couldn't tell (a slow or failing `lsof` on a busy Mac), never
/// when it named another process or can't be run at all.
pub fn listener(port: u16, pid: u32) -> Listener {
    listener_until(port, pid, None)
}

/// [`listener`], done by `deadline` if there is one: no `lsof` runs past
/// it.
pub(crate) fn listener_until(
    port: u16,
    pid: u32,
    deadline: Option<std::time::Instant>,
) -> Listener {
    let left = || deadline.map(|d| d.saturating_duration_since(std::time::Instant::now()));
    match ask_lsof(port, pid, left()) {
        Asked::Again(_) if left().is_none_or(|l| l > LSOF_RETRY_AFTER) => {
            std::thread::sleep(LSOF_RETRY_AFTER);
            ask_lsof(port, pid, left()).into()
        }
        a => a.into(),
    }
}

/// One `lsof`'s answer.
enum Asked {
    Known(Listener),
    /// It couldn't tell, and another may (it was slow, or failed).
    Again(String),
    /// It couldn't tell, and another can't (it can't be run).
    Never(String),
}

impl From<Asked> for Listener {
    fn from(a: Asked) -> Listener {
        match a {
            Asked::Known(l) => l,
            Asked::Again(w) | Asked::Never(w) => Listener::Unknown(w),
        }
    }
}

/// The most of `lsof`'s output read; more couldn't tell.
const LSOF_OUTPUT_CAP: usize = 64 * 1024;

/// One `lsof`, given its timeout or `left`, whichever is shorter, and
/// stopped (its whole process group) when it outlives that.
fn ask_lsof(port: u16, pid: u32, left: Option<Duration>) -> Asked {
    let Some((lsof, timeout)) = lsof() else {
        return Asked::Never("no lsof".into());
    };
    let timeout = left.map_or(timeout, |l| l.min(timeout));
    if timeout.is_zero() {
        return Asked::Never("no time left to run lsof".into());
    }
    let mut cmd = std::process::Command::new(&lsof);
    cmd.args([
        "-nP",
        "-t",
        &format!("-iTCP@127.0.0.1:{port}"),
        "-sTCP:LISTEN",
    ])
    .stdin(std::process::Stdio::null())
    .stdout(std::process::Stdio::piped())
    .stderr(std::process::Stdio::piped());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => return Asked::Never(format!("can't run lsof: {e}")),
    };
    // Read as it writes, so a long answer can't block it: up to the cap,
    // and whether there was more (the rest is read and dropped).
    let reader = |r: Option<Box<dyn std::io::Read + Send>>| {
        std::thread::spawn(move || {
            use std::io::Read;
            let mut buf = Vec::new();
            let mut more = false;
            if let Some(mut r) = r {
                let _ = (&mut r)
                    .take(LSOF_OUTPUT_CAP as u64 + 1)
                    .read_to_end(&mut buf);
                if buf.len() > LSOF_OUTPUT_CAP {
                    more = true;
                    buf.truncate(LSOF_OUTPUT_CAP);
                    let _ = std::io::copy(&mut r, &mut std::io::sink());
                }
            }
            (buf, more)
        })
    };
    let out = reader(child.stdout.take().map(|s| Box::new(s) as _));
    let err = reader(child.stderr.take().map(|s| Box::new(s) as _));
    let deadline = std::time::Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break s,
            Ok(None) if std::time::Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(10));
            }
            Ok(None) => {
                #[cfg(unix)]
                // SAFETY: the process group of the lsof this function
                // started, which still runs unreaped.
                unsafe {
                    libc::killpg(child.id() as i32, libc::SIGKILL)
                };
                let _ = child.kill();
                let _ = child.wait();
                return Asked::Again(format!("lsof took over {} ms", timeout.as_millis()));
            }
            // Its state can't be read: nothing is signalled.
            Err(e) => return Asked::Again(format!("lsof's state can't be read: {e}")),
        }
    };
    let (out, more) = out.join().unwrap_or_default();
    let (err, _) = err.join().unwrap_or_default();
    if more {
        return Asked::Again(format!("lsof printed over {LSOF_OUTPUT_CAP} bytes"));
    }
    match read_lsof(status.code(), &out, &err, pid) {
        Listener::Unknown(w) => Asked::Again(w),
        l => Asked::Known(l),
    }
}

/// What `lsof -t`'s exit code, output and error output say about `pid`.
/// The pids it printed are its answer even when it exits non-zero over
/// something else; with none, only a plain "no match" (exit 1, nothing on
/// stderr) means nothing listens. A kill, an unreadable line or an error
/// couldn't tell.
fn read_lsof(code: Option<i32>, out: &[u8], err: &[u8], pid: u32) -> Listener {
    let Some(code) = code else {
        return Listener::Unknown("lsof was killed".into());
    };
    let mut pids = Vec::new();
    for l in String::from_utf8_lossy(out).lines() {
        let l = l.trim();
        if l.is_empty() {
            continue;
        }
        match l.parse::<u32>() {
            Ok(p) => pids.push(p),
            Err(_) => {
                return Listener::Unknown(format!("lsof printed {:?}", omlx_cluster::clean(l, 80)))
            }
        }
    }
    if !pids.is_empty() {
        return if pids.iter().all(|p| *p == pid) {
            Listener::Is
        } else {
            pids.sort_unstable();
            pids.dedup();
            Listener::Other(pids)
        };
    }
    let err = String::from_utf8_lossy(err);
    let err = err.trim();
    if code == 1 && err.is_empty() {
        return Listener::Other(Vec::new());
    }
    Listener::Unknown(format!(
        "lsof exited {code}: {}",
        omlx_cluster::clean(err.lines().next().unwrap_or(""), 120)
    ))
}

/// A tunnel this process started: ssh, kept unreaped so its pid can't be
/// reused while it is here, and its registration.
struct Owned {
    child: tokio::process::Child,
    reg: Registration,
    path: PathBuf,
}

/// The tunnels this process started.
static OWNED: std::sync::Mutex<Vec<Owned>> = std::sync::Mutex::new(Vec::new());

/// Whether ssh `o` still runs (it hasn't been reaped, so its pid is still
/// its own).
fn running(o: &mut Owned) -> bool {
    matches!(o.child.try_wait(), Ok(None))
}

/// Forget the tunnels this process started whose ssh has exited, and
/// remove their registrations.
pub fn prune() {
    let mut owned = OWNED.lock().unwrap_or_else(|e| e.into_inner());
    owned.retain_mut(|o| {
        let keep = running(o);
        if !keep && read_registration(&o.path).is_some_and(|r| r == o.reg) {
            let _ = std::fs::remove_file(&o.path);
        }
        keep
    });
}

/// Stop the tunnel `bad` if this process started it, forget it, and
/// remove its registration if it is still the one at its path. Only a
/// tunnel known to be bad is retired (its listener is another process, it
/// stopped answering, or it forwards to a port the head no longer uses):
/// one that merely couldn't be checked may be carrying a turn.
fn retire(bad: &Registration, path: &Path) {
    let mut owned = OWNED.lock().unwrap_or_else(|e| e.into_inner());
    owned.retain_mut(|o| {
        if o.reg != *bad {
            return true;
        }
        if running(o) {
            stop_group(o.reg.ssh_pid);
            // Dropped below: tokio's orphan reaper waits for it.
            let _ = o.child.start_kill();
        }
        false
    });
    drop(owned);
    if read_registration(path).is_some_and(|r| r == *bad) {
        let _ = std::fs::remove_file(path);
    }
}

/// Stop the tunnels this process started and remove their registrations
/// (Telchar is exiting). Only an ssh still running as started is stopped:
/// one that exited may have had its pid reused.
pub fn stop_owned() {
    let owned = std::mem::take(&mut *OWNED.lock().unwrap_or_else(|e| e.into_inner()));
    for mut o in owned {
        if running(&mut o) || ssh_matches(&o.reg) {
            stop_group(o.reg.ssh_pid);
        }
        if read_registration(&o.path).is_some_and(|r| r == o.reg) {
            let _ = std::fs::remove_file(&o.path);
        }
    }
}

/// Whether the tunnel `reg` describes may still carry the key: its ssh
/// runs as registered (this process's own, unreaped, or one that still
/// matches), and it alone listens on its port.
pub fn still_good(reg: &Registration) -> bool {
    let mine = {
        let mut owned = OWNED.lock().unwrap_or_else(|e| e.into_inner());
        owned.iter_mut().find(|o| o.reg == *reg).map(running)
    };
    let alive = match mine {
        Some(r) => r,
        None => ssh_matches(reg),
    };
    alive && listener_is(reg.local_port, reg.ssh_pid)
}

/// Stop the tunnels whose owner is gone (it crashed) and remove their
/// registrations. A registration of a live owner is left alone.
pub fn clean_orphans(state: &Path) {
    let Ok(entries) = std::fs::read_dir(folder(state)) else {
        return;
    };
    for e in entries.flatten().take(256) {
        let path = e.path();
        let name = e.file_name().to_string_lossy().into_owned();
        if !(name.starts_with("tunnel-") && name.ends_with(".json")) {
            continue;
        }
        let Some(reg) = read_registration(&path) else {
            continue;
        };
        if alive(reg.owner_pid, reg.owner_start) {
            continue;
        }
        if ssh_matches(&reg) {
            stop_group(reg.ssh_pid);
        }
        let _ = std::fs::remove_file(&path);
    }
}

/// Holds the registration lock until dropped.
struct Lock(#[allow(dead_code)] std::fs::File);

fn lock(path: &Path) -> Result<Lock, String> {
    let f = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path)
        .map_err(|e| format!("can't open {}: {e}", path.display()))?;
    let _ = crate::paths::tighten(path);
    #[cfg(unix)]
    {
        use std::os::fd::AsRawFd;
        // SAFETY: flock on a descriptor this function owns.
        if unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX) } != 0 {
            return Err(format!("can't lock {}", path.display()));
        }
    }
    Ok(Lock(f))
}

/// A free port on `127.0.0.1`.
pub(crate) fn free_port() -> Result<u16, String> {
    std::net::TcpListener::bind("127.0.0.1:0")
        .and_then(|l| l.local_addr())
        .map(|a| a.port())
        .map_err(|e| format!("no free port on 127.0.0.1: {e}"))
}

/// Whether the tunnel at `port` answers `/health` as oMLX.
pub(crate) async fn answers(port: u16) -> bool {
    let c = reqwest::Client::builder()
        .no_proxy()
        .timeout(omlx_cluster::PROBE_TIMEOUT)
        .build()
        .unwrap_or_default();
    match c
        .get(format!("http://127.0.0.1:{port}/health"))
        .send()
        .await
    {
        Ok(r) => r
            .bytes()
            .await
            .is_ok_and(|b| super::local::is_omlx_health(&b)),
        Err(_) => false,
    }
}

/// The user and port ssh would use for `ip` (its `-G` output), else the
/// local user and 22.
async fn ssh_target(ssh: &Path, ip: IpAddr) -> (String, u16) {
    let fallback = (
        std::env::var("USER").unwrap_or_else(|_| "you".into()),
        22u16,
    );
    let out = tokio::process::Command::new(ssh)
        .args(["-G", "--", &ip.to_string()])
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true)
        .output();
    let Ok(Ok(o)) = tokio::time::timeout(Duration::from_secs(3), out).await else {
        return fallback;
    };
    let text = String::from_utf8_lossy(&o.stdout);
    let field = |k: &str| {
        text.lines()
            .find_map(|l| l.strip_prefix(k).map(|v| v.trim().to_string()))
    };
    (
        field("user ")
            .map(|u| omlx_cluster::clean(&u, 64))
            .unwrap_or(fallback.0),
        field("port ")
            .and_then(|p| p.parse().ok())
            .unwrap_or(fallback.1),
    )
}

/// What ssh's failure means, in plain words, with its last line.
pub fn ssh_failure(stderr: &str, head: &Peer, user: &str, port: u16) -> String {
    let last = stderr
        .lines()
        .rev()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .map(|l| omlx_cluster::clean(l, 200))
        .unwrap_or_default();
    let what = if last.contains("Permission denied") {
        format!(
            "ssh to {} as {user} was refused: give the head your ssh key, or add a Host entry with the right User to ~/.ssh/config",
            head.name
        )
    } else if last.contains("Host key verification failed") {
        "the head's ssh host key isn't in known_hosts: connect once with ssh to check and accept it"
            .to_string()
    } else if [
        "Connection refused",
        "timed out",
        "No route to host",
        "Connection closed",
    ]
    .iter()
    .any(|s| last.contains(s))
    {
        format!("ssh isn't answering on {}:{port}", head.name)
    } else {
        format!("ssh to {} didn't open the tunnel", head.name)
    };
    if last.is_empty() {
        what
    } else {
        format!("{what} (ssh: {last})")
    }
}

/// Reuse or start the tunnel to `head` at `ip`: the local port it listens
/// on. ssh is `ssh` (Apple's, `/usr/bin/ssh`); registrations live in
/// `state`.
pub async fn ensure(
    ssh: &Path,
    state: &Path,
    head: &Peer,
    ip: IpAddr,
) -> Result<Registration, String> {
    let path = registration_path(state, &head.id)
        .ok_or_else(|| format!("{:?} is not a node id", head.id))?;
    crate::paths::owned_private_dir(&folder(state))
        .map_err(|e| format!("can't create {}: {e}", folder(state).display()))?;
    let lock_path = path.with_extension("lock");
    let _lock = tokio::task::spawn_blocking(move || lock(&lock_path))
        .await
        .map_err(|e| e.to_string())??;
    if let Some(reg) = read_registration(&path) {
        let owner = alive(reg.owner_pid, reg.owner_start);
        let ssh_ok = ssh_matches(&reg);
        if owner && ssh_ok && reg.http_port == head.http_port {
            match listener(reg.local_port, reg.ssh_pid) {
                Listener::Is if answers(reg.local_port).await => return Ok(reg),
                // Its ssh runs, as registered, and may be carrying a turn
                // (this Telchar's or another's): it is neither used nor
                // stopped, and no second ssh starts beside it. The next
                // use asks again.
                Listener::Unknown(why) => {
                    return Err(format!(
                        "Telchar couldn't check that its tunnel to {} is still its ssh's ({why}); it wasn't used, and is checked again on the next request",
                        head.name
                    ))
                }
                // Something else listens, or it doesn't answer: replaced.
                _ => retire(&reg, &path),
            }
        } else if !owner && ssh_ok {
            stop_group(reg.ssh_pid);
        } else {
            // Its ssh is gone, or it forwards to another port of the head.
            retire(&reg, &path);
        }
    }
    let local_port = free_port()?;
    let mut cmd = tokio::process::Command::new(ssh);
    cmd.args(command(ip, head.http_port, local_port))
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped());
    #[cfg(unix)]
    cmd.process_group(0);
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("can't start {}: {e}", ssh.display()))?;
    let pid = child.id().unwrap_or(0);
    let err = std::sync::Arc::new(std::sync::Mutex::new(Vec::<u8>::new()));
    if let Some(mut s) = child.stderr.take() {
        let err = err.clone();
        tokio::spawn(async move {
            use tokio::io::AsyncReadExt;
            let mut buf = [0u8; 4096];
            while let Ok(n) = s.read(&mut buf).await {
                if n == 0 {
                    break;
                }
                let mut e = err.lock().unwrap_or_else(|e| e.into_inner());
                if e.len() < 64 * 1024 {
                    e.extend_from_slice(&buf[..n]);
                }
            }
        });
    }
    let deadline = tokio::time::Instant::now() + START_TIMEOUT;
    // What lsof last said while the port answered.
    let mut last = None;
    loop {
        if let Ok(Some(_)) = child.try_wait() {
            // Let the reader take what ssh said last.
            tokio::time::sleep(Duration::from_millis(100)).await;
            let text = String::from_utf8_lossy(&err.lock().unwrap_or_else(|e| e.into_inner()))
                .into_owned();
            let (user, port) = ssh_target(ssh, ip).await;
            return Err(ssh_failure(&text, head, &user, port));
        }
        // Ready once it answers and the listener is this ssh: something
        // else on the port (it took it before ssh bound, or ssh failed) is
        // never taken for the tunnel.
        // No lsof runs past the deadline. Once another process was seen
        // listening, that is what the failure says.
        if tokio::time::Instant::now() < deadline && answers(local_port).await {
            match listener_until(local_port, pid, Some(deadline.into_std())) {
                Listener::Is if matches!(child.try_wait(), Ok(None)) => break,
                Listener::Is => continue,
                Listener::Unknown(_) if matches!(last, Some(Listener::Other(_))) => {}
                l => last = Some(l),
            }
        }
        if tokio::time::Instant::now() >= deadline {
            stop_group(pid);
            return Err(match last {
                Some(Listener::Unknown(why)) => format!(
                    "ssh to {} opened the tunnel, but Telchar couldn't check that ssh alone listens on it within {} seconds ({why})",
                    head.name,
                    START_TIMEOUT.as_secs()
                ),
                _ => format!(
                    "ssh to {} didn't open the tunnel within {} seconds",
                    head.name,
                    START_TIMEOUT.as_secs()
                ),
            });
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    let me = std::process::id();
    let reg = Registration {
        ssh_pid: pid,
        ssh_start: crate::claude_agents::start_time(pid).unwrap_or(0),
        local_port,
        http_port: head.http_port,
        owner_pid: me,
        owner_start: crate::claude_agents::start_time(me).unwrap_or(0),
    };
    let body = serde_json::to_vec_pretty(&reg).map_err(|e| e.to_string())?;
    if let Err(e) = crate::paths::write_private(&path, &body) {
        stop_group(pid);
        return Err(format!("can't write {}: {e}", path.display()));
    }
    OWNED.lock().unwrap_or_else(|e| e.into_inner()).push(Owned {
        child,
        reg: reg.clone(),
        path,
    });
    Ok(reg)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn head() -> Peer {
        Peer {
            id: "node-a".into(),
            name: "head-mac".into(),
            http_port: 8000,
            addrs: vec!["192.0.2.10".parse().unwrap()],
            skipped: vec![],
        }
    }

    /// Issue #355: what `lsof -t` says is read by what it means. Only
    /// the pid asked about, alone, is a yes, even from an `lsof` that
    /// exits non-zero over something else; another pid is "another
    /// process", never "couldn't tell"; a plain "no match" is nothing
    /// listening; a kill, an error or an unreadable line couldn't tell.
    #[test]
    fn lsof_answers_are_read_by_what_they_say() {
        let me = 4242;
        let read = |code, out: &str, err: &str| read_lsof(code, out.as_bytes(), err.as_bytes(), me);
        assert_eq!(read(Some(0), "4242\n", ""), Listener::Is);
        assert_eq!(
            read(Some(0), "4242\n4242\n", ""),
            Listener::Is,
            "two sockets"
        );
        assert_eq!(
            read(
                Some(1),
                "4242\n",
                "lsof: WARNING: can't stat() nfs file system"
            ),
            Listener::Is,
            "non-zero, but it named the listener"
        );
        assert_eq!(
            read(Some(0), "4242\n77\n", ""),
            Listener::Other(vec![77, 4242])
        );
        assert_eq!(
            read(Some(1), "77\n", "lsof: warning"),
            Listener::Other(vec![77])
        );
        assert_eq!(
            read(Some(1), "", ""),
            Listener::Other(vec![]),
            "nothing listens"
        );
        for (code, out, err) in [
            (None, "4242\n", ""),
            (Some(1), "", "lsof: can't read kernel memory"),
            (Some(2), "", ""),
            (Some(0), "", ""),
            (Some(0), "4242\nnot a pid\n", ""),
            (Some(0), "-4242\n", ""),
        ] {
            assert!(
                matches!(read(code, out, err), Listener::Unknown(_)),
                "{code:?} {out:?} {err:?}"
            );
        }
    }

    /// The command is the spec's, no shell, the address after `--`.
    #[test]
    fn the_command_is_apples_ssh_with_the_host_key_checked() {
        let a = command("192.0.2.10".parse().unwrap(), 8000, 41000);
        assert_eq!(
            a.join(" "),
            "-N -o BatchMode=yes -o ExitOnForwardFailure=yes -o StrictHostKeyChecking=yes \
             -o ControlMaster=no -o ControlPath=none -o ServerAliveInterval=15 \
             -o ServerAliveCountMax=3 -L 127.0.0.1:41000:127.0.0.1:8000 -- 192.0.2.10"
        );
        let v6 = command("2001:db8::1".parse().unwrap(), 8000, 41000);
        assert_eq!(v6.last().unwrap(), "2001:db8::1");
        assert_eq!(v6[v6.len() - 2], "--");
    }

    /// Each failure ssh reports is said in plain words, with its last line.
    #[test]
    fn ssh_failures_say_what_to_fix() {
        let h = head();
        let s = ssh_failure(
            "debug\nuser@192.0.2.10: Permission denied (publickey).\n",
            &h,
            "someone",
            22,
        );
        assert!(
            s.starts_with("ssh to head-mac as someone was refused"),
            "{s}"
        );
        assert!(s.contains("Permission denied (publickey)"), "{s}");
        let s = ssh_failure("Host key verification failed.", &h, "u", 22);
        assert!(s.contains("isn't in known_hosts"), "{s}");
        let s = ssh_failure(
            "ssh: connect to host 192.0.2.10 port 2222: Connection refused",
            &h,
            "u",
            2222,
        );
        assert!(s.starts_with("ssh isn't answering on head-mac:2222"), "{s}");
        // Escapes in what ssh printed are not passed through.
        let s = ssh_failure("\u{1b}[31mweird\u{202e}", &h, "u", 22);
        assert!(!s.contains('\u{1b}') && !s.contains('\u{202e}'), "{s:?}");
    }

    /// A head id that isn't a node id never makes a path.
    #[test]
    fn registrations_are_only_for_node_ids() {
        let d = Path::new("/state");
        assert!(registration_path(d, "../../etc/passwd").is_none());
        assert!(registration_path(d, "a/b").is_none());
        assert!(registration_path(d, "").is_none());
        assert_eq!(
            registration_path(d, "node-a").unwrap(),
            Path::new("/state/omlx/tunnel-node-a.json")
        );
    }

    /// Orphan cleanup: a registration whose owner is gone is removed, and
    /// a process whose command line isn't the tunnel is never stopped
    /// (a reused pid); one with a live owner is left alone.
    #[cfg(unix)]
    #[test]
    fn orphans_are_removed_without_killing_a_reused_pid() {
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(folder(d.path())).unwrap();
        // A process that isn't ssh, standing in for a reused pid.
        let mut other = std::process::Command::new("/bin/sleep")
            .arg("30")
            .spawn()
            .unwrap();
        let pid = other.id();
        let gone = Registration {
            ssh_pid: pid,
            ssh_start: crate::claude_agents::start_time(pid).unwrap_or(1),
            local_port: 41001,
            http_port: 8000,
            // No such owner.
            owner_pid: i32::MAX as u32 - 7,
            owner_start: 1,
        };
        let orphan = registration_path(d.path(), "node-gone").unwrap();
        std::fs::write(&orphan, serde_json::to_vec(&gone).unwrap()).unwrap();
        let me = std::process::id();
        let live = Registration {
            owner_pid: me,
            owner_start: crate::claude_agents::start_time(me).unwrap_or(0),
            ..gone.clone()
        };
        let kept = registration_path(d.path(), "node-live").unwrap();
        std::fs::write(&kept, serde_json::to_vec(&live).unwrap()).unwrap();
        clean_orphans(d.path());
        assert!(!orphan.exists(), "the orphan's registration is removed");
        assert!(kept.exists(), "a live owner's is kept");
        assert!(
            other.try_wait().unwrap().is_none(),
            "a process that isn't the tunnel is never stopped"
        );
        let _ = other.kill();
        let _ = other.wait();
    }

    /// Review of #317: a tunnel this Telchar started whose ssh exited is
    /// never signalled at exit (its pid may be another process's now), and
    /// a reroute drops it with its registration.
    #[cfg(unix)]
    #[tokio::test]
    async fn an_exited_tunnel_is_dropped_and_never_signalled() {
        use std::os::unix::process::CommandExt;
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(folder(d.path())).unwrap();
        // The tunnels are this process's: the cluster tests' take turns.
        let _g = crate::providers::omlx_cluster::tests::ROUTE.lock().await;
        // A process in its own group standing in for whoever has its pid now.
        let mut other = std::process::Command::new("/bin/sleep")
            .arg("30")
            .process_group(0)
            .spawn()
            .unwrap();
        let pid = other.id();
        let me = std::process::id();
        let reg = Registration {
            ssh_pid: pid,
            ssh_start: crate::claude_agents::start_time(pid).unwrap_or(1),
            local_port: 41002,
            http_port: 8000,
            owner_pid: me,
            owner_start: crate::claude_agents::start_time(me).unwrap_or(1),
        };
        let path = registration_path(d.path(), "node-exited").unwrap();
        std::fs::write(&path, serde_json::to_vec(&reg).unwrap()).unwrap();
        let entry = || Owned {
            child: tokio::process::Command::new("/usr/bin/true")
                .spawn()
                .unwrap(),
            reg: reg.clone(),
            path: path.clone(),
        };
        // Exit: not signalled.
        let mut e = entry();
        e.child.wait().await.unwrap();
        OWNED.lock().unwrap().push(e);
        stop_owned();
        std::thread::sleep(std::time::Duration::from_millis(100));
        assert!(other.try_wait().unwrap().is_none(), "never signalled");
        assert!(!path.exists(), "its registration is removed");
        // Reroute: dropped, registration removed, not signalled.
        std::fs::write(&path, serde_json::to_vec(&reg).unwrap()).unwrap();
        let mut e = entry();
        e.child.wait().await.unwrap();
        OWNED.lock().unwrap().push(e);
        prune();
        assert!(!OWNED.lock().unwrap().iter().any(|o| o.path == path));
        assert!(!path.exists());
        assert!(other.try_wait().unwrap().is_none());
        let _ = other.kill();
        let _ = other.wait();
    }

    /// Review of #317: a start time not recorded doesn't match, so a pid
    /// is only ever taken for the process registered.
    #[test]
    fn an_unknown_start_time_never_matches() {
        let me = std::process::id();
        let start = crate::claude_agents::start_time(me).unwrap();
        assert!(alive(me, start));
        assert!(!alive(me, 0));
        assert!(!alive(me, start + 1));
    }
}
