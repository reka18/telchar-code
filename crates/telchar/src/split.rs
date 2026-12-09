//! Two Telchars installed (D85): the one running and another `telchar` on
//! `PATH` that's a different file with a different version or build. The
//! TUI says so once as it starts, `telchar --version` says so on stderr,
//! and `telchar upgrade` says when `PATH` runs a copy other than the one
//! it replaced.
//!
//! Nothing runs when every `telchar` on `PATH` is this very file. Another
//! copy is asked for its `--version`, with [`NO_CHECK_VAR`] set so it
//! doesn't look in turn, and given [`PROBE_TIMEOUT`] to answer.
//!
//! The notice says, for each other copy, who installed it ([`Installer`]:
//! Homebrew, apt, `cargo install`, or install.sh or by hand) and the
//! command that upgrades or removes it, as install.sh does before it
//! installs a second copy.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Set (to anything) to skip the check: in a copy asked for its version,
/// and in tests.
pub const NO_CHECK_VAR: &str = "TELCHAR_NO_SPLIT_CHECK";

/// How long another copy has to answer `--version`.
pub const PROBE_TIMEOUT: Duration = Duration::from_secs(3);

/// The program's name on `PATH`.
const NAME: &str = "telchar";

/// This build's version as `--version` shows it after `telchar `: the
/// version, then the build id in brackets when there is one
/// (`0.8.0 (1a2b3c4d5e6f)`), so builds of one version differ.
pub fn version() -> &'static str {
    static V: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    V.get_or_init(|| with_build(env!("CARGO_PKG_VERSION"), env!("TELCHAR_BUILD_ID")))
}

fn with_build(version: &str, build: &str) -> String {
    if build.is_empty() {
        version.to_string()
    } else {
        format!("{version} ({build})")
    }
}

/// A copy of Telchar: where it is, and its version as `--version` shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Copy {
    pub path: PathBuf,
    pub version: String,
}

/// Every `telchar` on `path` (a `PATH` value), in order: executable files
/// only, symlinks resolved, without repeats.
pub fn on_path(path: &OsStr) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    for dir in std::env::split_paths(path) {
        if dir.as_os_str().is_empty() || !dir.is_absolute() {
            continue;
        }
        let p = dir.join(NAME);
        if !is_executable(&p) {
            continue;
        }
        let p = p.canonicalize().unwrap_or(p);
        if !out.contains(&p) {
            out.push(p);
        }
    }
    out
}

#[cfg(unix)]
fn is_executable(p: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

#[cfg(not(unix))]
fn is_executable(p: &Path) -> bool {
    std::fs::metadata(p).is_ok_and(|m| m.is_file())
}

/// What `p --version` says after `telchar `, if it answers in time.
pub fn version_of(p: &Path) -> Option<String> {
    use std::io::Read;
    let mut child = std::process::Command::new(p)
        .arg("--version")
        .env(NO_CHECK_VAR, "1")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .ok()?;
    let deadline = std::time::Instant::now() + PROBE_TIMEOUT;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if std::time::Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(10));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
    let mut out = String::new();
    child.stdout.take()?.read_to_string(&mut out).ok()?;
    let line = out.lines().next()?.trim();
    let v = line.strip_prefix("telchar ")?.trim();
    (!v.is_empty()).then(|| v.chars().take(80).collect())
}

/// Who installed a copy of Telchar, told by where it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Installer {
    /// In a Homebrew Cellar (`/opt/homebrew/Cellar`, `/usr/local/Cellar`,
    /// `/home/linuxbrew`).
    Homebrew,
    /// A file of the `telchar` Debian package (dpkg's list of its files).
    Apt,
    /// In a folder `cargo install` puts binaries in.
    Cargo,
    /// In a folder another system package manager owns (`/usr/bin` not
    /// listed by dpkg, the Nix or Guix store, MacPorts' `/opt/local`,
    /// Snap, Flatpak): that package manager upgrades or removes it.
    System,
    /// Anything else: install.sh, or copied by hand. It upgrades itself.
    Other,
}

/// Where [`installer_of`] looks: the folders `cargo install` uses, and
/// dpkg's folder of package file lists. Tests give their own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Places {
    pub cargo_bins: Vec<PathBuf>,
    pub dpkg_info: PathBuf,
}

impl Places {
    /// This machine's: `$CARGO_HOME/bin`, `~/.cargo/bin`, and
    /// `/var/lib/dpkg/info`.
    pub fn here() -> Places {
        let mut cargo_bins = Vec::new();
        if let Some(c) = std::env::var_os("CARGO_HOME") {
            cargo_bins.push(PathBuf::from(c).join("bin"));
        }
        if let Some(h) = std::env::var_os("HOME") {
            cargo_bins.push(PathBuf::from(h).join(".cargo").join("bin"));
        }
        Places {
            cargo_bins,
            dpkg_info: PathBuf::from("/var/lib/dpkg/info"),
        }
    }
}

/// Whether dpkg lists `path` as a file of the `telchar` package (in
/// `info/telchar.list`, or `telchar:ARCH.list`).
pub fn dpkg_owns(path: &Path, info: &Path) -> bool {
    let Ok(dir) = std::fs::read_dir(info) else {
        return false;
    };
    let want = path.to_string_lossy();
    dir.flatten().any(|e| {
        let name = e.file_name();
        let name = name.to_string_lossy();
        let ours =
            name == "telchar.list" || (name.starts_with("telchar:") && name.ends_with(".list"));
        ours && std::fs::read_to_string(e.path())
            .is_ok_and(|l| l.lines().any(|l| l.trim_end() == want))
    })
}

/// Who installed the copy at `path`.
pub fn installer_of(path: &Path, places: &Places) -> Installer {
    let real = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    let in_cellar = |p: &Path| {
        let names: Vec<&str> = p
            .components()
            .filter_map(|c| c.as_os_str().to_str())
            .collect();
        names
            .windows(2)
            .any(|w| w[0] == "Cellar" && w[1] == "telchar")
            || p.starts_with("/home/linuxbrew")
    };
    if in_cellar(&real) || in_cellar(path) {
        return Installer::Homebrew;
    }
    if dpkg_owns(path, &places.dpkg_info) || dpkg_owns(&real, &places.dpkg_info) {
        return Installer::Apt;
    }
    let parent = |p: &Path| p.parent().map(Path::to_path_buf).unwrap_or_default();
    let cargo = places.cargo_bins.iter().any(|b| {
        let b2 = b.canonicalize().unwrap_or_else(|_| b.clone());
        [parent(path), parent(&real)]
            .iter()
            .any(|p| *p == *b || *p == b2)
    });
    if cargo {
        return Installer::Cargo;
    }
    // The folders `telchar upgrade` won't touch either.
    if crate::upgrade::detect(&real, &[]) == crate::upgrade::Detected::System {
        return Installer::System;
    }
    Installer::Other
}

/// `p` as a shell word: bare when it's only safe characters, otherwise in
/// single quotes.
fn shell_word(p: &Path) -> String {
    let s = p.to_string_lossy();
    if !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || "/._-+~:@,".contains(c))
    {
        s.into_owned()
    } else {
        format!("'{}'", s.replace('\'', "'\\''"))
    }
}

impl Installer {
    /// How the notice says to upgrade or remove the copy at `path`, after
    /// its label: both commands, or, for a system package, its package
    /// manager.
    pub fn how(&self, path: &Path) -> String {
        match self {
            Installer::System => "upgrade or remove it with that package manager".into(),
            _ => format!("`{}`, or `{}`", self.upgrade(path), self.remove(path)),
        }
    }

    /// Its name, as the notice gives it.
    pub fn label(&self) -> &'static str {
        match self {
            Installer::Homebrew => "Homebrew",
            Installer::Apt => "apt",
            Installer::Cargo => "cargo install",
            Installer::System => "a system package",
            Installer::Other => "install.sh or by hand",
        }
    }

    /// The command that upgrades the copy at `path`.
    pub fn upgrade(&self, path: &Path) -> String {
        match self {
            Installer::Homebrew => "brew upgrade reka18/tap/telchar".into(),
            Installer::Apt => "sudo apt update && sudo apt install --only-upgrade telchar".into(),
            Installer::Cargo => {
                "cargo install --locked --git https://github.com/reka18/telchar-code telchar".into()
            }
            Installer::System => "upgrade it with that package manager".into(),
            Installer::Other => format!("{} upgrade", shell_word(path)),
        }
    }

    /// The command that removes the copy at `path`.
    pub fn remove(&self, path: &Path) -> String {
        match self {
            Installer::Homebrew => "brew uninstall reka18/tap/telchar".into(),
            Installer::Apt => "sudo apt remove telchar".into(),
            Installer::Cargo => "cargo uninstall telchar".into(),
            Installer::System => "remove it with that package manager".into(),
            Installer::Other => format!("rm {}", shell_word(path)),
        }
    }
}

/// The notice for `current` and the `others` on `PATH`, `first` being the
/// one `PATH` runs: `None` when every other copy is the same version and
/// build. Each other copy comes with who installed it and how to upgrade
/// or remove it.
pub fn notice(
    current: &Copy,
    others: &[Copy],
    first: Option<&Path>,
    places: &Places,
) -> Option<String> {
    let differ: Vec<&Copy> = others
        .iter()
        .filter(|o| o.path != current.path && o.version != current.version)
        .collect();
    if differ.is_empty() {
        return None;
    }
    let list = differ
        .iter()
        .map(|o| {
            let by = installer_of(&o.path, places);
            format!(
                "{} ({}; {}: {})",
                o.path.display(),
                o.version,
                by.label(),
                by.how(&o.path)
            )
        })
        .collect::<Vec<_>>()
        .join(", ");
    let runs = match first {
        Some(f) if f == current.path => "this one".to_string(),
        Some(f) => f.display().to_string(),
        None => "neither".to_string(),
    };
    Some(format!(
        "Telchar is installed twice: this is {} ({}), and PATH also has {list}. `telchar` runs {runs}; remove the one you don't use.",
        current.path.display(),
        current.version
    ))
}

/// Check the copy at `exe` against every `telchar` on `path`. Runs another
/// copy only when there's one that's a different file.
pub fn check(exe: &Path, path: &OsStr) -> Option<String> {
    let exe = exe.canonicalize().unwrap_or_else(|_| exe.to_path_buf());
    let all = on_path(path);
    let others: Vec<Copy> = all
        .iter()
        .filter(|p| **p != exe)
        .filter_map(|p| {
            Some(Copy {
                path: p.clone(),
                version: version_of(p)?,
            })
        })
        .collect();
    if others.is_empty() {
        return None;
    }
    let me = Copy {
        path: exe,
        version: version().to_string(),
    };
    notice(
        &me,
        &others,
        all.first().map(PathBuf::as_path),
        &Places::here(),
    )
}

/// [`check`] for the running program and `$PATH`, unless
/// [`NO_CHECK_VAR`] is set.
pub fn check_here() -> Option<String> {
    if std::env::var_os(NO_CHECK_VAR).is_some() {
        return None;
    }
    let exe = std::env::current_exe().ok()?;
    check(&exe, &std::env::var_os("PATH")?)
}

/// After `telchar upgrade` replaced `exe`: a note when `PATH` runs another
/// file, so the upgrade wouldn't show.
pub fn path_runs_other(exe: &Path, path: &OsStr) -> Option<String> {
    let exe = exe.canonicalize().unwrap_or_else(|_| exe.to_path_buf());
    let first = on_path(path).into_iter().next()?;
    (first != exe).then(|| {
        format!(
            "Note: this upgraded {}, but `telchar` on your PATH runs {}, which wasn't changed. Remove one, or put {} first on your PATH.",
            exe.display(),
            first.display(),
            exe.parent().unwrap_or(Path::new("/")).display()
        )
    })
}

#[cfg(test)]
#[path = "split_tests.rs"]
mod tests;
