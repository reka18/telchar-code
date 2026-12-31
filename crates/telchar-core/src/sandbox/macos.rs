//! macOS: each command runs under `/usr/bin/sandbox-exec -p <profile>`,
//! with a Seatbelt profile made for it from the [`Policy`]. Folders reach
//! the profile as `-D` parameters (`(param "W0")`), never as profile text;
//! only the protected patterns, which need regular expressions, are
//! written into it, regex-escaped and string-escaped by
//! [`sbpl_string`]. Nothing from a command line goes into a profile.
//!
//! Compiled on every platform so the profile can be tested anywhere; only
//! macOS runs it.

use super::{has_wildcard, Network, Policy, Support};
use std::ffi::OsString;
use std::path::Path;

pub const SANDBOX_EXEC: &str = "/usr/bin/sandbox-exec";

/// Mach services for the network, allowed only with `network: all`:
/// DNS, network configuration and the network daemon.
const MACH_NETWORK: &[&str] = &[
    "com.apple.dnssd.service",
    "com.apple.networkd",
    "com.apple.nehelper",
    "com.apple.nesessionmanager",
    "com.apple.SystemConfiguration.DNSConfiguration",
    "com.apple.SystemConfiguration.configd",
    "com.apple.symptomsd",
    "com.apple.usymptomsd",
];

/// `s` as a Seatbelt string literal: quoted, with `\` and `"` escaped.
/// Control characters can't appear in one, so a value holding any is
/// refused (`None`).
pub fn sbpl_string(s: &str) -> Option<String> {
    if s.chars().any(char::is_control) {
        return None;
    }
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        if c == '\\' || c == '"' {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('"');
    Some(out)
}

/// A permission pattern as an anchored regular expression: `*` is any
/// run of characters, `?` one, everything else literal. A pattern without
/// a wildcard covers the path and everything under it.
pub fn pattern_regex(p: &str) -> String {
    let mut re = String::from("^");
    let mut lit = String::new();
    let flush = |lit: &mut String, re: &mut String| {
        re.push_str(&regex::escape(lit));
        lit.clear();
    };
    for c in p.chars() {
        match c {
            '*' => {
                flush(&mut lit, &mut re);
                re.push_str(".*");
            }
            '?' => {
                flush(&mut lit, &mut re);
                re.push('.');
            }
            c => lit.push(c),
        }
    }
    flush(&mut lit, &mut re);
    if !has_wildcard(p) {
        re.push_str("(/.*)?");
    }
    re.push('$');
    re
}

/// A filter for a pattern: `(subpath …)` for a plain path, `(regex …)`
/// otherwise. `None` when it can't be written safely.
fn filter(p: &str, params: &mut Vec<(String, String)>, prefix: &str) -> Option<String> {
    if has_wildcard(p) {
        Some(format!("(regex {})", sbpl_string(&pattern_regex(p))?))
    } else {
        Some(format!("(subpath {})", param(params, prefix, p)?))
    }
}

/// Add `value` as a `-D` parameter and return the expression naming it.
fn param(params: &mut Vec<(String, String)>, prefix: &str, value: &str) -> Option<String> {
    if value.contains('\0') {
        return None;
    }
    let key = format!(
        "{prefix}{}",
        params.iter().filter(|(k, _)| k.starts_with(prefix)).count()
    );
    params.push((key.clone(), value.to_string()));
    Some(format!("(param {})", sbpl_string(&key)?))
}

/// The profile for `policy` and the parameters it reads. A path that
/// can't be expressed is left out of the write list (a refusal, never a
/// grant); a protected pattern that can't be makes the whole profile
/// fail, since leaving it out would allow it.
pub fn profile(policy: &Policy) -> Result<(String, Vec<(String, String)>), String> {
    let mut params: Vec<(String, String)> = Vec::new();
    let mut p = String::new();
    p.push_str(BASE);
    // Writes.
    let mut writes = Vec::new();
    for w in &policy.write {
        let s = w.display().to_string();
        if let Some(f) = param(&mut params, "W", &s) {
            writes.push(format!("(subpath {f})"));
        }
    }
    if !writes.is_empty() {
        p.push_str(&format!("(allow file-write*\n  {})\n", writes.join("\n  ")));
    }
    // Protected: never read or written, whatever was allowed above.
    let mut prot = Vec::new();
    for pat in &policy.protected {
        prot.push(
            filter(pat, &mut params, "P")
                .ok_or_else(|| format!("can't express the protected path {pat:?}"))?,
        );
    }
    if !prot.is_empty() {
        p.push_str(&format!(
            "(deny file-read* file-write*\n  {})\n",
            prot.join("\n  ")
        ));
    }
    // The folders inside protected paths that lead to what is open again
    // below: looked up (`cd`, `realpath`), never listed or read.
    let mut passages = Vec::new();
    for a in policy.passages() {
        if let Some(f) = param(&mut params, "M", &a.display().to_string()) {
            passages.push(format!("(literal {f})"));
        }
    }
    if !passages.is_empty() {
        p.push_str(&format!(
            "(allow file-read-metadata\n  {})\n",
            passages.join("\n  ")
        ));
    }
    let mut carve = Vec::new();
    for pat in &policy.readable {
        if let Some(f) = filter(pat, &mut params, "R") {
            carve.push(f);
        }
    }
    if !carve.is_empty() {
        p.push_str(&format!("(allow file-read*\n  {})\n", carve.join("\n  ")));
    }
    // A protected path inside a carve-out stays protected: the last rule
    // that matches decides, so it is denied again after the carve-outs.
    let mut nested = Vec::new();
    for pat in policy.nested() {
        nested.push(
            filter(pat, &mut params, "N")
                .ok_or_else(|| format!("can't express the protected path {pat:?}"))?,
        );
    }
    if !nested.is_empty() {
        p.push_str(&format!(
            "(deny file-read* file-write*\n  {})\n",
            nested.join("\n  ")
        ));
    }
    // The session's own temp folder, when it is inside a protected path
    // (a tailbus bridge's run): read and written as anywhere else.
    if policy.tmpdir_reopened() {
        if let Some(f) = param(&mut params, "T", &policy.tmpdir.display().to_string()) {
            p.push_str(&format!("(allow file-read* file-write* (subpath {f}))\n"));
        }
    }
    // The network.
    match policy.network {
        Network::All | Network::Allowlist => {
            p.push_str("(allow network*)\n(allow system-socket)\n");
            p.push_str("(allow mach-lookup\n");
            for m in MACH_NETWORK {
                p.push_str(&format!("  (global-name \"{m}\")\n"));
            }
            p.push_str(")\n");
        }
        Network::None => {
            // Local Unix sockets: agents, the shell daemon, a test's own.
            p.push_str(
                "(allow network-outbound (remote unix-socket))\n\
                 (allow network-bind network-inbound (local unix-socket))\n\
                 (allow system-socket (socket-domain AF_UNIX))\n",
            );
        }
    }
    // The agent sockets, by name, whatever the network mode.
    let mut socks = Vec::new();
    for s in &policy.sockets {
        if let Some(f) = param(&mut params, "S", &s.display().to_string()) {
            socks.push(format!("(remote unix-socket (path-literal {f}))"));
        }
    }
    if !socks.is_empty() {
        p.push_str(&format!(
            "(allow network-outbound\n  {})\n",
            socks.join("\n  ")
        ));
    }
    Ok((p, params))
}

/// What every profile starts with: closed by default; programs may run
/// and fork (a setuid program can't: the sandbox refuses it, which is
/// what keeps `sudo` out; `/bin/ps`, setuid on macOS and only printing,
/// runs outside the sandbox so it can see processes), signal and inspect their own sandbox's processes, read
/// files, use pipes and ptys, and look up a few Mach services: user and
/// group lookups, notifications, logging, preferences (read; `cfprefsd`
/// checks a sandboxed client's writes itself), the security server for
/// TLS trust, FSEvents for file watchers, and power assertions. Not Launch
/// Services or Apple Events, through which a command could start a
/// program outside the sandbox.
const BASE: &str = r#"(version 1)
(deny default)
(allow process-exec process-fork)
(allow process-exec (literal "/bin/ps") (with no-sandbox))
(allow signal (target same-sandbox))
(allow process-info* (target same-sandbox))
(allow process-info-pidinfo process-info-setcontrol)
(allow file-read*)
(allow file-write-data file-ioctl
  (literal "/dev/null")
  (literal "/dev/zero")
  (literal "/dev/tty")
  (literal "/dev/stdout")
  (literal "/dev/stderr")
  (literal "/dev/dtracehelper")
  (regex #"^/dev/fd/[0-9]+$"))
(allow pseudo-tty)
(allow file-read* file-write* file-ioctl (literal "/dev/ptmx") (regex #"^/dev/ttys[0-9]+$"))
(allow sysctl-read)
(allow sysctl-write (sysctl-name "kern.grade_cputype"))
(allow iokit-open (iokit-registry-entry-class "RootDomainUserClient"))
(allow ipc-posix-sem)
(allow ipc-posix-shm)
(allow user-preference-read)
(allow mach-lookup
  (global-name "com.apple.system.opendirectoryd.libinfo")
  (global-name "com.apple.system.opendirectoryd.membership")
  (global-name "com.apple.system.notification_center")
  (global-name "com.apple.system.logger")
  (global-name "com.apple.logd")
  (global-name "com.apple.diagnosticd")
  (global-name "com.apple.cfprefsd.daemon")
  (global-name "com.apple.cfprefsd.agent")
  (local-name "com.apple.cfprefsd.agent")
  (global-name "com.apple.bsd.dirhelper")
  (global-name "com.apple.SecurityServer")
  (global-name "com.apple.trustd")
  (global-name "com.apple.trustd.agent")
  (global-name "com.apple.ocspd")
  (global-name "com.apple.FSEvents")
  (global-name "com.apple.PowerManagement.control")
  (global-name "com.apple.coreservices.quarantine-resolver"))
"#;

/// The program and arguments that run `program args…` in the sandbox.
pub fn wrap(
    policy: &Policy,
    program: &Path,
    args: &[String],
) -> Result<(String, Vec<String>), String> {
    let (profile, params) = profile(policy)?;
    let mut out: Vec<String> = Vec::new();
    for (k, v) in params {
        out.push("-D".into());
        out.push(format!("{k}={v}"));
    }
    out.push("-p".into());
    out.push(profile);
    out.push(program.display().to_string());
    out.extend(args.iter().cloned());
    Ok((SANDBOX_EXEC.to_string(), out))
}

/// [`wrap`] as OS strings, for `std::process::Command`.
pub fn wrap_os(
    policy: &Policy,
    program: &Path,
    args: &[String],
) -> Result<(OsString, Vec<OsString>), String> {
    let (p, a) = wrap(policy, program, args)?;
    Ok((p.into(), a.into_iter().map(OsString::from).collect()))
}

/// Whether `sandbox-exec` is there and applies a profile here (it fails
/// inside another sandbox, for one).
pub fn probe() -> Support {
    probe_with(
        Path::new(SANDBOX_EXEC),
        &["-p", "(version 1)\n(allow default)\n", "/usr/bin/true"],
        super::PROBE_LIMIT,
        super::PROBE_TRIES,
    )
}

/// [`probe`] with `program` and `args` standing in for `sandbox-exec`'s:
/// each try may take `limit`, after which the program (and anything it
/// started in its process group) is killed and reaped and the next try
/// made. `tries` tries without an answer make it
/// [`Support::Unanswered`].
#[doc(hidden)]
pub fn probe_with(
    program: &Path,
    args: &[&str],
    limit: std::time::Duration,
    tries: u32,
) -> Support {
    let name = program.display();
    if !program.is_file() {
        return Support::No(format!("{name} is missing"));
    }
    for _ in 0..tries {
        if let Some(answer) = probe_once(program, args, limit) {
            return answer;
        }
    }
    let secs = limit.as_secs_f64();
    Support::Unanswered(format!(
        "the check that {name} works didn't answer within {secs} seconds, {}",
        match tries {
            1 => "once".to_string(),
            2 => "twice".to_string(),
            n => format!("{n} times"),
        }
    ))
}

/// The most of a check's error output kept for its message; the rest is
/// read and dropped, so a check that writes a lot never blocks on it.
const STDERR_CAP: usize = 4096;

/// One try: its answer, or `None` when it didn't answer within `limit`.
/// Its error output is read as it runs, up to [`STDERR_CAP`]. Once it
/// exits, and before it is reaped (so its process group can't be anyone
/// else's), whatever else of its group is left is killed, which closes the
/// output; nothing is waited for past `limit`.
fn probe_once(program: &Path, args: &[&str], limit: std::time::Duration) -> Option<Support> {
    use std::io::Read;
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};
    let name = program.display();
    let mut cmd = std::process::Command::new(program);
    cmd.args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped());
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut cmd, 0);
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => return Some(Support::No(format!("can't run {name}: {e}"))),
    };
    let deadline = Instant::now() + limit;
    let err: Arc<Mutex<Vec<u8>>> = Arc::default();
    let (eof_tx, eof) = std::sync::mpsc::channel::<()>();
    if let Some(mut pipe) = child.stderr.take() {
        let err = err.clone();
        std::thread::spawn(move || {
            let mut buf = [0u8; 4096];
            while let Ok(n) = pipe.read(&mut buf) {
                if n == 0 {
                    break;
                }
                let mut e = err.lock().unwrap_or_else(|e| e.into_inner());
                let room = STDERR_CAP.saturating_sub(e.len());
                e.extend_from_slice(&buf[..n.min(room)]);
            }
            let _ = eof_tx.send(());
        });
    }
    let exited = loop {
        match has_exited(&mut child) {
            Exit::Running => {}
            e => break Some(e),
        }
        let now = Instant::now();
        if now >= deadline {
            break None;
        }
        std::thread::sleep((deadline - now).min(Duration::from_millis(10)));
    };
    // Not reaped yet, so its process group is still its own.
    if exited != Some(Exit::Reaped) {
        kill_group(&child);
    }
    if exited.is_some() {
        // The rest of its group is gone, so the output closes now; a
        // process that can't die yet doesn't hold this past the limit.
        let _ = eof.recv_timeout(deadline.saturating_duration_since(Instant::now()));
        let status = match child.wait() {
            Ok(s) => s,
            Err(e) => return Some(Support::No(format!("can't wait for {name}: {e}"))),
        };
        if status.success() {
            return Some(Support::Yes);
        }
        let err = String::from_utf8_lossy(&err.lock().unwrap_or_else(|e| e.into_inner()))
            .trim()
            .to_string();
        return Some(Support::No(if err.is_empty() {
            format!("{name} failed ({status})")
        } else {
            format!("{name} failed: {err}")
        }));
    }
    let _ = child.kill();
    // Reaped here, unless it can't die yet (stuck in the kernel): then a
    // thread of its own waits, so this check still ends on time.
    let grace = Instant::now() + Duration::from_secs(1);
    while Instant::now() < grace {
        if !matches!(child.try_wait(), Ok(None)) {
            return None;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    None
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Exit {
    Running,
    /// Exited, not reaped: its process id and group are still its own.
    Unreaped,
    /// Exited and reaped (where `waitid` couldn't be used).
    Reaped,
}

/// Whether `child` has exited, without reaping it where that can be done
/// (`waitid` with `WNOWAIT`).
#[cfg(unix)]
fn has_exited(child: &mut std::process::Child) -> Exit {
    // SAFETY: an all-zero siginfo_t is valid; waitid writes into it.
    let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
    // SAFETY: `info` is a valid siginfo_t to write.
    let r = unsafe {
        libc::waitid(
            libc::P_PID,
            child.id() as libc::id_t,
            &mut info,
            libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
        )
    };
    if r != 0 {
        return match child.try_wait() {
            Ok(None) => Exit::Running,
            _ => Exit::Reaped,
        };
    }
    // With WNOHANG and no child that exited, nothing is written.
    if info.si_signo != 0 {
        Exit::Unreaped
    } else {
        Exit::Running
    }
}

#[cfg(not(unix))]
fn has_exited(child: &mut std::process::Child) -> Exit {
    match child.try_wait() {
        Ok(None) => Exit::Running,
        _ => Exit::Reaped,
    }
}

/// Kill what is left of `child`'s process group. Only for a child not yet
/// reaped, whose group can't be anyone else's.
fn kill_group(child: &std::process::Child) {
    #[cfg(unix)]
    // SAFETY: killpg takes no pointers.
    unsafe {
        libc::killpg(child.id() as libc::pid_t, libc::SIGKILL);
    }
    #[cfg(not(unix))]
    let _ = child;
}
