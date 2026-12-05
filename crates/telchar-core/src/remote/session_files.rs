//! Opening one of a session's files from the phone (D105):
//! `HEAD` and `GET /v1/sessions/{id}/files/open?path=PATH`.
//!
//! **What may be opened.** A path is resolved (made absolute against the
//! session's folder, `..` and symlinks resolved) and must then be:
//!
//! 1. in scope ([`Scope`]): under the session's folder or its own shared
//!    folder, or exactly a file the session's own tool calls named and
//!    read or wrote (Telchar's `read`, `write`, `edit` and `patch`;
//!    Claude Code's `Read`, `Write`, `Edit` and `NotebookEdit` on the D96
//!    route; the files a turn's `-f` attachments came from), its
//!    subagents' included. A call that failed (a refused read, say) names
//!    nothing. Anything else is 404 `not_found`, as a missing file is, so
//!    the answer never says whether a file outside the scope exists;
//! 2. not secret: no secret-file guard matches it (403 `secret`);
//! 3. not Telchar's own: no protected path, and nothing in Telchar's data,
//!    config or state folders or tailbus's store but the session's own
//!    shared folder (403 `protected`);
//! 4. a regular file (404 `not_a_file`).
//!
//! **What's sent.** The bytes as they are now, with a type from the name
//! alone ([`content_type`]), `nosniff`, `cache-control: private`, an
//! `etag` from the size and modification time (304 to a matching
//! `if-none-match`), and one `range` (206, 416, `if-range`). Over
//! [`MAX_OPEN`] it's 413 `too_large` with the exact size; over
//! [`CONFIRM_OVER`] a `GET` needs `confirmed=1`, else it's 409
//! `confirm_needed` with a warning stating the exact size
//! ([`warning`]). `detail=low` on a `GET` is 409 `low_data`. `HEAD` sends
//! what a `GET` would, without the body, and never needs confirming.
//!
//! **How it's sent** ([`pump`]): one of the gateway's places, shared with
//! the media route ([`super::light::Places`]), is held for the whole
//! transfer; a transfer with no bytes going out for [`STALL`] is reset, so
//! a cut body is never taken for a whole one. A transfer that keeps moving
//! may take as long as it needs.

use super::http::{Request, Response};
use serde_json::json;
use std::collections::HashSet;
use std::path::{Component, Path, PathBuf};
use std::time::Duration;
use telchar_ai::{Message, Part, Role};

/// A file over this (10 MiB) is only sent once the user confirmed.
pub const CONFIRM_OVER: u64 = 10 * 1024 * 1024;
/// The most a file may be to be opened (100 MiB).
pub const MAX_OPEN: u64 = 100 * 1024 * 1024;
/// A transfer with no bytes going out for this long is reset.
pub const STALL: Duration = Duration::from_secs(60);
/// The longest `path` a request may give.
pub const MAX_PATH: usize = 4096;
/// The most sessions (the session and its subagents') whose tool calls
/// are read for the scope.
const MAX_SESSIONS: usize = 1000;

/// The type a file is sent as, from its name alone (never its bytes): the
/// types the phone's viewers draw, `.html` as plain text so a page is never
/// run, anything else `application/octet-stream`. A text type has
/// `; charset=utf-8`.
pub fn content_type(name: &str) -> &'static str {
    let ext = name
        .rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "md" | "markdown" => "text/markdown; charset=utf-8",
        "csv" => "text/csv; charset=utf-8",
        "tsv" => "text/tab-separated-values; charset=utf-8",
        "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        "pdf" => "application/pdf",
        "mmd" | "mermaid" => "text/vnd.mermaid; charset=utf-8",
        "json" => "application/json",
        "txt" | "log" => "text/plain; charset=utf-8",
        "html" | "htm" => "text/plain; charset=utf-8",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        _ => "application/octet-stream",
    }
}

/// `n` with thousands separators: `48,211,340`.
pub fn thousands(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// `n` bytes in MB (1,000,000 bytes) to one decimal place: `48.2 MB`.
pub fn megabytes(n: u64) -> String {
    // Rounded half up, in integers: no float formatting surprises.
    let tenths = (n + 50_000) / 100_000;
    format!("{}.{} MB", tenths / 10, tenths % 10)
}

/// What the user is about to do with a big file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Transfer {
    /// Open it on the phone (`files/open`).
    Download,
    /// Share it from the phone (`uploads`).
    Send,
}

/// The warning the app shows before a big transfer: the file's exact size
/// in bytes, with thousands separators, and in MB.
pub fn warning(name: &str, size: u64, t: Transfer) -> String {
    let (doing, ask) = match t {
        Transfer::Download => ("Downloading", "Download it?"),
        Transfer::Send => ("Sending", "Send it?"),
    };
    format!(
        "{name} is {} bytes ({}). {doing} it uses that much data, which may count against a mobile data plan, and can take a while on a slow connection. {ask}",
        thousands(size),
        megabytes(size)
    )
}

/// 409 `confirm_needed`: the file's `name` and `size`, and the `warning`
/// to show.
pub fn confirm_needed(name: &str, size: u64, t: Transfer) -> Response {
    let w = warning(name, size, t);
    let mut r = Response::error(409, "confirm_needed", &w);
    r.body["error"]["name"] = json!(name);
    r.body["error"]["size"] = json!(size);
    r.body["error"]["warning"] = json!(w);
    r
}

/// 413 `too_large`, with the exact size.
pub fn too_large(name: &str, size: u64, max: u64) -> Response {
    let mut r = Response::error(
        413,
        "too_large",
        &format!(
            "{name} is {} bytes ({}), over the most the machine sends or takes ({} bytes)",
            thousands(size),
            megabytes(size),
            thousands(max)
        ),
    );
    r.body["error"]["name"] = json!(name);
    r.body["error"]["size"] = json!(size);
    r
}

/// The `path` parameter, percent-decoded (`+` is a plus): 400 when it's
/// missing, empty, badly encoded, holds a NUL byte or is over
/// [`MAX_PATH`] bytes.
pub fn decode_path(query: &str) -> Result<PathBuf, &'static str> {
    let raw = query
        .split('&')
        .filter_map(|kv| kv.split_once('='))
        .find(|(k, _)| *k == "path")
        .map(|(_, v)| v)
        .ok_or("path is required")?;
    let mut bytes = Vec::with_capacity(raw.len());
    let mut it = raw.bytes();
    while let Some(b) = it.next() {
        if b == b'%' {
            let hex = |c: Option<u8>| -> Option<u8> { (c? as char).to_digit(16).map(|d| d as u8) };
            let (Some(h), Some(l)) = (hex(it.next()), hex(it.next())) else {
                return Err("path is badly percent-encoded");
            };
            bytes.push(h * 16 + l);
        } else {
            bytes.push(b);
        }
    }
    if bytes.is_empty() {
        return Err("path is empty");
    }
    if bytes.len() > MAX_PATH {
        return Err("path is over 4 KiB");
    }
    if bytes.contains(&0) {
        return Err("path holds a NUL byte");
    }
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        Ok(PathBuf::from(std::ffi::OsStr::from_bytes(&bytes)))
    }
    #[cfg(not(unix))]
    {
        String::from_utf8(bytes)
            .map(PathBuf::from)
            .map_err(|_| "path isn't UTF-8")
    }
}

/// `.` and `..` resolved without touching the disk.
fn normalize(p: &Path) -> PathBuf {
    telchar_ai::claude_agent::guard::normalize(p)
}

/// `raw` (as a tool call or a request gave it) made absolute against
/// `folder`, with `~/` for the home folder.
fn absolute(raw: &str, folder: &Path) -> Option<PathBuf> {
    let raw = raw.trim();
    if raw.is_empty() || raw.contains('\0') {
        return None;
    }
    let p = if raw == "~" {
        dirs::home_dir()?
    } else if let Some(rest) = raw.strip_prefix("~/") {
        dirs::home_dir()?.join(rest)
    } else {
        PathBuf::from(raw)
    };
    Some(normalize(&if p.is_absolute() { p } else { folder.join(p) }))
}

/// What a session may open: its folder, its shared folder, and the files
/// its tool calls named (each as resolved).
#[derive(Debug, Clone, Default)]
pub struct Scope {
    /// The session's folder, as written and resolved.
    pub folder: Option<PathBuf>,
    pub folder_real: Option<PathBuf>,
    /// The session's own shared folder, resolved.
    pub shared_real: Option<PathBuf>,
    /// The named files, resolved.
    pub named: HashSet<PathBuf>,
}

impl Scope {
    /// Whether `real` (resolved) is in scope.
    pub fn holds(&self, real: &Path) -> bool {
        self.folder_real
            .as_deref()
            .is_some_and(|f| real.starts_with(f))
            || self
                .shared_real
                .as_deref()
                .is_some_and(|s| real.starts_with(s))
            || self.named.contains(real)
    }
}

/// The paths the tool calls in `messages` named, each made absolute
/// against `folder`: only calls that succeeded (a result that isn't an
/// error), and the files `-f` attachments came from.
pub fn named_in(messages: &[Message], folder: &Path) -> Vec<PathBuf> {
    // Which calls succeeded.
    let mut ok: HashSet<&str> = HashSet::new();
    for m in messages {
        for p in &m.parts {
            if let Part::ToolResult { id, is_error, .. } = p {
                if !is_error {
                    ok.insert(id.as_str());
                }
            }
        }
    }
    let mut out = Vec::new();
    let mut push = |raw: &str| {
        if let Some(p) = absolute(raw, folder) {
            out.push(p);
        }
    };
    for m in messages {
        for (i, p) in m.parts.iter().enumerate() {
            match p {
                Part::ToolCall {
                    id, name, input, ..
                } if ok.contains(id.as_str()) => match name.as_str() {
                    "read" | "write" | "edit" => {
                        if let Some(s) = input["path"].as_str() {
                            push(s);
                        }
                    }
                    "patch" => {
                        let text = input["patchText"].as_str().unwrap_or("");
                        for h in crate::tool::patch::parse(text).unwrap_or_default() {
                            for s in hunk_paths(&h) {
                                push(&s);
                            }
                        }
                    }
                    _ => {}
                },
                Part::Hosted(h) => {
                    let done = h.result.as_ref().is_some_and(|r| !r.is_error);
                    if done && matches!(h.name.as_str(), "Read" | "Write" | "Edit" | "NotebookEdit")
                    {
                        for k in ["file_path", "notebook_path"] {
                            if let Some(s) = h.input[k].as_str() {
                                push(s);
                            }
                        }
                    }
                }
                // A `-f` attachment's source: `Attached file: <path>` just
                // before its media, never the prompt's own text (part 0).
                Part::Text(t) if m.role == Role::User && i > 0 => {
                    let followed = matches!(m.parts.get(i + 1), Some(Part::Media(_)));
                    if let Some(path) = t.text.strip_prefix("Attached file: ") {
                        if followed && !path.contains('\n') && Path::new(path).is_absolute() {
                            push(path);
                        }
                    }
                }
                _ => {}
            }
        }
    }
    out
}

/// The paths a patch hunk names.
fn hunk_paths(h: &crate::tool::patch::Hunk) -> Vec<String> {
    use crate::tool::patch::Hunk;
    match h {
        Hunk::Add { path, .. } | Hunk::Delete { path } => vec![path.clone()],
        Hunk::Update {
            path, move_path, ..
        } => std::iter::once(path.clone())
            .chain(move_path.clone())
            .collect(),
    }
}

/// Session `id` and its subagents' sessions, with their folders, from the
/// store: at most [`MAX_SESSIONS`].
fn family(db: &crate::store::Store, id: &str) -> Vec<(String, PathBuf)> {
    let mut out: Vec<(String, PathBuf)> = Vec::new();
    let mut queue = vec![id.to_string()];
    while let Some(at) = queue.pop() {
        if out.len() >= MAX_SESSIONS || out.iter().any(|(i, _)| *i == at) {
            continue;
        }
        let Some(info) = db.get(&at).ok().flatten() else {
            continue;
        };
        out.push((at.clone(), PathBuf::from(info.directory)));
        let children: Vec<String> = db
            .with_conn(|c| {
                let mut st = c.prepare("SELECT id FROM session WHERE parent_id = ?1")?;
                let rows = st
                    .query_map([&at], |r| r.get::<_, String>(0))?
                    .collect::<rusqlite::Result<Vec<String>>>()?;
                Ok(rows)
            })
            .unwrap_or_default();
        queue.extend(children);
    }
    out
}

/// The stored messages of session `id` that an undo hasn't hidden, all
/// of them (a compaction's summary doesn't hide what its tools named).
fn visible_messages(db: &crate::store::Store, id: &str) -> Vec<Message> {
    let entries = db.entries_light(id).unwrap_or_default();
    let hidden = crate::store::hidden_ranges(&entries);
    entries
        .into_iter()
        .filter(|e| !hidden.iter().any(|(a, b)| e.seq >= *a && e.seq < *b))
        .filter_map(|e| match e.record {
            crate::store::Record::Message { message } => Some(message),
            _ => None,
        })
        .collect()
}

/// Session `id`'s scope: `folder` (where the process holding it has it,
/// else the store's), its shared folder in `buckets`, and the files its
/// and its subagents' tool calls named.
pub fn scope(
    db: Option<&crate::store::Store>,
    id: &str,
    folder: Option<&Path>,
    buckets: &crate::session_bucket::Buckets,
) -> Scope {
    let mut sc = Scope {
        folder: folder.map(normalize),
        ..Default::default()
    };
    sc.folder_real = sc.folder.as_deref().and_then(|f| f.canonicalize().ok());
    // A subagent's files are its root session's (D105).
    let owner = crate::session_bucket::owner_of(db, id);
    sc.shared_real = buckets
        .shared_dir(&owner)
        .and_then(|d| d.canonicalize().ok());
    let Some(db) = db else {
        return sc;
    };
    for (sid, dir) in family(db, id) {
        let dir = if sid == id {
            sc.folder.clone().unwrap_or(dir)
        } else {
            dir
        };
        for p in named_in(&visible_messages(db, &sid), &dir) {
            if let Ok(real) = p.canonicalize() {
                sc.named.insert(real);
            }
        }
    }
    sc
}

/// Why a path won't be opened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refused {
    /// 404 `not_found`: missing, or out of scope.
    NotFound,
    /// 404 `not_a_file`: a folder, socket, device or the like.
    NotAFile,
    /// 403 `secret`, with the reason.
    Secret(String),
    /// 403 `protected`, with the reason.
    Protected(String),
}

impl Refused {
    pub fn response(&self) -> Response {
        match self {
            Refused::NotFound => Response::error(
                404,
                "not_found",
                "no such file in this session: it doesn't exist, or it's outside the session's folder and its tools never named it",
            ),
            Refused::NotAFile => Response::error(404, "not_a_file", "that isn't a regular file"),
            Refused::Secret(why) => Response::error(403, "secret", why),
            Refused::Protected(why) => Response::error(403, "protected", why),
        }
    }
}

/// A file that may be opened, as it was when checked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    /// Its real path.
    pub real: PathBuf,
    /// Its name, as sent.
    pub name: String,
    pub size: u64,
    /// Nanoseconds since the epoch.
    pub modified: i128,
    #[cfg(unix)]
    pub dev: u64,
    #[cfg(unix)]
    pub ino: u64,
}

impl Found {
    /// A strong validator from the size and modification time.
    pub fn etag(&self) -> String {
        format!("\"{:x}-{:x}\"", self.size, self.modified)
    }
}

/// What a session's file may not be: the secret-file guards, and
/// Telchar's own files.
pub struct Guards {
    secrets: Vec<crate::permission::Rule>,
    protected: telchar_ai::claude_agent::guard::Guard,
}

impl Guards {
    /// For session `own`: the secret-file guards, and as protected the
    /// protected paths ([`crate::host::protected_paths`]), Telchar's data,
    /// config and state folders (and the old name's), the remote-access
    /// folder, tailbus's store, the folders in `data` (the gateway's own)
    /// and the buckets in `buckets`, but `own`'s shared folder. `own` is
    /// the bucket's owner: a subagent's root session ([`owner_of`]).
    ///
    /// [`owner_of`]: crate::session_bucket::owner_of
    pub fn new(own: &str, buckets: &crate::session_bucket::Buckets, data: &[PathBuf]) -> Guards {
        let mut entries = crate::host::protected_paths();
        let mut tree = |p: &Path| {
            let s = p.display().to_string();
            entries.push(s.clone());
            entries.push(format!("{s}/*"));
        };
        for d in [
            crate::paths::data_dir(),
            crate::paths::config_dir(),
            crate::paths::state_dir(),
        ] {
            tree(&d);
            tree(&crate::legacy::Place::beside(&d).old);
        }
        for d in data {
            tree(d);
        }
        tree(buckets.root());
        #[cfg(unix)]
        if let Ok(d) = super::dir_path() {
            tree(&d);
        }
        for d in crate::tailbus_store::find().dirs {
            tree(&d);
        }
        if let Some(d) = buckets.shared_dir(own) {
            entries.push(format!("!{}/*", d.display()));
        }
        // Its own artifacts' versions (D106), sent by the artifacts route.
        if let Some(d) = buckets.artifacts_dir(own) {
            entries.push(format!("!{}/*", d.display()));
        }
        Guards {
            secrets: crate::permission::secret_guards(),
            protected: telchar_ai::claude_agent::guard::Guard::new(&entries, dirs::home_dir()),
        }
    }

    /// Why `path` (as written, and resolved when given) may not be
    /// written or sent: a secret file (403 `secret`) or one of Telchar's
    /// own (403 `protected`). `None` when neither.
    pub fn refuses(&self, written: &Path, real: Option<&Path>) -> Option<Refused> {
        let mut names = vec![written.display().to_string()];
        names.extend(real.map(|r| r.display().to_string()));
        if crate::permission::guarded("read", &names, &self.secrets)
            || crate::permission::guarded("edit", &names, &self.secrets)
        {
            return Some(Refused::Secret(format!(
                "{} is a secret file (see the secret-file guards in docs/permissions.md)",
                written.display()
            )));
        }
        std::iter::once(written)
            .chain(real)
            .find_map(|p| self.protected.protects(p))
            .map(Refused::Protected)
    }

    /// From the given secret guards and protected entries (tests).
    pub fn from(secrets: Vec<crate::permission::Rule>, protected: &[String]) -> Guards {
        Guards {
            secrets,
            protected: telchar_ai::claude_agent::guard::Guard::new(protected, dirs::home_dir()),
        }
    }
}

/// Check `requested` (absolute or relative to the session's folder) for
/// opening, in that order: it exists and is in scope, isn't secret, isn't
/// protected, and is a regular file.
pub fn check(requested: &Path, scope: &Scope, guards: &Guards) -> Result<Found, Refused> {
    let base = scope.folder.clone().unwrap_or_else(|| PathBuf::from("/"));
    let written = normalize(&if requested.is_absolute() {
        requested.to_path_buf()
    } else {
        base.join(requested)
    });
    // `..` past the root, or anything else odd, is nothing.
    if written.components().any(|c| c == Component::ParentDir) {
        return Err(Refused::NotFound);
    }
    let real = written.canonicalize().map_err(|_| Refused::NotFound)?;
    if !scope.holds(&real) {
        return Err(Refused::NotFound);
    }
    let names = vec![written.display().to_string(), real.display().to_string()];
    if crate::permission::guarded("read", &names, &guards.secrets) {
        return Err(Refused::Secret(format!(
            "{} is a secret file (see the secret-file guards in docs/permissions.md): it's never sent to a device",
            written.display()
        )));
    }
    for p in [&written, &real] {
        if let Some(why) = guards.protected.protects(p) {
            return Err(Refused::Protected(why));
        }
    }
    let m = std::fs::metadata(&real).map_err(|_| Refused::NotFound)?;
    if !m.is_file() {
        return Err(Refused::NotAFile);
    }
    let name = real
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "file".into());
    Ok(Found {
        name,
        size: m.len(),
        modified: m
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_nanos() as i128),
        #[cfg(unix)]
        dev: std::os::unix::fs::MetadataExt::dev(&m),
        #[cfg(unix)]
        ino: std::os::unix::fs::MetadataExt::ino(&m),
        real,
    })
}

/// Open `f` for sending: the same file that was checked (its device,
/// inode and size unchanged), never through a link put in its place.
pub fn open(f: &Found) -> std::io::Result<std::fs::File> {
    let file = crate::session_bucket::open_regular(&f.real)?;
    let m = file.metadata()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if m.dev() != f.dev || m.ino() != f.ino {
            return Err(std::io::Error::other("the file changed"));
        }
    }
    if m.len() != f.size {
        return Err(std::io::Error::other("the file changed"));
    }
    Ok(file)
}

/// One `range` header against a file of `size` bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Range {
    /// None, or one the machine ignores (several ranges, bad syntax): the
    /// whole file.
    Whole,
    /// Bytes `start..=end`.
    Part(u64, u64),
    /// 416.
    Unsatisfiable,
}

/// Read a `range` header (`bytes=N-`, `bytes=N-M` or `bytes=-S`).
pub fn parse_range(h: Option<&str>, size: u64) -> Range {
    let Some(spec) = h.and_then(|h| h.trim().strip_prefix("bytes=")) else {
        return Range::Whole;
    };
    if spec.contains(',') {
        return Range::Whole;
    }
    let Some((a, b)) = spec.trim().split_once('-') else {
        return Range::Whole;
    };
    let num = |s: &str| -> Option<u64> {
        let s = s.trim();
        (!s.is_empty() && s.len() <= 20 && s.bytes().all(|c| c.is_ascii_digit()))
            .then(|| s.parse().ok())
            .flatten()
    };
    match (a.trim().is_empty(), b.trim().is_empty()) {
        // `-S`: the last S bytes.
        (true, false) => match num(b) {
            Some(0) => Range::Unsatisfiable,
            Some(_) if size == 0 => Range::Unsatisfiable,
            Some(n) => Range::Part(size - n.min(size), size - 1),
            None => Range::Whole,
        },
        (false, true) => match num(a) {
            Some(s) if s >= size => Range::Unsatisfiable,
            Some(s) => Range::Part(s, size - 1),
            None => Range::Whole,
        },
        (false, false) => match (num(a), num(b)) {
            (Some(s), Some(e)) if e < s => Range::Whole,
            (Some(s), Some(_)) if s >= size => Range::Unsatisfiable,
            (Some(s), Some(e)) => Range::Part(s, e.min(size - 1)),
            _ => Range::Whole,
        },
        (true, true) => Range::Whole,
    }
}

/// Whether `if-none-match` names `etag` (or is `*`).
fn none_match(h: Option<&str>, etag: &str) -> bool {
    h.is_some_and(|h| {
        h.split(',')
            .map(|t| t.trim().trim_start_matches("W/"))
            .any(|t| t == "*" || t == etag)
    })
}

/// A `content-disposition` for `name`: `inline`, the name in quotes with
/// anything that could break the header replaced, and `filename*` when it
/// isn't plain ASCII.
pub fn disposition(name: &str) -> String {
    let plain: String = name
        .chars()
        .map(|c| {
            if c.is_ascii() && !c.is_ascii_control() && c != '"' && c != '\\' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if plain == name {
        return format!("inline; filename=\"{plain}\"");
    }
    let mut enc = String::new();
    for b in name.bytes() {
        if b.is_ascii_alphanumeric() || b"!#$&+-.^_`|~".contains(&b) {
            enc.push(b as char);
        } else {
            enc.push_str(&format!("%{b:02X}"));
        }
    }
    format!("inline; filename=\"{plain}\"; filename*=UTF-8''{enc}")
}

/// An HTTP date (`Sun, 06 Nov 1994 08:49:37 GMT`) from nanoseconds since
/// the epoch.
pub fn http_date(nanos: i128) -> String {
    let secs = (nanos / 1_000_000_000) as i64;
    chrono::DateTime::<chrono::Utc>::from_timestamp(secs, 0)
        .unwrap_or_default()
        .format("%a, %d %b %Y %H:%M:%S GMT")
        .to_string()
}

/// What to answer a request for `f`.
#[derive(Debug, Clone, PartialEq)]
pub enum Plan {
    /// An error, as JSON.
    Error(Response),
    /// A head (status and headers), and the bytes `start..start+len` to
    /// send after it (none for `HEAD`, 304 and 416).
    Send {
        status: u16,
        headers: Vec<(String, String)>,
        body: Option<(u64, u64)>,
    },
}

/// Decide the answer to `req` for `f`: `head` for a `HEAD`, `confirmed`
/// when the request says the user confirmed, `low` for `detail=low`.
pub fn plan(f: &Found, req: &Request, head: bool, confirmed: bool, low: bool) -> Plan {
    if f.size > MAX_OPEN {
        return Plan::Error(too_large(&f.name, f.size, MAX_OPEN));
    }
    if low && !head {
        return Plan::Error(Response::error(
            409,
            "low_data",
            "low data mode: files aren't downloaded while it's on",
        ));
    }
    let etag = f.etag();
    let mut headers = vec![
        (
            "content-type".to_string(),
            content_type(&f.name).to_string(),
        ),
        ("last-modified".to_string(), http_date(f.modified)),
        ("etag".to_string(), etag.clone()),
        ("cache-control".to_string(), "private".to_string()),
        ("x-content-type-options".to_string(), "nosniff".to_string()),
        ("content-disposition".to_string(), disposition(&f.name)),
        ("accept-ranges".to_string(), "bytes".to_string()),
    ];
    if none_match(req.header("if-none-match"), &etag) {
        return Plan::Send {
            status: 304,
            headers: headers
                .into_iter()
                .filter(|(k, _)| k != "content-type" && k != "content-disposition")
                .chain([("content-length".to_string(), "0".to_string())])
                .collect(),
            body: None,
        };
    }
    if !head && f.size > CONFIRM_OVER && !confirmed {
        return Plan::Error(confirm_needed(&f.name, f.size, Transfer::Download));
    }
    // A stale `if-range` (another etag, or a date) sends the whole file.
    let ranged = match req.header("if-range") {
        None => true,
        Some(v) => v.trim() == etag,
    };
    let range = if ranged {
        parse_range(req.header("range"), f.size)
    } else {
        Range::Whole
    };
    let (status, start, len) = match range {
        Range::Whole => (200, 0, f.size),
        Range::Part(s, e) => {
            headers.push((
                "content-range".to_string(),
                format!("bytes {s}-{e}/{}", f.size),
            ));
            (206, s, e - s + 1)
        }
        Range::Unsatisfiable => {
            headers.push(("content-range".to_string(), format!("bytes */{}", f.size)));
            headers.push(("content-length".to_string(), "0".to_string()));
            return Plan::Send {
                status: 416,
                headers,
                body: None,
            };
        }
    };
    headers.push(("content-length".to_string(), len.to_string()));
    Plan::Send {
        status,
        headers,
        body: (!head).then_some((start, len)),
    }
}

/// A response head: the status line and `headers`.
pub fn head_text(status: u16, headers: &[(String, String)]) -> String {
    let reason = match status {
        200 => "OK",
        206 => "Partial Content",
        304 => "Not Modified",
        416 => "Range Not Satisfiable",
        _ => "",
    };
    let mut out = format!("HTTP/1.1 {status} {reason}\r\n");
    for (k, v) in headers {
        out.push_str(&format!("{k}: {v}\r\n"));
    }
    out.push_str("connection: close\r\n\r\n");
    out
}

/// A file on its way: its head, and the part of it to send, held under one
/// of the gateway's places until it's sent.
pub struct Sending {
    pub head: String,
    /// The file, and the bytes `start..start+len` of it.
    pub body: Option<(std::fs::File, u64, u64)>,
    /// How long no bytes may go out before the transfer is reset.
    pub stall: Duration,
    pub _place: Option<super::light::Place>,
}

/// Why a transfer stopped short.
#[derive(Debug)]
pub enum Cut {
    /// No bytes went out for the stall time.
    Stalled,
    /// The device went, or the file changed under it.
    Io(std::io::Error),
}

/// Write `s` to `w`: its head, then its bytes as the device takes them. No
/// bytes going out for `s.stall` is [`Cut::Stalled`]; a file that came up
/// short (it shrank meanwhile) is [`Cut::Io`]. The caller resets the stream
/// on either, so a cut body is never taken for a whole one.
pub async fn pump<W: tokio::io::AsyncWrite + Unpin>(w: &mut W, s: Sending) -> Result<(), Cut> {
    use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};
    let stall = s.stall;
    write_all(w, s.head.as_bytes(), stall).await?;
    if let Some((file, start, len)) = s.body {
        let mut f = tokio::fs::File::from_std(file);
        f.seek(std::io::SeekFrom::Start(start))
            .await
            .map_err(Cut::Io)?;
        let mut left = len;
        let mut buf = vec![0u8; 64 * 1024];
        while left > 0 {
            let want = (left as usize).min(buf.len());
            let n = f.read(&mut buf[..want]).await.map_err(Cut::Io)?;
            if n == 0 {
                return Err(Cut::Io(std::io::Error::other("the file shrank")));
            }
            write_all(w, &buf[..n], stall).await?;
            left -= n as u64;
        }
    }
    match tokio::time::timeout(stall, w.flush()).await {
        Err(_) => Err(Cut::Stalled),
        Ok(r) => r.map_err(Cut::Io),
    }
}

/// Write all of `buf`, each write taking at most `stall`: a slow device
/// that keeps taking bytes is never cut.
async fn write_all<W: tokio::io::AsyncWrite + Unpin>(
    w: &mut W,
    mut buf: &[u8],
    stall: Duration,
) -> Result<(), Cut> {
    use tokio::io::AsyncWriteExt;
    while !buf.is_empty() {
        match tokio::time::timeout(stall, w.write(buf)).await {
            Err(_) => return Err(Cut::Stalled),
            Ok(Err(e)) => return Err(Cut::Io(e)),
            Ok(Ok(0)) => return Err(Cut::Io(std::io::ErrorKind::WriteZero.into())),
            Ok(Ok(n)) => buf = &buf[n..],
        }
    }
    Ok(())
}

/// `confirmed`: `1` (or `true`) says the user confirmed; absent or `0`
/// (`false`) says they didn't; anything else is 400.
pub fn confirmed(req: &Request) -> Result<bool, Response> {
    match req.param("confirmed") {
        None | Some("0") | Some("false") => Ok(false),
        Some("1") | Some("true") => Ok(true),
        Some(_) => Err(Response::error(
            400,
            "bad_request",
            "confirmed is 1 once the user confirmed (or left out)",
        )),
    }
}

#[cfg(test)]
#[path = "session_files_tests.rs"]
mod tests;
