//! File checkpoints for undo and redo, as Claude Code keeps them
//! ([D111](../../../docs/decisions/d111.md)): no git, any folder.
//!
//! Each turn starts a checkpoint ([`Snapshots::begin`]). The first time
//! the turn's `edit`, `write` or `apply_patch` call is about to change a
//! file, a copy of it (or a note that it didn't exist) is saved
//! ([`track`]); the turn's end saves those files as they are then
//! ([`Snapshots::end`]), for redo and diffs. Only files Telchar's own tools
//! change are tracked: a file only a shell command changed is not.
//! Symlinks and hard links are never copied, only counted.
//!
//! Copies live under `file-history/<session>/<n>/` in the data folder,
//! with a `manifest.json`. A session's records name each checkpoint as a
//! point: `cp:<session>:<n>` for its start, `…:end` for its end, `…:redo`
//! for the files as an undo found them. [`NOW`] is the files as they are.
//! A point an older Telchar recorded (a git tree) names no checkpoint: it
//! restores and shows nothing.
//!
//! Each session keeps its [`KEEP`] newest checkpoints; checkpoints unused
//! for [`RETENTION`] are deleted.

use anyhow::{anyhow, Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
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
    /// The copies it needed are gone (pruned, deleted, or never kept: a git
    /// snapshot an older Telchar recorded), so nothing was restored.
    pub gone: bool,
}

impl std::ops::Deref for Restored {
    type Target = Vec<Change>;
    fn deref(&self) -> &Vec<Change> {
        &self.changes
    }
}

impl Restored {
    /// What to say besides the files: nothing when all went as asked.
    pub fn note(&self) -> Option<String> {
        if self.gone && self.changes.is_empty() {
            return Some("No files were restored: their copies are gone.".into());
        }
        match self.skipped {
            0 => None,
            1 => Some("Restored the code, but skipped 1 file (a symlink or hard link).".into()),
            n => Some(format!(
                "Restored the code, but skipped {n} files (symlinks or hard links)."
            )),
        }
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
    /// A symlink, hard link or other file never copied or restored.
    Skipped { why: String },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Entry {
    path: PathBuf,
    before: State,
    #[serde(default)]
    after: Option<State>,
    #[serde(default)]
    redo: Option<State>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct Manifest {
    #[serde(default)]
    files: Vec<Entry>,
    /// An undo restored it, and no redo has since.
    #[serde(default)]
    reverted: bool,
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

/// Whether `session` can name a folder: an id from the records, which an
/// import may have written, must name nothing outside the store.
fn safe_session(session: &str) -> bool {
    !session.is_empty()
        && session.len() <= 128
        && session
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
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
}

/// The checkpoint a session's tools save their copies in now.
struct Active {
    dir: PathBuf,
    point: Point,
    manifest: Mutex<Manifest>,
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

/// Save a copy of `path` in `session`'s current checkpoint, unless this
/// turn saved one already: called just before one of Telchar's tools
/// changes the file. Nothing happens without a checkpoint (undo off, a
/// route whose tools aren't Telchar's). A copy that can't be saved leaves
/// that file out of the turn's undo; the change itself goes ahead.
pub fn track(session: &str, path: &Path) {
    let Some(a) = current(session) else {
        return;
    };
    let mut m = a.manifest.lock().unwrap_or_else(|e| e.into_inner());
    if m.files.iter().any(|e| e.path == path) {
        return;
    }
    let k = m.files.len();
    let before = save(path, &a.dir, &format!("before-{k}"));
    m.files.push(Entry {
        path: path.to_path_buf(),
        before,
        after: None,
        redo: None,
    });
    let _ = write_manifest(&a.dir, &m);
}

/// Let `session` (a subagent) save its copies in `parent`'s current
/// checkpoint, so undoing the parent's turn undoes its subagents' edits.
pub fn share(session: &str, parent: &str) {
    if let Some(a) = current(parent) {
        active()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(session.to_string(), a);
    }
}

/// The folder (and point) name for `session`: its id, with anything but
/// letters, digits, `_` and `-` made `_`.
fn folder_name(session: &str) -> String {
    session
        .chars()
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

/// Whether `meta` is a symlink or a file with other hard links: such files
/// are never copied or restored.
fn linked(meta: &std::fs::Metadata) -> Option<&'static str> {
    if meta.file_type().is_symlink() {
        return Some("symlink");
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if meta.is_file() && meta.nlink() > 1 {
            return Some("hard link");
        }
    }
    None
}

#[cfg(unix)]
fn mode_of(meta: &std::fs::Metadata) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    meta.permissions().mode() & 0o7777
}

#[cfg(not(unix))]
fn mode_of(_: &std::fs::Metadata) -> u32 {
    0o644
}

/// The state of `path` now, copied into `dir` as `blob` when it's a file.
fn save(path: &Path, dir: &Path, blob: &str) -> State {
    match std::fs::symlink_metadata(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => State::Missing,
        Err(e) => State::Skipped {
            why: format!("unreadable: {e}"),
        },
        Ok(meta) => {
            if let Some(why) = linked(&meta) {
                return State::Skipped { why: why.into() };
            }
            if !meta.is_file() {
                return State::Skipped {
                    why: "not a regular file".into(),
                };
            }
            match std::fs::copy(path, dir.join(blob)) {
                Ok(_) => State::File {
                    blob: blob.to_string(),
                    mode: mode_of(&meta),
                },
                Err(e) => State::Skipped {
                    why: format!("unreadable: {e}"),
                },
            }
        }
    }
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

/// A file's bytes at a saved state: `None` when it didn't exist, `Err`
/// when the state can't be read.
fn bytes_of(dir: &Path, state: &State) -> Result<Option<Vec<u8>>, ()> {
    match state {
        State::Missing => Ok(None),
        State::File { blob, .. } => std::fs::read(dir.join(blob)).map(Some).map_err(|_| ()),
        State::Skipped { .. } => Err(()),
    }
}

/// A file's bytes now: `None` when it doesn't exist, `Err` for what's
/// never read (a link, a folder, something unreadable).
fn bytes_now(path: &Path) -> Result<Option<Vec<u8>>, ()> {
    match std::fs::symlink_metadata(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(_) => Err(()),
        Ok(m) if linked(&m).is_some() || !m.is_file() => Err(()),
        Ok(_) => std::fs::read(path).map(Some).map_err(|_| ()),
    }
}

fn remove_empty_parents(file: &Path, stop: &Path) {
    let mut dir = file.parent();
    while let Some(d) = dir {
        if d == stop || !d.starts_with(stop) || std::fs::remove_dir(d).is_err() {
            break;
        }
        dir = d.parent();
    }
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

    fn session_dir(&self, session: &str) -> PathBuf {
        self.base.join(session)
    }

    fn dir_of(&self, p: &Point) -> PathBuf {
        self.session_dir(&p.session).join(format!("{:06}", p.n))
    }

    /// A session's checkpoint numbers, oldest first.
    fn numbers(&self, session: &str) -> Vec<u64> {
        let mut out: Vec<u64> = std::fs::read_dir(self.session_dir(session))
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| e.file_name().to_str()?.parse().ok())
            .collect();
        out.sort_unstable();
        out
    }

    /// Start a checkpoint for `session`'s turn: its tools save their
    /// copies in it from now on. Returns its start point, for the turn's
    /// record. The session keeps its [`KEEP`] newest checkpoints.
    pub fn begin(&self, session: &str) -> Result<String> {
        let folder = folder_name(session);
        if !safe_session(&folder) {
            return Err(anyhow!("a session id unfit for a folder name: {session}"));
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
        // Another process holding the session (a fork's source, say) may
        // take a number first: the next one, then.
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
        let m = Manifest::default();
        write_manifest(&dir, &m)?;
        numbers.push(point.n);
        if numbers.len() > KEEP {
            for n in &numbers[..numbers.len() - KEEP] {
                let _ = std::fs::remove_dir_all(sdir.join(format!("{n:06}")));
            }
        }
        let name = point.name();
        active().lock().unwrap_or_else(|e| e.into_inner()).insert(
            session.to_string(),
            Arc::new(Active {
                dir,
                point,
                manifest: Mutex::new(m),
            }),
        );
        Ok(name)
    }

    /// Save the files `session`'s current checkpoint tracks as they are
    /// now, as its end. Returns the end point, or `None` without a
    /// checkpoint. Called again (a turn resumed), it saves them again.
    pub fn end(&self, session: &str) -> Option<String> {
        let a = current(session)?;
        let mut m = a.manifest.lock().unwrap_or_else(|e| e.into_inner());
        for k in 0..m.files.len() {
            let after = match &m.files[k].before {
                State::Skipped { why } => State::Skipped { why: why.clone() },
                _ => save(&m.files[k].path, &a.dir, &format!("after-{k}")),
            };
            m.files[k].after = Some(after);
        }
        write_manifest(&a.dir, &m).ok()?;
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

    /// The checkpoints from `from` through `to` that aren't undone, each
    /// with its folder. `to` [`NOW`] reaches the newest.
    fn span(&self, from: &str, to: &str) -> Vec<(PathBuf, Manifest)> {
        let Some(start) = Point::parse(from) else {
            return vec![];
        };
        let end = Point::parse(to);
        if to != NOW && end.is_none() {
            return vec![];
        }
        let mut out = Vec::new();
        let mut push = |session: &str, lo: u64, hi: u64| {
            for n in self.numbers(session) {
                if n < lo || n > hi {
                    continue;
                }
                let dir = self.dir_of(&Point {
                    session: session.to_string(),
                    n,
                    side: Side::Start,
                });
                if let Some(m) = read_manifest(&dir).filter(|m| !m.reverted) {
                    out.push((dir, m));
                }
            }
        };
        match end {
            // A fork's first turns are the session it came from's.
            Some(e) if e.session != start.session => {
                push(&start.session, start.n, u64::MAX);
                push(&e.session, 0, e.n);
            }
            Some(e) => push(&start.session, start.n, e.n),
            None => push(&start.session, start.n, u64::MAX),
        }
        out
    }

    /// Each path the span changed: its first saved state against its last
    /// (the latest end, or the file now for [`NOW`] or a turn with no end).
    /// Text over `cap` bytes, or binary, isn't kept.
    fn compare(&self, from: &str, to: &str, cap: u64) -> Vec<FileChange> {
        let live = to == NOW;
        let mut order: Vec<PathBuf> = Vec::new();
        let mut first: HashMap<PathBuf, (PathBuf, State)> = HashMap::new();
        let mut last: HashMap<PathBuf, (PathBuf, Option<State>)> = HashMap::new();
        for (dir, m) in self.span(from, to) {
            for e in m.files {
                if !first.contains_key(&e.path) {
                    order.push(e.path.clone());
                    first.insert(e.path.clone(), (dir.clone(), e.before));
                }
                last.insert(e.path, (dir.clone(), e.after));
            }
        }
        let text = |b: Vec<u8>| -> Option<String> {
            if b.len() as u64 > cap || b.contains(&0) {
                None
            } else {
                String::from_utf8(b).ok()
            }
        };
        let mut out = Vec::new();
        for path in order {
            let (bdir, before) = &first[&path];
            let Ok(old) = bytes_of(bdir, before) else {
                continue;
            };
            let new = match &last[&path] {
                (adir, Some(s)) if !live => bytes_of(adir, s),
                _ => bytes_now(&path),
            };
            let Ok(new) = new else {
                continue;
            };
            let status = match (&old, &new) {
                (None, None) => continue,
                (None, Some(_)) => 'A',
                (Some(_), None) => 'D',
                (Some(a), Some(b)) if a == b => continue,
                _ => 'M',
            };
            out.push(FileChange {
                change: Change {
                    status,
                    path: self.shown(&path),
                },
                before: old.map(text),
                after: new.map(text),
            });
        }
        out.sort_by(|a, b| a.change.path.cmp(&b.change.path));
        out
    }

    /// Paths that differ between two points.
    pub fn changes(&self, from: &str, to: &str) -> Result<Vec<Change>> {
        Ok(self
            .compare(from, to, 0)
            .into_iter()
            .map(|f| f.change)
            .collect())
    }

    /// The files that differ between two points, with their text (one over
    /// [`DIFF_MAX`], or binary, without it).
    pub fn files(&self, from: &str, to: &str) -> Result<Vec<FileChange>> {
        Ok(self.compare(from, to, DIFF_MAX))
    }

    /// A unified diff between two points.
    pub fn diff(&self, from: &str, to: &str) -> Result<String> {
        Ok(self.files(from, to)?.iter().map(|f| f.patch(3)).collect())
    }

    /// Undo the checkpoint `start` names: save each file it tracked as it
    /// is now, for redo, then put it back as it was before. Returns what
    /// was restored and the redo point (empty when nothing was kept).
    pub fn undo(&self, start: &str) -> Result<(Restored, String)> {
        let Some(p) = Point::parse(start).filter(|p| p.side == Side::Start) else {
            return Ok((gone(), String::new()));
        };
        let dir = self.dir_of(&p);
        let Some(mut m) = read_manifest(&dir) else {
            return Ok((gone(), String::new()));
        };
        for k in 0..m.files.len() {
            let redo = match &m.files[k].before {
                State::Skipped { why } => State::Skipped { why: why.clone() },
                _ => save(&m.files[k].path, &dir, &format!("redo-{k}")),
            };
            m.files[k].redo = Some(redo);
        }
        let restored = self.put_back(&dir, &m, |e| Some(&e.before));
        m.reverted = true;
        write_manifest(&dir, &m)?;
        Ok((
            restored,
            Point {
                side: Side::Redo,
                ..p
            }
            .name(),
        ))
    }

    /// Redo the undo whose redo point is `point`: put back each file as
    /// that undo found it.
    pub fn redo(&self, point: &str) -> Result<Restored> {
        let Some(p) = Point::parse(point).filter(|p| p.side == Side::Redo) else {
            return Ok(gone());
        };
        let dir = self.dir_of(&p);
        let Some(mut m) = read_manifest(&dir) else {
            return Ok(gone());
        };
        let restored = self.put_back(&dir, &m, |e| e.redo.as_ref());
        m.reverted = false;
        write_manifest(&dir, &m)?;
        Ok(restored)
    }

    /// Make each file match the state `pick` chooses. One file that can't
    /// be restored doesn't stop the others.
    fn put_back(
        &self,
        dir: &Path,
        m: &Manifest,
        pick: impl Fn(&Entry) -> Option<&State>,
    ) -> Restored {
        let mut r = Restored::default();
        let mut missing = 0;
        for e in &m.files {
            let Some(state) = pick(e) else {
                missing += 1;
                continue;
            };
            let now = std::fs::symlink_metadata(&e.path).ok();
            let link_now = now.as_ref().is_some_and(|m| linked(m).is_some());
            if matches!(state, State::Skipped { .. }) || link_now {
                r.skipped += 1;
                continue;
            }
            let shown = self.shown(&e.path);
            match state {
                State::Missing => {
                    if now.as_ref().is_some_and(|m| m.is_file())
                        && std::fs::remove_file(&e.path).is_ok()
                    {
                        remove_empty_parents(&e.path, &self.root);
                        r.changes.push(Change {
                            status: 'A',
                            path: shown,
                        });
                    }
                }
                State::File { blob, mode } => {
                    let Ok(want) = std::fs::read(dir.join(blob)) else {
                        missing += 1;
                        continue;
                    };
                    let have = bytes_now(&e.path).ok().flatten();
                    if have.as_deref() == Some(&want[..]) {
                        continue;
                    }
                    if let Some(parent) = e.path.parent() {
                        let _ = std::fs::create_dir_all(parent);
                    }
                    if std::fs::write(&e.path, &want).is_err() {
                        continue;
                    }
                    #[cfg(unix)]
                    {
                        use std::os::unix::fs::PermissionsExt;
                        let _ = std::fs::set_permissions(
                            &e.path,
                            std::fs::Permissions::from_mode(*mode),
                        );
                    }
                    #[cfg(not(unix))]
                    let _ = mode;
                    r.changes.push(Change {
                        status: if have.is_none() { 'D' } else { 'M' },
                        path: shown,
                    });
                }
                State::Skipped { .. } => {}
            }
        }
        r.gone = missing > 0 && r.changes.is_empty();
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
/// manifest's time), and session folders left empty.
pub fn cleanup(base: &Path, retention: std::time::Duration) {
    let now = std::time::SystemTime::now();
    let old = |p: &Path| {
        std::fs::metadata(p)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| now.duration_since(t).ok())
            .is_some_and(|age| age > retention)
    };
    for session in std::fs::read_dir(base).into_iter().flatten().flatten() {
        let sdir = session.path();
        if !sdir.is_dir() {
            continue;
        }
        for cp in std::fs::read_dir(&sdir).into_iter().flatten().flatten() {
            let dir = cp.path();
            if dir.is_dir() && old(&dir.join(MANIFEST)) {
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

#[cfg(test)]
#[path = "snapshot_tests.rs"]
mod tests;
