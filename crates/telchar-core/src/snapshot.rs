//! File checkpoints for undo and redo, as Claude Code keeps them
//! ([D111](../../../docs/decisions/d111.md)): no git, any folder.
//!
//! Each turn starts a checkpoint ([`Snapshots::begin`]). The first time
//! the turn's `edit`, `write`, `apply_patch` or media call is about to
//! change a file, a copy of it (or a note that it didn't exist) is saved
//! ([`track`]). Only files Telchar's own tools change in the session's own
//! turns are tracked: not a file only a shell command changed, and not a
//! subagent's edits. Symlinks and hard links are never copied, only
//! counted.
//!
//! Copies live under `file-history/<session>/<n>/` in the data folder,
//! with a `manifest.json`. A session's records name each checkpoint as a
//! point: `cp:<session>:<n>` for its start, `…:end` for its end. An undo
//! saves the files as it found them in a new checkpoint of the undoing
//! session (`…:redo`), never in the one it undoes, so a fork's undo leaves
//! its parent's checkpoints as they were. [`NOW`] is the files as they
//! are. A point an older Telchar recorded (a git tree) names no
//! checkpoint: it restores and shows nothing.
//!
//! A turn's end state is never copied: comparisons take a file's state at
//! a turn's end from the next turn that copied it, else the file now.
//!
//! Restores never write or remove through a symlink: each file's folder is
//! opened and checked against the real folder recorded with the copy, and
//! the file itself is only ever reached relative to that folder, without
//! following a link.
//!
//! Each session keeps its [`KEEP`] newest checkpoints; checkpoints unused
//! for [`RETENTION`] are deleted.

use anyhow::{anyhow, Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// The files as they are now, as a point to compare with.
pub const NOW: &str = "now";
/// Checkpoints a session keeps.
pub const KEEP: usize = 100;
/// How long an unused checkpoint is kept.
pub const RETENTION: std::time::Duration = std::time::Duration::from_secs(30 * 24 * 60 * 60);
/// The largest file shown in a diff; a larger or binary one is listed
/// without its text.
pub const DIFF_MAX: u64 = 1024 * 1024;

const MANIFEST: &str = "manifest.json";
const UNDONE: &str = "undone";
const LOCK: &str = "lock";
const CHUNK: usize = 64 * 1024;

/// Where checkpoints are kept, and the project their paths are shown
/// relative to.
#[derive(Debug, Clone)]
pub struct Snapshots {
    base: PathBuf,
    root: PathBuf,
}

/// One changed path between two points.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    /// `A` added, `M` modified, `D` deleted.
    pub status: char,
    /// Relative to the project, or absolute when outside it.
    pub path: String,
}

/// What an undo or redo did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Restored {
    /// The files it changed back, relative to the point restored: `A` files
    /// it removed, `D` files it brought back.
    pub changes: Vec<Change>,
    /// Symlinks and hard links it left alone.
    pub skipped: usize,
    /// Files it couldn't restore, each with why.
    pub failed: Vec<(String, String)>,
    /// The copies it needed are gone (pruned, deleted, never kept, or
    /// named by another session's records), so nothing was restored.
    pub gone: bool,
}

impl std::ops::Deref for Restored {
    type Target = Vec<Change>;
    fn deref(&self) -> &Vec<Change> {
        &self.changes
    }
}

fn files(n: usize) -> String {
    if n == 1 {
        "1 file".into()
    } else {
        format!("{n} files")
    }
}

impl Restored {
    /// What to say besides the files: nothing when all went as asked.
    pub fn note(&self) -> Option<String> {
        let mut out: Vec<String> = Vec::new();
        if self.gone && self.changes.is_empty() && self.failed.is_empty() && self.skipped == 0 {
            return Some("No files were restored: their copies are gone.".into());
        }
        if self.skipped > 0 {
            let links = if self.skipped == 1 {
                "a symlink or hard link"
            } else {
                "symlinks or hard links"
            };
            out.push(if self.changes.is_empty() {
                format!(
                    "No files were restored: skipped {} ({links}).",
                    files(self.skipped)
                )
            } else {
                format!(
                    "Restored the code, but skipped {} ({links}).",
                    files(self.skipped)
                )
            });
        }
        if !self.failed.is_empty() {
            let list: Vec<String> = self
                .failed
                .iter()
                .map(|(p, why)| format!("{p} ({why})"))
                .collect();
            out.push(format!(
                "Restored {}; couldn't restore {}: {}.",
                files(self.changes.len()),
                self.failed.len(),
                list.join(", ")
            ));
        }
        (!out.is_empty()).then(|| out.join(" "))
    }
}

/// A file's state at a point.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum State {
    /// It didn't exist.
    Missing,
    /// A regular file, copied as `blob` in the checkpoint's folder.
    File { blob: String, mode: u32 },
    /// A symlink or hard link: never copied, never restored.
    Link { why: String },
    /// Something else that can't be copied (a folder, a device, an
    /// unreadable file): never restored, and said so.
    Unreadable { why: String },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Entry {
    /// As the tool named it: shown, and what comparisons read now.
    path: PathBuf,
    /// The real folder it was in (or would be, once created), and its
    /// name: what tells two spellings of one file apart.
    key: PathBuf,
    /// The real folder, as the copy found it.
    parent: PathBuf,
    /// The file's device and inode, when it existed.
    #[serde(default)]
    ino: Option<(u64, u64)>,
    before: State,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Kind {
    #[default]
    Turn,
    Redo,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct Manifest {
    #[serde(default)]
    kind: Kind,
    /// For a redo checkpoint: the start point it undid.
    #[serde(default)]
    undid: Option<String>,
    #[serde(default)]
    files: Vec<Entry>,
}

/// Which side of a checkpoint a point names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Side {
    Start,
    End,
    Redo,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Point {
    session: String,
    n: u64,
    side: Side,
}

/// Whether `session` can name a folder under the store.
fn safe_session(session: &str) -> bool {
    !session.is_empty()
        && session.len() <= 128
        && session
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

/// The folder (and point) name for session `id`: its id, with anything
/// but letters, digits, `_` and `-` made `_`.
pub fn folder_name(id: &str) -> String {
    id.chars()
        .take(128)
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

impl Point {
    fn parse(s: &str) -> Option<Point> {
        let mut parts = s.strip_prefix("cp:")?.split(':');
        let session = parts.next()?;
        let n = parts.next()?;
        let side = match parts.next() {
            None => Side::Start,
            Some("end") => Side::End,
            Some("redo") => Side::Redo,
            Some(_) => return None,
        };
        let digits = !n.is_empty() && n.len() <= 12 && n.bytes().all(|b| b.is_ascii_digit());
        if !safe_session(session) || !digits || parts.next().is_some() {
            return None;
        }
        Some(Point {
            session: session.to_string(),
            n: n.parse().ok()?,
            side,
        })
    }

    fn name(&self) -> String {
        let side = match self.side {
            Side::Start => "",
            Side::End => ":end",
            Side::Redo => ":redo",
        };
        format!("cp:{}:{}{side}", self.session, self.n)
    }

    fn start(&self) -> Point {
        Point {
            side: Side::Start,
            ..self.clone()
        }
    }
}

/// The session folders whose checkpoints session `id`'s records may name:
/// its own, and those of the sessions it was forked from. Names of any
/// other session (an imported export's, say) are taken as gone.
pub fn lineage(db: &crate::store::Store, id: &str) -> Vec<String> {
    let mut out = vec![folder_name(id)];
    let mut cur = id.to_string();
    for _ in 0..32 {
        let origin = db
            .meta(&cur, crate::fork::ORIGIN_META)
            .ok()
            .flatten()
            .and_then(|v| serde_json::from_str::<crate::fork::Origin>(&v).ok());
        let Some(o) = origin else { break };
        let f = folder_name(&o.session);
        if out.contains(&f) {
            break;
        }
        out.push(f);
        cur = o.session;
    }
    out
}

/// Whether point `p` belongs to one of `lineage`'s sessions.
pub fn allowed(p: &str, lineage: &[String]) -> bool {
    Point::parse(p).is_some_and(|p| lineage.contains(&p.session))
}

/// The start points of a session's visible turns, oldest first, as its
/// records `entries` name them (a fork's: those it copied from its parent,
/// then its own). A start with no message after it (where a fork was cut)
/// and names outside `lineage` are left out.
pub fn chain(entries: &[crate::store::Entry], lineage: &[String]) -> Vec<String> {
    use crate::store::Record;
    let hidden = crate::store::hidden_ranges(entries);
    let visible = |seq: i64| !hidden.iter().any(|(f, t)| seq >= *f && seq < *t);
    let mut out = Vec::new();
    let mut pending: Option<String> = None;
    for e in entries.iter().filter(|e| visible(e.seq)) {
        match &e.record {
            Record::Snapshot { tree } => {
                pending = allowed(tree, lineage).then(|| tree.clone());
            }
            Record::Message { .. } | Record::Import { .. } => {
                if let Some(t) = pending.take() {
                    out.push(t);
                }
            }
            _ => {}
        }
    }
    out
}

/// [`chain`] for stored session `id`, whose records are `entries`.
pub fn session_chain(
    db: &crate::store::Store,
    id: &str,
    entries: &[crate::store::Entry],
) -> Vec<String> {
    chain(entries, &lineage(db, id))
}

/// An imported session's records with every checkpoint name that isn't
/// session `id`'s own blanked: an export never reaches another session's
/// copies. An id that isn't its own folder name keeps none.
pub fn drop_foreign(entries: &mut [crate::store::Entry], id: &str) {
    let own: Vec<String> = if safe_session(id) {
        vec![id.to_string()]
    } else {
        vec![]
    };
    for e in entries {
        let name = match &mut e.record {
            crate::store::Record::Snapshot { tree } | crate::store::Record::TurnEnd { tree } => {
                tree
            }
            crate::store::Record::Revert { after, .. } => after,
            _ => continue,
        };
        if !allowed(name, &own) {
            name.clear();
        }
    }
}

/// The checkpoint a session's tools save their copies in now.
struct Active {
    dir: PathBuf,
    point: Point,
}

fn active() -> &'static Mutex<HashMap<String, Arc<Active>>> {
    static A: std::sync::OnceLock<Mutex<HashMap<String, Arc<Active>>>> = std::sync::OnceLock::new();
    A.get_or_init(Default::default)
}

fn current(session: &str) -> Option<Arc<Active>> {
    active()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(session)
        .cloned()
}

/// The marker an undo by the session whose folder is `sdir` leaves for
/// point `p`.
fn undone_marker(sdir: &Path, p: &Point) -> PathBuf {
    sdir.join(UNDONE).join(format!("{}.{}", p.session, p.n))
}

/// Save a copy of `path` in `session`'s current checkpoint, unless this
/// turn saved one already: called just before one of Telchar's tools
/// changes the file. Nothing happens without a checkpoint (undo off, a
/// subagent, a route whose tools aren't Telchar's) or once the checkpoint
/// was undone (here or by another process). A copy that can't be saved
/// leaves that file out of the turn's undo; the change itself goes ahead.
pub fn track(session: &str, path: &Path) {
    let Some(a) = current(session) else {
        return;
    };
    let Some(sdir) = a.dir.parent() else { return };
    // An undo takes the same lock to mark the checkpoint undone, so no copy
    // lands in it after.
    let Ok(_lock) = sys::lock(&a.dir.join(LOCK)) else {
        return;
    };
    if undone_marker(sdir, &a.point).exists() {
        return;
    }
    // Read under the lock: another process may have added to it.
    let Some(mut m) = read_manifest(&a.dir) else {
        return;
    };
    let k = m.files.len();
    let Some(entry) = save(path, &a.dir, &format!("before-{k}"), &m.files) else {
        return;
    };
    m.files.push(entry);
    let _ = write_manifest(&a.dir, &m);
}

/// The state of `path` now, copied into `dir` as `blob` when it's a file;
/// `None` when `already` holds this file (by its real folder and name, or
/// its inode).
fn save(path: &Path, dir: &Path, blob: &str, already: &[Entry]) -> Option<Entry> {
    let name = path.file_name()?;
    let parent = path.parent()?;
    let (folder, real) = sys::open_parent(parent, None, false).ok()?;
    let key = real.join(name);
    if already.iter().any(|e| e.key == key) {
        return None;
    }
    let mut entry = Entry {
        path: path.to_path_buf(),
        key: key.clone(),
        parent: real,
        ino: None,
        before: State::Missing,
    };
    if let Some(folder) = &folder {
        match sys::read_nofollow(folder, name) {
            Ok(None) => {}
            Ok(Some(mut src)) => {
                entry.ino = Some((src.dev, src.ino));
                // The same file by another name (another case, say).
                if !src.link && already.iter().any(|e| e.ino == entry.ino) {
                    return None;
                }
                entry.before = if src.link {
                    State::Link {
                        why: "symlink".into(),
                    }
                } else if !src.regular {
                    State::Unreadable {
                        why: "not a regular file".into(),
                    }
                } else if src.nlink > 1 {
                    State::Link {
                        why: "hard link".into(),
                    }
                } else {
                    match copy_to_blob(&mut src.file, &dir.join(blob)) {
                        Ok(()) => State::File {
                            blob: blob.to_string(),
                            mode: src.mode,
                        },
                        Err(e) => State::Unreadable { why: e.to_string() },
                    }
                };
            }
            Err(e) => entry.before = State::Unreadable { why: e.to_string() },
        }
    }
    Some(entry)
}

/// Copy `src` to a new private file at `to` (0600), replacing one there.
fn copy_to_blob(src: &mut impl Read, to: &Path) -> std::io::Result<()> {
    let _ = std::fs::remove_file(to);
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    let mut out = o.open(to)?;
    std::io::copy(src, &mut out)?;
    Ok(())
}

fn write_manifest(dir: &Path, m: &Manifest) -> Result<()> {
    let tmp = dir.join(format!("{MANIFEST}.tmp"));
    std::fs::write(&tmp, serde_json::to_vec(m)?)?;
    std::fs::rename(&tmp, dir.join(MANIFEST))?;
    Ok(())
}

fn read_manifest(dir: &Path) -> Option<Manifest> {
    serde_json::from_slice(&std::fs::read(dir.join(MANIFEST)).ok()?).ok()
}

/// Where one side of a comparison reads a file from.
enum Source {
    Missing,
    Blob(PathBuf),
    Live(PathBuf),
}

impl Source {
    fn open(&self) -> Result<Option<std::fs::File>, ()> {
        match self {
            Source::Missing => Ok(None),
            Source::Blob(p) => std::fs::File::open(p).map(Some).map_err(|_| ()),
            Source::Live(p) => {
                let parent = p.parent().ok_or(())?;
                let name = p.file_name().ok_or(())?;
                let Ok((Some(folder), _)) = sys::open_parent(parent, None, false) else {
                    return Ok(None);
                };
                match sys::read_nofollow(&folder, name) {
                    Ok(None) => Ok(None),
                    Ok(Some(f)) if f.regular && !f.link => Ok(Some(f.file)),
                    _ => Err(()),
                }
            }
        }
    }
}

fn source_of(dir: &Path, state: &State) -> Result<Source, ()> {
    match state {
        State::Missing => Ok(Source::Missing),
        State::File { blob, .. } => Ok(Source::Blob(dir.join(blob))),
        _ => Err(()),
    }
}

/// Whether two open files hold the same bytes, read a piece at a time.
fn same_bytes(a: &mut impl Read, b: &mut impl Read) -> std::io::Result<bool> {
    let (mut x, mut y) = (vec![0u8; CHUNK], vec![0u8; CHUNK]);
    loop {
        let n = read_full(a, &mut x)?;
        let m = read_full(b, &mut y)?;
        if n != m || x[..n] != y[..m] {
            return Ok(false);
        }
        if n == 0 {
            return Ok(true);
        }
    }
}

fn read_full(r: &mut impl Read, buf: &mut [u8]) -> std::io::Result<usize> {
    let mut n = 0;
    while n < buf.len() {
        match r.read(&mut buf[n..])? {
            0 => break,
            k => n += k,
        }
    }
    Ok(n)
}

/// A file's text, when it's UTF-8 with no NUL and at most `cap` bytes.
fn text_of(f: &mut std::fs::File, cap: u64) -> Option<String> {
    let mut b = Vec::new();
    f.take(cap + 1).read_to_end(&mut b).ok()?;
    if b.len() as u64 > cap || b.contains(&0) {
        return None;
    }
    String::from_utf8(b).ok()
}

/// One file of a comparison, with its text on each side when it's text
/// small enough to show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileChange {
    pub change: Change,
    /// `None` when absent on that side; `Some(None)` when present but not
    /// shown (binary, too large).
    pub before: Option<Option<String>>,
    pub after: Option<Option<String>>,
}

impl FileChange {
    /// The file's unified diff with `context` lines around each change,
    /// headed as git heads one.
    pub fn patch(&self, context: usize) -> String {
        let p = &self.change.path;
        let mut out = format!("diff --git a/{p} b/{p}\n");
        match (&self.before, &self.after) {
            (None, Some(_)) => out.push_str("new file mode 100644\n"),
            (Some(_), None) => out.push_str("deleted file mode 100644\n"),
            _ => {}
        }
        let a = match self.before {
            Some(_) => format!("a/{p}"),
            None => "/dev/null".into(),
        };
        let b = match self.after {
            Some(_) => format!("b/{p}"),
            None => "/dev/null".into(),
        };
        let text = |s: &Option<Option<String>>| match s {
            None => Some(String::new()),
            Some(t) => t.clone(),
        };
        let (Some(old), Some(new)) = (text(&self.before), text(&self.after)) else {
            out.push_str(&format!("Binary files {a} and {b} differ\n"));
            return out;
        };
        let body = similar::TextDiff::from_lines(&old, &new)
            .unified_diff()
            .context_radius(context)
            .header(&a, &b)
            .to_string();
        if body.is_empty() {
            out.push_str(&format!("--- {a}\n+++ {b}\n"));
        } else {
            out.push_str(&body);
        }
        out
    }
}

impl Snapshots {
    /// Checkpoints stored under `base`, their paths shown relative to
    /// `root`. Any folder will do: nothing is walked or copied but the
    /// files Telchar's tools change.
    pub fn new(root: &Path, base: &Path) -> Option<Snapshots> {
        Some(Snapshots {
            base: base.to_path_buf(),
            root: root.to_path_buf(),
        })
    }

    /// Checkpoints in Telchar's data folder (`file-history/`).
    pub fn for_project(root: &Path) -> Option<Snapshots> {
        Self::new(root, &crate::paths::data_dir().join("file-history"))
    }

    fn session_dir(&self, folder: &str) -> PathBuf {
        self.base.join(folder)
    }

    fn dir_of(&self, p: &Point) -> PathBuf {
        self.session_dir(&p.session).join(format!("{:06}", p.n))
    }

    /// A session folder's checkpoint numbers, oldest first.
    fn numbers(&self, folder: &str) -> Vec<u64> {
        let mut out: Vec<u64> = std::fs::read_dir(self.session_dir(folder))
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| e.file_name().to_str()?.parse().ok())
            .collect();
        out.sort_unstable();
        out
    }

    /// A new, empty checkpoint in session `id`'s folder, keeping its
    /// [`KEEP`] newest.
    fn create(&self, id: &str, m: &Manifest) -> Result<(PathBuf, Point)> {
        let folder = folder_name(id);
        if !safe_session(&folder) {
            return Err(anyhow!("a session id unfit for a folder name: {id}"));
        }
        cleanup_once(&self.base);
        let sdir = self.session_dir(&folder);
        crate::paths::private_dir(&sdir).context("creating the file history folder")?;
        let mut numbers = self.numbers(&folder);
        let mut point = Point {
            session: folder,
            n: numbers.last().map_or(1, |n| n + 1),
            side: Side::Start,
        };
        // Another process holding the session may take a number first:
        // the next one, then.
        let mut tries = 0;
        let dir = loop {
            let dir = self.dir_of(&point);
            tries += 1;
            match std::fs::create_dir(&dir) {
                Ok(()) => break dir,
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && tries < 8 => {
                    point.n += 1;
                }
                Err(e) => return Err(e).context("creating a checkpoint"),
            }
        };
        write_manifest(&dir, m)?;
        numbers.push(point.n);
        if numbers.len() > KEEP {
            for n in &numbers[..numbers.len() - KEEP] {
                let _ = std::fs::remove_dir_all(sdir.join(format!("{n:06}")));
            }
        }
        Ok((dir, point))
    }

    /// Start a checkpoint for session `id`'s turn: its tools save their
    /// copies in it from now on. Returns its start point, for the turn's
    /// record.
    pub fn begin(&self, id: &str) -> Result<String> {
        let (dir, point) = self.create(id, &Manifest::default())?;
        let name = point.name();
        active()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id.to_string(), Arc::new(Active { dir, point }));
        Ok(name)
    }

    /// The end point of session `id`'s current checkpoint, for the turn's
    /// end record; `None` without one, or once it was undone. Nothing is
    /// copied: a turn's end state is the next turn's copy, or the file now.
    pub fn end(&self, id: &str) -> Option<String> {
        let a = current(id)?;
        if undone_marker(a.dir.parent()?, &a.point).exists() {
            return None;
        }
        Some(
            Point {
                side: Side::End,
                ..a.point.clone()
            }
            .name(),
        )
    }

    fn shown(&self, path: &Path) -> String {
        match path.strip_prefix(&self.root) {
            Ok(rel) if !rel.as_os_str().is_empty() => rel.to_string_lossy().replace('\\', "/"),
            _ => path.display().to_string(),
        }
    }

    /// Each file the turns of `chain` from `from` through `to` copied: its
    /// first copy against its state at `to` (the next turn's copy, else the
    /// file now). With `cap`, the text of each side up to that size.
    fn compare(&self, chain: &[String], from: &str, to: &str, cap: Option<u64>) -> Vec<FileChange> {
        let Some(i) = chain.iter().position(|c| c == from) else {
            return vec![];
        };
        let j = if to == NOW {
            chain.len() - 1
        } else {
            let Some(end) = Point::parse(to) else {
                return vec![];
            };
            match chain.iter().position(|c| *c == end.start().name()) {
                Some(j) if j >= i => j,
                _ => return vec![],
            }
        };
        let read = |name: &String| -> Option<(PathBuf, Manifest)> {
            let dir = self.dir_of(&Point::parse(name)?);
            Some((dir.clone(), read_manifest(&dir)?))
        };
        let span: Vec<(PathBuf, Manifest)> = chain[i..=j].iter().filter_map(read).collect();
        let later: Vec<(PathBuf, Manifest)> = if to == NOW {
            vec![]
        } else {
            chain[j + 1..].iter().filter_map(read).collect()
        };
        let mut order: Vec<&Entry> = Vec::new();
        let mut first: HashMap<&Path, &Path> = HashMap::new();
        for (dir, m) in &span {
            for e in &m.files {
                if !first.contains_key(e.key.as_path()) {
                    first.insert(&e.key, dir);
                    order.push(e);
                }
            }
        }
        let mut out = Vec::new();
        for e in order {
            let Ok(old) = source_of(first[e.key.as_path()], &e.before) else {
                continue;
            };
            let next = later
                .iter()
                .find_map(|(d, m)| Some((d, m.files.iter().find(|x| x.key == e.key)?)));
            let new = match next {
                Some((d, x)) => source_of(d, &x.before),
                None => Ok(Source::Live(e.path.clone())),
            };
            let Ok(new) = new else { continue };
            let (Ok(mut a), Ok(mut b)) = (old.open(), new.open()) else {
                continue;
            };
            let status = match (&mut a, &mut b) {
                (None, None) => continue,
                (None, Some(_)) => 'A',
                (Some(_), None) => 'D',
                (Some(x), Some(y)) => {
                    if same_bytes(x, y).unwrap_or(false) {
                        continue;
                    }
                    'M'
                }
            };
            let text = |s: &Source| -> Option<Option<String>> {
                let mut f = s.open().ok()??;
                Some(cap.and_then(|c| text_of(&mut f, c)))
            };
            out.push(FileChange {
                change: Change {
                    status,
                    path: self.shown(&e.path),
                },
                before: text(&old),
                after: text(&new),
            });
        }
        out.sort_by(|a, b| a.change.path.cmp(&b.change.path));
        out
    }

    /// Files that differ between two points of `chain` (a session's visible
    /// start points, oldest first: see [`chain`]).
    pub fn changes(&self, chain: &[String], from: &str, to: &str) -> Result<Vec<Change>> {
        Ok(self
            .compare(chain, from, to, None)
            .into_iter()
            .map(|f| f.change)
            .collect())
    }

    /// The files that differ between two points, with their text (one over
    /// [`DIFF_MAX`], or binary, without it).
    pub fn files(&self, chain: &[String], from: &str, to: &str) -> Result<Vec<FileChange>> {
        Ok(self.compare(chain, from, to, Some(DIFF_MAX)))
    }

    /// A unified diff between two points.
    pub fn diff(&self, chain: &[String], from: &str, to: &str) -> Result<String> {
        Ok(self
            .files(chain, from, to)?
            .iter()
            .map(|f| f.patch(3))
            .collect())
    }

    /// Undo, for session `id`, the checkpoint `start` names: save each file
    /// it tracked as it is now in a new checkpoint of `id`'s (for redo),
    /// then put each back as it was before. Returns what was restored and
    /// the redo point (empty when nothing was kept). The checkpoint undone
    /// is never changed. If the copies for redo can't be saved, nothing is
    /// restored.
    pub fn undo(&self, id: &str, start: &str) -> Result<(Restored, String)> {
        let Some(p) = Point::parse(start).filter(|p| p.side == Side::Start) else {
            return Ok((gone(), String::new()));
        };
        let dir = self.dir_of(&p);
        if !dir.join(MANIFEST).exists() {
            return Ok((gone(), String::new()));
        }
        // Marked undone under the checkpoint's lock, then read: a copy a
        // tool saves in it (in this process or another) lands before, or
        // not at all.
        let sdir = self.session_dir(&folder_name(id));
        let marker = undone_marker(&sdir, &p);
        let m = {
            let _lock = sys::lock(&dir.join(LOCK))?;
            std::fs::create_dir_all(marker.parent().unwrap_or(&sdir))?;
            std::fs::write(&marker, "")?;
            read_manifest(&dir)
        };
        {
            let mut a = active().lock().unwrap_or_else(|e| e.into_inner());
            if a.get(id).is_some_and(|x| x.point == p) {
                a.remove(id);
            }
        }
        let Some(m) = m else {
            return Ok((gone(), String::new()));
        };
        let unmark = |e: anyhow::Error| {
            let _ = std::fs::remove_file(&marker);
            e
        };
        let (rdir, rpoint) = self
            .create(
                id,
                &Manifest {
                    kind: Kind::Redo,
                    undid: Some(start.to_string()),
                    files: vec![],
                },
            )
            .map_err(unmark)?;
        let mut redo = Manifest {
            kind: Kind::Redo,
            undid: Some(start.to_string()),
            files: vec![],
        };
        for e in &m.files {
            let k = redo.files.len();
            let blob = format!("before-{k}");
            let now = match e.before {
                State::Link { .. } | State::Unreadable { .. } => None,
                _ => save(&e.path, &rdir, &blob, &[]),
            };
            redo.files.push(match now {
                // Restored to the folder the copy names, as undo will.
                Some(n) => Entry {
                    parent: e.parent.clone(),
                    key: e.key.clone(),
                    ..n
                },
                None => Entry {
                    before: match &e.before {
                        State::Link { .. } | State::Unreadable { .. } => e.before.clone(),
                        _ => State::Unreadable {
                            why: "its state at the undo couldn't be saved".into(),
                        },
                    },
                    ..e.clone()
                },
            });
        }
        write_manifest(&rdir, &redo).map_err(unmark)?;
        let restored = self.put_back(&dir, &m);
        Ok((
            restored,
            Point {
                side: Side::Redo,
                ..rpoint
            }
            .name(),
        ))
    }

    /// Redo, for session `id`, the undo whose redo point is `point`: put
    /// back each file as that undo found it.
    pub fn redo(&self, id: &str, point: &str) -> Result<Restored> {
        let own = folder_name(id);
        let Some(p) = Point::parse(point).filter(|p| p.side == Side::Redo && p.session == own)
        else {
            return Ok(gone());
        };
        let dir = self.dir_of(&p.start());
        let Some(m) = read_manifest(&dir).filter(|m| m.kind == Kind::Redo) else {
            return Ok(gone());
        };
        let restored = self.put_back(&dir, &m);
        if let Some(undid) = m.undid.as_deref().and_then(Point::parse) {
            let _ = std::fs::remove_file(undone_marker(&self.session_dir(&own), &undid));
        }
        Ok(restored)
    }

    /// Make each file match its saved state. One file that can't be
    /// restored doesn't stop the others; each is reported.
    fn put_back(&self, dir: &Path, m: &Manifest) -> Restored {
        let mut r = Restored::default();
        let root = sys::open_parent(&self.root, None, false)
            .ok()
            .map(|(_, real)| real);
        for e in &m.files {
            let shown = self.shown(&e.path);
            let Some(name) = e.path.file_name() else {
                continue;
            };
            match &e.before {
                State::Link { .. } => r.skipped += 1,
                State::Unreadable { why } => r.failed.push((shown, why.clone())),
                State::Missing => {
                    match sys::open_parent(
                        e.path.parent().unwrap_or(Path::new("/")),
                        Some(&e.parent),
                        false,
                    ) {
                        Ok((None, _)) => {}
                        Ok((Some(folder), _)) => match sys::remove(&folder, name) {
                            Ok(sys::Done::Changed) => {
                                if let Some(root) = &root {
                                    sys::remove_empty_parents(folder, &e.parent, root);
                                }
                                r.changes.push(Change {
                                    status: 'A',
                                    path: shown,
                                });
                            }
                            Ok(sys::Done::Same) => {}
                            Ok(sys::Done::Link) => r.skipped += 1,
                            Err(err) => r.failed.push((shown, err.to_string())),
                        },
                        Err(err) => r.failed.push((shown, err.to_string())),
                    }
                }
                State::File { blob, mode } => {
                    let Ok(mut want) = std::fs::File::open(dir.join(blob)) else {
                        r.failed.push((shown, "its copy is gone".into()));
                        continue;
                    };
                    let folder = sys::open_parent(
                        e.path.parent().unwrap_or(Path::new("/")),
                        Some(&e.parent),
                        true,
                    );
                    match folder {
                        Ok((Some(folder), _)) => {
                            match sys::restore(&folder, name, &mut want, *mode) {
                                Ok((sys::Done::Changed, existed)) => r.changes.push(Change {
                                    status: if existed { 'M' } else { 'D' },
                                    path: shown,
                                }),
                                Ok((sys::Done::Same, _)) => {}
                                Ok((sys::Done::Link, _)) => r.skipped += 1,
                                Err(err) => r.failed.push((shown, err.to_string())),
                            }
                        }
                        Ok((None, _)) => r.failed.push((shown, "its folder is gone".into())),
                        Err(err) => r.failed.push((shown, err.to_string())),
                    }
                }
            }
        }
        r
    }
}

fn gone() -> Restored {
    Restored {
        gone: true,
        ..Restored::default()
    }
}

/// Delete checkpoints under `base` unused for `retention` (by their
/// manifest's time), undo markers as old, and session folders left empty.
pub fn cleanup(base: &Path, retention: std::time::Duration) {
    let now = std::time::SystemTime::now();
    let old = |p: &Path| {
        std::fs::symlink_metadata(p)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| now.duration_since(t).ok())
            .is_some_and(|age| age > retention)
    };
    for session in std::fs::read_dir(base).into_iter().flatten().flatten() {
        let sdir = session.path();
        if !session.file_type().is_ok_and(|t| t.is_dir()) {
            continue;
        }
        for cp in std::fs::read_dir(&sdir).into_iter().flatten().flatten() {
            let dir = cp.path();
            if !cp.file_type().is_ok_and(|t| t.is_dir()) {
                continue;
            }
            if cp.file_name() == UNDONE {
                for m in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
                    if old(&m.path()) {
                        let _ = std::fs::remove_file(m.path());
                    }
                }
                let _ = std::fs::remove_dir(&dir);
            } else if old(&dir.join(MANIFEST)) {
                let _ = std::fs::remove_dir_all(&dir);
            }
        }
        let _ = std::fs::remove_dir(&sdir);
    }
}

/// [`cleanup`] the first time this process starts a checkpoint.
fn cleanup_once(base: &Path) {
    static DONE: std::sync::Once = std::sync::Once::new();
    DONE.call_once(|| cleanup(base, RETENTION));
}

/// The file-system calls a restore makes: relative to an open folder,
/// never following a link.
#[cfg(unix)]
#[allow(clippy::unnecessary_cast)] // `stat`'s field types differ by system.
mod sys {
    use std::ffi::{CString, OsStr};
    use std::fs::File;
    use std::io::{self, Read};
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    use std::os::unix::ffi::OsStrExt;
    use std::path::{Path, PathBuf};

    fn c(s: &OsStr) -> io::Result<CString> {
        CString::new(s.as_bytes()).map_err(|_| io::Error::other("a name with a NUL"))
    }

    fn check(r: libc::c_int) -> io::Result<libc::c_int> {
        if r < 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(r)
        }
    }

    fn open_dir(path: &Path) -> io::Result<OwnedFd> {
        let p = c(path.as_os_str())?;
        let fd = check(unsafe {
            libc::open(
                p.as_ptr(),
                libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC,
            )
        })?;
        Ok(unsafe { OwnedFd::from_raw_fd(fd) })
    }

    fn open_at(dir: &OwnedFd, name: &OsStr, flags: libc::c_int, mode: u32) -> io::Result<OwnedFd> {
        let n = c(name)?;
        let fd = check(unsafe {
            libc::openat(
                dir.as_raw_fd(),
                n.as_ptr(),
                flags | libc::O_CLOEXEC | libc::O_NOFOLLOW,
                mode as libc::c_uint,
            )
        })?;
        Ok(unsafe { OwnedFd::from_raw_fd(fd) })
    }

    /// The real path of an open folder, as the system names it.
    pub fn fd_path(fd: &OwnedFd) -> io::Result<PathBuf> {
        #[cfg(target_os = "macos")]
        {
            let mut buf = vec![0u8; libc::PATH_MAX as usize + 1];
            check(unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_GETPATH, buf.as_mut_ptr()) })?;
            let end = buf.iter().position(|b| *b == 0).unwrap_or(buf.len());
            Ok(PathBuf::from(OsStr::from_bytes(&buf[..end])))
        }
        #[cfg(not(target_os = "macos"))]
        {
            std::fs::read_link(format!("/proc/self/fd/{}", fd.as_raw_fd()))
        }
    }

    fn stat_at(dir: &OwnedFd, name: &OsStr) -> io::Result<Option<libc::stat>> {
        let n = c(name)?;
        let mut st: libc::stat = unsafe { std::mem::zeroed() };
        let r = unsafe {
            libc::fstatat(
                dir.as_raw_fd(),
                n.as_ptr(),
                &mut st,
                libc::AT_SYMLINK_NOFOLLOW,
            )
        };
        if r < 0 {
            let e = io::Error::last_os_error();
            return if e.kind() == io::ErrorKind::NotFound {
                Ok(None)
            } else {
                Err(e)
            };
        }
        Ok(Some(st))
    }

    fn kind(st: &libc::stat) -> u32 {
        st.st_mode as u32 & libc::S_IFMT as u32
    }

    fn is_link(st: &libc::stat) -> bool {
        kind(st) == libc::S_IFLNK as u32
    }

    fn is_file(st: &libc::stat) -> bool {
        kind(st) == libc::S_IFREG as u32
    }

    /// The folder at `path`, opened, with its real path. With `want`, the
    /// real path must be that one, or the call fails (a folder swapped for
    /// a link since the copy). A folder that doesn't exist is `None`, or,
    /// with `create`, made below its nearest existing folder, and only
    /// where `want` leads. Without `want`, the real path of a missing
    /// folder is its nearest existing folder's, plus the rest.
    pub fn open_parent(
        path: &Path,
        want: Option<&Path>,
        create: bool,
    ) -> io::Result<(Option<OwnedFd>, PathBuf)> {
        match open_dir(path) {
            Ok(fd) => {
                let real = fd_path(&fd)?;
                if want.is_some_and(|w| w != real) {
                    return Err(io::Error::other("its folder is no longer where it was"));
                }
                Ok((Some(fd), real))
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                let mut missing: Vec<&OsStr> = Vec::new();
                let mut at = path;
                let fd = loop {
                    missing.push(
                        at.file_name()
                            .ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?,
                    );
                    at = at
                        .parent()
                        .ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?;
                    match open_dir(at) {
                        Ok(fd) => break fd,
                        Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                        Err(e) => return Err(e),
                    }
                };
                let mut real = fd_path(&fd)?;
                for m in missing.iter().rev() {
                    real.push(m);
                }
                if want.is_some_and(|w| w != real) {
                    return Err(io::Error::other("its folder is no longer where it was"));
                }
                if !create {
                    return Ok((None, real));
                }
                let mut fd = fd;
                for m in missing.iter().rev() {
                    let n = c(m)?;
                    let r = unsafe { libc::mkdirat(fd.as_raw_fd(), n.as_ptr(), 0o755) };
                    if r < 0 {
                        let e = io::Error::last_os_error();
                        if e.kind() != io::ErrorKind::AlreadyExists {
                            return Err(e);
                        }
                    }
                    fd = open_at(&fd, m, libc::O_RDONLY | libc::O_DIRECTORY, 0)?;
                }
                if fd_path(&fd)? != real {
                    return Err(io::Error::other("its folder is no longer where it was"));
                }
                Ok((Some(fd), real))
            }
            Err(e) => Err(e),
        }
    }

    /// A file opened for reading without following a link.
    pub struct Opened {
        pub file: File,
        pub link: bool,
        pub regular: bool,
        pub nlink: u64,
        pub mode: u32,
        pub dev: u64,
        pub ino: u64,
    }

    /// `name` in `dir`, opened for reading if it's a regular file, never
    /// through a link (a link comes back as `link`, unopened).
    pub fn read_nofollow(dir: &OwnedFd, name: &OsStr) -> io::Result<Option<Opened>> {
        let Some(st) = stat_at(dir, name)? else {
            return Ok(None);
        };
        let empty = || -> io::Result<File> { File::open("/dev/null") };
        if is_link(&st) || !is_file(&st) {
            return Ok(Some(Opened {
                file: empty()?,
                link: is_link(&st),
                regular: false,
                nlink: st.st_nlink as u64,
                mode: st.st_mode as u32 & 0o7777,
                dev: st.st_dev as u64,
                ino: st.st_ino as u64,
            }));
        }
        let fd = match open_at(dir, name, libc::O_RDONLY | libc::O_NONBLOCK, 0) {
            Ok(fd) => fd,
            Err(e) if e.raw_os_error() == Some(libc::ELOOP) => {
                return Ok(Some(Opened {
                    file: empty()?,
                    link: true,
                    regular: false,
                    nlink: 1,
                    mode: 0,
                    dev: st.st_dev as u64,
                    ino: st.st_ino as u64,
                }))
            }
            Err(e) => return Err(e),
        };
        let file = File::from(fd);
        let m = file.metadata()?;
        use std::os::unix::fs::MetadataExt;
        Ok(Some(Opened {
            regular: m.is_file(),
            link: false,
            nlink: m.nlink(),
            mode: m.mode() & 0o7777,
            dev: m.dev(),
            ino: m.ino(),
            file,
        }))
    }

    /// What a remove or restore did.
    #[derive(Debug, PartialEq, Eq)]
    pub enum Done {
        Changed,
        Same,
        Link,
    }

    /// Remove the regular file `name` in `dir`; a link is left alone.
    pub fn remove(dir: &OwnedFd, name: &OsStr) -> io::Result<Done> {
        let Some(st) = stat_at(dir, name)? else {
            return Ok(Done::Same);
        };
        if is_link(&st) || (is_file(&st) && st.st_nlink > 1) {
            return Ok(Done::Link);
        }
        if !is_file(&st) {
            return Err(io::Error::other("not a regular file"));
        }
        let n = c(name)?;
        check(unsafe { libc::unlinkat(dir.as_raw_fd(), n.as_ptr(), 0) })?;
        Ok(Done::Changed)
    }

    /// Remove the folders a removed file leaves empty, from `dir` (whose
    /// real path is `real`) up to, not including, `root`.
    pub fn remove_empty_parents(dir: OwnedFd, real: &Path, root: &Path) {
        let mut fd = dir;
        let mut at = real.to_path_buf();
        while at != root && at.starts_with(root) {
            let Some(name) = at.file_name().map(|n| n.to_os_string()) else {
                break;
            };
            let Ok(up) = open_at(&fd, OsStr::new(".."), libc::O_RDONLY | libc::O_DIRECTORY, 0)
            else {
                break;
            };
            // A folder moved since: stop.
            if fd_path(&up).ok().as_deref() != at.parent() {
                break;
            }
            let Ok(n) = c(&name) else { break };
            if unsafe { libc::unlinkat(up.as_raw_fd(), n.as_ptr(), libc::AT_REMOVEDIR) } < 0 {
                break;
            }
            fd = up;
            at.pop();
        }
    }

    /// Make `name` in `dir` hold `want` with `mode`: written to a new
    /// file beside it, then renamed over it, so a link put there is
    /// replaced, never written through. A link or a hard-linked file is
    /// left alone. Returns what it did and whether a file was there.
    pub fn restore(
        dir: &OwnedFd,
        name: &OsStr,
        want: &mut File,
        mode: u32,
    ) -> io::Result<(Done, bool)> {
        let existing = stat_at(dir, name)?;
        let mut recase = false;
        if let Some(st) = &existing {
            if is_link(st) || (is_file(st) && st.st_nlink > 1) {
                return Ok((Done::Link, true));
            }
            if !is_file(st) {
                return Err(io::Error::other("not a regular file"));
            }
            let mut have = File::from(open_at(dir, name, libc::O_RDONLY | libc::O_NONBLOCK, 0)?);
            // On a case-insensitive disk the file may be there under
            // another case (a case-only rename): written again, it takes
            // back its name.
            recase = !exact_name(dir, name);
            if !recase && super::same_bytes(&mut have, want)? {
                if st.st_mode as u32 & 0o7777 != mode {
                    check(unsafe { libc::fchmod(have.as_raw_fd(), mode as libc::mode_t) })?;
                }
                return Ok((Done::Same, true));
            }
            use std::io::Seek;
            want.seek(io::SeekFrom::Start(0))?;
        }
        let tmp = format!(
            ".telchar-restore-{}-{:08x}",
            std::process::id(),
            rand::random::<u32>()
        );
        let tmp = OsStr::new(&tmp);
        let fd = open_at(
            dir,
            tmp,
            libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL,
            0o600,
        )?;
        let mut out = File::from(fd);
        let written = (|| -> io::Result<()> {
            let mut buf = vec![0u8; super::CHUNK];
            loop {
                let n = want.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                io::Write::write_all(&mut out, &buf[..n])?;
            }
            check(unsafe { libc::fchmod(out.as_raw_fd(), mode as libc::mode_t) })?;
            let (t, n) = (c(tmp)?, c(name)?);
            // A rename over the other case would keep that case: that
            // name goes first.
            if recase {
                check(unsafe { libc::unlinkat(dir.as_raw_fd(), n.as_ptr(), 0) })?;
            }
            check(unsafe {
                libc::renameat(dir.as_raw_fd(), t.as_ptr(), dir.as_raw_fd(), n.as_ptr())
            })?;
            Ok(())
        })();
        if let Err(e) = written {
            if let Ok(t) = c(tmp) {
                unsafe { libc::unlinkat(dir.as_raw_fd(), t.as_ptr(), 0) };
            }
            return Err(e);
        }
        Ok((Done::Changed, existing.is_some()))
    }

    /// Whether `dir` lists `name` spelled exactly so.
    fn exact_name(dir: &OwnedFd, name: &OsStr) -> bool {
        let Ok(path) = fd_path(dir) else { return true };
        let Ok(list) = std::fs::read_dir(path) else {
            return true;
        };
        list.flatten().any(|e| e.file_name() == name)
    }

    /// An exclusive lock on `path` (created), held until dropped.
    pub fn lock(path: &Path) -> io::Result<File> {
        let f = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(path)?;
        check(unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX) })?;
        Ok(f)
    }
}

/// Elsewhere: the same calls by path, without the link checks a Unix
/// system allows.
#[cfg(not(unix))]
mod sys {
    use std::ffi::OsStr;
    use std::fs::File;
    use std::io;
    use std::path::{Path, PathBuf};

    pub struct Dir(PathBuf);

    pub fn open_parent(
        path: &Path,
        want: Option<&Path>,
        create: bool,
    ) -> io::Result<(Option<Dir>, PathBuf)> {
        let real = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
        if want.is_some_and(|w| w != real) {
            return Err(io::Error::other("its folder is no longer where it was"));
        }
        if !path.is_dir() {
            if !create {
                return Ok((None, real));
            }
            std::fs::create_dir_all(path)?;
        }
        Ok((Some(Dir(path.to_path_buf())), real))
    }

    pub struct Opened {
        pub file: File,
        pub link: bool,
        pub regular: bool,
        pub nlink: u64,
        pub mode: u32,
        pub dev: u64,
        pub ino: u64,
    }

    pub fn read_nofollow(dir: &Dir, name: &OsStr) -> io::Result<Option<Opened>> {
        let p = dir.0.join(name);
        let m = match std::fs::symlink_metadata(&p) {
            Ok(m) => m,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e),
        };
        let link = m.file_type().is_symlink();
        let regular = m.is_file();
        Ok(Some(Opened {
            file: if regular {
                File::open(&p)?
            } else {
                File::open(std::env::current_exe()?)?
            },
            link,
            regular,
            nlink: 1,
            mode: 0o644,
            dev: 0,
            ino: 0,
        }))
    }

    #[derive(Debug, PartialEq, Eq)]
    pub enum Done {
        Changed,
        Same,
        Link,
    }

    pub fn remove(dir: &Dir, name: &OsStr) -> io::Result<Done> {
        let p = dir.0.join(name);
        match std::fs::symlink_metadata(&p) {
            Err(_) => Ok(Done::Same),
            Ok(m) if m.file_type().is_symlink() => Ok(Done::Link),
            Ok(_) => std::fs::remove_file(&p).map(|_| Done::Changed),
        }
    }

    pub fn remove_empty_parents(dir: Dir, _real: &Path, root: &Path) {
        let mut at = dir.0;
        while at.starts_with(root) && at != root && std::fs::remove_dir(&at).is_ok() {
            at.pop();
        }
    }

    pub fn restore(
        dir: &Dir,
        name: &OsStr,
        want: &mut File,
        _mode: u32,
    ) -> io::Result<(Done, bool)> {
        let p = dir.0.join(name);
        let existed = p.exists();
        let mut out = File::create(&p)?;
        io::copy(want, &mut out)?;
        Ok((Done::Changed, existed))
    }

    pub fn lock(path: &Path) -> io::Result<File> {
        std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(path)
    }
}

#[cfg(test)]
#[path = "snapshot_tests.rs"]
mod tests;
