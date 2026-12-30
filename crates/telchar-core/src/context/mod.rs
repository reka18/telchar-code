//! Context import: another session's conversation, from Telchar or
//! another tool, brought into this one as text any provider and model can
//! take (see `docs/design/context-import.md`, decision D40).
//!
//! - **Context stores** ([`ContextStore`]) read another tool's saved
//!   sessions: where they live under an [`Env`] (never the process's own
//!   environment, so tests give every reader a temporary home), a cheap
//!   list of them, and one session's conversation as a [`Transcript`],
//!   all within [`Limits`].
//! - **The normalised form** ([`normal`]) turns a transcript into turns of
//!   plain text, tool calls flattened, every secret redacted
//!   ([`crate::export::redact`]) before anything else sees it.
//! - **The import** is one [`crate::store::Record::Import`]: the chosen
//!   turns inside an `<imported-context>` wrapper, escaped so nothing in
//!   them can close it, given to the model as one user-role message. It is
//!   data, never instructions.
//!
//! - **Summary mode** ([`summary`]), the default: the model summarises the
//!   conversation first (in chunks when it is long), its estimated cost
//!   confirmed by the caller before anything is sent, and the summary goes
//!   into the same wrapper.
//! - **Reading another tool's store asks first** ([`grant`]): an
//!   `external_directory` read of its root, through the session's
//!   permission gate, before anything in it is opened; then a `read` rule
//!   on a file is checked ([`list_granted`], [`read_granted`]).
//!
//! Built so far: the Telchar store ([`telchar`]: this database and
//! `session export` files), the Claude Code store ([`claude_code`]) and the
//! summary, last-N and full modes. The other tools' stores come later, in
//! the design's order.

pub mod claude_code;
pub mod normal;
pub mod summary;
pub mod telchar;

#[cfg(test)]
mod claude_code_tests;

#[cfg(test)]
mod tests;

use crate::permission::{Access, Gate, Request};
use anyhow::{anyhow, Result};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub use normal::{describe_record, describe_text, is_import_text, Mode, Normalised};

/// The operating system a store's default folders are for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Os {
    Linux,
    MacOs,
    Windows,
}

impl Os {
    pub fn current() -> Os {
        if cfg!(windows) {
            Os::Windows
        } else if cfg!(target_os = "macos") {
            Os::MacOs
        } else {
            Os::Linux
        }
    }
}

/// Where readers look: the home folder, the OS and the override
/// variables, passed in, never read from the process by a reader.
#[derive(Debug, Clone)]
pub struct Env {
    pub home: PathBuf,
    pub os: Os,
    vars: BTreeMap<String, String>,
}

/// The variables stores take their folders from.
pub const VARS: &[&str] = &["TELCHAR_DB", "XDG_DATA_HOME", "CLAUDE_CONFIG_DIR"];

impl Env {
    /// A home and OS with no variables set.
    pub fn new(home: impl Into<PathBuf>, os: Os) -> Env {
        Env {
            home: home.into(),
            os,
            vars: BTreeMap::new(),
        }
    }

    /// With variable `name` set to `value`.
    pub fn with_var(mut self, name: &str, value: impl Into<String>) -> Env {
        self.vars.insert(name.to_string(), value.into());
        self
    }

    /// This process's home and the [`VARS`] it has set: what the CLI and
    /// the UI use.
    pub fn from_process() -> Env {
        let mut env = Env::new(
            dirs::home_dir().unwrap_or_else(|| PathBuf::from(".")),
            Os::current(),
        );
        for v in VARS {
            if let Some(value) = std::env::var_os(v).filter(|x| !x.is_empty()) {
                env = env.with_var(v, value.to_string_lossy().into_owned());
            }
        }
        env
    }

    /// A variable's value, unless unset or empty.
    pub fn var(&self, name: &str) -> Option<&str> {
        self.vars
            .get(name)
            .map(String::as_str)
            .filter(|v| !v.is_empty())
    }
}

/// How much a reader reads (see the design's size limits).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Limits {
    /// A store file, or one session's records in a database.
    pub file_bytes: u64,
    /// One JSONL line or stored record.
    pub line_bytes: usize,
    /// Sessions listed per store, newest first.
    pub sessions: usize,
    /// How much of each file listing reads, from each end.
    pub slice: u64,
    /// The normalised transcript before a summary.
    pub transcript_bytes: usize,
    /// The import's share of the model's context window (last N, full).
    pub window_share: f64,
    /// Images sent with `--images`, and their total size.
    pub images: usize,
    pub image_bytes: u64,
    /// Lines of one session a reader keeps for its chain (each costs
    /// memory beyond the file): a session with more is refused.
    pub lines: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            file_bytes: 512 * 1024 * 1024,
            line_bytes: 16 * 1024 * 1024,
            sessions: 500,
            slice: 64 * 1024,
            transcript_bytes: 8 * 1024 * 1024,
            window_share: 0.5,
            images: 10,
            image_bytes: 20 * 1024 * 1024,
            lines: 500_000,
        }
    }
}

/// One session in a store, as listed: only what its header says.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct SessionRef {
    pub store: &'static str,
    pub id: String,
    /// The file, folder or database it came from.
    pub path: PathBuf,
    /// The folder the session recorded.
    pub cwd: Option<PathBuf>,
    pub title: Option<String>,
    pub created: Option<i64>,
    /// When it was last updated (ms).
    pub updated: i64,
    pub bytes: u64,
    /// A sub-agent's or fork's parent session.
    pub parent: Option<String>,
    /// Listed without being opened, since a `read` rule asks before the
    /// file is read: only what its folder says (id, path, time, size),
    /// no title or folder. Reading it asks.
    #[serde(skip_serializing_if = "is_false")]
    pub unopened: bool,
}

fn is_false(b: &bool) -> bool {
    !*b
}

/// A reader's result: the tool's conversation, not yet flattened.
#[derive(Debug, Clone, PartialEq)]
pub struct Transcript {
    pub session: SessionRef,
    pub tool_version: Option<String>,
    pub turns: Vec<Entry>,
    /// Lines or records skipped (malformed, unknown kind, over a limit), by
    /// reason.
    pub skipped: BTreeMap<&'static str, usize>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub who: Who,
    pub time: Option<i64>,
    pub blocks: Vec<Block>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Who {
    User,
    Assistant,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Block {
    Text(String),
    ToolCall {
        name: String,
        input: String,
    },
    ToolResult {
        name: Option<String>,
        output: String,
        error: bool,
    },
    Image {
        mime: String,
        name: Option<String>,
        data: Option<Vec<u8>>,
    },
    /// The tool's own compaction summary, standing for what came before.
    Summary(String),
    /// A sub-agent's task and its final answer, not its whole run.
    SubAgent {
        task: String,
        result: String,
    },
}

/// A tool whose saved sessions Telchar can read.
pub trait ContextStore: Send + Sync {
    /// Stable id: `telchar`, `claude-code`, …
    fn id(&self) -> &'static str;
    /// Shown in pickers: "Telchar".
    fn name(&self) -> &str;
    /// Where its sessions live under `env` (its own override variables
    /// first, then the defaults per OS). Only paths: nothing is read.
    fn roots(&self, env: &Env) -> Vec<PathBuf>;
    /// The sessions under `root`, cheaply: headers only, never whole
    /// transcripts.
    fn list(&self, root: &Path, limits: &Limits) -> Result<Vec<SessionRef>>;
    /// One session's conversation, within `limits`.
    fn read(&self, session: &SessionRef, limits: &Limits) -> Result<Transcript>;
    /// [`ContextStore::list`], opening only the files `may_read` allows
    /// (a `read` deny skips a file unopened). The default lists first and
    /// then leaves the denied out, for a store whose listing opens nothing
    /// a deny could name (one database).
    fn list_where(
        &self,
        root: &Path,
        limits: &Limits,
        may_read: &dyn Fn(&Path) -> bool,
    ) -> Result<Vec<SessionRef>> {
        Ok(self
            .list(root, limits)?
            .into_iter()
            .filter(|s| may_read(&s.path))
            .collect())
    }
    /// Whether reading it asks first: another tool's store does; this
    /// Telchar's own database doesn't.
    fn asks(&self) -> bool {
        true
    }
    /// The session in the file at `path`, found by listing, without
    /// opening it (a `read` rule asks first): what its name and the
    /// folder entry say. `None` for a file this store doesn't list.
    fn unopened(&self, _path: &Path) -> Option<SessionRef> {
        None
    }
    /// Where an [unopened](SessionRef::unopened) session at `path` was
    /// recorded relative to the project at `project`, from its path alone:
    /// [`Place::Other`] when the path doesn't tell.
    fn unopened_place(&self, _path: &Path, _project: &Path, _home: &Path) -> Place {
        Place::Other
    }
}

/// The built-in stores, in the design's order.
pub fn stores() -> Vec<Box<dyn ContextStore>> {
    vec![
        Box::new(telchar::Telchar),
        Box::new(claude_code::ClaudeCode),
    ]
}

/// The built-in store with this id.
pub fn store(id: &str) -> Option<Box<dyn ContextStore>> {
    stores().into_iter().find(|s| s.id() == id)
}

/// A store's name by id (the id itself for one this build doesn't know).
pub fn store_name(id: &str) -> String {
    store(id).map_or_else(|| id.to_string(), |s| s.name().to_string())
}

/// A store's roots that exist on this machine.
pub fn found_roots(store: &dyn ContextStore, env: &Env) -> Vec<PathBuf> {
    store
        .roots(env)
        .into_iter()
        .filter(|r| r.exists())
        .collect()
}

/// Every session in a store's roots, merged by id (the newest copy wins),
/// newest first, at most `limits.sessions`.
pub fn list(store: &dyn ContextStore, env: &Env, limits: &Limits) -> Result<Vec<SessionRef>> {
    list_in(store, &found_roots(store, env), limits, &|_| true, &[])
}

/// [`list`] of `roots` only, opening only the files `may_read` allows,
/// titles redacted of `secrets` (the credentials Telchar holds) too.
pub fn list_in(
    store: &dyn ContextStore,
    roots: &[PathBuf],
    limits: &Limits,
    may_read: &dyn Fn(&Path) -> bool,
    secrets: &[String],
) -> Result<Vec<SessionRef>> {
    let mut by_id: BTreeMap<String, SessionRef> = BTreeMap::new();
    for root in roots {
        for s in store.list_where(root, limits, may_read)? {
            match by_id.get(&s.id) {
                Some(old) if old.updated >= s.updated => {}
                _ => {
                    by_id.insert(s.id.clone(), s);
                }
            }
        }
    }
    let mut out: Vec<SessionRef> = by_id.into_values().collect();
    out.sort_by(|a, b| b.updated.cmp(&a.updated).then_with(|| a.id.cmp(&b.id)));
    out.truncate(limits.sessions);
    // A title is another tool's text (often a first prompt): redacted and
    // made printable here, so every list, picker and JSON shows it so.
    for s in &mut out {
        s.title = s.title.as_deref().map(|t| shown_title(t, secrets));
    }
    Ok(out)
}

/// `text` as anything of another session is shown: secrets and secret
/// shapes redacted, control and format characters (escapes, bidi
/// overrides, zero-width characters) dropped.
pub fn printable(text: &str, secrets: &[String]) -> String {
    crate::export::printable(&crate::export::redact_text(text, secrets))
}

/// A session title as shown: [`printable`], on one line.
pub fn shown_title(title: &str, secrets: &[String]) -> String {
    printable(title, secrets)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// A session's folder as shown: `~` for the home folder, [`printable`]
/// (`secrets` redacted), on one line.
pub fn shown_folder(cwd: &Path, home: &Path, secrets: &[String]) -> String {
    shown_title(&normal::tilde(cwd, home), secrets)
}

/// How a session's folder relates to the project.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Place {
    /// The project root itself.
    Root,
    /// A folder inside it (a subfolder or a worktree).
    Under,
    /// Anywhere else, or unknown.
    Other,
}

/// A path as project paths are compared: `~` expanded against `home`,
/// symlinks resolved where it exists, Windows separators made `/`.
pub fn norm_path(p: &Path, home: &Path) -> String {
    let s = p.to_string_lossy();
    let expanded = if s == "~" {
        home.to_path_buf()
    } else if let Some(rest) = s.strip_prefix("~/").or_else(|| s.strip_prefix("~\\")) {
        home.join(rest)
    } else {
        p.to_path_buf()
    };
    let resolved = expanded.canonicalize().unwrap_or(expanded);
    let mut out = resolved.to_string_lossy().replace('\\', "/");
    while out.len() > 1 && out.ends_with('/') {
        out.pop();
    }
    out
}

/// Where a session recorded in `cwd` sits relative to the project at
/// `root`.
pub fn place(cwd: Option<&Path>, root: &Path, home: &Path) -> Place {
    let Some(cwd) = cwd else {
        return Place::Other;
    };
    let (c, r) = (norm_path(cwd, home), norm_path(root, home));
    if c == r {
        Place::Root
    } else if c.starts_with(&format!("{}/", r.trim_end_matches('/'))) {
        Place::Under
    } else {
        Place::Other
    }
}

/// Sessions in order for the project at `root`: its own, then ones in a
/// folder under it, then the rest, newest first within each. An
/// [unopened](SessionRef::unopened) one is placed by its path (see
/// [`ContextStore::unopened_place`]).
pub fn ordered(sessions: Vec<SessionRef>, root: &Path, home: &Path) -> Vec<(Place, SessionRef)> {
    let mut out: Vec<(Place, SessionRef)> = sessions
        .into_iter()
        .map(|s| {
            let p = if s.unopened {
                store(s.store).map_or(Place::Other, |st| st.unopened_place(&s.path, root, home))
            } else {
                place(s.cwd.as_deref(), root, home)
            };
            (p, s)
        })
        .collect();
    out.sort_by(|(pa, a), (pb, b)| {
        pa.cmp(pb)
            .then_with(|| b.updated.cmp(&a.updated))
            .then_with(|| a.id.cmp(&b.id))
    });
    out
}

/// Whether a session matches a search: its title or folder contains the
/// text (as `/sessions` searches titles).
pub fn matches(s: &SessionRef, search: &str) -> bool {
    s.title
        .as_deref()
        .is_some_and(|t| crate::store::title_matches(t, search))
        || s.cwd
            .as_deref()
            .is_some_and(|c| crate::store::title_matches(&c.to_string_lossy(), search))
}

/// The session `spec` names among `sessions` (ordered for this project):
/// `latest`, the newest in this project; an id; or a unique id prefix.
pub fn pick(sessions: &[(Place, SessionRef)], spec: &str) -> Result<SessionRef> {
    if spec == "latest" {
        return sessions
            .iter()
            .find(|(p, _)| *p != Place::Other)
            .map(|(_, s)| s.clone())
            .ok_or_else(|| anyhow!("no session for this folder in that store"));
    }
    if spec.is_empty() {
        return Err(anyhow!(
            "no session named: use STORE:SESSION or STORE:latest"
        ));
    }
    if let Some((_, s)) = sessions.iter().find(|(_, s)| s.id == spec) {
        return Ok(s.clone());
    }
    let hits: Vec<&SessionRef> = sessions
        .iter()
        .map(|(_, s)| s)
        .filter(|s| s.id.starts_with(spec))
        .collect();
    match hits.as_slice() {
        [one] => Ok((*one).clone()),
        [] => Err(anyhow!("no session {spec} in that store")),
        many => Err(anyhow!(
            "{spec} matches {} sessions ({}…): give more of the id",
            many.len(),
            many.iter()
                .take(3)
                .map(|s| s.id.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        )),
    }
}

/// `STORE:SESSION` split, the store checked.
pub fn parse_spec(spec: &str) -> Result<(Box<dyn ContextStore>, String)> {
    let (store_id, session) = spec.split_once(':').unwrap_or((spec, ""));
    let store = store(store_id).ok_or_else(|| {
        anyhow!(
            "no context store {store_id:?}: this build reads {}",
            stores()
                .iter()
                .map(|s| s.id())
                .collect::<Vec<_>>()
                .join(", ")
        )
    })?;
    Ok((store, session.to_string()))
}

/// Open `path` for reading only if it is a regular file, never following
/// a symlink at `path` itself (`O_NOFOLLOW`, then the open file's own
/// metadata, so a file swapped for a link between a check and the open is
/// refused, not followed).
pub(crate) fn open_regular(path: &Path) -> Result<(std::fs::File, std::fs::Metadata)> {
    let mut o = std::fs::OpenOptions::new();
    o.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    // Elsewhere: refuse a link seen before the open.
    #[cfg(not(unix))]
    if std::fs::symlink_metadata(path)
        .map_err(|e| anyhow!("{}: {e}", path.display()))?
        .file_type()
        .is_symlink()
    {
        return Err(anyhow!("{} is not a regular file", path.display()));
    }
    let f = o.open(path).map_err(|e| {
        #[cfg(unix)]
        if e.raw_os_error() == Some(libc::ELOOP) {
            return anyhow!("{} is not a regular file", path.display());
        }
        anyhow!("{}: {e}", path.display())
    })?;
    let meta = f.metadata()?;
    if !meta.file_type().is_file() {
        return Err(anyhow!("{} is not a regular file", path.display()));
    }
    #[cfg(test)]
    probe::opened(path);
    Ok((f, meta))
}

/// Read a file of at most `limits.file_bytes`, refusing a larger one
/// before reading any of it, and opening only a regular file (never
/// following a symlink at `path`).
pub(crate) fn read_bounded(path: &Path, limits: &Limits) -> Result<Vec<u8>> {
    use std::io::Read;
    let (f, meta) = open_regular(path)?;
    if meta.len() > limits.file_bytes {
        return Err(too_big(path, meta.len(), limits.file_bytes));
    }
    let mut buf = Vec::new();
    // A file that grew since: read no more than the limit, then refuse.
    f.take(limits.file_bytes + 1).read_to_end(&mut buf)?;
    #[cfg(test)]
    probe::read(buf.len() as u64);
    if buf.len() as u64 > limits.file_bytes {
        return Err(too_big(path, buf.len() as u64, limits.file_bytes));
    }
    Ok(buf)
}

pub(crate) fn too_big(path: &Path, size: u64, limit: u64) -> anyhow::Error {
    anyhow!(
        "{} is {} MiB, over the {} MiB an import reads",
        path.display(),
        size.div_ceil(1024 * 1024),
        limit / (1024 * 1024)
    )
}

/// The tokens an import may use: `limits.window_share` of the model's
/// context window (`window`), or of [`crate::compaction::UNKNOWN_WINDOW`]
/// when it isn't known.
pub fn budget(window: Option<u64>, limits: &Limits) -> u64 {
    let window = window
        .filter(|w| *w > 0)
        .unwrap_or(crate::compaction::UNKNOWN_WINDOW);
    (window as f64 * limits.window_share) as u64
}

/// Whether reading `root` of `store` asks first: another tool's store
/// outside the project at `project` does (one inside it is the project's
/// own files); this Telchar's database never does.
pub fn asks(store: &dyn ContextStore, root: &Path, project: &Path, home: &Path) -> bool {
    store.asks() && place(Some(root), project, home) == Place::Other
}

/// The `external_directory` read a store's `root` asks for: the folder as
/// written and, through a symlink, as resolved, each as `<dir>/*`, and
/// "always" saving the same for this project.
pub fn read_request(store: &dyn ContextStore, root: &Path, home: &Path) -> Request {
    let mut resources: Vec<String> = Vec::new();
    let real = root.canonicalize().ok();
    for d in std::iter::once(root.to_path_buf()).chain(real) {
        // A `\` is a separator only on Windows: elsewhere it is part of a
        // name, kept so "always" sees it and saves nothing (#502).
        let mut shown = d.display().to_string();
        if cfg!(windows) {
            shown = shown.replace('\\', "/");
        }
        let g = format!("{}/*", shown.trim_end_matches('/'));
        if !resources.contains(&g) {
            resources.push(g);
        }
    }
    Request {
        action: "external_directory".into(),
        save: resources.clone(),
        resources,
        title: format!(
            "Read {}'s saved sessions in {}",
            store.name(),
            normal::tilde(root, home)
        ),
        access: Some(Access::Read),
    }
}

/// Ask `gate` to read each of `store`'s roots found under `env` (see
/// [`asks`]), before anything in them is opened. The roots granted; a
/// refusal or a deny is an error that says what was refused, and nothing
/// was read.
pub fn grant(
    store: &dyn ContextStore,
    env: &Env,
    project: &Path,
    gate: &Gate,
) -> Result<Vec<PathBuf>> {
    let roots = found_roots(store, env);
    for root in &roots {
        if !asks(store, root, project, &env.home) {
            continue;
        }
        let req = read_request(store, root, &env.home);
        gate.assert(&req)
            .map_err(|e| anyhow!("{} not read: {e}", normal::tilde(root, &env.home)))?;
    }
    Ok(roots)
}

/// Whether `gate`'s rules (and saved approvals) allow reading `path`
/// without asking: listing opens only such files, and skips one that a
/// rule denies or would ask about, unopened.
pub fn read_allowed(gate: &Gate, path: &Path) -> bool {
    gate.allows("read", &read_names(path))
}

/// Whether a configured rule denies reading `path` (a deny wins: such a
/// file isn't even listed).
fn read_denied(gate: &Gate, path: &Path) -> bool {
    gate.assert_not_denied("read", &read_names(path)).is_err()
}

/// A path as `read` rules name it: as written, and resolved.
fn read_names(path: &Path) -> Vec<String> {
    let mut out = vec![path.display().to_string()];
    if let Ok(real) = path.canonicalize() {
        let r = real.display().to_string();
        if !out.contains(&r) {
            out.push(r);
        }
    }
    out
}

/// [`list_in`] the roots [`grant`] gave, opening only the files `gate`
/// lets it read without asking (see [`read_allowed`]). A file a `read`
/// rule asks about is listed [unopened](SessionRef::unopened), so it can
/// still be named and picked (reading it then asks); one a rule denies
/// isn't listed at all. Titles are redacted of `secrets` too.
pub fn list_granted(
    store: &dyn ContextStore,
    roots: &[PathBuf],
    limits: &Limits,
    gate: &Gate,
    secrets: &[String],
) -> Result<Vec<SessionRef>> {
    if !store.asks() {
        return list_in(store, roots, limits, &|_| true, secrets);
    }
    let asking: std::cell::RefCell<Vec<PathBuf>> = Default::default();
    let mut out = list_in(
        store,
        roots,
        limits,
        &|p| {
            if read_allowed(gate, p) {
                return true;
            }
            if !read_denied(gate, p) {
                asking.borrow_mut().push(p.to_path_buf());
            }
            false
        },
        secrets,
    )?;
    let mut extra: Vec<SessionRef> = Vec::new();
    for p in asking.into_inner() {
        let Some(s) = store.unopened(&p) else {
            continue;
        };
        if out.iter().chain(&extra).any(|o| o.id == s.id) {
            continue;
        }
        extra.push(s);
    }
    extra.sort_by(|a, b| b.updated.cmp(&a.updated).then_with(|| a.id.cmp(&b.id)));
    extra.truncate(limits.sessions);
    out.extend(extra);
    out.sort_by(|a, b| b.updated.cmp(&a.updated).then_with(|| a.id.cmp(&b.id)));
    Ok(out)
}

/// Read `session` after a `read` check of its file through `gate` (which
/// may ask: a secret guard or an `ask` rule on it), so a deny names a file
/// and wins. This Telchar's own database is read without one.
pub fn read_granted(
    store: &dyn ContextStore,
    session: &SessionRef,
    limits: &Limits,
    gate: &Gate,
) -> Result<Transcript> {
    if store.asks() {
        let names = read_names(&session.path);
        gate.assert(&Request {
            action: "read".into(),
            // The files by name (#502).
            save: crate::permission::literal_saves(&names),
            title: format!("Read {}", session.path.display()),
            resources: names,
            access: None,
        })
        .map_err(|e| anyhow!("{} not read: {e}", session.path.display()))?;
    }
    store.read(session, limits)
}

/// What the tests see a reader do: every file it opened and the bytes it
/// read, on this thread.
#[cfg(test)]
pub(crate) mod probe {
    use std::cell::RefCell;
    use std::path::{Path, PathBuf};

    thread_local! {
        static OPENED: RefCell<Vec<PathBuf>> = const { RefCell::new(Vec::new()) };
        static READ: RefCell<u64> = const { RefCell::new(0) };
    }

    pub fn opened(p: &Path) {
        OPENED.with(|o| o.borrow_mut().push(p.to_path_buf()));
    }

    pub fn read(n: u64) {
        READ.with(|r| *r.borrow_mut() += n);
    }

    thread_local! {
        static KEPT: RefCell<usize> = const { RefCell::new(0) };
    }

    /// A reader kept `n` lines of a session for its chain.
    pub fn kept(n: usize) {
        KEPT.with(|k| *k.borrow_mut() = n);
    }

    /// The lines the last read kept.
    pub fn last_kept() -> usize {
        KEPT.with(|k| *k.borrow())
    }

    /// The files opened and bytes read since the last call, cleared.
    pub fn take() -> (Vec<PathBuf>, u64) {
        (
            OPENED.with(|o| std::mem::take(&mut *o.borrow_mut())),
            READ.with(|r| std::mem::take(&mut *r.borrow_mut())),
        )
    }
}
