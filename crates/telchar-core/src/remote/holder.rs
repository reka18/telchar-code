//! Who holds the gateway's lock when no gateway answers (#427).
//!
//! A gateway whose registration is gone (macOS deletes files in the
//! per-user temporary folder that nothing has used for 3 days) still holds
//! `remote.lock`, so no new gateway can start, and nothing can reach it to
//! ask it to stop. [`super::control::ensure`] finds the holder and, only
//! when it's verifiably this user's `telchar __remoted --dir <the same
//! folder>`, stops it.
//!
//! The holder's pid is in the lock file since this change. An older
//! gateway left it empty, and the lock itself can't name its holder: it's
//! a `flock`, which `fcntl(F_GETLK)` doesn't see on Linux and reports with
//! pid -1 on macOS. So the processes are searched for the gateway's own
//! command line instead.

use crate::daemon::fs;
use std::ffi::OsString;
use std::path::Path;

/// The pid a gateway wrote into its lock in `dir`; `None` for an older
/// gateway's empty lock, or a lock file that isn't this user's.
pub fn lock_pid(dir: &Path) -> Option<u32> {
    use std::io::Read;
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    let mut f = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(dir.join(super::LOCK))
        .ok()?;
    let m = f.metadata().ok()?;
    if !m.is_file() || m.uid() != fs::euid() {
        return None;
    }
    let mut s = String::new();
    f.by_ref().take(32).read_to_string(&mut s).ok()?;
    s.trim()
        .parse()
        .ok()
        .filter(|&p| p > 0 && p <= i32::MAX as u32)
}

/// Whether `args` are a gateway's for `dir`: `telchar __remoted --dir
/// <dir>`, as [`super::control`] starts one, and nothing else.
pub(crate) fn gateway_args(args: &[OsString], dir: &Path) -> bool {
    let [program, child, flag, d] = args else {
        return false;
    };
    let named = Path::new(program)
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.starts_with("telchar"));
    named && child == super::CHILD_ARG && flag == "--dir" && Path::new(d) == dir
}

/// Whether process `pid` is this user's gateway for `dir`.
pub fn is_gateway_for(pid: u32, dir: &Path) -> bool {
    if pid == 0 || pid > i32::MAX as u32 || pid == std::process::id() {
        return false;
    }
    process(pid).is_some_and(|(uid, args)| uid == fs::euid() && gateway_args(&args, dir))
}

/// Who holds the gateway's lock in `dir`, as far as can be told.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Holder {
    /// This user's gateways for `dir` (one, unless another is just
    /// starting and about to find the lock taken).
    Gateways(Vec<u32>),
    /// Not one that can be verified: the pid in the lock, if any.
    Unknown(Option<u32>),
}

/// Find who holds the lock in `dir`: the pid the lock names, when it's
/// this user's gateway for `dir`; else every such gateway running.
pub fn find(dir: &Path) -> Holder {
    let named = lock_pid(dir);
    if let Some(p) = named.filter(|&p| is_gateway_for(p, dir)) {
        return Holder::Gateways(vec![p]);
    }
    let found: Vec<u32> = pids()
        .into_iter()
        .filter(|&p| is_gateway_for(p, dir))
        .collect();
    if found.is_empty() {
        Holder::Unknown(named.filter(|&p| fs::alive(p)))
    } else {
        Holder::Gateways(found)
    }
}

/// Process `pid`'s owner and arguments.
#[cfg(target_os = "macos")]
fn process(pid: u32) -> Option<(u32, Vec<OsString>)> {
    use std::os::unix::ffi::OsStringExt;
    let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
    let size = std::mem::size_of::<libc::proc_bsdinfo>() as libc::c_int;
    // SAFETY: the buffer is a zeroed `proc_bsdinfo` of `size` bytes.
    let got = unsafe {
        libc::proc_pidinfo(
            pid as libc::c_int,
            libc::PROC_PIDTBSDINFO,
            0,
            &mut info as *mut _ as *mut libc::c_void,
            size,
        )
    };
    if got != size {
        return None;
    }
    let mut argmax: libc::c_int = 0;
    let mut len = std::mem::size_of::<libc::c_int>();
    let mut mib = [libc::CTL_KERN, libc::KERN_ARGMAX];
    // SAFETY: `argmax` is valid for writes of `len` bytes.
    let r = unsafe {
        libc::sysctl(
            mib.as_mut_ptr(),
            2,
            &mut argmax as *mut _ as *mut libc::c_void,
            &mut len,
            std::ptr::null_mut(),
            0,
        )
    };
    if r != 0 || argmax <= 0 {
        return None;
    }
    let mut buf = vec![0u8; argmax as usize];
    let mut len = buf.len();
    let mut mib = [libc::CTL_KERN, libc::KERN_PROCARGS2, pid as libc::c_int];
    // SAFETY: `buf` is valid for writes of `len` bytes.
    let r = unsafe {
        libc::sysctl(
            mib.as_mut_ptr(),
            3,
            buf.as_mut_ptr() as *mut libc::c_void,
            &mut len,
            std::ptr::null_mut(),
            0,
        )
    };
    if r != 0 || len < 4 {
        return None;
    }
    buf.truncate(len);
    // argc, the executable's path, NUL padding, then argv.
    let argc = i32::from_ne_bytes(buf[..4].try_into().ok()?);
    let rest = &buf[4..];
    let rest = &rest[rest.iter().position(|&b| b == 0)?..];
    let rest = &rest[rest.iter().position(|&b| b != 0)?..];
    let args: Vec<OsString> = rest
        .split(|&b| b == 0)
        .take(argc.max(0) as usize)
        .map(|a| OsString::from_vec(a.to_vec()))
        .collect();
    (args.len() == argc.max(0) as usize).then_some((info.pbi_uid, args))
}

#[cfg(target_os = "linux")]
fn process(pid: u32) -> Option<(u32, Vec<OsString>)> {
    use std::os::unix::ffi::OsStringExt;
    use std::os::unix::fs::MetadataExt;
    let uid = std::fs::metadata(format!("/proc/{pid}")).ok()?.uid();
    let raw = std::fs::read(format!("/proc/{pid}/cmdline")).ok()?;
    let raw = raw.strip_suffix(&[0]).unwrap_or(&raw);
    let args = raw
        .split(|&b| b == 0)
        .map(|a| OsString::from_vec(a.to_vec()))
        .collect();
    Some((uid, args))
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn process(_pid: u32) -> Option<(u32, Vec<OsString>)> {
    None
}

/// Every process's pid.
#[cfg(target_os = "macos")]
fn pids() -> Vec<u32> {
    let mut pids = vec![0 as libc::c_int; 16384];
    // SAFETY: `pids` is valid for writes of the size given.
    let n = unsafe {
        libc::proc_listallpids(
            pids.as_mut_ptr().cast(),
            (pids.len() * std::mem::size_of::<libc::c_int>()) as libc::c_int,
        )
    };
    pids.truncate(n.max(0) as usize);
    pids.into_iter()
        .filter(|&p| p > 0)
        .map(|p| p as u32)
        .collect()
}

#[cfg(target_os = "linux")]
fn pids() -> Vec<u32> {
    std::fs::read_dir("/proc")
        .map(|d| {
            d.flatten()
                .filter_map(|e| e.file_name().to_str()?.parse().ok())
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn pids() -> Vec<u32> {
    vec![]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn os(v: &[&str]) -> Vec<OsString> {
        v.iter().map(OsString::from).collect()
    }

    #[test]
    fn only_a_gateways_own_command_line_for_this_folder_counts() {
        let dir = Path::new("/tmp/t/telchar-remote-501");
        let d = "/tmp/t/telchar-remote-501";
        assert!(gateway_args(
            &os(&["/usr/local/bin/telchar", "__remoted", "--dir", d]),
            dir
        ));
        assert!(gateway_args(
            &os(&["telchar", "__remoted", "--dir", d]),
            dir
        ));
        for bad in [
            // Another folder, a prefix of it, or one inside it.
            vec!["telchar", "__remoted", "--dir", "/tmp/t/telchar-remote-502"],
            vec!["telchar", "__remoted", "--dir", "/tmp/t"],
            vec![
                "telchar",
                "__remoted",
                "--dir",
                "/tmp/t/telchar-remote-501/x",
            ],
            // Not the gateway, or not Telchar.
            vec!["telchar", "__busd", "--dir", d],
            vec!["/usr/bin/perl", "__remoted", "--dir", d],
            vec!["/usr/bin/perl", "-e", "x", "__remoted", "--dir", d],
            // More or fewer arguments.
            vec!["telchar", "__remoted", "--dir", d, "extra"],
            vec!["telchar", "__remoted", "--dir"],
            vec![],
        ] {
            assert!(!gateway_args(&os(&bad), dir), "{bad:?}");
        }
    }

    #[test]
    fn the_lock_names_its_holder_only_when_its_this_users() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        assert_eq!(lock_pid(dir), None);
        crate::paths::write_private(&dir.join(super::super::LOCK), b"").unwrap();
        assert_eq!(lock_pid(dir), None, "an older gateway's empty lock");
        crate::paths::write_private(&dir.join(super::super::LOCK), b"4242\n").unwrap();
        assert_eq!(lock_pid(dir), Some(4242));
        for junk in [&b"0\n"[..], b"-1", b"abc", b"99999999999"] {
            crate::paths::write_private(&dir.join(super::super::LOCK), junk).unwrap();
            assert_eq!(lock_pid(dir), None, "{junk:?}");
        }
        // A symlink isn't followed.
        std::fs::remove_file(dir.join(super::super::LOCK)).unwrap();
        let other = dir.join("other");
        std::fs::write(&other, b"4242").unwrap();
        std::os::unix::fs::symlink(&other, dir.join(super::super::LOCK)).unwrap();
        assert_eq!(lock_pid(dir), None);
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn a_process_is_read_with_its_arguments() {
        let mut c = std::process::Command::new("/bin/sleep")
            .arg("30")
            .spawn()
            .unwrap();
        let (uid, args) = process(c.id()).expect("its process");
        let _ = c.kill();
        let _ = c.wait();
        assert_eq!(uid, fs::euid());
        assert_eq!(args, os(&["/bin/sleep", "30"]));
        assert!(!is_gateway_for(std::process::id(), Path::new("/tmp")));
        assert!(pids().contains(&std::process::id()));
    }
}
