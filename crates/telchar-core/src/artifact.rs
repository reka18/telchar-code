//! A session's artifacts and its bucket's index ([D106]).
//!
//! **The bucket** is one list per session (the bucket's owner: a
//! subagent's session uses its root session's, see
//! [`crate::session_bucket::owner_of`]), each item one of three sources:
//!
//! - `tool`: made with the [`TOOL`] tool. Every version is a file of its
//!   own in `sessions/<id>/artifacts/<aid>/<version>` in Telchar's data
//!   folder (owner-only), never in the project;
//! - `file`: a renderable file ([`renderable`]) the session's tools wrote
//!   (Telchar's write, edit and patch; Claude Code's Write, Edit and
//!   NotebookEdit on the D96 route). The file is the user's and is read as
//!   it is now; Telchar never deletes it;
//! - `shared`: a file shared from the phone (D105), in the bucket's
//!   `shared` folder.
//!
//! **The index** is in the session database ([`TABLE`] and
//! [`VERSIONS_TABLE`]): what the items are, where each was made (`seq`,
//! `call`), and the copies saved out of the bucket. The content never is.
//!
//! **Records** ([`Record`]) are what every client reads: the routes, the
//! `artifact` event and the snapshot send them as they are. `expires_at`
//! is the bucket's (`last used + 30 days`, the same for every item), and
//! `null` for a `file` item, which never expires.
//!
//! **Gone.** An item whose content is gone (the bucket expired, the file
//! was deleted) is marked gone when it's noticed: it leaves the list, and
//! its record stays readable, with `gone: true`.
//!
//! [D106]: ../../../docs/decisions/d106.md

use crate::session_bucket::Buckets;
use crate::store::Store;
use anyhow::Result;
use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::{Component, Path, PathBuf};

/// The tool's name, and the permission action that guards it.
pub const TOOL: &str = "artifact";
/// The most one version's content may be: 2 MiB.
pub const MAX_BYTES: usize = 2 * 1024 * 1024;
/// The most versions one artifact may have.
pub const MAX_VERSIONS: u32 = 100;
/// The most artifacts made with the tool one session may have.
pub const MAX_ARTIFACTS: usize = 200;
/// The longest title kept, in characters.
pub const MAX_TITLE: usize = 200;
/// The longest `language` kept, in bytes.
pub const MAX_LANGUAGE: usize = 40;
/// Session lists flag a bucket whose unsaved items expire within this:
/// 7 days.
pub const WARN_MS: i64 = 7 * 24 * 3600 * 1000;

/// The types the tool takes.
pub const TYPES: [&str; 9] = [
    "markdown", "code", "mermaid", "svg", "html", "csv", "tsv", "json", "text",
];

/// The index of a session's bucket.
pub const TABLE: &str = "CREATE TABLE IF NOT EXISTS artifact (
    session_id TEXT NOT NULL, id TEXT NOT NULL, source TEXT NOT NULL, type TEXT NOT NULL,
    language TEXT, title TEXT NOT NULL, name TEXT NOT NULL, path TEXT,
    created INTEGER NOT NULL, updated INTEGER NOT NULL, seq INTEGER, call TEXT,
    made_in TEXT NOT NULL, first INTEGER NOT NULL DEFAULT 0,
    saved TEXT NOT NULL DEFAULT '[]', gone INTEGER NOT NULL DEFAULT 0,
    announced INTEGER NOT NULL DEFAULT 1,
    PRIMARY KEY (session_id, id));";

/// At most one live item a path, whoever indexes it (D106): two
/// connections indexing the same shared file never make two items.
pub const PATH_INDEX: &str = "CREATE UNIQUE INDEX IF NOT EXISTS artifact_live_path
    ON artifact (session_id, source, path) WHERE gone = 0 AND path IS NOT NULL;";

/// A tool artifact's versions.
pub const VERSIONS_TABLE: &str = "CREATE TABLE IF NOT EXISTS artifact_version (
    session_id TEXT NOT NULL, id TEXT NOT NULL, version INTEGER NOT NULL,
    size INTEGER NOT NULL, created INTEGER NOT NULL,
    PRIMARY KEY (session_id, id, version));";

/// The header HTML and SVG content is served with: scripts may run, but
/// they reach nothing (no network, no storage, no navigation).
pub const SANDBOX_CSP: &str = "sandbox allow-scripts; default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src data:";

/// The tool's description.
pub const DESCRIPTION: &str = "Make an artifact: substantial, standalone content the user will want to view, keep or reuse, such as a document, a report, a diagram, a table of data, or a whole file or page. The user sees it in their session's list of artifacts, on the terminal and on their phone.

- Leave `id` out to make a new artifact; the answer gives its id.
- To revise one, call again with its `id`: that makes a new version (the type stays the same; the title may change). Prefer this to making a new artifact.
- `type` is one of markdown, code (give `language`), mermaid, svg, html, csv, tsv, json, text.
- Keep short answers, small snippets and explanations in your reply instead, and mention the artifact there by its title.
- It writes nothing in the project. Limits: 2 MiB a version, 100 versions an artifact, 200 artifacts a session.";

/// What the agent is told when the tool is offered.
pub const PROMPT: &str = "# Artifacts

You have an `artifact` tool.
- Use an artifact for substantial, standalone content the user will want to view, keep or reuse: a document, a report, a diagram, a table of data, a whole file or page.
- Keep short answers, small snippets and explanations in the reply.
- Update an artifact (same id) rather than making a new one when revising it.
- Mention the artifact in the reply by its title.";

/// The tool's description and input schema.
pub fn spec() -> (String, Value) {
    (
        DESCRIPTION.into(),
        json!({
            "type": "object",
            "properties": {
                "id": {"type": "string", "description": "An existing artifact's id, to make a new version of it. Leave it out to make a new artifact."},
                "type": {"type": "string", "enum": TYPES, "description": "What the content is"},
                "title": {"type": "string", "description": "A short title the user sees"},
                "content": {"type": "string", "description": "The whole content of this version"},
                "language": {"type": "string", "description": "For type code: the language, such as rust or python"},
                "name": {"type": "string", "description": "Optional file name for saving it, such as notes.md. Made from the title and type when left out."}
            },
            "required": ["type", "title", "content"]
        }),
    )
}

/// Whether the tool is offered to an agent: it has tools, the session has
/// a store (the index) and a bucket, and no rule denies `artifact`.
pub fn offered(
    has_tools: bool,
    has_store: bool,
    has_bucket: bool,
    rules: &[crate::permission::Rule],
) -> bool {
    has_tools
        && has_store
        && has_bucket
        && crate::permission::evaluate(TOOL, "*", rules) != crate::permission::Effect::Deny
}

/// Where an item came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Tool,
    File,
    Shared,
}

impl Source {
    pub fn as_str(self) -> &'static str {
        match self {
            Source::Tool => "tool",
            Source::File => "file",
            Source::Shared => "shared",
        }
    }

    fn parse(s: &str) -> Source {
        match s {
            "file" => Source::File,
            "shared" => Source::Shared,
            _ => Source::Tool,
        }
    }

    fn prefix(self) -> &'static str {
        match self {
            Source::Tool => "a_",
            Source::File => "f_",
            Source::Shared => "s_",
        }
    }
}

/// A copy saved out of the bucket.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Saved {
    pub path: String,
    pub version: u32,
    pub at: i64,
}

/// An item as stored and as sent. Content is never in it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Record {
    pub id: String,
    pub source: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub mime: String,
    pub language: Option<String>,
    pub title: String,
    pub name: String,
    pub size: u64,
    pub version: u32,
    pub versions: u32,
    /// The file's absolute path, for `file` and `shared` items.
    pub path: Option<String>,
    pub created: i64,
    pub updated: i64,
    /// The history message that made it (for a `file` item, its last
    /// write), in session [`Record::session`]'s history.
    pub seq: Option<i64>,
    pub call: Option<String>,
    /// The session whose history `seq` and `call` are in: the bucket's
    /// owner, or one of its subagents.
    pub session: String,
    pub expires_at: Option<i64>,
    pub first: bool,
    pub saved: Vec<Saved>,
    pub gone: bool,
}

impl Record {
    pub fn json(&self) -> Value {
        serde_json::to_value(self).unwrap_or(Value::Null)
    }

    pub fn source(&self) -> Source {
        Source::parse(&self.source)
    }

    /// A tool artifact or a shared file nobody saved: what goes when the
    /// bucket expires.
    pub fn unsaved(&self) -> bool {
        !self.gone && self.source() != Source::File && self.saved.is_empty()
    }
}

/// One version of a tool artifact.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Version {
    pub version: u32,
    pub size: u64,
    pub created: i64,
}

/// What happened to an item, for the `artifact` event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Change {
    Created(Record),
    Updated(Record),
    Removed(Record),
}

impl Change {
    pub fn action(&self) -> &'static str {
        match self {
            Change::Created(_) => "created",
            Change::Updated(_) => "updated",
            Change::Removed(_) => "removed",
        }
    }

    pub fn record(&self) -> &Record {
        match self {
            Change::Created(r) | Change::Updated(r) | Change::Removed(r) => r,
        }
    }

    /// The event's fields: `{"action", "artifact"}`.
    pub fn event(&self) -> Value {
        json!({"action": self.action(), "artifact": self.record().json()})
    }
}

/// Whether `aid` can name an item: `a_`, `f_` or `s_` and eight lower-case
/// letters or digits.
pub fn valid_id(aid: &str) -> bool {
    let b = aid.as_bytes();
    b.len() == 10
        && matches!(b[0], b'a' | b'f' | b's')
        && b[1] == b'_'
        && b[2..]
            .iter()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
}

fn new_id(source: Source) -> String {
    use rand::Rng;
    const ALPHABET: &[u8] = b"abcdefghijklmnopqrstuvwxyz0123456789";
    let mut r = rand::thread_rng();
    let tail: String = (0..8)
        .map(|_| ALPHABET[r.gen_range(0..ALPHABET.len())] as char)
        .collect();
    format!("{}{tail}", source.prefix())
}

/// A file name's lower-case extension.
fn extension(name: &str) -> String {
    name.rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase())
        .unwrap_or_default()
}

/// The bucket's type of a file, from its name: `None` when it isn't
/// renderable (the types the viewers draw).
pub fn file_type(name: &str) -> Option<&'static str> {
    Some(match extension(name).as_str() {
        "md" | "markdown" => "markdown",
        "csv" => "csv",
        "tsv" => "tsv",
        "xlsx" => "xlsx",
        "pdf" => "pdf",
        "mmd" | "mermaid" => "mermaid",
        "svg" => "svg",
        "html" => "html",
        "json" => "json",
        "txt" => "text",
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "heic" => "image",
        _ => return None,
    })
}

/// Whether a file named `name` is renderable, so writing it makes it an
/// item.
pub fn renderable(name: &str) -> bool {
    file_type(name).is_some()
}

/// The media type a file is served as, from its name: HTML and SVG with
/// their real types (served sandboxed, see [`SANDBOX_CSP`]), the rest as
/// D105 types them.
pub fn file_mime(name: &str) -> &'static str {
    match extension(name).as_str() {
        "md" | "markdown" => "text/markdown; charset=utf-8",
        "csv" => "text/csv; charset=utf-8",
        "tsv" => "text/tab-separated-values; charset=utf-8",
        "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        "pdf" => "application/pdf",
        "mmd" | "mermaid" => "text/vnd.mermaid; charset=utf-8",
        "svg" => "image/svg+xml",
        "html" => "text/html; charset=utf-8",
        "json" => "application/json",
        "txt" => "text/plain; charset=utf-8",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "heic" => "image/heic",
        _ => "application/octet-stream",
    }
}

/// A tool artifact's media type, from its type.
pub fn type_mime(kind: &str) -> &'static str {
    match kind {
        "markdown" => "text/markdown; charset=utf-8",
        "mermaid" => "text/vnd.mermaid; charset=utf-8",
        "svg" => "image/svg+xml",
        "html" => "text/html; charset=utf-8",
        "csv" => "text/csv; charset=utf-8",
        "tsv" => "text/tab-separated-values; charset=utf-8",
        "json" => "application/json",
        _ => "text/plain; charset=utf-8",
    }
}

/// Whether content of media type `mime` is drawn in a sandbox: HTML and
/// SVG.
pub fn sandboxed(mime: &str) -> bool {
    let m = mime.split(';').next().unwrap_or("").trim();
    m.eq_ignore_ascii_case("text/html") || m.eq_ignore_ascii_case("image/svg+xml")
}

/// The extension a tool artifact is saved with.
fn type_extension(kind: &str, language: Option<&str>) -> &'static str {
    match kind {
        "markdown" => "md",
        "mermaid" => "mmd",
        "svg" => "svg",
        "html" => "html",
        "csv" => "csv",
        "tsv" => "tsv",
        "json" => "json",
        "code" => code_extension(language.unwrap_or("")),
        _ => "txt",
    }
}

fn code_extension(language: &str) -> &'static str {
    match language.trim().to_ascii_lowercase().as_str() {
        "rust" | "rs" => "rs",
        "python" | "py" => "py",
        "javascript" | "js" => "js",
        "typescript" | "ts" => "ts",
        "tsx" => "tsx",
        "jsx" => "jsx",
        "go" | "golang" => "go",
        "java" => "java",
        "kotlin" | "kt" => "kt",
        "swift" => "swift",
        "c" => "c",
        "cpp" | "c++" | "cxx" => "cpp",
        "csharp" | "c#" | "cs" => "cs",
        "ruby" | "rb" => "rb",
        "php" => "php",
        "shell" | "bash" | "sh" | "zsh" => "sh",
        "sql" => "sql",
        "yaml" | "yml" => "yaml",
        "toml" => "toml",
        "css" => "css",
        "scss" => "scss",
        "lua" => "lua",
        "haskell" | "hs" => "hs",
        "elixir" | "ex" => "ex",
        "dart" => "dart",
        "scala" => "scala",
        "r" => "r",
        "xml" => "xml",
        "dockerfile" => "dockerfile",
        "makefile" | "make" => "mk",
        _ => "txt",
    }
}

/// A name for people and for saving: no control or text-direction
/// characters, no `/`, `\` or NUL, no leading dot, at most 128 characters
/// and 255 bytes (the extension kept). `None` when nothing is left.
pub fn clean_name(given: &str) -> Option<String> {
    let n: String = given
        .chars()
        .filter(|c| {
            !c.is_control()
                && !matches!(c, '/' | '\\' | '\0')
                && !matches!(*c as u32, 0x200e | 0x200f | 0x202a..=0x202e | 0x2066..=0x2069)
        })
        .collect();
    // Dots and spaces at the start, in any mix, never leave a dot first.
    let n = n
        .trim_start_matches(|c: char| c == '.' || c.is_whitespace())
        .trim_end();
    if n.is_empty() {
        return None;
    }
    let (stem, ext) = match n.rsplit_once('.') {
        Some((s, e)) if !s.trim().is_empty() && !e.is_empty() && e.len() <= 16 => (s.trim(), e),
        _ => (n, ""),
    };
    let tail = if ext.is_empty() {
        0
    } else {
        ext.chars().count() + 1
    };
    let room = 128usize.saturating_sub(tail);
    let room_bytes = 255usize.saturating_sub(if ext.is_empty() { 0 } else { ext.len() + 1 });
    let mut cut = String::new();
    for c in stem.chars().take(room) {
        if cut.len() + c.len_utf8() > room_bytes {
            break;
        }
        cut.push(c);
    }
    let cut = cut.trim_end();
    if cut.is_empty() {
        return None;
    }
    Some(if ext.is_empty() {
        cut.to_string()
    } else {
        format!("{cut}.{ext}")
    })
}

/// A name made from a title and type: the title in lower case, words
/// joined by `-`, at most 64 characters, `artifact` when nothing is left.
pub fn derived_name(title: &str, kind: &str, language: Option<&str>) -> String {
    let mut slug = String::new();
    let mut dash = false;
    for c in title.chars().flat_map(char::to_lowercase) {
        if c.is_alphanumeric() {
            if dash && !slug.is_empty() {
                slug.push('-');
            }
            dash = false;
            slug.push(c);
        } else {
            dash = true;
        }
        if slug.chars().count() >= 64 {
            break;
        }
    }
    let slug: String = slug.chars().take(64).collect();
    let slug = if slug.is_empty() {
        "artifact".to_string()
    } else {
        slug
    };
    format!("{slug}.{}", type_extension(kind, language))
}

fn ensure(conn: &rusqlite::Connection) -> rusqlite::Result<()> {
    conn.execute_batch(TABLE)?;
    conn.execute_batch(VERSIONS_TABLE)?;
    let has = |what: &str, name: &str| -> rusqlite::Result<bool> {
        conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM sqlite_master WHERE type = ?1 AND name = ?2)",
            params![what, name],
            |r| r.get(0),
        )
    };
    if has("index", "artifact_live_path")? {
        return Ok(());
    }
    // An index from before `announced` and the unique path index: add the
    // column, and keep the oldest live item of each path (later
    // duplicates gone, already announced), all at once. Outside a
    // transaction it takes the write lock first, so the busy timeout
    // applies: a deferred one reads, then asks for the lock at its first
    // write, which SQLite refuses at once ("database is locked", no wait)
    // while another connection writes (#386). Every step is safe to run
    // again, should another connection have done it meanwhile. Inside the
    // caller's transaction, a savepoint.
    let own = conn.is_autocommit();
    conn.execute_batch(if own {
        "BEGIN IMMEDIATE"
    } else {
        "SAVEPOINT artifact_ensure"
    })?;
    let r = (|| {
        let announced: bool = conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM pragma_table_info('artifact') WHERE name = 'announced')",
            [],
            |r| r.get(0),
        )?;
        if !announced {
            conn.execute_batch(
                "ALTER TABLE artifact ADD COLUMN announced INTEGER NOT NULL DEFAULT 1",
            )?;
        }
        conn.execute_batch(
            "UPDATE artifact SET gone = 1, announced = 1
               WHERE gone = 0 AND path IS NOT NULL AND rowid NOT IN (
                 SELECT MIN(rowid) FROM artifact WHERE gone = 0 AND path IS NOT NULL
                  GROUP BY session_id, source, path)",
        )?;
        conn.execute_batch(PATH_INDEX)
    })();
    let done = match (r, own) {
        (Ok(()), true) => conn.execute_batch("COMMIT"),
        (Ok(()), false) => return conn.execute_batch("RELEASE artifact_ensure"),
        (Err(e), true) => Err(e),
        (Err(e), false) => {
            let _ = conn.execute_batch("ROLLBACK TO artifact_ensure; RELEASE artifact_ensure");
            return Err(e);
        }
    };
    if done.is_err() && !conn.is_autocommit() {
        let _ = conn.execute_batch("ROLLBACK");
    }
    done
}

/// One row of the index.
#[derive(Debug, Clone)]
struct Row {
    id: String,
    source: Source,
    kind: String,
    language: Option<String>,
    title: String,
    name: String,
    path: Option<String>,
    created: i64,
    updated: i64,
    seq: Option<i64>,
    call: Option<String>,
    made_in: String,
    first: bool,
    saved: Vec<Saved>,
    gone: bool,
}

const COLUMNS: &str =
    "id, source, type, language, title, name, path, created, updated, seq, call, made_in, first, saved, gone";

fn row(r: &rusqlite::Row) -> rusqlite::Result<Row> {
    let saved: String = r.get(13)?;
    Ok(Row {
        id: r.get(0)?,
        source: Source::parse(&r.get::<_, String>(1)?),
        kind: r.get(2)?,
        language: r.get(3)?,
        title: r.get(4)?,
        name: r.get(5)?,
        path: r.get(6)?,
        created: r.get(7)?,
        updated: r.get(8)?,
        seq: r.get(9)?,
        call: r.get(10)?,
        made_in: r.get(11)?,
        first: r.get::<_, i64>(12)? != 0,
        saved: serde_json::from_str(&saved).unwrap_or_default(),
        gone: r.get::<_, i64>(14)? != 0,
    })
}

fn rows(conn: &rusqlite::Connection, owner: &str) -> rusqlite::Result<Vec<Row>> {
    let mut st = conn.prepare(&format!(
        "SELECT {COLUMNS} FROM artifact WHERE session_id = ?1"
    ))?;
    let out = st
        .query_map([owner], row)?
        .collect::<rusqlite::Result<Vec<Row>>>()?;
    Ok(out)
}

fn one(conn: &rusqlite::Connection, owner: &str, aid: &str) -> rusqlite::Result<Option<Row>> {
    conn.query_row(
        &format!("SELECT {COLUMNS} FROM artifact WHERE session_id = ?1 AND id = ?2"),
        params![owner, aid],
        row,
    )
    .optional()
}

fn by_path(
    conn: &rusqlite::Connection,
    owner: &str,
    source: Source,
    path: &str,
) -> rusqlite::Result<Option<Row>> {
    conn.query_row(
        &format!(
            "SELECT {COLUMNS} FROM artifact WHERE session_id = ?1 AND source = ?2 AND path = ?3 ORDER BY gone LIMIT 1"
        ),
        params![owner, source.as_str(), path],
        row,
    )
    .optional()
}

fn versions_of(
    conn: &rusqlite::Connection,
    owner: &str,
    aid: &str,
) -> rusqlite::Result<Vec<Version>> {
    let mut st = conn.prepare(
        "SELECT version, size, created FROM artifact_version WHERE session_id = ?1 AND id = ?2 ORDER BY version",
    )?;
    let out = st
        .query_map(params![owner, aid], |r| {
            Ok(Version {
                version: r.get::<_, i64>(0)? as u32,
                size: r.get::<_, i64>(1)? as u64,
                created: r.get(2)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<Version>>>()?;
    Ok(out)
}

fn any_rows(conn: &rusqlite::Connection, owner: &str) -> rusqlite::Result<bool> {
    conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM artifact WHERE session_id = ?1)",
        [owner],
        |r| r.get(0),
    )
}

/// Index `r`; false when a live item already has its path (another
/// connection got there first).
fn insert(conn: &rusqlite::Connection, owner: &str, r: &Row) -> rusqlite::Result<bool> {
    let n = conn.execute(
        &format!("INSERT OR IGNORE INTO artifact (session_id, {COLUMNS}) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)"),
        params![
            owner,
            r.id,
            r.source.as_str(),
            r.kind,
            r.language,
            r.title,
            r.name,
            r.path,
            r.created,
            r.updated,
            r.seq,
            r.call,
            r.made_in,
            r.first as i64,
            serde_json::to_string(&r.saved).unwrap_or_else(|_| "[]".into()),
            r.gone as i64,
        ],
    )?;
    Ok(n == 1)
}

/// Mark item `aid` gone: the one way an item goes (D106). `announced`
/// when whoever noticed tells the stream now; otherwise its `removed`
/// waits for [`take_removed`]. False when it was already gone.
fn mark_gone(
    conn: &rusqlite::Connection,
    owner: &str,
    aid: &str,
    announced: bool,
) -> rusqlite::Result<bool> {
    let n = conn.execute(
        "UPDATE artifact SET gone = 1, announced = ?3 WHERE session_id = ?1 AND id = ?2 AND gone = 0",
        params![owner, aid, announced as i64],
    )?;
    Ok(n == 1)
}

/// A tool artifact's version file (whether or not it exists).
pub fn version_path(buckets: &Buckets, owner: &str, aid: &str, version: u32) -> Option<PathBuf> {
    if !valid_id(aid) || version == 0 {
        return None;
    }
    buckets
        .artifacts_dir(owner)
        .map(|d| d.join(aid).join(version.to_string()))
}

/// The real path of a tool artifact's version file, when it's there as a
/// regular file, under real folders (never through a link).
pub fn version_file(buckets: &Buckets, owner: &str, aid: &str, version: u32) -> Option<PathBuf> {
    if !valid_id(aid) || version == 0 {
        return None;
    }
    let d = buckets.real_artifacts_dir(owner)?.join(aid);
    if !std::fs::symlink_metadata(&d).is_ok_and(|m| m.is_dir()) {
        return None;
    }
    let f = d.join(version.to_string());
    std::fs::symlink_metadata(&f)
        .is_ok_and(|m| m.is_file())
        .then_some(f)
}

/// Where a written file is indexed: its folder's real path and its own
/// name, so the path a file item opens is the path it resolves to. `None`
/// for a path with no name or no folder.
pub fn indexed_path(p: &Path) -> Option<PathBuf> {
    let name = p.file_name()?;
    let parent = p.parent()?;
    let real = parent
        .canonicalize()
        .unwrap_or_else(|_| telchar_ai::claude_agent::guard::normalize(parent));
    Some(real.join(name))
}

/// Open a file item's file, indexed as `p`, only while it's still what was
/// indexed (D106): a regular file itself, never a link, opened without
/// following one, and at the real path it was indexed under (no folder on
/// the way swapped for a link). `None` otherwise: the item is gone.
pub fn open_item_file(p: &Path) -> Option<std::fs::File> {
    let before = std::fs::symlink_metadata(p).ok().filter(|m| m.is_file())?;
    if p.canonicalize().ok()? != p {
        return None;
    }
    let f = crate::session_bucket::open_regular(p).ok()?;
    let m = f.metadata().ok()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if (m.dev(), m.ino()) != (before.dev(), before.ino()) {
            return None;
        }
    }
    #[cfg(not(unix))]
    let _ = (&m, &before);
    // Checked again once open: a folder swapped meanwhile is caught.
    if p.canonicalize().ok()? != p {
        return None;
    }
    Some(f)
}

/// A file item's size now, when it can be opened ([`open_item_file`]).
fn file_size(p: &Path) -> Option<u64> {
    open_item_file(p)?.metadata().ok().map(|m| m.len())
}

/// Whether a row's content is still there.
fn present(buckets: &Buckets, owner: &str, r: &Row, versions: &[Version]) -> bool {
    match r.source {
        Source::Tool => versions
            .last()
            .is_some_and(|v| version_file(buckets, owner, &r.id, v.version).is_some()),
        Source::File => r
            .path
            .as_deref()
            .is_some_and(|p| open_item_file(Path::new(p)).is_some()),
        Source::Shared => r.path.as_deref().is_some_and(|p| {
            let p = Path::new(p);
            buckets
                .real_shared_dir(owner)
                .is_some_and(|d| p.parent() == Some(d.as_path()))
                && std::fs::symlink_metadata(p).is_ok_and(|m| m.is_file())
        }),
    }
}

fn record_of(buckets: &Buckets, owner: &str, r: &Row, versions: &[Version]) -> Record {
    let (size, version, versions_n, mime) = match r.source {
        Source::Tool => {
            let last = versions.last();
            (
                last.map_or(0, |v| v.size),
                last.map_or(0, |v| v.version),
                versions.len() as u32,
                type_mime(&r.kind).to_string(),
            )
        }
        Source::File => (
            r.path
                .as_deref()
                .and_then(|p| file_size(Path::new(p)))
                .unwrap_or(0),
            1,
            1,
            file_mime(&r.name).to_string(),
        ),
        Source::Shared => (
            r.path
                .as_deref()
                .and_then(|p| std::fs::symlink_metadata(p).ok())
                .filter(|m| m.is_file())
                .map_or(0, |m| m.len()),
            1,
            1,
            file_mime(&r.name).to_string(),
        ),
    };
    Record {
        id: r.id.clone(),
        source: r.source.as_str().into(),
        kind: r.kind.clone(),
        mime,
        language: r.language.clone(),
        title: r.title.clone(),
        name: r.name.clone(),
        size,
        version,
        versions: versions_n,
        path: r.path.clone(),
        created: r.created,
        updated: r.updated,
        seq: r.seq,
        call: r.call.clone(),
        session: r.made_in.clone(),
        expires_at: match r.source {
            Source::File => None,
            _ => buckets.expires_at(owner),
        },
        first: r.first,
        saved: r.saved.clone(),
        gone: r.gone,
    }
}

/// What the tool was asked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ask {
    pub id: Option<String>,
    pub kind: String,
    pub title: String,
    pub content: String,
    pub language: Option<String>,
    pub name: Option<String>,
}

impl Ask {
    /// The tool's input, checked: a tool error says what's wrong.
    pub fn parse(input: &Value) -> Result<Ask, String> {
        let s = |k: &str| -> Result<Option<String>, String> {
            match input.get(k) {
                None | Some(Value::Null) => Ok(None),
                Some(Value::String(v)) => Ok(Some(v.clone())),
                Some(_) => Err(format!("`{k}` must be a string")),
            }
        };
        let kind = s("type")?.ok_or("`type` is required")?;
        if !TYPES.contains(&kind.as_str()) {
            return Err(format!(
                "`type` must be one of {}, not {kind:?}",
                TYPES.join(", ")
            ));
        }
        let title: String = s("title")?
            .ok_or("`title` is required")?
            .chars()
            .filter(|c| !c.is_control())
            .collect::<String>()
            .trim()
            .chars()
            .take(MAX_TITLE)
            .collect();
        if title.is_empty() {
            return Err("`title` must not be blank".into());
        }
        let content = s("content")?.ok_or("`content` is required")?;
        if content.len() > MAX_BYTES {
            return Err(format!(
                "the content is {} bytes, over the limit of {MAX_BYTES} bytes (2 MiB) a version",
                content.len()
            ));
        }
        let language = s("language")?
            .map(|l| l.trim().to_string())
            .filter(|l| !l.is_empty());
        if let Some(l) = &language {
            if l.len() > MAX_LANGUAGE
                || !l
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || "+#-_. ".contains(c))
            {
                return Err("`language` is a language's name, such as rust or python".into());
            }
        }
        let id = s("id")?
            .map(|i| i.trim().to_string())
            .filter(|i| !i.is_empty());
        if let Some(i) = &id {
            if !valid_id(i) || !i.starts_with(Source::Tool.prefix()) {
                return Err(format!(
                    "`id` {i:?} isn't an artifact's id (a_ and eight letters or digits); leave it out to make a new artifact"
                ));
            }
        }
        let name = match s("name")? {
            None => None,
            Some(n) if n.trim().is_empty() => None,
            Some(n) => {
                Some(clean_name(&n).ok_or("`name` must be a plain file name, such as notes.md")?)
            }
        };
        let language = if kind == "code" { language } else { None };
        Ok(Ask {
            id,
            kind,
            title,
            content,
            language,
            name,
        })
    }
}

/// Make an artifact, or a new version of one, in session `owner`'s bucket:
/// asked by session `made_in`'s call `call`, in its history message `seq`.
/// A tool error says what's wrong.
pub fn make(
    store: &Store,
    buckets: &Buckets,
    owner: &str,
    made_in: &str,
    ask: &Ask,
    seq: Option<i64>,
    call: &str,
) -> Result<Change, String> {
    let internal = |e: &dyn std::fmt::Display| format!("the artifact couldn't be kept: {e}");
    store
        .with_conn(|conn| {
            ensure(conn)?;
            Ok(make_in(conn, buckets, owner, made_in, ask, seq, call))
        })
        .map_err(|e| internal(&e))?
}

#[allow(clippy::too_many_arguments)]
fn make_in(
    conn: &rusqlite::Connection,
    buckets: &Buckets,
    owner: &str,
    made_in: &str,
    ask: &Ask,
    seq: Option<i64>,
    call: &str,
) -> Result<Change, String> {
    let internal = |e: &dyn std::fmt::Display| format!("the artifact couldn't be kept: {e}");
    // The content goes to a name of its own first; the index is written
    // under the database's write lock, which reserves the version's
    // number, and only then is the content linked to its version's name,
    // never over another writer's file.
    buckets.make(owner).map_err(|e| internal(&e))?;
    let parent = buckets
        .artifacts_dir(owner)
        .ok_or_else(|| internal(&"no bucket for this session"))?;
    crate::session_bucket::private_dir(&parent).map_err(|e| internal(&e))?;
    let pending = parent.join(format!(".pending.{}", crate::paths::random_token(8)));
    crate::session_bucket::write_private(&pending, ask.content.as_bytes())
        .map_err(|e| internal(&e))?;
    let done = (|| -> Result<Change, String> {
        conn.execute_batch("BEGIN IMMEDIATE")
            .map_err(|e| internal(&e))?;
        let r = make_locked(conn, buckets, owner, made_in, ask, seq, call).and_then(
            |(change, file)| {
                place(&pending, &file).map_err(|e| internal(&e))?;
                Ok((change, file))
            },
        );
        match r {
            Ok((change, file)) => match conn.execute_batch("COMMIT") {
                Ok(()) => Ok(change),
                Err(e) => {
                    let _ = conn.execute_batch("ROLLBACK");
                    let _ = std::fs::remove_file(&file);
                    Err(internal(&e))
                }
            },
            Err(e) => {
                let _ = conn.execute_batch("ROLLBACK");
                Err(e)
            }
        }
    })();
    let _ = std::fs::remove_file(&pending);
    done
}

/// Link the content written at `pending` to its version's name `file`.
/// The version's number is this writer's (its row is in the index, under
/// the write lock), so a file already there is one a failed earlier
/// attempt left: it's replaced, never another writer's.
fn place(pending: &Path, file: &Path) -> std::io::Result<()> {
    match std::fs::hard_link(pending, file) {
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            std::fs::remove_file(file)?;
            std::fs::hard_link(pending, file)
        }
        r => r,
    }
}

/// [`make_in`]'s index work, inside the write lock: the change, and the
/// version's file to place.
#[allow(clippy::too_many_arguments)]
fn make_locked(
    conn: &rusqlite::Connection,
    buckets: &Buckets,
    owner: &str,
    made_in: &str,
    ask: &Ask,
    seq: Option<i64>,
    call: &str,
) -> Result<(Change, PathBuf), String> {
    let internal = |e: &dyn std::fmt::Display| format!("the artifact couldn't be kept: {e}");
    let now = crate::store::now();
    let existing = match &ask.id {
        Some(aid) => {
            let r = one(conn, owner, aid).map_err(|e| internal(&e))?;
            match r {
                Some(r) if r.source == Source::Tool && !r.gone => Some(r),
                Some(r) if r.source == Source::Tool => {
                    return Err(format!(
                        "artifact {aid} is gone (its session's bucket expired); leave `id` out to make a new artifact"
                    ))
                }
                _ => {
                    return Err(format!(
                        "there's no artifact {aid} in this session; leave `id` out to make a new artifact"
                    ))
                }
            }
        }
        None => None,
    };
    let (row, version, created) = match existing {
        Some(mut r) => {
            if r.kind != ask.kind {
                return Err(format!(
                    "artifact {} is {}, and a new version must keep its type; leave `id` out to make a new {} artifact",
                    r.id, r.kind, ask.kind
                ));
            }
            let versions = versions_of(conn, owner, &r.id).map_err(|e| internal(&e))?;
            if versions.len() as u32 >= MAX_VERSIONS {
                return Err(format!(
                    "artifact {} already has {MAX_VERSIONS} versions, the most one may have; make a new artifact instead",
                    r.id
                ));
            }
            r.title = ask.title.clone();
            if let Some(n) = &ask.name {
                r.name = n.clone();
            }
            if ask.language.is_some() {
                r.language = ask.language.clone();
            }
            r.updated = now;
            r.seq = seq;
            r.call = Some(call.to_string());
            r.made_in = made_in.to_string();
            let next = versions.last().map_or(1, |v| v.version + 1);
            (r, next, false)
        }
        None => {
            if ask.kind == "code" && ask.language.is_none() {
                return Err("a code artifact needs `language`, such as rust or python".into());
            }
            let live = rows(conn, owner)
                .map_err(|e| internal(&e))?
                .iter()
                .filter(|r| r.source == Source::Tool && !r.gone)
                .count();
            if live >= MAX_ARTIFACTS {
                return Err(format!(
                    "this session already has {MAX_ARTIFACTS} artifacts, the most one may have; make a new version of one (its `id`) instead"
                ));
            }
            let first = !any_rows(conn, owner).map_err(|e| internal(&e))?;
            let mut id = new_id(Source::Tool);
            while one(conn, owner, &id).map_err(|e| internal(&e))?.is_some() {
                id = new_id(Source::Tool);
            }
            let name = ask
                .name
                .clone()
                .unwrap_or_else(|| derived_name(&ask.title, &ask.kind, ask.language.as_deref()));
            (
                Row {
                    id,
                    source: Source::Tool,
                    kind: ask.kind.clone(),
                    language: ask.language.clone(),
                    title: ask.title.clone(),
                    name,
                    path: None,
                    created: now,
                    updated: now,
                    seq,
                    call: Some(call.to_string()),
                    made_in: made_in.to_string(),
                    first,
                    saved: vec![],
                    gone: false,
                },
                1,
                true,
            )
        }
    };
    let dir = buckets
        .make_artifact(owner, &row.id)
        .map_err(|e| internal(&e))?;
    let file = dir.join(version.to_string());
    if created {
        insert(conn, owner, &row).map_err(|e| internal(&e))?;
    } else {
        conn.execute(
            "UPDATE artifact SET title = ?3, name = ?4, language = ?5, updated = ?6, seq = ?7, call = ?8, made_in = ?9 WHERE session_id = ?1 AND id = ?2",
            params![owner, row.id, row.title, row.name, row.language, row.updated, row.seq, row.call, row.made_in],
        )
        .map_err(|e| internal(&e))?;
    }
    conn.execute(
        "INSERT INTO artifact_version (session_id, id, version, size, created) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![owner, row.id, version as i64, ask.content.len() as i64, now],
    )
    .map_err(|e| internal(&e))?;
    let mut versions = versions_of(conn, owner, &row.id).map_err(|e| internal(&e))?;
    // The record's size is read from the index: the file isn't placed yet.
    versions.sort_by_key(|v| v.version);
    let rec = record_of(buckets, owner, &row, &versions);
    Ok((
        if created {
            Change::Created(rec)
        } else {
            Change::Updated(rec)
        },
        file,
    ))
}

/// The tool's answer to the model: `{"id", "version", "bytes"}`.
pub fn answer(r: &Record) -> String {
    json!({"id": r.id, "version": r.version, "bytes": r.size}).to_string()
}

/// `raw` (a tool call's path) made absolute against `cwd`, with `~/` for
/// the home folder, `.` and `..` resolved without touching the disk.
pub fn absolute(raw: &str, cwd: &Path) -> Option<PathBuf> {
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
    let p =
        telchar_ai::claude_agent::guard::normalize(&if p.is_absolute() { p } else { cwd.join(p) });
    (!p.components().any(|c| c == Component::ParentDir)).then_some(p)
}

/// The files a successful call of one of Telchar's file-writing tools
/// (`write`, `edit`, `patch`) or Claude Code's (`Write`, `Edit`,
/// `NotebookEdit`) wrote, made absolute against `cwd`.
pub fn written_by(name: &str, input: &Value, cwd: &Path) -> Vec<PathBuf> {
    let mut raw: Vec<String> = Vec::new();
    match name {
        "write" | "edit" => raw.extend(input["path"].as_str().map(str::to_string)),
        "patch" => {
            let text = input["patchText"].as_str().unwrap_or("");
            for h in crate::tool::patch::parse(text).unwrap_or_default() {
                use crate::tool::patch::Hunk;
                match h {
                    Hunk::Add { path, .. } | Hunk::Delete { path } => raw.push(path),
                    Hunk::Update {
                        path, move_path, ..
                    } => {
                        raw.push(path);
                        raw.extend(move_path);
                    }
                }
            }
        }
        "Write" | "Edit" | "NotebookEdit" => {
            for k in ["file_path", "notebook_path"] {
                raw.extend(input[k].as_str().map(str::to_string));
            }
        }
        _ => {}
    }
    let mut out: Vec<PathBuf> = Vec::new();
    for r in raw {
        if let Some(p) = absolute(&r, cwd) {
            if !out.contains(&p) {
                out.push(p);
            }
        }
    }
    out
}

/// Session `made_in`'s call `call` (in history message `seq`) wrote
/// `path`: a renderable file becomes an item of session `owner`'s bucket,
/// or an item's `updated` moves on; a file item whose file is gone is
/// removed. `None` when nothing changed (a file that isn't renderable, or
/// not a regular file, or one in Telchar's buckets).
pub fn note_file(
    store: &Store,
    buckets: &Buckets,
    owner: &str,
    made_in: &str,
    path: &Path,
    seq: Option<i64>,
    call: &str,
) -> Option<Change> {
    let name = path.file_name()?.to_str()?.to_string();
    let kind = file_type(&name)?;
    // A bucket's own files aren't the user's.
    if path.starts_with(buckets.root()) {
        return None;
    }
    // Indexed at its folder's real path: what's opened later must be
    // there, never through a link (a link written is not an item).
    let real = indexed_path(path)?;
    if real.starts_with(buckets.root())
        || buckets
            .root()
            .canonicalize()
            .is_ok_and(|r| real.starts_with(r))
    {
        return None;
    }
    let shown = real.display().to_string();
    let exists = open_item_file(&real).is_some();
    let now = crate::store::now();
    store
        .with_conn(|conn| {
            ensure(conn)?;
            let found = by_path(conn, owner, Source::File, &shown)?;
            Ok(match (found, exists) {
                (Some(r), false) if !r.gone => {
                    // Told at once, by whoever wrote: announced.
                    if !mark_gone(conn, owner, &r.id, true)? {
                        return Ok(None);
                    }
                    let mut r = r;
                    r.gone = true;
                    Some(Change::Removed(record_of(buckets, owner, &r, &[])))
                }
                (_, false) => None,
                (Some(mut r), true) => {
                    let was_gone = r.gone;
                    r.updated = now;
                    r.seq = seq;
                    r.call = Some(call.to_string());
                    r.made_in = made_in.to_string();
                    r.gone = false;
                    conn.execute(
                        "UPDATE artifact SET updated = ?3, seq = ?4, call = ?5, made_in = ?6, gone = 0 WHERE session_id = ?1 AND id = ?2",
                        params![owner, r.id, r.updated, r.seq, r.call, r.made_in],
                    )?;
                    let rec = record_of(buckets, owner, &r, &[]);
                    Some(if was_gone {
                        Change::Created(rec)
                    } else {
                        Change::Updated(rec)
                    })
                }
                (None, true) => {
                    let first = !any_rows(conn, owner)?;
                    let mut id = new_id(Source::File);
                    while one(conn, owner, &id)?.is_some() {
                        id = new_id(Source::File);
                    }
                    let r = Row {
                        id,
                        source: Source::File,
                        kind: kind.into(),
                        language: None,
                        title: name.clone(),
                        name: name.clone(),
                        path: Some(shown.clone()),
                        created: now,
                        updated: now,
                        seq,
                        call: Some(call.to_string()),
                        made_in: made_in.to_string(),
                        first,
                        saved: vec![],
                        gone: false,
                    };
                    if !insert(conn, owner, &r)? {
                        // Another connection indexed it at the same time.
                        return Ok(None);
                    }
                    Some(Change::Created(record_of(buckets, owner, &r, &[])))
                }
            })
        })
        .ok()
        .flatten()
}

/// Index the files in session `owner`'s shared folder that aren't items
/// yet (their `seq` `null` until a message names them), and mark gone the
/// shared items whose file is gone.
pub fn sync_shared(store: &Store, buckets: &Buckets, owner: &str) {
    let files = buckets.shared(owner);
    let _ = store.with_conn(|conn| {
        ensure(conn)?;
        for f in &files {
            let shown = f.path.display().to_string();
            if by_path(conn, owner, Source::Shared, &shown)?.is_some_and(|r| !r.gone) {
                continue;
            }
            let Some(kind) = file_type(&f.name) else {
                continue;
            };
            let first = !any_rows(conn, owner)?;
            let mut id = new_id(Source::Shared);
            while one(conn, owner, &id)?.is_some() {
                id = new_id(Source::Shared);
            }
            let at = if f.modified > 0 {
                f.modified
            } else {
                crate::store::now()
            };
            // A new file under a gone item's name is a new item; a live
            // item of the path indexed meanwhile by another connection
            // wins (the unique path index), and this one is skipped.
            insert(
                conn,
                owner,
                &Row {
                    id,
                    source: Source::Shared,
                    kind: kind.into(),
                    language: None,
                    title: f.name.clone(),
                    name: f.name.clone(),
                    path: Some(shown),
                    created: at,
                    updated: at,
                    seq: None,
                    call: None,
                    made_in: owner.to_string(),
                    first,
                    saved: vec![],
                    gone: false,
                },
            )?;
        }
        Ok(())
    });
}

/// A message (session `made_in`'s history message `seq`, its text `text`)
/// named shared files: each shared item of session `owner` whose path the
/// text names, and which no message named before, gets its `seq`. Each is
/// `created` for the stream (the transcript's card goes there).
pub fn name_shared(
    store: &Store,
    buckets: &Buckets,
    owner: &str,
    made_in: &str,
    text: &str,
    seq: i64,
) -> Vec<Change> {
    if !text.contains(crate::session_bucket::SHARED) {
        return vec![];
    }
    sync_shared(store, buckets, owner);
    store
        .with_conn(|conn| {
            ensure(conn)?;
            let mut out = Vec::new();
            for mut r in rows(conn, owner)? {
                let named = r.source == Source::Shared
                    && !r.gone
                    && r.seq.is_none()
                    && r.path.as_deref().is_some_and(|p| text.contains(p));
                if !named {
                    continue;
                }
                r.seq = Some(seq);
                r.made_in = made_in.to_string();
                conn.execute(
                    "UPDATE artifact SET seq = ?3, made_in = ?4 WHERE session_id = ?1 AND id = ?2",
                    params![owner, r.id, seq, made_in],
                )?;
                out.push(Change::Created(record_of(buckets, owner, &r, &[])));
            }
            Ok(out)
        })
        .unwrap_or_default()
}

/// Session `owner`'s bucket now, newest first (by `updated`): its live
/// items. Items whose content went are marked gone on the way (the
/// changes, for whoever can tell the stream).
pub fn list(store: &Store, buckets: &Buckets, owner: &str) -> Vec<Record> {
    list_changes(store, buckets, owner).0
}

/// [`list`], and the items it found gone.
pub fn list_changes(store: &Store, buckets: &Buckets, owner: &str) -> (Vec<Record>, Vec<Change>) {
    if !crate::session_bucket::valid_id(owner) {
        return (vec![], vec![]);
    }
    sync_shared(store, buckets, owner);
    store
        .with_conn(|conn| {
            ensure(conn)?;
            let mut live = Vec::new();
            let mut gone = Vec::new();
            for mut r in rows(conn, owner)? {
                if r.gone {
                    continue;
                }
                let versions = if r.source == Source::Tool {
                    versions_of(conn, owner, &r.id)?
                } else {
                    vec![]
                };
                if !present(buckets, owner, &r, &versions) {
                    // Its `removed` waits for whoever can tell the stream.
                    if mark_gone(conn, owner, &r.id, false)? {
                        r.gone = true;
                        gone.push(Change::Removed(record_of(buckets, owner, &r, &versions)));
                    }
                    continue;
                }
                live.push(record_of(buckets, owner, &r, &versions));
            }
            live.sort_by(|a, b| (b.updated, b.created, &b.id).cmp(&(a.updated, a.created, &a.id)));
            Ok((live, gone))
        })
        .unwrap_or_default()
}

/// Every item session `owner`'s bucket ever held, gone ones included
/// (marked so), oldest first (by `created`): what a transcript shows as
/// cards when it's rebuilt from history. Checks the bucket first, so an
/// item gone since is marked so (its `removed` waits, as for [`list`]).
pub fn history(store: &Store, buckets: &Buckets, owner: &str) -> Vec<Record> {
    if !crate::session_bucket::valid_id(owner) {
        return vec![];
    }
    list_changes(store, buckets, owner);
    store
        .with_conn(|conn| {
            ensure(conn)?;
            let mut out = Vec::new();
            for r in rows(conn, owner)? {
                let versions = if r.source == Source::Tool {
                    versions_of(conn, owner, &r.id)?
                } else {
                    vec![]
                };
                out.push(record_of(buckets, owner, &r, &versions));
            }
            out.sort_by(|a, b| (a.created, &a.id).cmp(&(b.created, &b.id)));
            Ok(out)
        })
        .unwrap_or_default()
}

/// The items of session `owner`'s bucket that went without the stream
/// being told (an expired bucket, a file deleted from outside, noticed by
/// a list or by the gateway while nobody was watching), each once: their
/// `removed` changes, for whoever tells the stream now. Checks the bucket
/// first, so an item gone since is among them.
pub fn take_removed(store: &Store, buckets: &Buckets, owner: &str) -> Vec<Change> {
    if !crate::session_bucket::valid_id(owner) {
        return vec![];
    }
    list_changes(store, buckets, owner);
    store
        .with_conn(|conn| {
            ensure(conn)?;
            let mut out = Vec::new();
            for r in rows(conn, owner)? {
                if !r.gone {
                    continue;
                }
                let n = conn.execute(
                    "UPDATE artifact SET announced = 1 WHERE session_id = ?1 AND id = ?2 AND announced = 0",
                    params![owner, r.id],
                )?;
                if n == 1 {
                    let versions = if r.source == Source::Tool {
                        versions_of(conn, owner, &r.id)?
                    } else {
                        vec![]
                    };
                    out.push(Change::Removed(record_of(buckets, owner, &r, &versions)));
                }
            }
            out.sort_by(|a, b| a.record().id.cmp(&b.record().id));
            Ok(out)
        })
        .unwrap_or_default()
}

/// One item of session `owner`'s bucket, gone ones included (marked so),
/// with a tool artifact's versions (oldest first).
pub fn get(
    store: &Store,
    buckets: &Buckets,
    owner: &str,
    aid: &str,
) -> Option<(Record, Vec<Version>)> {
    if !valid_id(aid) || !crate::session_bucket::valid_id(owner) {
        return None;
    }
    if aid.starts_with(Source::Shared.prefix()) {
        sync_shared(store, buckets, owner);
    }
    store
        .with_conn(|conn| {
            ensure(conn)?;
            let Some(mut r) = one(conn, owner, aid)? else {
                return Ok(None);
            };
            let versions = if r.source == Source::Tool {
                versions_of(conn, owner, aid)?
            } else {
                vec![]
            };
            if !r.gone && !present(buckets, owner, &r, &versions) {
                mark_gone(conn, owner, aid, false)?;
                r.gone = true;
            }
            Ok(Some((record_of(buckets, owner, &r, &versions), versions)))
        })
        .ok()
        .flatten()
}

/// Record a copy saved out of session `owner`'s bucket on item `aid`.
pub fn record_save(store: &Store, owner: &str, aid: &str, saved: Saved) -> Result<()> {
    // Read and written under the write lock, retried while another
    // connection holds it (#386).
    store.write(|conn| {
        ensure(conn)?;
        let Some(r) = one(conn, owner, aid)? else {
            return Ok(());
        };
        let mut all = r.saved;
        all.push(saved.clone());
        let all = serde_json::to_string(&all)
            .map_err(|e| rusqlite::Error::ToSqlConversionFailure(e.into()))?;
        conn.execute(
            "UPDATE artifact SET saved = ?3 WHERE session_id = ?1 AND id = ?2",
            params![owner, aid, all],
        )?;
        Ok(())
    })
}

/// Forget session `owner`'s bucket's index (the session was deleted).
pub fn forget(conn: &rusqlite::Connection, owner: &str) -> rusqlite::Result<()> {
    ensure(conn)?;
    conn.execute("DELETE FROM artifact WHERE session_id = ?1", [owner])?;
    conn.execute(
        "DELETE FROM artifact_version WHERE session_id = ?1",
        [owner],
    )?;
    Ok(())
}

/// A session's bucket, as session lists show it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Summary {
    /// Its live items.
    pub items: usize,
    /// When it goes if the session isn't used again; `null` without a
    /// bucket (only file items, which never expire).
    pub expires_at: Option<i64>,
    /// Its tool artifacts and shared files nobody saved: what would go.
    pub unsaved: usize,
}

impl Summary {
    pub fn json(&self) -> Value {
        serde_json::to_value(self).unwrap_or(Value::Null)
    }

    /// Whether lists flag it at `now`: unsaved items that go within
    /// [`WARN_MS`].
    pub fn flagged(&self, now: i64) -> bool {
        self.unsaved > 0 && self.expires_at.is_some_and(|e| e - now <= WARN_MS)
    }

    /// The flag's text, as `3 artifacts expire on 4 January`.
    pub fn flag_text(&self) -> Option<String> {
        let at = self.expires_at?;
        let day = chrono::DateTime::<chrono::Utc>::from_timestamp_millis(at)?
            .with_timezone(&chrono::Local)
            .format("%-d %B")
            .to_string();
        Some(format!(
            "{} {} on {day}",
            self.unsaved,
            if self.unsaved == 1 {
                "artifact expires"
            } else {
                "artifacts expire"
            }
        ))
    }
}

/// Session `owner`'s bucket for session lists: `None` when it has no
/// items.
pub fn summary(store: &Store, buckets: &Buckets, owner: &str) -> Option<Summary> {
    let items = list(store, buckets, owner);
    if items.is_empty() {
        return None;
    }
    Some(Summary {
        items: items.len(),
        expires_at: buckets.expires_at(owner),
        unsaved: items.iter().filter(|r| r.unsaved()).count(),
    })
}

/// The sessions whose buckets in `buckets` have unsaved items that go
/// within [`WARN_MS`] of `now`, soonest first: each owner and its
/// [`Summary`]. Only buckets whose clock is that close are opened.
pub fn expiring(store: &Store, buckets: &Buckets, now: i64) -> Vec<(String, Summary)> {
    let mut out: Vec<(String, Summary)> = buckets
        .ids()
        .into_iter()
        .filter(|id| buckets.expires_at(id).is_some_and(|e| e - now <= WARN_MS))
        .filter_map(|id| {
            let s = summary(store, buckets, &id)?;
            s.flagged(now).then_some((id, s))
        })
        .collect();
    out.sort_by(|a, b| (a.1.expires_at, &a.0).cmp(&(b.1.expires_at, &b.0)));
    out
}

/// The extensions the terminal may hand to the system's viewer (D106),
/// and nothing else: pages, diagrams, documents, tables and the images
/// phones share.
pub const VIEWER_EXTENSIONS: [&str; 14] = [
    "html", "htm", "svg", "mmd", "pdf", "xlsx", "csv", "tsv", "png", "jpg", "jpeg", "gif", "webp",
    "heic",
];

/// The extension item `r`'s copy for the system's viewer gets, or `None`
/// when it may not go to the viewer: a tool artifact's comes from its
/// type, never from the name the model gave it; a written or shared
/// file's is its own, only when it's one of [`VIEWER_EXTENSIONS`].
pub fn viewer_extension(r: &Record) -> Option<&'static str> {
    match r.source() {
        Source::Tool => match r.kind.as_str() {
            "html" => Some("html"),
            "svg" => Some("svg"),
            "mermaid" => Some("mmd"),
            "csv" => Some("csv"),
            "tsv" => Some("tsv"),
            _ => None,
        },
        _ => {
            let name = r
                .path
                .as_deref()
                .and_then(|p| Path::new(p).file_name())
                .and_then(|n| n.to_str())
                .unwrap_or(&r.name);
            let ext = Path::new(name).extension()?.to_str()?.to_ascii_lowercase();
            VIEWER_EXTENSIONS.iter().copied().find(|e| *e == ext)
        }
    }
}

/// The plain stem of a copy's name: `name` without its extension, only
/// letters, digits, spaces, `-` and `_` (anything else, dots included,
/// becomes `_`), at most 64 characters; `artifact` when nothing's left.
pub fn viewer_stem(name: &str) -> String {
    let stem = Path::new(name)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("");
    let out: String = stem
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == ' ' || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .take(64)
        .collect();
    let out = out.trim().trim_start_matches('-').to_string();
    if out.trim_matches('_').is_empty() {
        "artifact".into()
    } else {
        out
    }
}

/// Copy item `aid` (its latest version) of session `owner` for the
/// system's viewer, at the moment it's opened (D106): a new owner-only
/// folder under [`crate::session_bucket::VIEWER`] in the buckets'
/// folder, where no agent may write, holding `STEM.EXT` with the
/// extension from [`viewer_extension`]. A written file is copied only
/// while it's still the file that was indexed ([`open_item_file`]), so
/// the viewer opens the copy, never the agent's file. Opening an item is
/// a use of the session.
pub fn viewer_copy(
    store: &Store,
    buckets: &Buckets,
    owner: &str,
    aid: &str,
) -> Result<PathBuf, String> {
    let (rec, src) = content_path(store, buckets, owner, aid, None)
        .ok_or_else(|| format!("there's no artifact {aid} in this session any more"))?;
    let ext = viewer_extension(&rec).ok_or_else(|| {
        format!(
            "{} can't be opened in the system's viewer",
            rec.name
                .chars()
                .filter(|c| !c.is_control())
                .collect::<String>()
        )
    })?;
    let mut from = match rec.source() {
        Source::File => open_item_file(&src),
        _ => crate::session_bucket::open_regular(&src).ok(),
    }
    .filter(|f| f.metadata().is_ok_and(|m| m.is_file()))
    .ok_or_else(|| format!("there's no artifact {aid} in this session any more"))?;
    let folder = buckets
        .make_viewer_folder(owner, aid)
        .map_err(|e| format!("couldn't make the copy: {e}"))?;
    let file = folder.join(format!("{}.{ext}", viewer_stem(&rec.name)));
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    let made = o
        .open(&file)
        .and_then(|mut to| std::io::copy(&mut from, &mut to).and_then(|_| to.sync_all()));
    if let Err(e) = made {
        let _ = std::fs::remove_dir_all(&folder);
        return Err(format!("couldn't make the copy: {e}"));
    }
    buckets.touch(owner);
    Ok(file)
}

/// Why a save didn't happen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SaveError {
    /// No such item, version or content.
    NotFound,
    /// The destination is outside the session's folder, or isn't a path.
    Outside,
    /// The destination exists: never overwritten.
    Exists(PathBuf),
    Io(String),
}

impl std::fmt::Display for SaveError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SaveError::NotFound => write!(f, "no such artifact or version in this session"),
            SaveError::Outside => write!(f, "the path must be inside the session's folder"),
            SaveError::Exists(p) => write!(f, "{} already exists", p.display()),
            SaveError::Io(e) => write!(f, "{e}"),
        }
    }
}

/// Where a save into session folder `folder` goes: `requested` (relative to
/// the folder, or absolute inside it; an existing folder takes `name`), or
/// `artifacts/NAME` without one. Checked against the disk: no `..`, and
/// the nearest folder that exists, links resolved, is inside the folder.
pub fn save_target(
    folder: &Path,
    requested: Option<&str>,
    name: &str,
) -> Result<PathBuf, SaveError> {
    let folder_real = folder.canonicalize().map_err(|_| SaveError::Outside)?;
    let base = telchar_ai::claude_agent::guard::normalize(folder);
    let plain_name = clean_name(name).ok_or(SaveError::NotFound)?;
    let raw = match requested.map(str::trim).filter(|r| !r.is_empty()) {
        Some(r) => {
            if r.contains('\0') || r.len() > 4096 {
                return Err(SaveError::Outside);
            }
            r.to_string()
        }
        None => format!("artifacts/{plain_name}"),
    };
    let written = if Path::new(&raw).is_absolute() {
        PathBuf::from(&raw)
    } else {
        base.join(&raw)
    };
    if Path::new(&raw)
        .components()
        .any(|c| c == Component::ParentDir)
    {
        return Err(SaveError::Outside);
    }
    let mut dest = telchar_ai::claude_agent::guard::normalize(&written);
    if raw.ends_with('/') || std::fs::metadata(&dest).is_ok_and(|m| m.is_dir()) {
        dest = dest.join(&plain_name);
    }
    // The nearest part that exists, resolved, must be inside the folder.
    let mut at = dest.parent().map(Path::to_path_buf);
    while let Some(p) = at.clone() {
        if std::fs::symlink_metadata(&p).is_ok() {
            break;
        }
        at = p.parent().map(Path::to_path_buf);
    }
    let anchor = at.ok_or(SaveError::Outside)?;
    let real = anchor.canonicalize().map_err(|_| SaveError::Outside)?;
    if !real.starts_with(&folder_real) {
        return Err(SaveError::Outside);
    }
    let rest = dest.strip_prefix(&anchor).map_err(|_| SaveError::Outside)?;
    Ok(real.join(rest))
}

/// Where item `aid`'s content (version `version`, or the latest) is read
/// from, with the record.
pub fn content_path(
    store: &Store,
    buckets: &Buckets,
    owner: &str,
    aid: &str,
    version: Option<u32>,
) -> Option<(Record, PathBuf)> {
    let (rec, versions) = get(store, buckets, owner, aid)?;
    if rec.gone {
        return None;
    }
    match rec.source() {
        Source::Tool => {
            let v = version.unwrap_or(rec.version);
            if !versions.iter().any(|x| x.version == v) {
                return None;
            }
            let p = version_file(buckets, owner, aid, v)?;
            Some((rec, p))
        }
        _ => {
            if version.is_some_and(|v| v != rec.version) {
                return None;
            }
            let p = PathBuf::from(rec.path.clone()?);
            Some((rec, p))
        }
    }
}

/// Make `dest`'s parent folders inside session folder `folder`, one at a
/// time, never through a link: each part is a real folder, made here or
/// found so, and the parent, resolved again at the end, is still inside
/// the folder. [`SaveError::Outside`] otherwise.
fn make_parents(folder: &Path, dest: &Path) -> Result<PathBuf, SaveError> {
    let folder_real = folder.canonicalize().map_err(|_| SaveError::Outside)?;
    let parent = dest.parent().ok_or(SaveError::Outside)?;
    let rest = parent
        .strip_prefix(&folder_real)
        .map_err(|_| SaveError::Outside)?;
    let mut at = folder_real.clone();
    for c in rest.components() {
        let Component::Normal(part) = c else {
            return Err(SaveError::Outside);
        };
        at.push(part);
        match std::fs::symlink_metadata(&at) {
            Ok(m) if m.is_dir() => {}
            Ok(_) => return Err(SaveError::Outside),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                match std::fs::create_dir(&at) {
                    Ok(()) => {}
                    Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                    Err(e) => return Err(SaveError::Io(e.to_string())),
                }
                // Made here, or by someone else meanwhile: a real folder.
                if !std::fs::symlink_metadata(&at).is_ok_and(|m| m.is_dir()) {
                    return Err(SaveError::Outside);
                }
            }
            Err(e) => return Err(SaveError::Io(e.to_string())),
        }
    }
    let real = parent.canonicalize().map_err(|_| SaveError::Outside)?;
    if real != parent || !real.starts_with(&folder_real) {
        return Err(SaveError::Outside);
    }
    Ok(real)
}

/// The real path of open folder `dir`, as the system has it now.
#[cfg(target_os = "macos")]
fn open_folder_path(dir: &std::fs::File) -> Option<PathBuf> {
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::io::AsRawFd;
    let mut buf = vec![0u8; libc::PATH_MAX as usize + 1];
    // SAFETY: F_GETPATH writes at most PATH_MAX bytes and a NUL into buf.
    let r = unsafe { libc::fcntl(dir.as_raw_fd(), libc::F_GETPATH, buf.as_mut_ptr()) };
    if r == -1 {
        return None;
    }
    let n = buf.iter().position(|b| *b == 0)?;
    Some(PathBuf::from(std::ffi::OsStr::from_bytes(&buf[..n])))
}

/// The real path of open folder `dir`, as the system has it now.
#[cfg(all(unix, not(target_os = "macos")))]
fn open_folder_path(dir: &std::fs::File) -> Option<PathBuf> {
    use std::os::unix::io::AsRawFd;
    std::fs::read_link(format!("/proc/self/fd/{}", dir.as_raw_fd())).ok()
}

/// Write `from` over the file at `dest` (its parent made inside session
/// folder `folder_real`, resolved), never through a link and never
/// outside the folder: the parent is opened once (never through a link
/// at its end), checked to be inside the folder as opened, and the copy
/// is written in it under a short name of its own and renamed over
/// `dest`'s name in that same open folder, so swapping the folder's path
/// meanwhile changes nothing. A link at `dest` is replaced, never
/// followed; a folder there stays ([`SaveError::Exists`]).
#[cfg(unix)]
fn replace_in_folder(
    from: &mut std::fs::File,
    folder_real: &Path,
    dest: &Path,
) -> Result<(), SaveError> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::OpenOptionsExt;
    use std::os::unix::io::{AsRawFd, FromRawFd};
    let io = |e: std::io::Error| SaveError::Io(e.to_string());
    let parent = dest.parent().ok_or(SaveError::Outside)?;
    let name = dest.file_name().ok_or(SaveError::Outside)?;
    let dir = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(parent)
        .map_err(|_| SaveError::Outside)?;
    let at = open_folder_path(&dir).ok_or(SaveError::Outside)?;
    if !at.starts_with(folder_real) {
        return Err(SaveError::Outside);
    }
    let name_c = CString::new(name.as_bytes()).map_err(|_| SaveError::Outside)?;
    // A folder in the way stays.
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    // SAFETY: a valid folder handle, a NUL-terminated name and a stat buffer.
    let r = unsafe {
        libc::fstatat(
            dir.as_raw_fd(),
            name_c.as_ptr(),
            &mut st,
            libc::AT_SYMLINK_NOFOLLOW,
        )
    };
    if r == 0 && (st.st_mode & libc::S_IFMT) == libc::S_IFDIR {
        return Err(SaveError::Exists(dest.to_path_buf()));
    }
    let tmp = CString::new(format!(".telchar-save-{}", &new_id(Source::Tool)[2..]))
        .map_err(|_| SaveError::Outside)?;
    // SAFETY: a valid folder handle and a NUL-terminated name.
    let fd = unsafe {
        libc::openat(
            dir.as_raw_fd(),
            tmp.as_ptr(),
            libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            0o666 as libc::c_uint,
        )
    };
    if fd < 0 {
        return Err(io(std::io::Error::last_os_error()));
    }
    // SAFETY: fd was just opened here and is owned by `to` from now on.
    let mut to = unsafe { std::fs::File::from_raw_fd(fd) };
    let unlink = || {
        // SAFETY: a valid folder handle and a NUL-terminated name.
        unsafe { libc::unlinkat(dir.as_raw_fd(), tmp.as_ptr(), 0) };
    };
    if let Err(e) = std::io::copy(from, &mut to).and_then(|_| to.sync_all()) {
        drop(to);
        unlink();
        return Err(io(e));
    }
    drop(to);
    // SAFETY: the same folder handle on both sides and NUL-terminated names.
    let r = unsafe {
        libc::renameat(
            dir.as_raw_fd(),
            tmp.as_ptr(),
            dir.as_raw_fd(),
            name_c.as_ptr(),
        )
    };
    if r != 0 {
        let e = std::io::Error::last_os_error();
        unlink();
        return Err(match e.raw_os_error() {
            Some(libc::EISDIR) | Some(libc::ENOTEMPTY) | Some(libc::EEXIST) => {
                SaveError::Exists(dest.to_path_buf())
            }
            _ => io(e),
        });
    }
    Ok(())
}

/// [`replace_in_folder`] where there are no folder handles: the copy is
/// written beside it and renamed over it.
#[cfg(not(unix))]
fn replace_in_folder(
    from: &mut std::fs::File,
    folder_real: &Path,
    dest: &Path,
) -> Result<(), SaveError> {
    let io = |e: std::io::Error| SaveError::Io(e.to_string());
    let parent = dest.parent().ok_or(SaveError::Outside)?;
    if !parent
        .canonicalize()
        .is_ok_and(|p| p.starts_with(folder_real))
    {
        return Err(SaveError::Outside);
    }
    if dest.is_dir() {
        return Err(SaveError::Exists(dest.to_path_buf()));
    }
    let tmp = parent.join(format!(".telchar-save-{}", &new_id(Source::Tool)[2..]));
    let mut to = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp)
        .map_err(io)?;
    if let Err(e) = std::io::copy(from, &mut to).and_then(|_| to.sync_all()) {
        drop(to);
        let _ = std::fs::remove_file(&tmp);
        return Err(io(e));
    }
    drop(to);
    std::fs::rename(&tmp, dest).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        io(e)
    })
}

/// Copy item `aid` (version `version`, or the latest) of session `owner`
/// to `dest` (from [`save_target`] for session folder `folder`), never
/// over a file there and never outside the folder, its parent folders
/// made; the copy is recorded on the item, and saving is a use of the
/// session. A `file` item's file is read as it is now, only while it's
/// still the file that was indexed ([`open_item_file`]).
pub fn save(
    store: &Store,
    buckets: &Buckets,
    owner: &str,
    aid: &str,
    version: Option<u32>,
    folder: &Path,
    dest: &Path,
) -> Result<Saved, SaveError> {
    save_as(store, buckets, owner, aid, version, folder, dest, false)
}

/// [`save`], over the file at `dest` when there is one: the person said
/// to replace it (the terminal asks first; the phone's route never does).
/// The copy is written beside it under a name of its own and renamed over
/// it, so `dest` is the old file or the whole copy, never half of one, and
/// a link at `dest` is replaced, never followed. A folder there isn't
/// replaced ([`SaveError::Exists`]).
#[allow(clippy::too_many_arguments)]
pub fn replace(
    store: &Store,
    buckets: &Buckets,
    owner: &str,
    aid: &str,
    version: Option<u32>,
    folder: &Path,
    dest: &Path,
) -> Result<Saved, SaveError> {
    save_as(store, buckets, owner, aid, version, folder, dest, true)
}

#[allow(clippy::too_many_arguments)]
fn save_as(
    store: &Store,
    buckets: &Buckets,
    owner: &str,
    aid: &str,
    version: Option<u32>,
    folder: &Path,
    dest: &Path,
    over: bool,
) -> Result<Saved, SaveError> {
    let io = |e: std::io::Error| SaveError::Io(e.to_string());
    let (rec, src) =
        content_path(store, buckets, owner, aid, version).ok_or(SaveError::NotFound)?;
    let mut from = match rec.source() {
        Source::File => open_item_file(&src).ok_or(SaveError::NotFound)?,
        _ => crate::session_bucket::open_regular(&src).map_err(|_| SaveError::NotFound)?,
    };
    if !from.metadata().is_ok_and(|m| m.is_file()) {
        return Err(SaveError::NotFound);
    }
    make_parents(folder, dest)?;
    if over {
        let folder_real = folder.canonicalize().map_err(|_| SaveError::Outside)?;
        replace_in_folder(&mut from, &folder_real, dest)?;
    } else {
        let mut o = std::fs::OpenOptions::new();
        o.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            o.custom_flags(libc::O_NOFOLLOW);
        }
        let mut to = match o.open(dest) {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                return Err(SaveError::Exists(dest.to_path_buf()))
            }
            // A link put in its place (O_NOFOLLOW): something is there.
            #[cfg(unix)]
            Err(e) if e.raw_os_error() == Some(libc::ELOOP) => {
                return Err(SaveError::Exists(dest.to_path_buf()))
            }
            Err(e) => return Err(io(e)),
        };
        let r = std::io::copy(&mut from, &mut to).and_then(|_| to.sync_all());
        if let Err(e) = r {
            drop(to);
            let _ = std::fs::remove_file(dest);
            return Err(io(e));
        }
    }
    let saved = Saved {
        path: dest.display().to_string(),
        version: version.unwrap_or(rec.version),
        at: crate::store::now(),
    };
    record_save(store, owner, aid, saved.clone()).map_err(|e| SaveError::Io(e.to_string()))?;
    buckets.touch(owner);
    Ok(saved)
}

#[cfg(test)]
#[path = "artifact_tests.rs"]
mod tests;
