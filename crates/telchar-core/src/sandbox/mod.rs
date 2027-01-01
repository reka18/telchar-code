//! The operating-system sandbox under the agent's shell commands (see
//! `docs/design/sandbox.md` and `docs/sandbox.md`).
//!
//! The command analysis ([`crate::tool::shell_scan`]) decides what to ask
//! about; the sandbox is the floor under it. Every command the agent runs
//! through `shell`, background jobs and everything they start included,
//! runs with a policy the kernel enforces:
//!
//! - **writes** only to the project, the session's own temp folder
//!   (`TMPDIR`), Telchar's scratch and tool-output folders, its own
//!   package caches' folders ([`crate::build_caches`]), `sandbox.write`,
//!   and the folders approved for that command;
//! - **reads** everywhere but the protected paths: the secret-file guards'
//!   folders and files ([`crate::permission::secret_guards`], tailbus's
//!   store among them), Telchar's own key and runtime files, and what a
//!   `read` deny rule names;
//! - **network** `all` (the default) or `none` (Unix sockets only).
//!
//! macOS runs each command under `sandbox-exec` with a profile made for it
//! ([`macos`]); Linux applies Landlock, a seccomp filter and
//! `no_new_privs` in the child before it runs the shell ([`linux`]). A
//! machine where neither works refuses agent commands unless
//! `sandbox.unsupported` is `"run"`.

use crate::permission::{Effect, Rule};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[cfg(target_os = "linux")]
pub mod linux;
pub mod macos;
pub mod tmp;

/// What commands may connect to.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Network {
    /// Anything, as without a sandbox.
    #[default]
    All,
    /// Listed hosts through a proxy: not built yet, so commands are
    /// refused with a message saying so.
    Allowlist,
    /// Local Unix sockets only.
    None,
}

impl Network {
    pub fn as_str(self) -> &'static str {
        match self {
            Network::All => "all",
            Network::Allowlist => "allowlist",
            Network::None => "none",
        }
    }
}

/// What to do on a machine that can't sandbox.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Unsupported {
    /// Refuse agent commands (the default).
    #[default]
    Refuse,
    /// Run them without a sandbox, with a notice once per session.
    Run,
}

/// The `sandbox` settings. Read from your own config only (the global
/// file, the per-repo files in the global folder, `$TELCHAR_CONFIG` and
/// `$TELCHAR_CONFIG_CONTENT`): Telchar reads no config from a
/// repository, so a repository can never set them.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// `false` turns the sandbox off. On when unset.
    pub enabled: Option<bool>,
    /// `all` (the default), `none`, or `allowlist` (not available yet).
    pub network: Option<Network>,
    /// Extra hosts for `allowlist`; accepted, unused until the proxy is
    /// built.
    pub allow: Vec<String>,
    /// Extra folders commands may always write (`~/` for the home folder).
    pub write: Vec<String>,
    /// Where commands keep package caches ([`Caches`],
    /// [D129](../../../../docs/decisions/d129.md)): unset, in Telchar's own
    /// folder; `true`, in your own caches (see [`cache_dirs`]), as before
    /// D129; `false`, nowhere.
    pub caches: Option<bool>,
    /// `refuse` (the default) or `run`.
    pub unsupported: Option<Unsupported>,
    /// Folders Telchar itself lets commands write, each the real path it
    /// checked (a headless agent's request: its worktree and its
    /// repository's `.git`, D110). Never read from config. Each is checked
    /// again whenever a command's policy is made ([`still_folder`]) and left
    /// out if it's no longer that folder. When there are any, they replace
    /// the project folder and its git folders: the project root is checked
    /// like the other write folders.
    #[serde(skip)]
    pub checked: Vec<PathBuf>,
}

/// Where a sandboxed command keeps package caches (`sandbox.caches`,
/// [D129](../../../../docs/decisions/d129.md)).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Caches {
    /// The default: in Telchar's own folder, through the tools' variables
    /// ([`crate::build_caches`]); a cache folder your own variable names,
    /// and a `CARGO_TARGET_DIR` you set, stay writable.
    Telchar,
    /// `true`: your own caches are writable ([`cache_dirs`]), and commands
    /// get no cache variables, as before D129.
    Yours,
    /// `false`: neither; a command that needs a cache is refused and
    /// offered its folder.
    Off,
}

impl Settings {
    /// Where commands keep package caches. In a headless agent `true` is
    /// the default: its own caches are in its home, which its commands
    /// never write.
    pub fn caches(&self) -> Caches {
        match self.caches {
            None => Caches::Telchar,
            Some(true) if crate::build_caches::in_agent() => Caches::Telchar,
            Some(true) => Caches::Yours,
            Some(false) => Caches::Off,
        }
    }

    pub fn enabled(&self) -> bool {
        self.enabled != Some(false)
    }

    pub fn network(&self) -> Network {
        self.network.unwrap_or_default()
    }

    pub fn unsupported(&self) -> Unsupported {
        self.unsupported.unwrap_or_default()
    }
}

static CURRENT: std::sync::RwLock<Option<Settings>> = std::sync::RwLock::new(None);

/// Make `settings` (a loaded config's) the settings in force for commands
/// whose session sets none of its own.
pub fn install(settings: &Settings) {
    *CURRENT.write().unwrap_or_else(|e| e.into_inner()) = Some(settings.clone());
}

/// The settings in force: the last config loaded's, else the defaults
/// (sandboxed).
pub fn current() -> Settings {
    CURRENT
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
        .unwrap_or_default()
}

/// Whether this machine can sandbox commands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Support {
    Yes,
    /// It can't; why, for messages and `telchar debug sandbox`.
    No(String),
    /// The check didn't answer in time ([`PROBE_LIMIT`], [`PROBE_TRIES`]
    /// times), so nobody knows; why. Never counts as supported, and isn't
    /// `No` either: `"unsupported": "run"` doesn't run commands unsandboxed
    /// on it ([`decide`]). Kept only for [`UNANSWERED_FOR`], then checked
    /// again.
    Unanswered(String),
}

/// How long one check whether the sandbox works may take. It normally
/// takes milliseconds.
pub const PROBE_LIMIT: std::time::Duration = std::time::Duration::from_secs(10);

/// How many times a check that doesn't answer is made before giving up.
pub const PROBE_TRIES: u32 = 2;

/// How long an unanswered check is the answer before the next caller
/// checks again: commands meanwhile are refused at once.
pub const UNANSWERED_FOR: std::time::Duration = std::time::Duration::from_secs(60);

/// Whether this machine can sandbox commands, worked out once: a `Yes` or
/// `No` is kept for the life of the process, an `Unanswered` only for
/// [`UNANSWERED_FOR`]. Callers at the same time share one check. Blocks the calling thread
/// while a check runs (at most [`PROBE_LIMIT`] × [`PROBE_TRIES`]); async
/// code calls [`support_async`].
pub fn support() -> Support {
    PROBE.get(probe)
}

/// [`support`], with a check that has to run made on a blocking thread,
/// never an async worker.
pub async fn support_async() -> Support {
    PROBE.get_async(probe).await
}

static PROBE: Probe = Probe::new();

/// One process's check whether the sandbox works: made by one caller at a
/// time, the others waiting for its answer; kept once it is `Yes` or `No`,
/// and for `unanswered_for` when it is `Unanswered`.
#[doc(hidden)]
pub struct Probe {
    state: std::sync::Mutex<ProbeState>,
    done: std::sync::Condvar,
    unanswered_for: std::time::Duration,
}

struct ProbeState {
    settled: Option<Support>,
    /// The last unanswered check, and when it ended.
    unanswered: Option<(std::time::Instant, Support)>,
    running: bool,
    /// Checks finished, and the last one's answer: what a caller that
    /// waited for a check gets when it didn't settle.
    finished: u64,
    last: Option<Support>,
}

impl Default for Probe {
    fn default() -> Self {
        Self::new()
    }
}

impl Probe {
    pub const fn new() -> Self {
        Self::with_unanswered_for(UNANSWERED_FOR)
    }

    /// A probe that keeps an unanswered check for `unanswered_for`.
    pub const fn with_unanswered_for(unanswered_for: std::time::Duration) -> Self {
        Probe {
            state: std::sync::Mutex::new(ProbeState {
                settled: None,
                unanswered: None,
                running: false,
                finished: 0,
                last: None,
            }),
            done: std::sync::Condvar::new(),
            unanswered_for,
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, ProbeState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The kept answer, if there is one: `Yes` or `No`, or an unanswered
    /// check less than `unanswered_for` ago.
    pub fn settled(&self) -> Option<Support> {
        let s = self.lock();
        self.kept(&s)
    }

    fn kept(&self, s: &ProbeState) -> Option<Support> {
        if let Some(a) = &s.settled {
            return Some(a.clone());
        }
        match &s.unanswered {
            Some((at, a)) if at.elapsed() < self.unanswered_for => Some(a.clone()),
            _ => None,
        }
    }

    /// The kept answer, else `check`'s (or, when another caller's check is
    /// running, that one's). A check that panics counts as unanswered.
    pub fn get(&self, check: impl FnOnce() -> Support) -> Support {
        let mut s = self.lock();
        if let Some(a) = self.kept(&s) {
            return a;
        }
        if s.running {
            let seen = s.finished;
            while s.finished == seen {
                s = self.done.wait(s).unwrap_or_else(|e| e.into_inner());
            }
            return s
                .settled
                .clone()
                .or_else(|| s.last.clone())
                .unwrap_or_else(|| Support::Unanswered("the check didn't finish".into()));
        }
        s.running = true;
        drop(s);
        let answer = std::panic::catch_unwind(std::panic::AssertUnwindSafe(check))
            .unwrap_or_else(|_| Support::Unanswered("the check failed unexpectedly".into()));
        let mut s = self.lock();
        s.running = false;
        s.finished += 1;
        if matches!(answer, Support::Unanswered(_)) {
            s.unanswered = Some((std::time::Instant::now(), answer.clone()));
        } else {
            s.settled = Some(answer.clone());
        }
        s.last = Some(answer.clone());
        drop(s);
        self.done.notify_all();
        answer
    }

    /// [`Probe::get`], waiting on a blocking thread unless the answer is
    /// kept already.
    pub async fn get_async(
        &'static self,
        check: impl FnOnce() -> Support + Send + 'static,
    ) -> Support {
        if let Some(a) = self.settled() {
            return a;
        }
        tokio::task::spawn_blocking(move || self.get(check))
            .await
            .unwrap_or_else(|e| Support::Unanswered(format!("the check failed: {e}")))
    }
}

#[cfg(target_os = "macos")]
fn probe() -> Support {
    macos::probe()
}

#[cfg(target_os = "linux")]
fn probe() -> Support {
    linux::probe()
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn probe() -> Support {
    Support::No(format!(
        "Telchar has no sandbox for {}",
        std::env::consts::OS
    ))
}

/// What happens to a session's commands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    /// They run in the sandbox.
    Enforce,
    /// They run without it, because the settings say so; the notice says
    /// why, once per session.
    Unsandboxed { notice: String },
    /// They are refused; the message says why and what to change.
    Refuse { message: String },
}

/// The setting that runs commands on a machine that can't sandbox.
pub const RUN_SETTING: &str = r#""sandbox": {"unsupported": "run"}"#;

/// What `settings` make of a session's commands whatever the machine can
/// do: the sandbox off, or `"network": "allowlist"`. Then nobody needs to
/// check whether the sandbox works ([`support`]).
pub fn decided_early(settings: &Settings) -> Option<Decision> {
    if !settings.enabled() {
        return Some(Decision::Unsandboxed {
            notice: "The sandbox is off (\"sandbox\": {\"enabled\": false} in your config): \
                     shell commands can write anywhere you can."
                .into(),
        });
    }
    if settings.network() == Network::Allowlist {
        return Some(Decision::Refuse {
            message: "Not run: \"sandbox\": {\"network\": \"allowlist\"} isn't available yet \
                      (it needs a proxy Telchar doesn't have yet). Set \"network\" to \"all\" \
                      or \"none\" in your config."
                .into(),
        });
    }
    None
}

/// What `settings` and `support` make of a session's commands.
pub fn decide(settings: &Settings, support: &Support) -> Decision {
    if let Some(d) = decided_early(settings) {
        return d;
    }
    match support {
        Support::Yes => Decision::Enforce,
        Support::No(why) => match settings.unsupported() {
            Unsupported::Run => Decision::Unsandboxed {
                notice: format!(
                    "This machine can't sandbox shell commands ({why}), and your config says \
                     to run them anyway (\"unsupported\": \"run\"): they can write anywhere \
                     you can."
                ),
            },
            Unsupported::Refuse => Decision::Refuse {
                message: format!(
                    "Not run: this machine can't sandbox shell commands ({why}), and Telchar \
                     doesn't run the agent's commands without one. To run them anyway, add \
                     {RUN_SETTING} to your config. `telchar debug sandbox` says more."
                ),
            },
        },
        // Not knowing isn't "can't": a busy machine whose check was slow
        // can sandbox, so `"unsupported": "run"` doesn't drop the sandbox
        // here.
        Support::Unanswered(why) => Decision::Refuse {
            message: format!(
                "Not run: Telchar couldn't tell whether this machine can sandbox shell \
                 commands ({why}), so it doesn't run the agent's commands. It checks again \
                 a minute after that check; if this keeps happening, `telchar debug sandbox` \
                 says more."
            ),
        },
    }
}

/// The policy one command runs with. Every path is absolute and canonical
/// (symlinks resolved, `/private/var` rather than `/var` on macOS); a
/// pattern is a permission pattern ([`crate::wildcard`]: `*` matches any
/// run of characters, `/` included) over such paths.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Policy {
    pub network: Network,
    /// Folders (and files) commands may write, everything under them
    /// included.
    pub write: Vec<PathBuf>,
    /// Never read or written. A pattern without a wildcard covers that
    /// path and everything under it.
    pub protected: Vec<String>,
    /// Inside the protected paths, what stays readable (never writable):
    /// `~/.ssh/known_hosts`, `~/.ssh/config`, public keys.
    pub readable: Vec<String>,
    /// Agent sockets commands may connect to (`SSH_AUTH_SOCK`, GPG's).
    pub sockets: Vec<PathBuf>,
    /// GPG's home folders the policy gives GPG its access in, outside the
    /// write folders: those the command line names (see
    /// [`gpg_home_problem`]), or when it names none, the environment's
    /// (`GNUPGHOME`, else `~/.gnupg`), whose keys are protected either
    /// way. A refusal inside one is never a folder to offer (see
    /// [`Refusal::Gpg`]).
    #[serde(default)]
    pub gpg_homes: Vec<PathBuf>,
    /// The session's own temp folder, `TMPDIR` for the command. Never
    /// protected, even inside a protected path: a tailbus bridge's run has
    /// its `TMPDIR`, where this folder is made, in tailbus's store.
    pub tmpdir: PathBuf,
}

impl Policy {
    /// Whether the policy lets a command write `path` (absolute; resolved
    /// as far as it exists).
    pub fn writes(&self, path: &Path) -> bool {
        let p = canonical(path);
        !self.protects(&p) && self.write.iter().any(|w| p.starts_with(w))
    }

    /// Whether `path` (canonical) is protected (readable carve-outs aside;
    /// see [`Policy::refuses_read`]). The session's own temp folder never
    /// is.
    pub fn protects(&self, path: &Path) -> bool {
        if self.in_tmpdir(path) {
            return false;
        }
        let s = path.display().to_string();
        self.protected.iter().any(|p| covers(p, &s))
    }

    /// Whether `path` is in the session's own temp folder.
    fn in_tmpdir(&self, path: &Path) -> bool {
        !self.tmpdir.as_os_str().is_empty() && path.starts_with(&self.tmpdir)
    }

    /// Whether the session's temp folder is inside a protected path, so
    /// the sandbox must open it again.
    pub fn tmpdir_reopened(&self) -> bool {
        let t = self.tmpdir.display().to_string();
        !self.tmpdir.as_os_str().is_empty() && self.protected.iter().any(|p| covers(p, &t))
    }

    /// The folders inside protected paths that lead to something open
    /// again (a readable carve-out, or a reopened temp folder), outermost
    /// first: a command may look them up (`cd`, `realpath`), but not list
    /// or read them.
    pub fn passages(&self) -> Vec<PathBuf> {
        // A pattern's fixed part ending in `/` (`~/.ssh/*.pub`) is a folder
        // whose entries are open: the folder itself leads to them.
        let mut ends: Vec<(PathBuf, usize)> = self
            .readable
            .iter()
            .map(|r| {
                let fixed = fixed_prefix(r);
                (PathBuf::from(fixed), usize::from(!fixed.ends_with('/')))
            })
            .collect();
        if self.tmpdir_reopened() {
            ends.push((self.tmpdir.clone(), 1));
        }
        let mut out: Vec<PathBuf> = Vec::new();
        for (end, skip) in ends {
            for a in end.ancestors().skip(skip) {
                let s = a.display().to_string();
                if a.parent().is_some()
                    && self.protected.iter().any(|p| covers(p, &s))
                    && !out.iter().any(|o| o == a)
                {
                    out.push(a.to_path_buf());
                }
            }
        }
        out.sort_by_key(|p| p.components().count());
        out
    }

    /// Whether reading `path` (canonical) is refused: it is protected, and
    /// no carve-out opens it again, or a protected path inside that
    /// carve-out ([`Policy::nested`]) covers it.
    pub fn refuses_read(&self, path: &Path) -> bool {
        let s = path.display().to_string();
        self.protects(path)
            && (!self.readable.iter().any(|p| covers(p, &s))
                || self.nested().iter().any(|p| covers(p, &s)))
    }

    /// The protected paths inside a readable carve-out. The more specific
    /// path wins, so they stay protected: in a tailbus bridge's run, whose
    /// `TMPDIR` is open again, the session temp folders' lock files
    /// (`.locks`) are in it.
    pub fn nested(&self) -> Vec<&str> {
        nested(&self.protected, &self.readable)
    }
}

/// The `protected` patterns inside a `readable` carve-out (see
/// [`Policy::nested`]): the part before a pattern's first wildcard is
/// under a carve-out, and longer than it.
fn nested<'a>(protected: &'a [String], readable: &[String]) -> Vec<&'a str> {
    protected
        .iter()
        .map(String::as_str)
        .filter(|p| {
            let f = fixed_prefix(p).trim_end_matches('/');
            readable.iter().any(|r| {
                let r_fixed = fixed_prefix(r).trim_end_matches('/');
                f.len() > r_fixed.len() && covers(r, f)
            })
        })
        .collect()
}

/// Whether pattern `p` covers `path`: a wildcard pattern matching it, or a
/// plain path that is it or a folder above it.
pub(crate) fn covers(p: &str, path: &str) -> bool {
    if has_wildcard(p) {
        crate::wildcard::matches(path, p, false)
    } else {
        let p = p.trim_end_matches('/');
        path == p || path.strip_prefix(p).is_some_and(|r| r.starts_with('/'))
    }
}

pub(crate) fn has_wildcard(p: &str) -> bool {
    p.contains(['*', '?'])
}

/// The part of a pattern before its first wildcard.
pub(crate) fn fixed_prefix(p: &str) -> &str {
    match p.find(['*', '?']) {
        Some(i) => &p[..i],
        None => p,
    }
}

/// `path` with symlinks resolved as far as it exists, the rest appended
/// as written (after `..` and `.` are applied).
pub fn canonical(path: &Path) -> PathBuf {
    let path = crate::tool::normalize(path);
    let mut existing = path.as_path();
    let mut rest: Vec<&std::ffi::OsStr> = Vec::new();
    loop {
        if let Ok(real) = existing.canonicalize() {
            let mut out = real;
            for r in rest.iter().rev() {
                out.push(r);
            }
            return out;
        }
        match (existing.parent(), existing.file_name()) {
            (Some(parent), Some(name)) => {
                rest.push(name);
                existing = parent;
            }
            _ => return path.clone(),
        }
    }
}

/// A pattern with its fixed part canonical: `~/.ssh/*` on a machine where
/// home is a symlink becomes the real home's.
fn canonical_pattern(p: &str) -> String {
    let fixed = fixed_prefix(p);
    // Up to the last `/` of the fixed part: the folder that exists.
    let cut = fixed.rfind('/').unwrap_or(0);
    let (dir, tail) = p.split_at(cut);
    if dir.is_empty() {
        return p.to_string();
    }
    let real = canonical(Path::new(dir));
    format!("{}{tail}", real.display())
}

/// Package caches outside the project that package managers write:
/// Cargo's registry and git checkouts (and its lock files), npm's cache,
/// pip's, and Go's module and build caches. Each honours its usual
/// variable (`CARGO_HOME`, `npm_config_cache`, `PIP_CACHE_DIR`,
/// `GOMODCACHE`, `GOCACHE`), and a `CARGO_TARGET_DIR` set for every build
/// is included too. Rustup's toolchains are not among them: a
/// toolchain runs outside the sandbox later, so a command must not be
/// able to change one.
pub fn cache_dirs() -> Vec<PathBuf> {
    let Some(home) = dirs::home_dir() else {
        return Vec::new();
    };
    let var = |k: &str| {
        std::env::var_os(k)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    };
    let cargo = var("CARGO_HOME").unwrap_or_else(|| home.join(".cargo"));
    let mut out = vec![
        cargo.join("registry"),
        cargo.join("git"),
        cargo.join(".package-cache"),
        cargo.join(".package-cache-mutate"),
        cargo.join(".global-cache"),
        var("npm_config_cache").unwrap_or_else(|| home.join(".npm")),
    ];
    match var("PIP_CACHE_DIR") {
        Some(p) => out.push(p),
        None => {
            out.push(home.join(".cache").join("pip"));
            if cfg!(target_os = "macos") {
                out.push(home.join("Library").join("Caches").join("pip"));
            }
        }
    }
    let gopath = var("GOPATH")
        .and_then(|g| std::env::split_paths(&g).next())
        .unwrap_or_else(|| home.join("go"));
    out.push(var("GOMODCACHE").unwrap_or_else(|| gopath.join("pkg").join("mod")));
    // A shared Cargo target folder set for every build is where builds go.
    if let Some(t) = cargo_target_dir() {
        out.push(t);
    }
    match var("GOCACHE") {
        Some(p) => out.push(p),
        None if cfg!(target_os = "macos") => {
            out.push(home.join("Library").join("Caches").join("go-build"))
        }
        None => out.push(home.join(".cache").join("go-build")),
    }
    out
}

/// The cache folders your own variables name, in the command's
/// environment (`env` when the session sets one, else Telchar's; see
/// [`crate::build_caches::your_dirs`]), by their real paths: each that
/// isn't too broad (see [`too_broad`]), protected, or holding something
/// protected, and in a headless agent nothing in its home, which its
/// commands never write.
pub fn your_cache_dirs(
    env: Option<&std::collections::BTreeMap<String, String>>,
    protected: &[String],
) -> Vec<PathBuf> {
    let Some(home) = dirs::home_dir() else {
        return Vec::new();
    };
    let real_home = canonical(&home);
    let agent = crate::build_caches::in_agent();
    let get = crate::build_caches::env_reader(env);
    crate::build_caches::your_dirs(&get, &home)
        .into_iter()
        .map(|d| canonical(&d))
        .filter(|d| {
            let s = d.display().to_string();
            !too_broad(d, Some(&real_home))
                && !protected.iter().any(|p| covers(p, &s))
                && !reaches_any(protected, &s)
                && !(agent && d.starts_with(&real_home))
        })
        .collect()
}

/// The folders to offer when the sandbox refused a write to `path`, whose
/// nearest folder is `folder`: `folder`, but for a write Cargo's own error
/// names (`cargo_writing`, see [`cargo_was_writing`]) in its caches (its `registry` or `git` folder, or its lock files, in
/// `CARGO_HOME` from the command's environment `env`, else `~/.cargo`),
/// both its `registry` and `git` folders, so one answer covers a build
/// (Cargo goes on without its lock files when it can't write them), and
/// never its whole home, which holds its config and `bin`.
pub fn offer_folders(
    path: &Path,
    folder: &Path,
    env: Option<&std::collections::BTreeMap<String, String>>,
    cargo_writing: bool,
) -> Vec<PathBuf> {
    if !cargo_writing {
        return vec![folder.to_path_buf()];
    }
    let get = crate::build_caches::env_reader(env);
    let cargo = get("CARGO_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| dirs::home_dir().map(|h| h.join(".cargo")));
    if let Some(cargo) = cargo.map(|c| canonical(&c)) {
        let path = canonical(path);
        let caches = [cargo.join("registry"), cargo.join("git")];
        let locks = [".package-cache", ".package-cache-mutate", ".global-cache"];
        if caches.iter().any(|c| path.starts_with(c)) || locks.iter().any(|l| path == cargo.join(l))
        {
            return caches.to_vec();
        }
    }
    vec![folder.to_path_buf()]
}

/// Make the offered folders that are missing (Cargo's `registry` and
/// `git` before its first download, and its home when there is none yet:
/// Landlock grants only folders that exist), each only when the folder it
/// goes in is, or can be made, a real folder of this user's; and return
/// those that may be granted: each that is then a real folder at the very
/// path the question named ([`still_folder`]).
pub fn make_offered(folders: &[PathBuf]) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for f in folders {
        if std::fs::symlink_metadata(f).is_err() {
            let Some(parent) = f.parent() else { continue };
            let parent_ok = if std::fs::symlink_metadata(parent).is_ok() {
                crate::build_caches::real_dir(parent)
            } else {
                parent.parent().is_some_and(crate::build_caches::real_dir)
                    && crate::build_caches::make_dir(parent)
            };
            if !parent_ok || !crate::build_caches::make_dir(f) {
                continue;
            }
        }
        if still_folder(f) {
            out.push(f.clone());
        }
    }
    out
}

/// Whether Cargo's own error names `path` as one it was writing: a
/// `failed to write`, `create`, `unpack` or `rename` line (`error:`,
/// `warning:` or a cause) naming it.
pub fn cargo_was_writing(output: &str, cwd: &Path, path: &Path) -> bool {
    output.lines().any(|l| {
        let t = l.trim_start();
        let t = t
            .strip_prefix("error: ")
            .or_else(|| t.strip_prefix("warning: "))
            .unwrap_or(t);
        ["write", "create", "unpack", "rename"]
            .iter()
            .any(|v| t.starts_with(&format!("failed to {v}")))
            && path_candidates(l).iter().any(|c| {
                let p = Path::new(c);
                let p = if p.is_absolute() {
                    canonical(p)
                } else {
                    canonical(&cwd.join(p))
                };
                p == path
            })
    })
}

/// A `CARGO_TARGET_DIR` set for every build, when absolute.
pub fn cargo_target_dir() -> Option<PathBuf> {
    std::env::var_os("CARGO_TARGET_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .filter(|t| t.is_absolute())
}

/// Rustup's folder, where its toolchains live: `RUSTUP_HOME` from the
/// command's environment (`env` when the session sets one, else
/// Telchar's own; a relative one is taken from `cwd`, as rustup does),
/// else `~/.rustup`; canonical. It is never among the write folders (see
/// [`cache_dirs`]); `None` without a home folder.
pub fn rustup_home(
    env: Option<&std::collections::BTreeMap<String, String>>,
    cwd: &Path,
) -> Option<PathBuf> {
    let set = match env {
        Some(e) => e.get("RUSTUP_HOME").map(std::ffi::OsString::from),
        None => std::env::var_os("RUSTUP_HOME"),
    }
    .filter(|v| !v.is_empty())
    // An absolute one replaces `cwd`.
    .map(|v| cwd.join(v));
    let dir = set.or_else(|| dirs::home_dir().map(|h| h.join(".rustup")))?;
    Some(canonical(&dir))
}

/// Whether `folder` is too broad to make writable: `/`, or `home` (the
/// home folder, canonical) or above it. Such a folder is never offered,
/// and never suggested for `sandbox.write`.
pub fn too_broad(folder: &Path, home: Option<&Path>) -> bool {
    folder.parent().is_none() || home.is_some_and(|h| h.starts_with(folder))
}

/// Whether adding `folder` to the write folders would let commands write
/// only to what it holds now: something in `protected` is under it, and
/// a sandbox that can only allow (Landlock, on Linux) grants such a folder
/// as its entries (see [`cover`]), so nothing new can be made directly in
/// it.
pub fn splits(folder: &Path, protected: &[String]) -> bool {
    reaches_any(protected, &folder.display().to_string())
}

/// What [`write_advice`] goes by besides the refused path and its folder.
#[derive(Clone, Debug, Default)]
pub struct AdviceFacts {
    /// The home folder, canonical: it and anything above it are never
    /// suggested (see [`too_broad`]).
    pub home: Option<PathBuf>,
    /// Rustup's folder (see [`rustup_home`]).
    pub rustup: Option<PathBuf>,
    /// Adding the folder would let commands write only to what it holds
    /// now (see [`splits`]); only ever true on Linux.
    pub split: bool,
}

impl AdviceFacts {
    /// The facts for a write refused in `folder` under `policy`, for a
    /// command run in `cwd` with the session's environment `env`.
    pub fn for_refusal(
        folder: &Path,
        policy: &Policy,
        env: Option<&std::collections::BTreeMap<String, String>>,
        cwd: &Path,
    ) -> Self {
        AdviceFacts {
            home: dirs::home_dir().map(|h| canonical(&h)),
            rustup: rustup_home(env, cwd),
            split: cfg!(target_os = "linux") && splits(folder, &policy.protected),
        }
    }
}

/// What to do about a write to `path` the sandbox refused, when the command
/// isn't run again with `folder` (the nearest folder that exists) added:
/// nobody could be asked, the answer was no, or a second folder was refused
/// after a rerun. (A rule or policy refusing the folder gets no advice: see
/// the `shell` tool.)
///
/// - A write under rustup's folder (see [`rustup_home`]) names that folder
///   and says to run rustup yourself: it is kept out of the write folders
///   on purpose.
/// - A folder too broad to make writable (see [`too_broad`]) isn't
///   suggested: a narrower one is asked for.
/// - Where adding the folder would let commands write only to what it holds
///   now ([`AdviceFacts::split`]), the new folder the command was making is
///   named, to make and add instead.
/// - Otherwise: add `folder` to `sandbox.write`.
pub fn write_advice(path: &Path, folder: &Path, facts: &AdviceFacts) -> String {
    const WRITE: &str = "\"sandbox\": {\"write\": [...]}";
    let home = facts.home.as_deref();
    if let Some(r) = facts
        .rustup
        .as_deref()
        .filter(|r| path.starts_with(r) && !too_broad(r, home))
    {
        return format!(
            "Commands can't change rustup's toolchains in {} on purpose, since a toolchain runs outside the sandbox later: run that rustup step yourself (for example `rustup toolchain install`), or add {} to {WRITE} in your config.",
            r.display(),
            r.display()
        );
    }
    if too_broad(folder, home) {
        return format!(
            "Telchar doesn't offer {} for writing; add a narrower folder to {WRITE} in your config if commands need it.",
            folder.display()
        );
    }
    if facts.split {
        let first = path
            .strip_prefix(folder)
            .ok()
            .and_then(|rest| rest.components().next())
            .map(|c| folder.join(c));
        return match first.filter(|f| !f.exists()) {
            Some(new) => format!(
                "{} holds files the sandbox protects, so on Linux adding it to {WRITE} would let commands write only to what it holds now: create {} yourself, then add that to {WRITE} in your config.",
                folder.display(),
                new.display()
            ),
            None => format!(
                "To let commands write to what {} holds now, add it to {WRITE} in your config; it holds files the sandbox protects, so on Linux new entries directly in it stay refused.",
                folder.display()
            ),
        };
    }
    format!(
        "To let commands write to {} from the start, add it to {WRITE} in your config.",
        folder.display()
    )
}

/// What the protected list is made from besides the rules: Telchar's own
/// key and runtime files (the remote-access key and database, the shell
/// daemon's and the bus's runtime folders, which hold their tokens) and,
/// on macOS, the lock files of the session temp folders under `tmp_root`
/// ([`tmp::root`]) and the keychains.
fn own_protected(tmp_root: &Path) -> Vec<String> {
    let data = crate::paths::data_dir();
    let state = crate::paths::state_dir();
    let mut out = vec![
        state.join("shelld").display().to_string(),
        state.join("bus").display().to_string(),
        format!("{}/remote*", state.display()),
    ];
    // The host's runtime folder (D92), which sits in the temp folder where
    // commands may write; its other files are outside every folder a
    // command may write, and the `edit` deny covers them for tools. Not on
    // Linux: an entry under the temp or runtime folder would split it into
    // one Landlock rule per entry, as for the daemons above.
    if cfg!(target_os = "macos") {
        if let Ok(d) = crate::host::dir() {
            out.push(d.display().to_string());
        }
    }
    // And in the old name's data folder, which the upgrade from 0.8 may
    // leave beside Telchar's (D104).
    for d in [data.clone(), crate::legacy::Place::beside(&data).old] {
        out.extend([
            format!("{}/remote-key*", d.display()),
            format!("{}/remote.db*", d.display()),
            format!("{}/{}", d.display(), crate::remote::UPLOADS_DIR),
            format!("{}/{}", d.display(), crate::remote::SHARES_DIR),
            format!("{}/remote", d.display()),
        ]);
    }
    // The sessions' buckets (D105): no command reads another session's
    // shared files. A session's own shared folder is opened again for its
    // commands ([`open_bucket`]).
    out.push(crate::session_bucket::root().display().to_string());
    // A daemon of the old name still running: its runtime folders. On Linux only
    // its state folder's: protecting entries of the runtime or temp folder
    // would split them into one Landlock rule each (the secret-file guards
    // still cover them there). Kept after the upgrade from 0.8 (D104).
    let old_state = crate::legacy::Place::beside(&state).old;
    out.extend(
        crate::legacy::old_runtime_paths()
            .into_iter()
            .filter(|p| cfg!(target_os = "macos") || Path::new(p).starts_with(&old_state)),
    );
    if cfg!(target_os = "macos") {
        // The session temp folders' lock files: a command holding one
        // could keep a folder from being removed, or stall another
        // session's commands (see [`tmp`]). Not on Linux, where it would
        // split `/tmp` into one Landlock rule per entry.
        out.push(tmp::locks_dir(tmp_root).display().to_string());
        if let Some(h) = dirs::home_dir() {
            out.push(h.join("Library").join("Keychains").display().to_string());
        }
        out.push("/Library/Keychains".into());
    }
    out
}

/// Let `policy`'s commands read session `owner`'s shared folder (D105)
/// and its artifacts folder (D106), inside the buckets' folder the policy
/// protects: readable, never writable.
pub fn open_bucket(policy: &mut Policy, owner: &str) {
    let b = crate::session_bucket::Buckets::here();
    for d in [b.shared_dir(owner), b.artifacts_dir(owner)]
        .into_iter()
        .flatten()
    {
        let d = canonical(&d).display().to_string();
        if !policy.readable.contains(&d) {
            policy.readable.push(d);
        }
    }
}

/// The protected paths and their readable carve-outs: the `read` secret
/// guards that name absolute paths, `read` deny rules that do, and
/// [`own_protected`]. Two guards are narrowed so agents keep working:
/// `~/.ssh` keeps `known_hosts`, `config` and public keys readable, and in
/// `~/.gnupg` only the private keys and revocation certificates are
/// protected (public keyrings and the trust database stay readable).
/// Guards on file names anywhere (`*.env`, `.git-credentials`) are left
/// to the permission rules: a sandbox can't express them without refusing
/// every project's `.env`. Inside tailbus's store, a bridge run's own
/// `TMPDIR` and attachments stay readable (see [`crate::tailbus_store`]).
pub fn protected(rules: &[Rule]) -> (Vec<String>, Vec<String>) {
    protected_from(
        &crate::permission::secret_guards(),
        &crate::tailbus_store::find().readable,
        rules,
        &tmp::root(),
    )
}

/// [`protected`] from the given secret guards, the folders inside
/// tailbus's store that stay readable, and the root of the session temp
/// folders ([`tmp::root`]).
pub fn protected_from(
    guards: &[Rule],
    open: &[PathBuf],
    rules: &[Rule],
    tmp_root: &Path,
) -> (Vec<String>, Vec<String>) {
    let homes: Vec<String> = dirs::home_dir()
        .into_iter()
        .flat_map(|h| {
            let real = h.canonicalize().ok();
            std::iter::once(h).chain(real)
        })
        .map(|h| h.display().to_string().trim_end_matches('/').to_string())
        .collect();
    let mut prot: Vec<String> = Vec::new();
    let mut readable: Vec<String> = Vec::new();
    let push = |v: &mut Vec<String>, p: String| {
        let p = canonical_pattern(&p);
        if !v.contains(&p) {
            v.push(p);
        }
    };
    let named = guards.iter().chain(rules.iter().filter(|r| {
        r.effect == Effect::Deny && r.action == "read" && !r.builtin && r.policy.is_none()
    }));
    for r in named {
        if r.action != "read" || !r.resource.starts_with('/') {
            continue;
        }
        if r.guard && r.effect != Effect::Ask {
            continue;
        }
        let res = r.resource.trim_end_matches('/');
        let gnupg = homes
            .iter()
            .find(|h| res == format!("{h}/.gnupg") || res == format!("{h}/.gnupg/*"));
        if let Some(h) = gnupg {
            for p in ["private-keys-v1.d", "secring.gpg", "openpgp-revocs.d"] {
                push(&mut prot, format!("{h}/.gnupg/{p}"));
            }
            continue;
        }
        if let Some(h) = homes.iter().find(|h| res == format!("{h}/.ssh")) {
            for p in ["known_hosts*", "config", "config.d/*", "*.pub"] {
                push(&mut readable, format!("{h}/.ssh/{p}"));
            }
        }
        // `<dir>/*` is the folder: protect it whole (its listing too).
        let res = res.strip_suffix("/*").unwrap_or(res);
        // A pattern inside a folder already protected whole adds nothing
        // (tailbus's store's `*.env.example`, which its guards ask about
        // and its carve-outs open again).
        let fixed = fixed_prefix(res).trim_end_matches('/');
        if has_wildcard(res)
            && prot
                .iter()
                .any(|q| !has_wildcard(q) && covers(q, &canonical_pattern(fixed)))
        {
            continue;
        }
        push(&mut prot, res.to_string());
    }
    for p in own_protected(tmp_root) {
        push(&mut prot, p);
    }
    for o in open {
        push(&mut readable, o.display().to_string());
    }
    (prot, readable)
}

/// The agent sockets a command may connect to: `SSH_AUTH_SOCK` from its
/// environment and GPG's agent sockets in its home folder (`GNUPGHOME`,
/// else `~/.gnupg`) and, on Linux, in `/run/user/<uid>/gnupg`.
pub fn agent_sockets(env: Option<&std::collections::BTreeMap<String, String>>) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let ssh = match env {
        Some(e) => e.get("SSH_AUTH_SOCK").cloned(),
        None => std::env::var("SSH_AUTH_SOCK").ok(),
    };
    if let Some(s) = ssh.filter(|s| s.starts_with('/')) {
        out.push(canonical(Path::new(&s)));
    }
    if let Some(g) = gnupg_home(env) {
        out.extend(gpg_sockets(&canonical(&g)));
    }
    if let Some(run) = gpg_socket_dir() {
        for name in ["S.gpg-agent", "S.keyboxd"] {
            let p = canonical(&run.join(name));
            if !out.contains(&p) {
                out.push(p);
            }
        }
    }
    out
}

/// GPG's home folder: `GNUPGHOME` from the command's environment, else
/// `~/.gnupg`.
fn gnupg_home(env: Option<&std::collections::BTreeMap<String, String>>) -> Option<PathBuf> {
    match env {
        Some(e) => e.get("GNUPGHOME").cloned(),
        None => std::env::var("GNUPGHOME").ok(),
    }
    .filter(|s| !s.is_empty())
    .map(PathBuf::from)
    .or_else(|| dirs::home_dir().map(|h| h.join(".gnupg")))
}

/// The files in a GPG home that only GPG's agent reads: the private keys
/// and revocation certificates. Protected in every home the policy gives
/// GPG, as they are in `~/.gnupg`.
const GPG_SECRETS: [&str; 3] = ["private-keys-v1.d", "secring.gpg", "openpgp-revocs.d"];

/// The files in a GPG home a command may write: `gpg` opens its trust
/// database for writing to check a signature or a key (it stops with
/// "Fatal: can't open '…/trustdb.gpg'" when it can't), and keeps its
/// random seed. Nothing else there: a writable `gpg-agent.conf` could
/// name a program for the agent to run outside the sandbox.
const GPG_WRITES: [&str; 2] = ["trustdb.gpg", "random_seed"];

/// The agent sockets in GPG home `home` (canonical).
fn gpg_sockets(home: &Path) -> Vec<PathBuf> {
    ["S.gpg-agent", "S.gpg-agent.extra", "S.keyboxd"]
        .iter()
        .map(|n| home.join(n))
        .collect()
}

/// Why the sandbox can't give GPG its access in `home`, a `GNUPGHOME` a
/// command line sets (absolute; `None` when it can): its agent sockets,
/// `trustdb.gpg` and `random_seed`, with the private keys protected.
/// `write` and `protected` are the policy's other write folders and
/// protected patterns. Refused: `/`, the home folder or a folder above
/// it, a shared temp folder, a protected path or one inside it (each also
/// through a symlink), and, outside the write folders, a folder that
/// isn't a GPG home (no keyring or trust database: two files could
/// otherwise be written in any folder) or whose `trustdb.gpg` or
/// `random_seed` is a symlink. A home inside a write folder is the
/// command's own: nothing is added for it (see [`policy`]).
pub fn gpg_home_problem(home: &Path, write: &[PathBuf], protected: &[String]) -> Option<String> {
    let shown = home.display();
    let real = canonical(home);
    let real_s = real.display().to_string();
    let what = "the sandbox only gives GPG a home folder of its own (its agent's sockets, \
                trustdb.gpg and random_seed)";
    let fix = "Set GNUPGHOME to the GPG home itself, such as ~/.gnupg, written as a plain path.";
    let users_home = dirs::home_dir().map(|h| canonical(&h));
    if real.parent().is_none() || users_home.as_ref().is_some_and(|h| h.starts_with(&real)) {
        return Some(format!(
            "Not run: GNUPGHOME={shown} is your home folder or a folder above it, and {what}. {fix}"
        ));
    }
    if protected.iter().any(|p| covers(p, &real_s)) {
        return Some(format!(
            "Not run: GNUPGHOME={shown} is a path the sandbox protects ({}), so commands \
             can't use it. {fix}",
            real.display()
        ));
    }
    if crate::permission::shared_dir(&real) && !write.iter().any(|w| real.starts_with(w)) {
        return Some(format!(
            "Not run: GNUPGHOME={shown} is a shared folder other users can write, and {what}. {fix}"
        ));
    }
    if write.iter().any(|w| real.starts_with(w)) {
        return None;
    }
    // A keyring (`public-keys.d` with keyboxd) or a trust database.
    let looks_like_home = ["pubring.kbx", "pubring.gpg", "public-keys.d", "trustdb.gpg"]
        .iter()
        .any(|f| real.join(f).exists());
    if !looks_like_home {
        return Some(format!(
            "Not run: GNUPGHOME={shown} isn't a GPG home (it has no keyring or trustdb.gpg), \
             and {what}. {fix} A new home goes in the project or $TMPDIR, or create it \
             yourself first."
        ));
    }
    for f in GPG_WRITES {
        let p = real.join(f);
        if std::fs::symlink_metadata(&p).is_ok_and(|m| m.file_type().is_symlink()) {
            return Some(format!(
                "Not run: {} is a symlink, and the sandbox only lets a command write GPG's own \
                 {f} in GNUPGHOME={shown}, not what a link points to. Replace the link with \
                 the file itself.",
                p.display()
            ));
        }
    }
    None
}

/// What a failed command couldn't do in a GPG home, read from its
/// output (see [`Refusal::Gpg`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GpgFailure {
    /// The GPG home.
    pub home: PathBuf,
    pub kind: GpgKind,
}

/// See [`GpgFailure`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GpgKind {
    /// GPG couldn't start or reach its agent (or `keyboxd`).
    Agent,
    /// GPG couldn't take a lock on its keyring ("can't allocate lock").
    Lock,
    /// Something wrote a file there other than GPG's lock files and
    /// sockets (`gpg-agent.conf`, `gpg.conf`, a keyring): the path.
    Write(PathBuf),
}

impl GpgFailure {
    /// The note for the command's result: [`gpg_note`],
    /// [`gpg_lock_note`] or [`gpg_write_note`].
    pub fn note(&self) -> String {
        match &self.kind {
            GpgKind::Agent => gpg_note(&self.home),
            GpgKind::Lock => gpg_lock_note(&self.home),
            GpgKind::Write(p) => gpg_write_note(&self.home, p),
        }
    }
}

/// The note added when the sandbox refused a write in GPG home `home`
/// that wasn't GPG starting its agent or locking its keyring: `path`.
pub fn gpg_write_note(home: &Path, path: &Path) -> String {
    format!(
        "The sandbox refused a write to {path} in GPG's home folder {home}. Telchar's \
         sandbox only lets a command write trustdb.gpg and random_seed there: a writable \
         GPG folder would let a command change how gpg-agent runs, and the agent runs \
         outside the sandbox. Make that change yourself, outside Telchar.",
        path = path.display(),
        home = home.display()
    )
}

/// What the notes end with: the model must not swap signing methods.
const GPG_DONT_SWAP: &str = "Don't sign another way instead (another key, SSH signing, or no \
signature): stop and say what failed.";

/// The note added when GPG couldn't take a lock in its home folder. Some
/// GnuPG builds (2.4 on Linux, for one) lock the keyring file even to
/// sign, with a lock file made next to it; the sandbox only lets a
/// command write `trustdb.gpg` and `random_seed` there.
pub fn gpg_lock_note(home: &Path) -> String {
    format!(
        "GPG couldn't take a lock on its keyring in {home}: this GnuPG makes lock files next to \
         the keyring even to sign, and Telchar's sandbox only lets a command write \
         trustdb.gpg and random_seed there (a writable GPG folder would let a command change \
         the agent's configuration). To sign in the sandbox, keep the keyring in keyboxd \
         (`use-keyboxd` in {home}/common.conf, GnuPG 2.4.1 or later, with keyboxd running), or \
         add `lock-never` to {home}/gpg.conf if nothing else writes that keyring at the same \
         time; or run the command outside Telchar. {GPG_DONT_SWAP}",
        home = home.display()
    )
}

/// The note added when GPG couldn't start or reach its agent in the
/// sandbox (see [`Refusal::Gpg`]).
pub fn gpg_note(home: &Path) -> String {
    format!(
        "GPG couldn't reach its agent for {home}. A command in Telchar's sandbox can't start \
         gpg-agent (an agent started there couldn't read the private keys, and would go on \
         running that way), so the agent must already be running. Start it outside Telchar, \
         for example with `GNUPGHOME={word} gpg-connect-agent /bye` in your own terminal, and \
         run the command again. {GPG_DONT_SWAP}",
        home = home.display(),
        word = shell_word(&home.display().to_string())
    )
}

/// `s` as one shell word: as it is when it has nothing the shell treats
/// specially, else in single quotes. A home named in a note can come
/// from a command's output; pasted, it must stay one word.
pub fn shell_word(s: &str) -> String {
    let plain = |c: char| c.is_ascii_alphanumeric() || "/._-+:@%,=".contains(c);
    if !s.is_empty() && s.chars().all(plain) {
        s.to_string()
    } else {
        format!("'{}'", s.replace('\'', "'\\''"))
    }
}

/// Where GPG puts its sockets on Linux (`/run/user/<uid>/gnupg`).
fn gpg_socket_dir() -> Option<PathBuf> {
    #[cfg(target_os = "linux")]
    {
        // SAFETY: getuid has no preconditions.
        let uid = unsafe { libc::getuid() };
        let d = PathBuf::from(format!("/run/user/{uid}/gnupg"));
        return d.is_dir().then_some(d);
    }
    #[allow(unreachable_code)]
    None
}

/// The session's own temp folder: a folder named after the session in
/// [`tmp::root`] (`telchar-sandbox-<uid>` in the system temp folder),
/// private to this user. Created when missing. See [`tmp`] for when it is
/// removed.
pub fn session_tmp(session_id: &str) -> std::io::Result<PathBuf> {
    tmp::session_tmp_in(&tmp::root(), session_id)
}

/// The folders a configured rule or a saved approval lets commands write
/// outside the project: `external_directory` allows naming one folder
/// (`/x/y/*` or `/x/y`), not a wildcard, `/`, the home folder or above it,
/// nor a shared temp folder. The permission rules don't tell reading from
/// writing apart, so an approval for a folder counts for both, as it does
/// for the `shell` tool's own checks.
pub fn approved_dirs(rules: &[Rule]) -> Vec<PathBuf> {
    let home = dirs::home_dir().map(|h| canonical(&h));
    let mut out: Vec<PathBuf> = Vec::new();
    for r in rules {
        if r.action != "external_directory" || r.effect != Effect::Allow || r.policy.is_some() {
            continue;
        }
        let base = r.resource.strip_suffix("/*").unwrap_or(&r.resource);
        let base = match base.strip_prefix("~/") {
            Some(rest) => match dirs::home_dir() {
                Some(h) => h.join(rest).display().to_string(),
                None => continue,
            },
            None => base.to_string(),
        };
        if !base.starts_with('/') || has_wildcard(&base) {
            continue;
        }
        let p = canonical(Path::new(&base));
        let broad = p.parent().is_none()
            || home.as_ref().is_some_and(|h| h.starts_with(&p))
            || crate::permission::shared_dir(&p);
        if !broad && !out.contains(&p) {
            out.push(p);
        }
    }
    out
}

/// What a policy is built from.
pub struct Inputs<'a> {
    /// The project folder (`None` when the session is in a folder too
    /// broad to be one: home or `/`).
    pub project: Option<&'a Path>,
    pub session_id: &'a str,
    pub settings: &'a Settings,
    /// Folders approved for this command (by its checks, or a rerun after
    /// the sandbox refused a write).
    pub grants: &'a [PathBuf],
    /// The configured rules and saved approvals.
    pub rules: &'a [Rule],
    /// The command's environment, when the session sets one.
    pub env: Option<&'a std::collections::BTreeMap<String, String>>,
    /// GPG home folders the command line sets (`GNUPGHOME=… git commit -S`,
    /// `export GNUPGHOME=…`), absolute. Each gets what the environment's
    /// home gets, unless [`gpg_home_problem`] refuses it: then it gets
    /// nothing (see [`check_gpg_homes`] for the refusal).
    pub gpg_homes: &'a [PathBuf],
}

/// The refusal for the first of `inp.gpg_homes` the sandbox can't give
/// GPG its access in (see [`gpg_home_problem`]); `Ok` when it can for
/// each.
pub fn check_gpg_homes(inp: &Inputs<'_>) -> std::io::Result<Result<(), String>> {
    if inp.gpg_homes.is_empty() {
        return Ok(Ok(()));
    }
    let tmpdir = session_tmp(inp.session_id)?;
    let write = write_folders(inp, &tmpdir);
    let (protected, _) = protected(inp.rules);
    for h in inp.gpg_homes {
        if let Some(why) = gpg_home_problem(h, &write, &protected) {
            return Ok(Err(why));
        }
    }
    Ok(Ok(()))
}

/// Build the policy for one command.
pub fn policy(inp: &Inputs<'_>) -> std::io::Result<Policy> {
    let tmpdir = session_tmp(inp.session_id)?;
    let mut write = write_folders(inp, &tmpdir);
    let (mut protected, readable) = protected(inp.rules);
    if inp.settings.caches() == Caches::Telchar {
        // Telchar's own environment: never a session's, which a server's
        // client sets.
        for d in your_cache_dirs(None, &protected) {
            if !write.iter().any(|w| d.starts_with(w)) {
                write.retain(|w| !w.starts_with(&d));
                write.push(d);
            }
        }
    }
    let mut sockets = agent_sockets(inp.env);
    // GPG's homes: those the command line sets that the sandbox can give
    // GPG (the others get nothing), then the environment's. A home inside
    // a write folder (a test's, in the project or `$TMPDIR`) is the
    // command's own and gets nothing more: protecting its keys there
    // wouldn't keep them from the command (it can move the folder they're
    // in), would stop an agent started there from reading them (and that
    // agent keeps running after the command), and on Linux would split
    // the write folder's rule (see [`cover`]).
    let folders = write.clone();
    let inside = |g: &Path| folders.iter().any(|w| g.starts_with(w));
    let mut homes: Vec<PathBuf> = Vec::new();
    let mut named = false;
    for h in inp.gpg_homes {
        if gpg_home_problem(h, &write, &protected).is_none() {
            named = true;
            let h = canonical(h);
            for s in gpg_sockets(&h) {
                if !sockets.contains(&s) {
                    sockets.push(s);
                }
            }
            if !inside(&h) && !homes.contains(&h) {
                homes.push(h);
            }
        }
    }
    let line_homes = homes.len();
    if let Some(g) = gnupg_home(inp.env).map(|g| canonical(&g)) {
        if !inside(&g) && !homes.contains(&g) {
            homes.push(g);
        }
    }
    for g in &homes {
        for name in GPG_SECRETS {
            // The path, and where a link there points (as for `~/.gnupg`).
            let p = g.join(name);
            for q in [p.clone(), canonical(&p)] {
                let q = q.display().to_string();
                if !protected.contains(&q) {
                    protected.push(q);
                }
            }
        }
        for name in GPG_WRITES {
            let p = g.join(name);
            // Never through a symlink: the file itself or nothing.
            if std::fs::symlink_metadata(&p).is_ok_and(|m| m.file_type().is_symlink()) {
                continue;
            }
            if !write.contains(&p) {
                write.push(p);
            }
        }
    }
    Ok(Policy {
        network: match inp.settings.network() {
            Network::None => Network::None,
            _ => Network::All,
        },
        write,
        protected,
        readable,
        sockets,
        tmpdir,
        // When the line sets a home, GPG's failures are put on it alone:
        // a home of its own inside a write folder isn't listed, and the
        // environment's isn't the one GPG used.
        gpg_homes: if named {
            homes.truncate(line_homes);
            homes
        } else {
            homes
        },
    })
}

/// The folders a command may write, GPG's files aside (see [`policy`]).
fn write_folders(inp: &Inputs<'_>, tmpdir: &Path) -> Vec<PathBuf> {
    let mut write: Vec<PathBuf> = Vec::new();
    let mut add = |p: PathBuf| {
        let p = canonical(&p);
        if !write.iter().any(|w| p.starts_with(w)) {
            write.retain(|w| !w.starts_with(&p));
            write.push(p);
        }
    };
    // A session Telchar gave checked folders (a headless agent's request,
    // D110) writes those, its project root among them, pinned when the
    // session opened and checked like the others below; its git folders
    // are its repository's `.git`, checked too. Nothing is taken from the
    // root's own `.git` file, which its commands can change.
    if inp.settings.checked.is_empty() {
        if let Some(p) = inp.project {
            add(p.to_path_buf());
            for g in git_dirs(p) {
                add(g);
            }
        }
    }
    add(tmpdir.to_path_buf());
    add(crate::paths::tmp_dir());
    add(crate::paths::session_output_dir(inp.session_id));
    match inp.settings.caches() {
        Caches::Yours => {
            for c in cache_dirs() {
                add(c);
            }
        }
        // Telchar's own tools' folders (never `caches/` itself), and
        // where you send builds, which isn't a package cache. The cache
        // folders your own variables name are added in [`policy`], where
        // the protected paths are known.
        Caches::Telchar => {
            for d in crate::build_caches::prepare(&crate::build_caches::root()) {
                if still_folder(&d) {
                    add(d);
                }
            }
            if let Some(t) = cargo_target_dir() {
                add(t);
            }
        }
        Caches::Off => {}
    }
    for w in &inp.settings.write {
        let p = match w.strip_prefix("~/") {
            Some(rest) => match dirs::home_dir() {
                Some(h) => h.join(rest),
                None => continue,
            },
            None if w == "~" => match dirs::home_dir() {
                Some(h) => h,
                None => continue,
            },
            None => PathBuf::from(w),
        };
        if p.is_absolute() {
            add(p);
        }
    }
    for c in &inp.settings.checked {
        if still_folder(c) {
            add(c.clone());
        }
    }
    for d in approved_dirs(inp.rules) {
        add(d);
    }
    for g in inp.grants {
        add(g.clone());
    }
    write
}

/// Whether `path`, a real path Telchar checked, is still that folder: a
/// directory, not a symlink, whose real path is still `path` (nothing on
/// the way was swapped for a link since).
pub fn still_folder(path: &Path) -> bool {
    path.is_absolute()
        && std::fs::symlink_metadata(path).is_ok_and(|m| m.is_dir() && !m.file_type().is_symlink())
        && path.canonicalize().is_ok_and(|r| r == path)
}

/// The git folders a linked worktree writes outside itself: its own git
/// folder (`.git` is a file naming it) and the common one it shares with
/// the main checkout. A commit in the worktree writes objects and refs
/// there. Nothing for an ordinary checkout, whose `.git` is inside it.
///
/// The `.git` file is the worktree's own, which its commands can change,
/// so what it names is checked each time, as git made it: the worktree's
/// git folder is a real folder `COMMON/worktrees/NAME` outside the
/// worktree, whose `gitdir` file leads back to this worktree's `.git`;
/// the common folder is a real git folder (`HEAD`, `objects`, `refs`)
/// outside the worktree, and is that git folder's `commondir`. Anything
/// else gives nothing.
pub fn git_dirs(project: &Path) -> Vec<PathBuf> {
    let dotgit = project.join(".git");
    // The file itself, never through a link.
    if !std::fs::symlink_metadata(&dotgit).is_ok_and(|m| m.is_file()) {
        return Vec::new();
    }
    let Ok(text) = std::fs::read_to_string(&dotgit) else {
        return Vec::new();
    };
    let Some(dir) = text.trim().strip_prefix("gitdir:") else {
        return Vec::new();
    };
    let dir = Path::new(dir.trim());
    let gitdir = if dir.is_absolute() {
        dir.to_path_buf()
    } else {
        project.join(dir)
    };
    let real_project = canonical(project);
    let outside = |p: &Path| !p.starts_with(&real_project) && !real_project.starts_with(p);
    let real_folder = |p: &Path| {
        std::fs::symlink_metadata(p).is_ok_and(|m| m.is_dir() && !m.file_type().is_symlink())
    };
    if !real_folder(&gitdir) {
        return Vec::new();
    }
    let gitdir = canonical(&gitdir);
    if !outside(&gitdir) {
        return Vec::new();
    }
    // It leads back here: git's own record of the worktree, outside it.
    let back = std::fs::read_to_string(gitdir.join("gitdir")).unwrap_or_default();
    let back = Path::new(back.trim());
    if !back.is_absolute() || canonical(back) != canonical(&dotgit) {
        return Vec::new();
    }
    // `COMMON/worktrees/NAME`, and `commondir` says so.
    let Some(common) = gitdir
        .parent()
        .filter(|w| w.file_name().is_some_and(|n| n == "worktrees"))
        .and_then(Path::parent)
        .map(Path::to_path_buf)
    else {
        return Vec::new();
    };
    let Ok(named) = std::fs::read_to_string(gitdir.join("commondir")) else {
        return Vec::new();
    };
    let named = Path::new(named.trim());
    let named = if named.is_absolute() {
        named.to_path_buf()
    } else {
        gitdir.join(named)
    };
    if !real_folder(&common)
        || canonical(&named) != common
        || !outside(&common)
        || !common.join("HEAD").is_file()
        || !real_folder(&common.join("objects"))
        || !real_folder(&common.join("refs"))
    {
        return Vec::new();
    }
    vec![gitdir, common]
}

/// The fewest paths that cover everything under `root` but what a
/// protected pattern covers, for a sandbox that can only allow (Landlock):
/// a folder with nothing protected under it is one entry; one with
/// something protected under it is replaced by its entries, each judged
/// the same way. Inside a protected folder, only the `readable` carve-outs
/// are listed. A symlink is listed only when what it points to isn't
/// protected. Entries made later directly in a split folder aren't
/// covered.
pub fn cover(root: &Path, protected: &[String], readable: &[String]) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let root_s = root.display().to_string();
    let prot_root = protected.iter().any(|p| covers(p, &root_s));
    walk(root, protected, readable, prot_root, 0, &mut out);
    out
}

/// What Landlock grants a command under `policy` (see [`linux`]): the
/// paths it may read, and the paths it may read and write. Reads cover
/// everything but the protected paths, their readable carve-outs
/// included; writes cover the write folders but the protected paths. The
/// session's own temp folder is in both, even inside a protected path.
pub fn landlock_paths(policy: &Policy) -> (Vec<PathBuf>, Vec<PathBuf>) {
    let reopened = policy.tmpdir_reopened();
    let mut readable = policy.readable.clone();
    if reopened {
        readable.push(policy.tmpdir.display().to_string());
    }
    let reads = cover(Path::new("/"), &policy.protected, &readable);
    let mut writes: Vec<PathBuf> = policy
        .write
        .iter()
        .flat_map(|w| cover(w, &policy.protected, &[]))
        .collect();
    if reopened {
        writes.push(policy.tmpdir.clone());
    }
    (reads, writes)
}

/// Whether something a pattern covers may be at or under `dir`.
fn reaches_under(p: &str, dir: &str) -> bool {
    let d = format!("{}/", dir.trim_end_matches('/'));
    let fixed = fixed_prefix(p);
    if has_wildcard(p) {
        fixed.starts_with(&d) || d.starts_with(fixed) || covers(p, dir)
    } else {
        let f = format!("{}/", fixed.trim_end_matches('/'));
        f.starts_with(&d)
    }
}

fn walk(
    dir: &Path,
    protected: &[String],
    readable: &[String],
    inside_protected: bool,
    depth: usize,
    out: &mut Vec<PathBuf>,
) {
    let dir_s = dir.display().to_string();
    if !inside_protected {
        if !protected.iter().any(|p| reaches_under(p, &dir_s)) {
            out.push(dir.to_path_buf());
            return;
        }
    } else if !readable.iter().any(|p| reaches_under(p, &dir_s)) {
        return;
    }
    // Deep trees with something protected at every level would be a
    // pattern problem: stop rather than walk the disk.
    if depth > 32 {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<PathBuf> = entries.filter_map(|e| e.ok().map(|e| e.path())).collect();
    entries.sort();
    // A protected path inside a carve-out stays protected.
    let nested = nested(protected, readable);
    for c in entries {
        let s = c.display().to_string();
        let prot = inside_protected || protected.iter().any(|p| covers(p, &s));
        let carved =
            readable.iter().any(|p| covers(p, &s)) && !nested.iter().any(|p| covers(p, &s));
        let Ok(meta) = std::fs::symlink_metadata(&c) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            // Landlock follows it: list it only when its target is fine.
            let Ok(real) = c.canonicalize() else { continue };
            let r = real.display().to_string();
            let target_prot =
                protected.iter().any(|p| covers(p, &r)) && !readable.iter().any(|p| covers(p, &r));
            if (!prot || carved) && !target_prot && !reaches_any(protected, &r) {
                out.push(c);
            }
            continue;
        }
        if prot && carved {
            if meta.is_dir() && nested.iter().any(|p| reaches_under(p, &s)) {
                // Granted entry by entry, but what is protected in it.
                walk(&c, protected, readable, false, depth + 1, out);
            } else {
                out.push(c);
            }
            continue;
        }
        if meta.is_dir() {
            walk(&c, protected, readable, prot, depth + 1, out);
        } else if !prot {
            out.push(c);
        }
    }
}

/// Whether something protected is under `dir` (so granting `dir` whole
/// would grant it).
fn reaches_any(protected: &[String], dir: &str) -> bool {
    protected.iter().any(|p| reaches_under(p, dir))
}

/// What a failed command's output says the sandbox refused: the first path
/// it names next to "Operation not permitted" or "Permission denied" that
/// the policy doesn't let it write, that this user could write without the
/// sandbox, and that isn't protected. The folder to offer is the path's
/// own when it is a folder, else the folder it is in (or the nearest one
/// that exists).
///
/// A GPG failure (see [`refusals`]) comes first.
pub fn refused_write(output: &str, cwd: &Path, policy: &Policy) -> Option<Refusal> {
    match refusals(output, cwd, policy) {
        (_, Some(f)) => Some(Refusal::Gpg(f)),
        (other, None) => other,
    }
}

/// What a failed command's output says the sandbox refused, in two parts:
/// the first refusal that isn't GPG's ([`Refusal::Write`] or
/// [`Refusal::Protected`], handled as any other), and GPG's failure, if
/// any (see [`gpg_refusal`]). A command that ran a script setting
/// `GNUPGHOME` and also wrote somewhere else gets both. GPG's own files
/// (its lock files and sockets, anywhere) and anything in one of the
/// policy's GPG homes are never the first part: those folders are never
/// offered for writing.
pub fn refusals(
    output: &str,
    cwd: &Path,
    policy: &Policy,
) -> (Option<Refusal>, Option<GpgFailure>) {
    (
        other_refusal(output, cwd, policy),
        gpg_refusal(output, cwd, policy),
    )
}

/// The first refusal in `output` that isn't GPG's (see [`refusals`]).
fn other_refusal(output: &str, cwd: &Path, policy: &Policy) -> Option<Refusal> {
    let lines: Vec<&str> = output.lines().collect();
    for (i, line) in lines.iter().enumerate() {
        let lower = line.to_ascii_lowercase();
        if !(lower.contains("operation not permitted")
            || lower.contains("permission denied")
            || lower.contains("read-only file system"))
        {
            continue;
        }
        let words = |l: &str| -> Vec<String> {
            path_candidates(l)
                .into_iter()
                .filter(|c| !ignored_refusal(c))
                .collect()
        };
        let mut found = words(line);
        if found.is_empty() {
            found = cargo_cause_path(&lines, i).into_iter().collect();
        }
        let reals: Vec<PathBuf> = found
            .into_iter()
            .map(|c| {
                let p = Path::new(&c);
                if p.is_absolute() {
                    canonical(p)
                } else {
                    canonical(&cwd.join(p))
                }
            })
            .collect();
        // A line about one of GPG's files is GPG's, whatever else a word
        // of it looks like (`'…/S.gpg-agent':` is also the word
        // `…/S.gpg-agent'`).
        let gpgs = reals
            .iter()
            .any(|r| !policy.protects(r) && gpgs_own(r, policy));
        for real in reals {
            if policy.protects(&real) {
                return Some(Refusal::Protected(real));
            }
            if gpgs || policy.writes(&real) || !writable_without_sandbox(&real) {
                continue;
            }
            let folder = if real.is_dir() {
                real.clone()
            } else {
                let mut f = real.parent().map(Path::to_path_buf).unwrap_or_default();
                while !f.as_os_str().is_empty() && !f.is_dir() {
                    match f.parent() {
                        Some(p) => f = p.to_path_buf(),
                        None => break,
                    }
                }
                f
            };
            return Some(Refusal::Write { path: real, folder });
        }
    }
    None
}

/// Whether `real`, refused, is GPG's and so never a folder to offer: one
/// of GPG's own lock files or sockets (see [`gpg_file_home`]) anywhere,
/// anything in one of the policy's GPG homes, or (on Linux) anything in
/// GPG's socket folder `/run/user/<uid>/gnupg`.
/// The path in Cargo's error form above cause line `i`: the line is only
/// the OS error (`Operation not permitted (os error 1)`), a `Caused by:`
/// line comes before it, and before that a `failed to …` line names the
/// path in backquotes (`failed to create directory `…``). Blank lines
/// between are skipped; anything else names nothing.
fn cargo_cause_path(lines: &[&str], i: usize) -> Option<String> {
    let cause = lines[i].trim();
    let os = [
        "Operation not permitted",
        "Permission denied",
        "Read-only file system",
    ];
    let only_os = os.iter().any(|e| {
        cause
            .strip_prefix(e)
            .is_some_and(|r| r.is_empty() || (r.starts_with(" (os error ") && r.ends_with(')')))
    });
    if !only_os {
        return None;
    }
    let mut above = lines[..i]
        .iter()
        .rev()
        .map(|l| l.trim())
        .filter(|l| !l.is_empty());
    if above.next()? != "Caused by:" {
        return None;
    }
    let named = above.next()?;
    let rest = named
        .strip_prefix("error: ")
        .unwrap_or(named)
        .strip_prefix("failed to ")?;
    let start = rest.find('`')? + 1;
    let len = rest[start..].find('`')?;
    let path = &rest[start..start + len];
    path.starts_with('/').then(|| path.to_string())
}

fn gpgs_own(real: &Path, policy: &Policy) -> bool {
    is_gpg_file(real)
        || policy.gpg_homes.iter().any(|h| real.starts_with(h))
        || (cfg!(target_os = "linux") && in_run_user_gnupg(real))
}

/// Whether `p` is in `/run/user/<uid>/gnupg`.
fn in_run_user_gnupg(p: &Path) -> bool {
    let mut c = p.components().skip(1);
    c.next().is_some_and(|x| x.as_os_str() == "run")
        && c.next().is_some_and(|x| x.as_os_str() == "user")
        && c.next().is_some()
        && c.next().is_some_and(|x| x.as_os_str() == "gnupg")
}

/// The lock files GnuPG takes (`<file>.lock`) in its home folder, and in
/// its `public-keys.d` (keyboxd's database).
const GPG_LOCKS: &[&str] = &[
    "pubring.kbx.lock",
    "pubring.gpg.lock",
    "secring.gpg.lock",
    "trustdb.gpg.lock",
    "gnupg_spawn_agent_sentinel.lock",
    "gnupg_spawn_keyboxd_sentinel.lock",
    "pubring.db.lock",
];

/// The sockets GnuPG's daemons make in their home folder (or, on Linux,
/// in `/run/user/<uid>/gnupg/…`).
const GPG_SOCKETS: &[&str] = &[
    "S.gpg-agent",
    "S.gpg-agent.ssh",
    "S.gpg-agent.extra",
    "S.gpg-agent.browser",
    "S.keyboxd",
    "S.scdaemon",
    "S.dirmngr",
];

/// Whether `path`'s name is one of GPG's own files: the temporary file
/// of a dotlock (`.#lk0x<hex>.<host>.<pid>`), one of [`GPG_LOCKS`] or
/// one of [`GPG_SOCKETS`].
fn is_gpg_file(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    if let Some(rest) = name.strip_prefix(".#lk0x") {
        let hex = rest.split('.').next().unwrap_or("");
        return !hex.is_empty()
            && hex.bytes().all(|b| b.is_ascii_hexdigit())
            && rest.len() > hex.len() + 1;
    }
    GPG_LOCKS.contains(&name) || GPG_SOCKETS.contains(&name)
}

/// The GPG home folder a refused GPG file `path` (absolute, as refused)
/// is in: the folder it's in, or for keyboxd's `public-keys.d` the one
/// above. `None` for anything that isn't one of GPG's own files (see
/// [`is_gpg_file`]), for one in `/` or straight under it, and on Linux
/// for one in `/run/user/<uid>/gnupg`, which says nothing about which
/// home. The home comes from what a command printed, so it's only ever
/// named in a note (quoted as a shell word), never given any access.
fn gpg_file_home(path: &Path) -> Option<PathBuf> {
    if !path.is_absolute() || !is_gpg_file(path) {
        return None;
    }
    if cfg!(target_os = "linux") && in_run_user_gnupg(path) {
        return None;
    }
    let mut home = path.parent()?;
    if home.file_name().is_some_and(|n| n == "public-keys.d") {
        home = home.parent()?;
    }
    // Not `/` or a folder straight under it (`/tmp`, `/Users`).
    home.parent()?.parent()?;
    Some(home.to_path_buf())
}

/// What a failed command's output says it couldn't do in a GPG home:
/// - a refused lock file or socket (see [`is_gpg_file`]) in one of the
///   policy's homes: GPG starting its agent, or locking its keyring when
///   it says "can't allocate lock";
/// - any other refused write there (`gpg-agent.conf`, a keyring): the
///   folder isn't writable from the sandbox;
/// - a refused lock file or socket anywhere else (a `GNUPGHOME` only the
///   run knows, set in a script): the same, for the home its path names
///   (see [`gpg_file_home`]);
/// - GPG saying it has no agent (or no `keyboxd`), with no refused path
///   naming a GPG home: the first of the policy's homes (one the command
///   line names comes first), if it has any.
///
/// None of these is a folder to offer. An agent started in the sandbox in
/// a policy home can't read the private keys, and keeps running that way
/// after the command; one started in a home only the run knows (whose
/// keys aren't protected) could read them.
fn gpg_refusal(output: &str, cwd: &Path, policy: &Policy) -> Option<GpgFailure> {
    // `gpg: can't allocate lock for '…/pubring.kbx'`: the keyring lock,
    // before any agent.
    let lock = output.lines().any(|l| {
        let l = l.trim_start().to_ascii_lowercase();
        l.starts_with("gpg:") && l.contains("can't allocate lock for")
    });
    let daemon = if lock { GpgKind::Lock } else { GpgKind::Agent };
    let mut said = false;
    for line in output.lines() {
        let lower = line.to_ascii_lowercase();
        let refused = lower.contains("operation not permitted")
            || lower.contains("permission denied")
            || lower.contains("read-only file system");
        if refused {
            for cand in path_candidates(line) {
                if ignored_refusal(&cand) {
                    continue;
                }
                let p = Path::new(&cand);
                let abs = if p.is_absolute() {
                    p.to_path_buf()
                } else {
                    cwd.join(p)
                };
                let real = canonical(&abs);
                if policy.protects(&real) || policy.writes(&real) {
                    continue;
                }
                let own = is_gpg_file(&real);
                if let Some(h) = policy.gpg_homes.iter().find(|h| real.starts_with(h)) {
                    let kind = if own {
                        daemon.clone()
                    } else {
                        GpgKind::Write(real)
                    };
                    return Some(GpgFailure {
                        home: h.clone(),
                        kind,
                    });
                }
                if let Some(home) = gpg_file_home(&real) {
                    return Some(GpgFailure {
                        home,
                        kind: daemon.clone(),
                    });
                }
            }
        }
        // Its key database daemon (`keyboxd`, GnuPG 2.4's default for a
        // new home) starts the same way.
        let gpg = lower.trim_start().starts_with("gpg:");
        let no_daemon = [
            "can't allocate lock for",
            "no agent running",
            "connect to the gpg-agent",
            "no keybox daemon running",
            "connect to the keyboxd",
        ];
        if gpg && no_daemon.iter().any(|m| lower.contains(m)) {
            said = true;
        }
    }
    let first = policy.gpg_homes.first()?;
    said.then(|| GpgFailure {
        home: first.clone(),
        kind: daemon,
    })
}

/// Refusals that don't make a command fail and aren't worth a folder:
/// Xcode's `xcrun` (behind `/usr/bin/git`, `make`, `clang` and the other
/// developer-tool shims on macOS) notes it couldn't write its cache of
/// tool paths, `xcrun_db`, in the per-user temp folder, and goes on.
/// That cache must stay unwritable: an entry planted there could point a
/// later `xcrun` outside the sandbox at another program.
fn ignored_refusal(path: &str) -> bool {
    Path::new(path)
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.starts_with("xcrun_db"))
}

/// What the sandbox refused, read from a command's output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    /// A write to `path` outside the folders the command may write;
    /// `folder` is what to offer.
    Write { path: PathBuf, folder: PathBuf },
    /// A protected path.
    Protected(PathBuf),
    /// GPG couldn't start or reach its agent, or lock its keyring, in a
    /// GPG home, or something else was refused a write there (see
    /// [`GpgFailure::note`]).
    Gpg(GpgFailure),
}

/// Whether this process (outside any sandbox) could write `path`: it, or
/// the nearest folder above it that exists, is writable to this user.
fn writable_without_sandbox(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        let mut p = path;
        loop {
            if std::fs::symlink_metadata(p).is_ok() {
                let Ok(c) = std::ffi::CString::new(p.as_os_str().as_bytes()) else {
                    return false;
                };
                // SAFETY: `c` is a valid NUL-terminated path.
                return unsafe { libc::access(c.as_ptr(), libc::W_OK) } == 0;
            }
            match p.parent() {
                Some(parent) => p = parent,
                None => return false,
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        false
    }
}

/// The path-like words of an error line: quoted strings and words with a
/// `/` in them, without a trailing `:` or `,`.
fn path_candidates(line: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    // Quoted: '…', "…", `…', ‘…’.
    for (open, close) in [
        ('\'', '\''),
        ('"', '"'),
        ('`', '\''),
        ('‘', '’'),
        ('“', '”'),
    ] {
        let mut rest = line;
        while let Some(i) = rest.find(open) {
            let after = &rest[i + open.len_utf8()..];
            let Some(j) = after.find(close) else { break };
            let q = &after[..j];
            if q.contains('/') && !out.iter().any(|o| o == q) {
                out.push(q.to_string());
            }
            rest = &after[j + close.len_utf8()..];
        }
    }
    for w in line.split_whitespace() {
        let w = w.trim_matches(|c: char| "'\"`‘’“”(),;".contains(c));
        // `'/x/f':` is the word `/x/f` too.
        let w = w
            .trim_end_matches(':')
            .trim_matches(|c: char| "'\"`‘’“”".contains(c));
        if w.contains('/') && !w.contains("://") && !out.iter().any(|o| o == w) {
            out.push(w.to_string());
        }
    }
    out
}

/// The note added to a `sudo` command's refusal.
pub const SUDO_NOTE: &str = "sudo can't gain privileges inside Telchar's sandbox, so the agent \
can't run it. A way to enter your password for one command, which then runs that command \
outside the sandbox, is planned (docs/design/askpass.md). Until then, run it yourself in your \
own terminal.";

/// Whether `program` (a command's first word) is `sudo` or `doas`.
pub fn is_sudo(program: &str) -> bool {
    let name = program.rsplit('/').next().unwrap_or(program);
    matches!(name, "sudo" | "doas")
}

/// A human-readable description of a policy, for `telchar debug
/// sandbox`.
pub fn describe(policy: &Policy) -> String {
    let mut s = String::new();
    s.push_str(&format!("network: {}\n", policy.network.as_str()));
    s.push_str(&format!("TMPDIR: {}\n", policy.tmpdir.display()));
    s.push_str("write:\n");
    for w in &policy.write {
        s.push_str(&format!("  {}\n", w.display()));
    }
    s.push_str("read: everywhere except\n");
    for p in &policy.protected {
        s.push_str(&format!("  {p}\n"));
    }
    if !policy.readable.is_empty() {
        s.push_str("still readable inside those:\n");
        for p in &policy.readable {
            s.push_str(&format!("  {p}\n"));
        }
    }
    if policy.tmpdir_reopened() {
        s.push_str(&format!(
            "TMPDIR is inside those, and stays readable and writable: {}\n",
            policy.tmpdir.display()
        ));
    }
    s.push_str("agent sockets:\n");
    for p in &policy.sockets {
        s.push_str(&format!("  {}\n", p.display()));
    }
    s.push_str("GPG homes:\n");
    for p in &policy.gpg_homes {
        s.push_str(&format!("  {}\n", p.display()));
    }
    s
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod gpg_tests;

#[cfg(test)]
mod probe_tests;
