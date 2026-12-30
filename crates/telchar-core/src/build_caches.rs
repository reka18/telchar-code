//! Where sandboxed commands keep package caches
//! ([D129](../../../docs/decisions/d129.md), #483).
//!
//! Commands don't write your package caches (as in Claude Code's
//! sandbox). Telchar keeps its own instead: each sandboxed command (the
//! `shell` tool's, background jobs, command templates' `` !`cmd` `` and
//! `worktree.start`) gets the variables that put a tool's cache in
//! `caches/` in Telchar's scratch folder ([`crate::paths::tmp_dir`]),
//! which commands may write already. One folder serves every project and
//! session, kept between them, as your own caches are; [`sweep`] keeps it
//! under [`LIMIT`].
//!
//! - A variable already in the command's environment (yours, the
//!   session's, or a plugin's) wins, and one the command line sets
//!   replaces it as any inherited variable does.
//! - Only sandboxed commands get them: Telchar's own environment doesn't
//!   change, so nothing else it starts sees them.
//! - `"sandbox": {"caches": true}` keeps your own caches writable and sets
//!   no variables; `false` does neither ([`crate::sandbox::Caches`]).
//!
//! Cargo's home holds its config and credentials as well as its caches:
//! Telchar's Cargo home reads yours, never copying or changing them
//! ([`cargo_home`]). Gradle's home holds init scripts and properties too,
//! and nothing reads them from elsewhere, so it isn't moved: a Gradle
//! build is refused and offered `~/.gradle`.

use std::path::{Path, PathBuf};

/// What each variable is set to, in the caches' folder: Go's `GOPATH`
/// (its module cache and checksum database, and where `go install`
/// puts programs) and build cache, mage's compiled magefiles, npm's cache,
/// Corepack's downloads, pnpm's store and cache (pnpm 11 and later read
/// `pnpm_config_*`; npm warns about pnpm's names in `npm_config_*`),
/// pip's and uv's caches,
/// Cargo's home (see [`cargo_home`]), and Maven's local repository (as
/// `MAVEN_OPTS`, only when that isn't set, and the folder's path has no
/// spaces).
pub const VARS: &[(&str, &str)] = &[
    ("GOPATH", "go"),
    ("GOCACHE", "go-build"),
    ("MAGEFILE_CACHE", "mage"),
    ("npm_config_cache", "npm"),
    ("COREPACK_HOME", "corepack"),
    ("pnpm_config_store_dir", "pnpm-store"),
    ("pnpm_config_cache_dir", "pnpm"),
    ("PIP_CACHE_DIR", "pip"),
    ("UV_CACHE_DIR", "uv"),
    ("CARGO_HOME", "cargo"),
    ("MAVEN_OPTS", "maven"),
];

/// Cargo's files in its home that are yours, not cache: its config and
/// credentials (and their names before Cargo 1.39).
pub const CARGO_OWN: &[&str] = &["config.toml", "config", "credentials.toml", "credentials"];

/// The most the caches' folder may hold before [`sweep`] trims it.
pub const LIMIT: u64 = 20 * 1024 * 1024 * 1024;

/// The caches' folder in the scratch folder `tmp`.
pub fn root_in(tmp: &Path) -> PathBuf {
    tmp.join("caches")
}

/// The caches' folder for commands under `settings`: in Telchar's scratch
/// folder by default, `None` when `sandbox.caches` is set
/// ([`crate::sandbox::Caches`]).
pub fn root_for(settings: &crate::sandbox::Settings) -> Option<PathBuf> {
    (settings.caches() == crate::sandbox::Caches::Telchar)
        .then(|| root_in(&crate::paths::tmp_dir()))
}

/// Whether this Telchar runs as a headless agent ([`crate::agents::running`])
/// whose home is this process's.
pub fn in_agent() -> bool {
    let home = dirs::home_dir();
    is_agent(crate::agents::running().as_ref(), home.as_deref())
}

/// Whether `me` is an agent and `home` its home.
pub fn is_agent(me: Option<&crate::agents::Layout>, home: Option<&Path>) -> bool {
    match (me, home) {
        (Some(me), Some(home)) => {
            crate::sandbox::canonical(home) == crate::sandbox::canonical(&me.home())
        }
        _ => false,
    }
}

/// Whether `is_set` says the command's environment sets `k`: npm and pnpm
/// read their `npm_config_*` and `pnpm_config_*` variables in either
/// case, and pnpm 10 and older read its settings as `npm_config_*`.
fn set(k: &str, is_set: &dyn Fn(&str) -> bool) -> bool {
    let rest = k
        .strip_prefix("npm_config_")
        .or_else(|| k.strip_prefix("pnpm_config_"));
    is_set(k)
        || rest.is_some_and(|rest| {
            ["npm_config_", "NPM_CONFIG_", "pnpm_config_", "PNPM_CONFIG_"]
                .iter()
                .any(|pre| {
                    let r = if pre.starts_with(char::is_uppercase) {
                        rest.to_uppercase()
                    } else {
                        rest.to_string()
                    };
                    is_set(&format!("{pre}{r}"))
                })
        })
}

/// The variables a sandboxed command gets for the caches' folder `root`
/// (`None`: none), leaving out each that `is_set` says its environment
/// sets already. The scratch folder is made when missing, so the sandbox
/// can grant it, and so is Telchar's Cargo home when the command gets it
/// ([`cargo_home`]).
pub fn command_vars(root: Option<&Path>, is_set: &dyn Fn(&str) -> bool) -> Vec<(String, String)> {
    let yours = dirs::home_dir().map(|h| h.join(".cargo"));
    command_vars_in(root, yours.as_deref(), is_set)
}

/// [`command_vars`] with your own Cargo home at `yours` (`None`: no home
/// folder, so no Cargo home of Telchar's either).
pub fn command_vars_in(
    root: Option<&Path>,
    yours: Option<&Path>,
    is_set: &dyn Fn(&str) -> bool,
) -> Vec<(String, String)> {
    let Some(root) = root else {
        return Vec::new();
    };
    if let Some(tmp) = root.parent() {
        let _ = crate::paths::private_dir(tmp);
    }
    // Java splits `MAVEN_OPTS` at spaces.
    let spaced = root.display().to_string().contains(char::is_whitespace);
    let mut out = Vec::new();
    for (k, d) in VARS {
        if set(k, is_set) || (spaced && *k == "MAVEN_OPTS") {
            continue;
        }
        let p = root.join(d);
        if *k == "CARGO_HOME" && !yours.is_some_and(|y| cargo_home(&p, y).is_ok()) {
            continue;
        }
        let p = p.display().to_string();
        let v = if *k == "MAVEN_OPTS" {
            format!("-Dmaven.repo.local={p}")
        } else {
            p
        };
        out.push((k.to_string(), v));
    }
    out
}

/// Make Telchar's Cargo home `dir` read your own Cargo home `yours`: each
/// of [`CARGO_OWN`] there that exists is a symlink to yours, so Cargo
/// reads your config and credentials (and can't change them, as commands
/// can't write your Cargo home), and none is copied. A name that isn't
/// that link (missing, leading elsewhere, or a file a command put there)
/// is linked again; a folder there is left. `Err` when the folder can't
/// be made.
pub fn cargo_home(dir: &Path, yours: &Path) -> std::io::Result<()> {
    crate::paths::private_dir(dir)?;
    for name in CARGO_OWN {
        let target = yours.join(name);
        let link = dir.join(name);
        let theirs = std::fs::symlink_metadata(&target).is_ok();
        match std::fs::symlink_metadata(&link) {
            Ok(m) if m.is_dir() => continue,
            Ok(m) => {
                if theirs
                    && m.file_type().is_symlink()
                    && std::fs::read_link(&link).is_ok_and(|t| t == target)
                {
                    continue;
                }
                std::fs::remove_file(&link)?;
            }
            Err(_) => {}
        }
        if theirs {
            #[cfg(unix)]
            std::os::unix::fs::symlink(&target, &link)?;
        }
    }
    Ok(())
}

/// The caches' folder for a sweep: Telchar's, in its scratch folder.
pub fn own_root() -> PathBuf {
    root_in(&crate::paths::tmp_dir())
}

/// When `root` holds more than `limit` bytes, remove whole tool folders
/// in it, the least recently changed first, until it holds less; at most
/// once a day (a stamp file in `root` says when it last looked). What a
/// tool needs again is fetched again. Nothing is followed through a
/// symlink, and read-only folders (Go's module cache) are made writable
/// first. Returns the folders removed.
pub fn sweep(root: &Path, limit: u64) -> Vec<PathBuf> {
    let stamp = root.join(".swept");
    let day = std::time::Duration::from_secs(24 * 60 * 60);
    let recent = std::fs::metadata(&stamp)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.elapsed().ok())
        .is_some_and(|e| e < day);
    if recent || !root.is_dir() {
        return Vec::new();
    }
    let _ = std::fs::write(&stamp, "");
    trim(root, limit)
}

/// [`sweep`]'s trimming, now.
pub fn trim(root: &Path, limit: u64) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(root) else {
        return Vec::new();
    };
    let mut tools: Vec<(PathBuf, u64, std::time::SystemTime)> = entries
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .map(|e| {
            let p = e.path();
            let changed = newest(&p);
            (p.clone(), size(&p), changed)
        })
        .collect();
    let mut total: u64 = tools.iter().map(|t| t.1).sum();
    tools.sort_by_key(|t| t.2);
    let mut removed = Vec::new();
    for (p, n, _) in tools {
        if total <= limit {
            break;
        }
        writable(&p);
        if std::fs::remove_dir_all(&p).is_ok() {
            total = total.saturating_sub(n);
            removed.push(p);
        }
    }
    removed
}

/// Bytes under `p`, symlinks not followed.
fn size(p: &Path) -> u64 {
    let Ok(m) = std::fs::symlink_metadata(p) else {
        return 0;
    };
    if !m.is_dir() {
        return m.len();
    }
    std::fs::read_dir(p)
        .map(|es| es.flatten().map(|e| size(&e.path())).sum())
        .unwrap_or(0)
}

/// When `p` or an entry directly in it last changed.
fn newest(p: &Path) -> std::time::SystemTime {
    let time = |q: &Path| {
        std::fs::symlink_metadata(q)
            .and_then(|m| m.modified())
            .unwrap_or(std::time::UNIX_EPOCH)
    };
    std::fs::read_dir(p)
        .map(|es| es.flatten().map(|e| time(&e.path())).max())
        .ok()
        .flatten()
        .unwrap_or(std::time::UNIX_EPOCH)
        .max(time(p))
}

/// Give the owner write access to every folder under `p` (symlinks not
/// followed), so it can be removed.
fn writable(p: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let Ok(m) = std::fs::symlink_metadata(p) else {
            return;
        };
        if !m.is_dir() {
            return;
        }
        let mode = m.permissions().mode();
        if mode & 0o700 != 0o700 {
            let _ = std::fs::set_permissions(p, std::fs::Permissions::from_mode(mode | 0o700));
        }
        if let Ok(es) = std::fs::read_dir(p) {
            for e in es.flatten() {
                writable(&e.path());
            }
        }
    }
}

#[cfg(test)]
#[path = "build_caches_tests.rs"]
mod tests;
