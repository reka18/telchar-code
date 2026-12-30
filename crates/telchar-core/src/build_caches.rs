//! Where sandboxed commands keep package caches
//! ([D129](../../../docs/decisions/d129.md), #483).
//!
//! Commands don't write your package caches (as in Claude Code's
//! sandbox). Telchar keeps its own instead, in `caches/` in its data
//! folder ([`root`]): each sandboxed command (the `shell` tool's,
//! background jobs, command templates' `` !`cmd` `` and `worktree.start`)
//! gets the variables that put a tool's cache in a folder of its own there
//! ([`TOOLS`]), and may write those folders, not `caches/` itself.
//!
//! - **What Telchar does on disk:** it makes `caches/` and the tools'
//!   folders when they're missing ([`prepare`]), and nothing else: it never reads, changes or removes what's in them.
//!   One that isn't a real folder is left out, with its variables.
//! - **A variable you set wins** ([`command_vars`]), and the folder it
//!   names stays writable ([`your_dirs`]); one written out as the tool's
//!   default counts as unset.
//! - Only sandboxed commands get them: Telchar's own environment doesn't
//!   change, so nothing else it starts sees them.
//! - `"sandbox": {"caches": true}` keeps your own caches writable and sets
//!   no variables; `false` does neither ([`crate::sandbox::Caches`]).
//!
//! Cargo and Gradle aren't moved: their homes hold their config too. A
//! build that has to download is refused and offered the folder
//! ([`crate::sandbox::offer_folders`]: for Cargo, its registry and git
//! folders in one answer).

use std::path::{Path, PathBuf};

/// A tool's variable, its folder in `caches/`, and the folder in that
/// the variable names (empty: the folder itself).
pub struct Tool {
    pub var: &'static str,
    pub dir: &'static str,
    pub sub: &'static str,
}

const fn tool(var: &'static str, dir: &'static str, sub: &'static str) -> Tool {
    Tool { var, dir, sub }
}

/// The variables a sandboxed command gets: Go's `GOPATH` (its checksum
/// database), `GOMODCACHE` and `GOCACHE`, mage's compiled magefiles,
/// npm's cache, Corepack's downloads, pnpm's store and cache (pnpm 11
/// and later read `pnpm_config_*`; npm warns about pnpm's names in
/// `npm_config_*`), pip's and uv's caches, and Maven's local repository
/// (added to `MAVEN_OPTS`, yours included unless it names one, only when
/// the folder's path has no spaces).
pub const TOOLS: &[Tool] = &[
    tool("GOPATH", "go", ""),
    tool("GOMODCACHE", "go", "pkg/mod"),
    tool("GOCACHE", "go-build", ""),
    tool("MAGEFILE_CACHE", "mage", ""),
    tool("npm_config_cache", "npm", ""),
    tool("COREPACK_HOME", "corepack", ""),
    tool("pnpm_config_store_dir", "pnpm-store", ""),
    tool("pnpm_config_cache_dir", "pnpm", ""),
    tool("PIP_CACHE_DIR", "pip", ""),
    tool("UV_CACHE_DIR", "uv", ""),
    tool("MAVEN_OPTS", "maven", ""),
];

/// The tools' folders in `caches/`, each once.
pub fn dirs() -> Vec<&'static str> {
    let mut out: Vec<&'static str> = Vec::new();
    for t in TOOLS {
        if !out.contains(&t.dir) {
            out.push(t.dir);
        }
    }
    out
}

/// The caches' folder: `caches/` in Telchar's data folder, which commands
/// can't write (only the tools' folders in it).
pub fn root() -> PathBuf {
    crate::paths::data_dir().join("caches")
}

/// The caches' folder for commands under `settings`: [`root`] by
/// default, `None` when `sandbox.caches` is set
/// ([`crate::sandbox::Caches`]).
pub fn root_for(settings: &crate::sandbox::Settings) -> Option<PathBuf> {
    (settings.caches() == crate::sandbox::Caches::Telchar).then(root)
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

/// Whether `p` is a real folder of this user's, not writable by others.
pub(crate) fn real_dir(p: &Path) -> bool {
    std::fs::symlink_metadata(p).is_ok_and(|m| {
        if !m.is_dir() || m.file_type().is_symlink() {
            return false;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            // SAFETY: geteuid has no preconditions.
            m.uid() == unsafe { libc::geteuid() } && m.mode() & 0o022 == 0
        }
        #[cfg(not(unix))]
        true
    })
}

/// Make `p` (0700) when it's missing, and say whether it is then a real
/// folder of this user's. Another process making it meanwhile is fine.
pub(crate) fn make_dir(p: &Path) -> bool {
    if std::fs::symlink_metadata(p).is_err() {
        let mut b = std::fs::DirBuilder::new();
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut b, 0o700);
        if let Err(e) = b.create(p) {
            if e.kind() != std::io::ErrorKind::AlreadyExists {
                return false;
            }
        }
    }
    real_dir(p)
}

/// The tools' folders in `root` that commands may use, by their real
/// paths: Telchar's data folder when missing, then `root` and each
/// tool's folder are made when missing ([`make_dir`]); one that isn't a
/// real folder of this user's is left out, and when
/// `root` isn't, all are. Nothing in them is read or changed.
pub fn prepare(root: &Path) -> Vec<PathBuf> {
    let (Some(parent), Some(name)) = (root.parent(), root.file_name()) else {
        return Vec::new();
    };
    // Telchar's own data folder, which commands can't write, made as
    // Telchar makes it anyway: its real path.
    if std::fs::symlink_metadata(parent).is_err() {
        let _ = crate::paths::private_dir(parent);
    }
    let Ok(parent) = parent.canonicalize() else {
        return Vec::new();
    };
    let root = parent.join(name);
    if !make_dir(&root) {
        return Vec::new();
    }
    dirs()
        .into_iter()
        .map(|d| root.join(d))
        .filter(|d| make_dir(d))
        .collect()
}

/// [`prepare`]'s folder for tool folder `dir`, when it's ready.
fn ready_dir(ready: &[PathBuf], dir: &str) -> Option<PathBuf> {
    ready
        .iter()
        .find(|p| p.file_name().is_some_and(|n| n == dir))
        .cloned()
}

/// Tool variable `k`'s value in the environment `get` reads, when set and
/// not empty; npm and pnpm read their `npm_config_*` and `pnpm_config_*`
/// variables in either case, and pnpm 10 and older read its settings as
/// `npm_config_*`.
fn value(k: &str, get: &dyn Fn(&str) -> Option<String>) -> Option<String> {
    let found = |k: &str| get(k).filter(|v| !v.is_empty());
    if let Some(v) = found(k) {
        return Some(v);
    }
    let rest = k
        .strip_prefix("npm_config_")
        .or_else(|| k.strip_prefix("pnpm_config_"))?;
    ["npm_config_", "NPM_CONFIG_", "pnpm_config_", "PNPM_CONFIG_"]
        .iter()
        .find_map(|pre| {
            let r = if pre.starts_with(char::is_uppercase) {
                rest.to_uppercase()
            } else {
                rest.to_string()
            };
            found(&format!("{pre}{r}"))
        })
}

/// Where tool variable `k` puts its cache by default, in home `home`
/// (Go's module cache for a `GOPATH` of `gopath`); `None` for one that
/// isn't a path.
fn default_of(k: &str, home: &Path, gopath: &Path) -> Option<PathBuf> {
    let mac = cfg!(target_os = "macos");
    let caches = if mac {
        home.join("Library/Caches")
    } else {
        home.join(".cache")
    };
    Some(match k {
        "GOPATH" => home.join("go"),
        "GOMODCACHE" => gopath.join("pkg/mod"),
        "GOCACHE" => caches.join("go-build"),
        "MAGEFILE_CACHE" => home.join(".magefile"),
        "npm_config_cache" => home.join(".npm"),
        "COREPACK_HOME" => home.join(".cache/node/corepack"),
        "pnpm_config_store_dir" if mac => home.join("Library/pnpm/store"),
        "pnpm_config_store_dir" => home.join(".local/share/pnpm/store"),
        "pnpm_config_cache_dir" => caches.join("pnpm"),
        "PIP_CACHE_DIR" => caches.join("pip"),
        "UV_CACHE_DIR" => home.join(".cache/uv"),
        _ => return None,
    })
}

/// The first folder of a `GOPATH` value.
fn first_path(v: &str) -> PathBuf {
    std::env::split_paths(v).next().unwrap_or_default()
}

/// What you set tool variable `k` to in the environment `get` reads, when
/// it isn't the tool's default written out (`GOPATH=$HOME/go` is the
/// default, and gets Telchar's folder).
fn yours(k: &str, get: &dyn Fn(&str) -> Option<String>, home: &Path) -> Option<String> {
    let v = value(k, get)?;
    let gopath = value("GOPATH", get)
        .map(|g| first_path(&g))
        .unwrap_or_else(|| home.join("go"));
    let path = if k == "GOPATH" {
        first_path(&v)
    } else {
        PathBuf::from(&v)
    };
    match default_of(k, home, &gopath) {
        Some(d)
            if path.is_absolute()
                && crate::sandbox::canonical(&path) == crate::sandbox::canonical(&d) =>
        {
            None
        }
        _ => Some(v),
    }
}

/// Go's own settings file (`go env -w`): `$GOENV`, else `go/env` in the
/// user's config folder; `None` when `GOENV` is `off`.
fn go_env_file(get: &dyn Fn(&str) -> Option<String>) -> Option<PathBuf> {
    match get("GOENV").filter(|v| !v.is_empty()) {
        Some(v) if v == "off" => None,
        Some(v) => Some(PathBuf::from(v)),
        None => dirs::config_dir().map(|c| c.join("go/env")),
    }
}

/// `key`'s value in Go's settings file `file`, when it sets one.
fn go_env(file: Option<&Path>, key: &str) -> Option<String> {
    let text = std::fs::read_to_string(file?).ok()?;
    text.lines().find_map(|l| {
        let (k, v) = l.split_once('=')?;
        (k.trim() == key)
            .then(|| v.trim().trim_matches('"').to_string())
            .filter(|v| !v.is_empty())
    })
}

/// The variables a sandboxed command gets for the caches' folder `root`
/// (`None`: none), in the environment `get` reads (the command's: the
/// session's, else Telchar's), with home `home`:
///
/// - each tool's variable pointing into its folder, for the tools whose
///   folder [`prepare`] made, but where you set the variable yourself
///   ([`yours`]);
/// - `GOMODCACHE` with `GOPATH`, so Go's module cache goes there even
///   when `go env -w` set another (a `GOMODCACHE` you set wins; so does a
///   `GOPATH` of yours, and then neither is set);
/// - `GOBIN`, with `GOPATH`, as the folder `go install` used before
///   (yours, from your environment or `go env -w`, else your `GOPATH`'s
///   `bin`), so a program goes where your terminal finds it, or is refused
///   and offered as before.
pub fn command_vars(
    root: Option<&Path>,
    get: &dyn Fn(&str) -> Option<String>,
    home: Option<&Path>,
) -> Vec<(String, String)> {
    let (Some(root), Some(home)) = (root, home) else {
        return Vec::new();
    };
    let ready = prepare(root);
    // Java splits `MAVEN_OPTS` at spaces.
    let spaced = root.display().to_string().contains(char::is_whitespace);
    let gopath_yours = yours("GOPATH", get, home).is_some();
    let mut out = Vec::new();
    for t in TOOLS {
        let Some(dir) = ready_dir(&ready, t.dir) else {
            continue;
        };
        let theirs = yours(t.var, get, home);
        if theirs.is_some() && t.var != "MAVEN_OPTS" {
            continue;
        }
        let p = if t.sub.is_empty() {
            dir
        } else {
            dir.join(t.sub)
        };
        let p = p.display().to_string();
        let v = match t.var {
            "MAVEN_OPTS" if spaced => continue,
            // Yours, with the local repository added unless it names one.
            "MAVEN_OPTS" => match theirs {
                Some(o) if o.contains("-Dmaven.repo.local") => continue,
                Some(o) => format!("{o} -Dmaven.repo.local={p}"),
                None => format!("-Dmaven.repo.local={p}"),
            },
            "GOPATH" | "GOMODCACHE" if gopath_yours => continue,
            _ => p,
        };
        out.push((t.var.to_string(), v));
    }
    if out.iter().any(|(k, _)| k == "GOPATH") && value("GOBIN", get).is_none() {
        let file = go_env_file(get);
        if go_env(file.as_deref(), "GOBIN").is_none() {
            let gopath = value("GOPATH", get)
                .or_else(|| go_env(file.as_deref(), "GOPATH"))
                .map(|g| first_path(&g))
                .filter(|g| g.is_absolute())
                .unwrap_or_else(|| home.join("go"));
            out.push(("GOBIN".into(), gopath.join("bin").display().to_string()));
        }
    }
    out
}

/// The caches whose folder stays writable when you point them elsewhere
/// with your own variable, as before D129: npm's, pip's, and Go's module
/// and build caches. Others you point elsewhere are refused and offered.
pub const YOURS_WRITABLE: &[&str] = &[
    "npm_config_cache",
    "PIP_CACHE_DIR",
    "GOPATH",
    "GOMODCACHE",
    "GOCACHE",
];

/// The cache folders you point npm, pip or Go at with a variable in the
/// environment `get` reads (see [`yours`] and [`YOURS_WRITABLE`]): each
/// stays writable, as a `CARGO_TARGET_DIR` does. A `GOPATH` gives its
/// module cache (`pkg/mod`). Only absolute ones. The caller leaves out
/// one that is too broad or protected.
pub fn your_dirs(get: &dyn Fn(&str) -> Option<String>, home: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for t in TOOLS {
        if !YOURS_WRITABLE.contains(&t.var) {
            continue;
        }
        // A GOMODCACHE of yours names the module cache itself.
        if t.var == "GOPATH" && yours("GOMODCACHE", get, home).is_some() {
            continue;
        }
        let Some(v) = yours(t.var, get, home) else {
            continue;
        };
        let p = if t.var == "GOPATH" {
            first_path(&v)
        } else {
            PathBuf::from(v)
        };
        if !p.is_absolute() {
            continue;
        }
        if t.var == "GOPATH" {
            out.push(p.join("pkg/mod"));
        } else {
            out.push(p);
        }
    }
    out
}

/// A reader for the environment a command gets: the session's `env` when
/// it sets one, else Telchar's.
pub fn env_reader(
    env: Option<&std::collections::BTreeMap<String, String>>,
) -> impl Fn(&str) -> Option<String> + '_ {
    move |k: &str| match env {
        Some(e) => e.get(k).cloned(),
        None => std::env::var(k).ok(),
    }
}

#[cfg(test)]
#[path = "build_caches_tests.rs"]
mod tests;
