//! Helpers shared by the tests of every crate in the workspace. Test-only:
//! the crates take it as a dev-dependency, and it is never published.
//!
//! # Scripts a test writes and then runs (#220)
//!
//! On Linux, running a file that some process still has open for writing
//! fails with `ETXTBSY` ("Text file busy"). A test that writes a script
//! with [`std::fs::write`] holds such a descriptor for a moment, and if
//! another test thread forks a child in that moment, the child inherits a
//! copy and keeps it until it execs. `O_CLOEXEC` (which std always sets)
//! closes it only at that exec, and renaming the file after closing it
//! doesn't help either: the child's copy still points at the same file.
//!
//! [`write_executable`] avoids the race instead of waiting it out: a
//! short-lived `/bin/sh` child writes the file, so this process never has
//! it open for writing and no fork of this process can inherit a writer.
//! The child writes a temporary name beside it, which is renamed into place
//! once it is complete and executable.
//!
//! For a file the test didn't write (one the code under test made),
//! [`retry_busy`] retries a spawn for a bounded time while it fails with
//! [`std::io::ErrorKind::ExecutableFileBusy`].

pub mod claude_release;

use std::io;
use std::path::Path;
use std::time::{Duration, Instant};

/// How long [`retry_busy`] keeps trying.
pub const BUSY_TIMEOUT: Duration = Duration::from_secs(10);

/// Writes `body` to `path`, executable (`0o755`), replacing any file there,
/// in a way no concurrent fork can make "Text file busy" (see the crate
/// docs). The file can be run as soon as this returns. Panics on failure,
/// as a test would.
pub fn write_executable(path: impl AsRef<Path>, body: impl AsRef<[u8]>) {
    let path = path.as_ref();
    if let Err(e) = try_write_executable(path, body.as_ref()) {
        panic!("can't write the executable {}: {e}", path.display());
    }
}

#[cfg(unix)]
fn try_write_executable(path: &Path, body: &[u8]) -> io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::PermissionsExt;
    use std::process::{Command, Stdio};
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT: AtomicU64 = AtomicU64::new(0);
    let name = path
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "no file name"))?;
    let tmp = path.with_file_name(format!(
        ".{}.{}-{}.tmp",
        name.to_string_lossy(),
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let written = (|| {
        // Only the child (and the cat it becomes) ever opens the file for
        // writing, and both have exited once `wait` returns.
        let mut child = Command::new("/bin/sh")
            .args(["-c", "exec /bin/cat > \"$1\"", "sh"])
            .arg(&tmp)
            .env_clear()
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()?;
        let mut stdin = child.stdin.take().expect("piped");
        // If the child failed early, its status says why, not the pipe.
        let sent = stdin.write_all(body);
        drop(stdin);
        let out = child.wait_with_output()?;
        if !out.status.success() {
            return Err(io::Error::other(format!(
                "the writer failed ({}): {}",
                out.status,
                String::from_utf8_lossy(&out.stderr).trim()
            )));
        }
        sent?;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755))?;
        std::fs::rename(&tmp, path)
    })();
    if written.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    written
}

#[cfg(not(unix))]
fn try_write_executable(path: &Path, body: &[u8]) -> io::Result<()> {
    std::fs::write(path, body)
}

/// Runs `spawn` until it doesn't fail with "Text file busy", for at most
/// [`BUSY_TIMEOUT`], and returns its last result. For running a file the
/// code under test wrote: once one run gets past the busy check, no process
/// holds the file open for writing any more, so later runs work too.
pub fn retry_busy<T>(spawn: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    retry_busy_for(BUSY_TIMEOUT, spawn)
}

/// [`retry_busy`] with its own time limit.
pub fn retry_busy_for<T>(
    limit: Duration,
    mut spawn: impl FnMut() -> io::Result<T>,
) -> io::Result<T> {
    let until = Instant::now() + limit;
    loop {
        match spawn() {
            Err(e) if e.kind() == io::ErrorKind::ExecutableFileBusy && Instant::now() < until => {
                std::thread::sleep(Duration::from_millis(10));
            }
            r => return r,
        }
    }
}

/// The system tools `install.sh` runs, linked into `dir` (made if needed),
/// with failing `brew` and `dpkg` stand-ins: a `PATH` of only this folder
/// (and the test's own stand-ins ahead of it) never reaches the machine's
/// own Homebrew, apt or any `telchar` installed in its system folders.
/// Returns `dir`.
#[cfg(unix)]
pub fn install_sh_tools(dir: &Path) -> std::path::PathBuf {
    const TOOLS: &[&str] = &[
        "awk",
        "basename",
        "cat",
        "chmod",
        "cp",
        "curl",
        "cut",
        "dirname",
        "env",
        "grep",
        "gzip",
        "head",
        "ls",
        "mkdir",
        "mktemp",
        "mv",
        "openssl",
        "readlink",
        "rm",
        "sed",
        "sh",
        "sha256sum",
        "shasum",
        "sleep",
        "sysctl",
        "tail",
        "tar",
        "tr",
        "uname",
    ];
    std::fs::create_dir_all(dir).unwrap();
    for t in TOOLS {
        let found = ["/usr/bin", "/bin", "/usr/sbin", "/sbin"]
            .iter()
            .map(|d| Path::new(d).join(t))
            .find(|p| p.is_file());
        if let Some(p) = found {
            let link = dir.join(t);
            if !link.exists() {
                std::os::unix::fs::symlink(p, link).unwrap();
            }
        }
    }
    for t in ["brew", "dpkg"] {
        write_executable(dir.join(t), "#!/bin/sh\nexit 1\n");
    }
    dir.to_path_buf()
}

#[cfg(test)]
#[cfg(unix)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::process::Command;

    fn mode(p: &Path) -> u32 {
        std::fs::metadata(p).unwrap().permissions().mode() & 0o777
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        v.sort();
        v
    }

    #[test]
    fn it_writes_an_executable_that_runs_at_once() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("hello world");
        write_executable(&p, "#!/bin/sh\nprintf '%s|' hi \"$@\"\n");
        assert_eq!(mode(&p), 0o755);
        assert_eq!(
            std::fs::read_to_string(&p).unwrap(),
            "#!/bin/sh\nprintf '%s|' hi \"$@\"\n"
        );
        let o = Command::new(&p).arg("it's").output().unwrap();
        assert!(o.status.success());
        assert_eq!(String::from_utf8_lossy(&o.stdout), "hi|it's|");
        // Nothing else is left beside it.
        assert_eq!(names(d.path()), ["hello world"]);
    }

    #[test]
    fn bytes_pass_through_unchanged() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("bin");
        // Not text, and longer than a pipe's buffer.
        let body: Vec<u8> = (0..200_000u32).map(|i| (i % 251) as u8).collect();
        write_executable(&p, body.as_slice());
        assert_eq!(std::fs::read(&p).unwrap(), body);
        write_executable(&p, b"");
        assert_eq!(std::fs::read(&p).unwrap(), b"");
        assert_eq!(mode(&p), 0o755);
    }

    /// Kills the child when dropped, so a failed assert leaves nothing
    /// running.
    struct Kill(std::process::Child);
    impl Drop for Kill {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    /// A running program is the busy file itself only when it's a binary
    /// (a script's running file is its interpreter), so this runs a copy
    /// of `sleep`.
    #[test]
    fn it_replaces_a_file_even_while_that_one_runs() {
        let sleep = ["/bin/sleep", "/usr/bin/sleep"]
            .into_iter()
            .find(|p| Path::new(p).exists())
            .expect("a sleep binary");
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("tool");
        std::fs::write(&p, "old").unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600)).unwrap();
        write_executable(&p, std::fs::read(sleep).unwrap());
        assert_eq!(mode(&p), 0o755);
        let running = Kill(Command::new(&p).arg("30").spawn().unwrap());
        // Writing a running binary in place fails on Linux (and on macOS
        // may crash it, so it isn't tried there) ...
        if cfg!(target_os = "linux") {
            let e = std::fs::OpenOptions::new()
                .write(true)
                .open(&p)
                .unwrap_err();
            assert_eq!(e.kind(), io::ErrorKind::ExecutableFileBusy, "{e}");
        }
        // ... but replacing it by a rename works.
        write_executable(&p, "#!/bin/sh\necho new\n");
        let o = Command::new(&p).output().unwrap();
        assert_eq!(String::from_utf8_lossy(&o.stdout), "new\n");
        assert_eq!(names(d.path()), ["tool"]);
        drop(running);
    }

    #[test]
    fn it_does_not_depend_on_the_tests_environment() {
        // A test may have emptied PATH; the writer uses absolute paths.
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("x");
        let o = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "tests::write_under_an_empty_path", "--nocapture"])
            .env("PATH", "")
            .env("TELCHAR_TEST_SUPPORT_TARGET", &p)
            .output()
            .unwrap();
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "#!/bin/sh\n");
    }

    /// Run by [`it_does_not_depend_on_the_tests_environment`] in a child
    /// with an empty PATH; on its own it does nothing.
    #[test]
    fn write_under_an_empty_path() {
        if let Some(p) = std::env::var_os("TELCHAR_TEST_SUPPORT_TARGET") {
            write_executable(Path::new(&p), "#!/bin/sh\n");
        }
    }

    #[test]
    #[should_panic(expected = "can't write the executable")]
    fn a_missing_folder_is_a_panic_that_names_the_file() {
        let d = tempfile::tempdir().unwrap();
        write_executable(d.path().join("no/such/dir/x"), "#!/bin/sh\n");
    }

    #[test]
    fn a_failed_write_leaves_no_temporary_file() {
        let d = tempfile::tempdir().unwrap();
        // The target is a folder, so the rename fails after the write.
        let target = d.path().join("dir");
        std::fs::create_dir(&target).unwrap();
        std::fs::write(target.join("keep"), "").unwrap();
        let e = try_write_executable(&target, b"#!/bin/sh\n").unwrap_err();
        assert!(!e.to_string().is_empty());
        assert_eq!(names(d.path()), ["dir"]);
        assert!(target.join("keep").exists());
    }

    /// The failure itself, made on purpose: a writer still open makes the
    /// file busy on Linux, and [`retry_busy`] runs it once that writer is
    /// gone.
    #[test]
    fn retry_busy_waits_for_the_writer_to_go() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("busy");
        write_executable(&p, "#!/bin/sh\necho ran\n");
        let writer = std::fs::OpenOptions::new().append(true).open(&p).unwrap();
        if cfg!(target_os = "linux") {
            let e = Command::new(&p).output().unwrap_err();
            assert_eq!(e.kind(), io::ErrorKind::ExecutableFileBusy, "{e}");
        }
        let closer = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(200));
            drop(writer);
        });
        let mut tries = 0;
        let o = retry_busy(|| {
            tries += 1;
            Command::new(&p).output()
        })
        .unwrap();
        closer.join().unwrap();
        assert_eq!(String::from_utf8_lossy(&o.stdout), "ran\n");
        if cfg!(target_os = "linux") {
            assert!(tries > 1, "{tries}");
        }
    }

    #[test]
    fn retry_busy_gives_up_after_its_limit() {
        let start = Instant::now();
        let mut tries = 0;
        let r: io::Result<()> = retry_busy_for(Duration::from_millis(100), || {
            tries += 1;
            Err(io::Error::from(io::ErrorKind::ExecutableFileBusy))
        });
        assert_eq!(r.unwrap_err().kind(), io::ErrorKind::ExecutableFileBusy);
        assert!(start.elapsed() >= Duration::from_millis(100));
        assert!(start.elapsed() < Duration::from_secs(5));
        assert!(tries > 1, "{tries}");
    }

    #[test]
    fn retry_busy_returns_other_results_at_once() {
        let mut tries = 0;
        let r: io::Result<()> = retry_busy(|| {
            tries += 1;
            Err(io::Error::from(io::ErrorKind::NotFound))
        });
        assert_eq!(r.unwrap_err().kind(), io::ErrorKind::NotFound);
        assert_eq!(tries, 1);
        assert_eq!(retry_busy(|| Ok(7)).unwrap(), 7);
    }
}
