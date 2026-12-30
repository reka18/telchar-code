//! Build caches for a headless agent's shell commands (#483).
//!
//! An agent's `HOME` is its own folder, and its commands can't write it,
//! so a toolchain's default cache there fails (`go: could not create
//! module cache`). Instead, each sandboxed `shell` command an agent runs
//! (background jobs included) gets the variables that move only a tool's
//! cache to a folder in Telchar's scratch folder (`caches/` in
//! [`crate::paths::tmp_dir`], the agent's
//! `home/.local/share/telchar/tmp`), which its commands may write already
//! and which is kept between requests ([`VARS`]).
//!
//! - Only an agent's sandboxed commands get them: never Telchar's own
//!   environment, so nothing else it starts (MCP servers, language
//!   servers, formatters, hooks, plugins, Claude Code, the user's own
//!   `!command`) sees them.
//! - A variable already in the command's environment (set for the agent,
//!   by the session, or by a plugin) wins, and one the command line sets
//!   replaces it as any inherited variable.
//! - The agent's write folders don't change, and nothing in its home is
//!   made.
//!
//! Cargo and Gradle aren't moved: `CARGO_HOME` and `GRADLE_USER_HOME` are
//! their whole homes, config included, so neither can be moved alone.

use std::path::{Path, PathBuf};

/// What each variable is set to, in the caches' folder: Go's `GOPATH`
/// (its module cache and checksum database, and where `go install`
/// puts programs) and build cache, mage's compiled magefiles, npm's cache,
/// Corepack's downloads, pnpm's store and cache, pip's and uv's caches,
/// and Maven's local repository (as `MAVEN_OPTS`, only when that isn't
/// set, and the folder's path has no spaces).
pub const VARS: &[(&str, &str)] = &[
    ("GOPATH", "go"),
    ("GOCACHE", "go-build"),
    ("MAGEFILE_CACHE", "mage"),
    ("npm_config_cache", "npm"),
    ("COREPACK_HOME", "corepack"),
    ("npm_config_store_dir", "pnpm-store"),
    ("npm_config_cache_dir", "pnpm"),
    ("PIP_CACHE_DIR", "pip"),
    ("UV_CACHE_DIR", "uv"),
    ("MAVEN_OPTS", "maven"),
];

/// The caches' folder in the scratch folder `tmp`.
pub fn root_in(tmp: &Path) -> PathBuf {
    tmp.join("caches")
}

/// The caches' folder for this process: in Telchar's scratch folder when
/// it runs as a headless agent (see [`for_agent`]), else `None`.
pub fn root() -> Option<PathBuf> {
    let home = dirs::home_dir();
    for_agent(
        crate::agents::running().as_ref(),
        home.as_deref(),
        &crate::paths::tmp_dir(),
    )
}

/// The caches' folder for a Telchar running as agent `me` with the home
/// folder `home` and the scratch folder `tmp`: in `tmp` when `me` is an
/// agent and `home` is its home, else `None` (any other session,
/// including `telchar --headless` run by hand).
pub fn for_agent(
    me: Option<&crate::agents::Layout>,
    home: Option<&Path>,
    tmp: &Path,
) -> Option<PathBuf> {
    let me = me?;
    let home = crate::sandbox::canonical(home?);
    (home == crate::sandbox::canonical(&me.home())).then(|| root_in(tmp))
}

/// Whether `is_set` says the command's environment sets `k`: npm and pnpm
/// read their `npm_config_*` variables in either case.
fn set(k: &str, is_set: &dyn Fn(&str) -> bool) -> bool {
    is_set(k)
        || k.strip_prefix("npm_config_")
            .is_some_and(|rest| is_set(&format!("NPM_CONFIG_{}", rest.to_uppercase())))
}

/// The variables a sandboxed command gets for the caches' folder `root`
/// (`None`: none), leaving out each that `is_set` says its environment
/// sets already. The scratch folder is made when missing, so the sandbox
/// can grant it.
pub fn command_vars(root: Option<&Path>, is_set: &dyn Fn(&str) -> bool) -> Vec<(String, String)> {
    let Some(root) = root else {
        return Vec::new();
    };
    if let Some(tmp) = root.parent() {
        let _ = crate::paths::private_dir(tmp);
    }
    // Java splits `MAVEN_OPTS` at spaces.
    let spaced = root.display().to_string().contains(char::is_whitespace);
    VARS.iter()
        .filter(|(k, _)| !set(k, is_set) && !(spaced && *k == "MAVEN_OPTS"))
        .map(|(k, d)| {
            let p = root.join(d).display().to_string();
            let v = if *k == "MAVEN_OPTS" {
                format!("-Dmaven.repo.local={p}")
            } else {
                p
            };
            (k.to_string(), v)
        })
        .collect()
}

#[cfg(test)]
#[path = "build_caches_tests.rs"]
mod tests;
