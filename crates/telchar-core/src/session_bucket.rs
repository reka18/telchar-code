//! A session's bucket ([D105](../../../docs/decisions/d105.md), and
//! [D106](../../../docs/decisions/d106.md) after it): the files that belong
//! to one session rather than to a project, kept in Telchar's data folder
//! beside the session database, in `sessions/<id>/`.
//!
//! - `sessions/<id>/shared/` holds the files shared into the session from
//!   the phone (D105), and `sessions/<id>/artifacts/` the versions of the
//!   artifacts its agent made with the `artifact` tool (D106, see
//!   [`crate::artifact`]), one folder per artifact.
//! - `sessions/<id>/bucket.json` is the session's **last-used clock**:
//!   `{"last_used": <ms since the epoch>}`. The bucket is kept until
//!   [`KEEP_MS`] after it ([`Buckets::expires_at`]). Every use by the user
//!   moves it on ([`touch`]): a prompt typed in the terminal, sent from the
//!   phone or from a foreground session on the bus; opening the session;
//!   opening a file or an item from the phone; sharing a file into it;
//!   saving one out of it. An automation's own turns never touch it. The
//!   clock is only kept while the bucket exists: a session without one has
//!   nothing to expire, and making the bucket starts the clock.
//! - **Only a folder holding a valid clock is a bucket** for anything that
//!   deletes or expires: a folder in `sessions/` without `bucket.json`, or
//!   with one that doesn't read as a clock, is left alone (its folder's
//!   age never counts), since `sessions/` sits beside whatever database
//!   `$TELCHAR_DB` names and may hold folders Telchar didn't make.
//! - **Housekeeping** ([`housekeeping`]) deletes every bucket whose clock
//!   ran out, when a Telchar process starts and once a day after. Deleting
//!   a session deletes its bucket ([`crate::store::Store::delete`]).
//!
//! Everything is owner-only: the folders 0700, the files 0600.
//!
//! # Protection
//!
//! The buckets aren't the agent's: every session's folder is a protected
//! path ([`protected_entries`]): no agent may change it, approval or not.
//! Reading is private too ([`private_entries`]): a session's agent may read
//! its own `shared` and `artifacts` folders, without being asked (and the
//! sandbox lets its commands read them), but no other session's bucket.
//! Subagents count as their root session ([`owner_of`]).

use std::path::{Path, PathBuf};
use std::time::Duration;

/// The buckets' folder, beside the session database.
pub const DIR: &str = "sessions";
/// The shared files' folder in a bucket (D105).
pub const SHARED: &str = "shared";
/// The artifacts' folder in a bucket (D106): `<aid>/<version>` files.
pub const ARTIFACTS: &str = "artifacts";
/// The folder in the buckets' folder that the terminal's copies for the
/// system's viewer go in (D106): `.viewer/<session>/<item folder>/<file>`.
/// Inside the buckets' folder, so no agent may write there or read it
/// (the same protected and private entries, the sandbox's whole folder),
/// and never a bucket (not a session id).
pub const VIEWER: &str = ".viewer";
/// How long a copy for the system's viewer may stay, at most.
pub const VIEWER_KEEP_MS: i64 = 24 * 3600 * 1000;
/// The bucket's last-used clock.
pub const CLOCK: &str = "bucket.json";
/// How long a bucket is kept after the session was last used: 30 days.
pub const KEEP_MS: i64 = 30 * 24 * 3600 * 1000;
/// How often housekeeping looks for expired buckets.
pub const CHECK_EVERY: Duration = Duration::from_secs(24 * 3600);

/// The buckets' folder for this process: `sessions` beside the session
/// database (`<data>/sessions`, or beside `$TELCHAR_DB`). In this crate's
/// own tests it's always in the (test) data folder, whatever
/// `$TELCHAR_DB` says, so no test makes or deletes buckets beside a real
/// database.
pub fn root() -> PathBuf {
    #[cfg(test)]
    let db = crate::paths::data_dir().join("telchar.db");
    #[cfg(not(test))]
    let db = crate::store::default_path();
    db.parent()
        .map(|p| p.join(DIR))
        .unwrap_or_else(|| crate::paths::data_dir().join(DIR))
}

/// Whether `id` can name a bucket: 1 to 128 of `A-Z a-z 0-9 _ -`, so it's
/// always one plain folder name.
pub fn valid_id(id: &str) -> bool {
    (1..=128).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// Now, in milliseconds since the epoch.
pub fn now_ms() -> i64 {
    crate::store::now()
}

/// The buckets in one folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Buckets {
    root: PathBuf,
}

/// A file in a session's shared folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SharedFile {
    pub name: String,
    pub path: PathBuf,
    pub bytes: u64,
    /// When it arrived (its modification time), ms since the epoch.
    pub modified: i64,
}

/// Why a save didn't happen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SaveError {
    /// No such file in the session's shared folder.
    NotFound,
    /// The destination exists, and overwriting wasn't asked for.
    Exists(PathBuf),
    Io(String),
}

impl std::fmt::Display for SaveError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SaveError::NotFound => write!(f, "no such shared file in this session"),
            SaveError::Exists(p) => write!(f, "{} already exists", p.display()),
            SaveError::Io(e) => write!(f, "{e}"),
        }
    }
}

impl Buckets {
    pub fn new(root: impl Into<PathBuf>) -> Buckets {
        Buckets { root: root.into() }
    }

    /// This process's buckets ([`root`]).
    pub fn here() -> Buckets {
        Buckets::new(root())
    }

    /// The buckets beside session database `db`.
    pub fn beside(db: &Path) -> Buckets {
        Buckets::new(db.parent().unwrap_or(Path::new(".")).join(DIR))
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Session `id`'s bucket folder (whether or not it exists).
    pub fn dir(&self, id: &str) -> Option<PathBuf> {
        valid_id(id).then(|| self.root.join(id))
    }

    /// Session `id`'s shared folder (whether or not it exists).
    pub fn shared_dir(&self, id: &str) -> Option<PathBuf> {
        self.dir(id).map(|d| d.join(SHARED))
    }

    /// Session `id`'s shared folder when it and its bucket are folders
    /// themselves, not links.
    pub fn real_shared_dir(&self, id: &str) -> Option<PathBuf> {
        let d = self.dir(id).filter(|d| real_dir(d))?.join(SHARED);
        real_dir(&d).then_some(d)
    }

    /// Session `id`'s artifacts folder (whether or not it exists).
    pub fn artifacts_dir(&self, id: &str) -> Option<PathBuf> {
        self.dir(id).map(|d| d.join(ARTIFACTS))
    }

    /// Session `id`'s artifacts folder when it and its bucket are folders
    /// themselves, not links.
    pub fn real_artifacts_dir(&self, id: &str) -> Option<PathBuf> {
        let d = self.dir(id).filter(|d| real_dir(d))?.join(ARTIFACTS);
        real_dir(&d).then_some(d)
    }

    /// Whether session `id` has a bucket: a real folder, not a link.
    pub fn exists(&self, id: &str) -> bool {
        self.dir(id).is_some_and(|d| real_dir(&d))
    }

    /// When session `id` was last used: its bucket's clock. `None` when
    /// there's no bucket, or its folder holds no valid clock (it isn't
    /// treated as a bucket then).
    pub fn last_used(&self, id: &str) -> Option<i64> {
        let d = self.dir(id).filter(|d| real_dir(d))?;
        read_clock(&d.join(CLOCK))
    }

    /// Whether session `id`'s folder is a bucket: a real folder holding a
    /// valid clock.
    pub fn is_bucket(&self, id: &str) -> bool {
        self.last_used(id).is_some()
    }

    /// When session `id`'s bucket goes if the session isn't used again.
    pub fn expires_at(&self, id: &str) -> Option<i64> {
        self.last_used(id).map(|t| t.saturating_add(KEEP_MS))
    }

    /// The user used session `id` now: its clock moves on, when it has a
    /// bucket. True when the clock was written.
    pub fn touch(&self, id: &str) -> bool {
        self.touch_at(id, now_ms())
    }

    /// [`Buckets::touch`] at time `at`. A clock never goes back, and only
    /// a valid one moves: a folder without one isn't made a bucket here.
    pub fn touch_at(&self, id: &str, at: i64) -> bool {
        let Some(d) = self.dir(id).filter(|d| real_dir(d)) else {
            return false;
        };
        let clock = d.join(CLOCK);
        match read_clock(&clock) {
            Some(t) if t < at => write_clock(&clock, at),
            _ => false,
        }
    }

    /// Session `id`'s bucket, made (owner-only) when it isn't there yet,
    /// its clock started now. Its folder.
    pub fn make(&self, id: &str) -> std::io::Result<PathBuf> {
        let d = self
            .dir(id)
            .ok_or_else(|| std::io::Error::other(format!("not a session id: {id:?}")))?;
        private_dir(&self.root)?;
        private_dir(&d)?;
        // A clock where there's none; a broken one is left as it is (the
        // folder then never expires).
        let clock = d.join(CLOCK);
        if std::fs::symlink_metadata(&clock).is_err() {
            write_clock(&clock, now_ms());
        }
        Ok(d)
    }

    /// Session `id`'s shared folder, made (owner-only) when it isn't there.
    pub fn make_shared(&self, id: &str) -> std::io::Result<PathBuf> {
        let d = self.make(id)?.join(SHARED);
        private_dir(&d)?;
        Ok(d)
    }

    /// Artifact `aid`'s folder in session `id`'s bucket, made (owner-only,
    /// the bucket and its clock too) when it isn't there. `aid` must be one
    /// plain folder name.
    pub fn make_artifact(&self, id: &str, aid: &str) -> std::io::Result<PathBuf> {
        if !valid_id(aid) {
            return Err(std::io::Error::other(format!(
                "not an artifact id: {aid:?}"
            )));
        }
        let d = self.make(id)?.join(ARTIFACTS);
        private_dir(&d)?;
        let a = d.join(aid);
        private_dir(&a)?;
        Ok(a)
    }

    /// Delete session `id`'s bucket. True when there was one. A folder
    /// that isn't a bucket (no valid clock), or a link in its place, is
    /// left alone.
    pub fn delete(&self, id: &str) -> std::io::Result<bool> {
        let Some(d) = self.dir(id) else {
            return Ok(false);
        };
        if !self.is_bucket(id) {
            return Ok(false);
        }
        // Its copies for the system's viewer go with it (D106).
        if let Some(v) = self.viewer_dir(id) {
            let _ = std::fs::remove_dir_all(v);
        }
        match std::fs::remove_dir_all(&d) {
            Ok(()) => Ok(true),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(e),
        }
    }

    /// The folder for copies for the system's viewer ([`VIEWER`]).
    pub fn viewer_root(&self) -> PathBuf {
        self.root.join(VIEWER)
    }

    /// Session `id`'s folder of copies for the system's viewer.
    pub fn viewer_dir(&self, id: &str) -> Option<PathBuf> {
        valid_id(id).then(|| self.viewer_root().join(id))
    }

    /// A new folder for one copy of session `id`'s item `aid` for the
    /// system's viewer, owner-only: the buckets' folder, [`VIEWER`] and the
    /// session's folder are each a real folder (made here or found so,
    /// never a link), and the copy's own folder is new.
    pub fn make_viewer_folder(&self, id: &str, aid: &str) -> std::io::Result<PathBuf> {
        let session = self
            .viewer_dir(id)
            .filter(|_| valid_id(aid))
            .ok_or_else(|| std::io::Error::other("not a session or an item"))?;
        if !real_dir(&self.root) {
            private_dir(&self.root)?;
        }
        for d in [self.viewer_root(), session.clone()] {
            one_private_dir(&d)?;
        }
        for _ in 0..16 {
            let mut n = [0u8; 6];
            getrandom_fill(&mut n);
            let tag: String = n.iter().map(|b| format!("{b:02x}")).collect();
            let d = session.join(format!("{aid}-{tag}"));
            let mut b = std::fs::DirBuilder::new();
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                b.mode(0o700);
            }
            match b.create(&d) {
                Ok(()) => return Ok(d),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        }
        Err(std::io::Error::other("no free name for the copy's folder"))
    }

    /// Whether `file` is still a copy for the system's viewer of session
    /// `id` as it was made: `<root>/.viewer/<id>/<folder>/<name>`, each
    /// folder on the way a real folder (never a link) and the file a
    /// regular file, never a link. Checked right before the viewer is
    /// launched.
    pub fn viewer_copy_intact(&self, id: &str, file: &Path) -> bool {
        let Some(session) = self.viewer_dir(id) else {
            return false;
        };
        let Some(folder) = file.parent() else {
            return false;
        };
        if folder.parent() != Some(session.as_path()) || file.file_name().is_none() {
            return false;
        }
        [self.root.as_path(), &self.viewer_root(), &session, folder]
            .iter()
            .all(|d| real_dir(d))
            && std::fs::symlink_metadata(file).is_ok_and(|m| m.file_type().is_file())
    }

    /// Delete copies for the system's viewer made more than
    /// [`VIEWER_KEEP_MS`] before `now`, and the folders of sessions
    /// without a bucket any more. The number of copy folders deleted.
    pub fn sweep_viewer_at(&self, now: i64) -> usize {
        let Ok(rd) = std::fs::read_dir(self.viewer_root()) else {
            return 0;
        };
        let mut gone = 0;
        for s in rd.flatten() {
            let path = s.path();
            let id = s.file_name().to_string_lossy().into_owned();
            if !valid_id(&id) || !self.is_bucket(&id) {
                // Not a session's, or its bucket went: all of it (a link
                // is removed, never followed).
                if std::fs::remove_dir_all(&path)
                    .or_else(|_| std::fs::remove_file(&path))
                    .is_ok()
                {
                    gone += 1;
                }
                continue;
            }
            let Ok(items) = std::fs::read_dir(&path) else {
                continue;
            };
            for i in items.flatten() {
                let made = i
                    .path()
                    .symlink_metadata()
                    .and_then(|m| m.modified())
                    .ok()
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .map(|d| d.as_millis() as i64);
                if made.is_none_or(|t| now - t >= VIEWER_KEEP_MS)
                    && std::fs::remove_dir_all(i.path())
                        .or_else(|_| std::fs::remove_file(i.path()))
                        .is_ok()
                {
                    gone += 1;
                }
            }
        }
        gone
    }

    /// Delete every bucket whose clock ran out by `now`: the sessions
    /// deleted.
    pub fn sweep_at(&self, now: i64) -> Vec<String> {
        let Ok(rd) = std::fs::read_dir(&self.root) else {
            return vec![];
        };
        let mut gone = Vec::new();
        for e in rd.flatten() {
            let Some(id) = e.file_name().to_str().map(str::to_string) else {
                continue;
            };
            if !valid_id(&id) {
                continue;
            }
            let Some(expires) = self.expires_at(&id) else {
                continue;
            };
            if now >= expires && self.delete(&id).unwrap_or(false) {
                gone.push(id);
            }
        }
        gone.sort();
        gone
    }

    /// The sessions that have a bucket here (a real folder with a valid
    /// clock), by id.
    pub fn ids(&self) -> Vec<String> {
        let Ok(rd) = std::fs::read_dir(&self.root) else {
            return vec![];
        };
        let mut out: Vec<String> = rd
            .flatten()
            .filter_map(|e| e.file_name().to_str().map(str::to_string))
            .filter(|id| valid_id(id) && self.is_bucket(id))
            .collect();
        out.sort();
        out
    }

    /// [`Buckets::sweep_at`] now, and the old copies for the system's
    /// viewer ([`Buckets::sweep_viewer_at`]).
    pub fn sweep(&self) -> Vec<String> {
        let now = now_ms();
        let gone = self.sweep_at(now);
        self.sweep_viewer_at(now);
        gone
    }

    /// The files in session `id`'s shared folder, by name: regular files
    /// only, never through a link.
    pub fn shared(&self, id: &str) -> Vec<SharedFile> {
        let Some(d) = self.real_shared_dir(id) else {
            return vec![];
        };
        let Ok(rd) = std::fs::read_dir(&d) else {
            return vec![];
        };
        let mut out: Vec<SharedFile> = rd
            .flatten()
            .filter_map(|e| {
                let m = std::fs::symlink_metadata(e.path()).ok()?;
                if !m.is_file() {
                    return None;
                }
                Some(SharedFile {
                    name: e.file_name().to_str()?.to_string(),
                    path: e.path(),
                    bytes: m.len(),
                    modified: m
                        .modified()
                        .ok()
                        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                        .map_or(0, |d| d.as_millis() as i64),
                })
            })
            .collect();
        out.sort_by(|a, b| a.name.cmp(&b.name));
        out
    }

    /// Copy shared file `name` of session `id` to `dest` (its parent
    /// folders made), never over a file there unless `overwrite`. Saving
    /// is a use: the clock moves on. The file's path.
    pub fn save(
        &self,
        id: &str,
        name: &str,
        dest: &Path,
        overwrite: bool,
    ) -> Result<PathBuf, SaveError> {
        let io = |e: std::io::Error| SaveError::Io(e.to_string());
        let plain =
            !name.is_empty() && name != "." && name != ".." && !name.contains(['/', '\\', '\0']);
        let Some(src) = self
            .real_shared_dir(id)
            .filter(|_| plain)
            .map(|d| d.join(name))
        else {
            return Err(SaveError::NotFound);
        };
        let mut from = match open_regular(&src) {
            Ok(f) => f,
            Err(_) => return Err(SaveError::NotFound),
        };
        if let Some(p) = dest.parent().filter(|p| !p.as_os_str().is_empty()) {
            std::fs::create_dir_all(p).map_err(io)?;
        }
        if overwrite {
            let dir = dest.parent().unwrap_or(Path::new("."));
            let tmp = dir.join(format!(
                ".{}.{}.tmp",
                dest.file_name().and_then(|n| n.to_str()).unwrap_or("save"),
                crate::paths::random_token(6)
            ));
            let r = (|| {
                let mut to = std::fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&tmp)?;
                std::io::copy(&mut from, &mut to)?;
                to.sync_all()?;
                std::fs::rename(&tmp, dest)
            })();
            if r.is_err() {
                let _ = std::fs::remove_file(&tmp);
            }
            r.map_err(io)?;
        } else {
            let mut to = match std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(dest)
            {
                Ok(f) => f,
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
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
        self.touch(id);
        Ok(dest.to_path_buf())
    }
}

/// The user used session `id` now ([`Buckets::touch`] in this process's
/// buckets). Cheap when the session has no bucket: one `lstat`.
pub fn touch(id: &str) -> bool {
    Buckets::here().touch(id)
}

/// Delete expired buckets in `buckets` now, then once every
/// [`CHECK_EVERY`], on a thread of its own: once per folder per process.
pub fn housekeeping(buckets: Buckets) {
    static STARTED: std::sync::Mutex<Vec<PathBuf>> = std::sync::Mutex::new(Vec::new());
    {
        let mut started = STARTED.lock().unwrap_or_else(|e| e.into_inner());
        if started.contains(&buckets.root) {
            return;
        }
        started.push(buckets.root.clone());
    }
    let _ = std::thread::Builder::new()
        .name("telchar-buckets".into())
        .spawn(move || loop {
            buckets.sweep();
            std::thread::sleep(CHECK_EVERY);
        });
}

/// The session whose bucket session `id`'s agent may read: `id` itself,
/// or for a subagent's session its root session (followed through at most
/// 64 parents in `store`).
pub fn owner_of(store: Option<&crate::store::Store>, id: &str) -> String {
    let mut at = id.to_string();
    if let Some(st) = store {
        for _ in 0..64 {
            match st.get(&at).ok().flatten().and_then(|i| i.parent_id) {
                Some(p) if p != at => at = p,
                _ => break,
            }
        }
    }
    at
}

/// The buckets' folder as protected paths ([`crate::host::protected_paths`]
/// form): no agent may change any session's bucket, its own included.
pub fn protected_entries(root: &Path) -> Vec<String> {
    let mut out = Vec::new();
    for r in spellings(root) {
        for e in [r.clone(), format!("{r}/*")] {
            if !out.contains(&e) {
                out.push(e);
            }
        }
    }
    out
}

/// The buckets' folder as private entries
/// ([`telchar_ai::claude_agent::guard::Guard`]'s `?…` forms): no agent may
/// read another session's bucket; `own`'s shared and artifacts folders
/// may be read.
pub fn private_entries(root: &Path, own: Option<&str>) -> Vec<String> {
    let mut out = Vec::new();
    for r in spellings(root) {
        out.push(format!("?{r}/*"));
        if let Some(id) = own.filter(|id| valid_id(id)) {
            out.push(format!("?!{r}/{id}/{SHARED}/*"));
            out.push(format!("?!{r}/{id}/{ARTIFACTS}/*"));
        }
    }
    out
}

/// `root` as written and as resolved, when that differs.
fn spellings(root: &Path) -> Vec<String> {
    let mut out = vec![root.display().to_string().trim_end_matches('/').to_string()];
    if let Ok(real) = root.canonicalize() {
        let r = real.display().to_string();
        if !out.contains(&r) {
            out.push(r);
        }
    }
    out
}

/// Make folder `d` (owner-only) when it isn't there, its parent already
/// made: a real folder, never a link.
fn one_private_dir(d: &Path) -> std::io::Result<()> {
    let mut b = std::fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        b.mode(0o700);
    }
    match b.create(d) {
        Err(e) if e.kind() != std::io::ErrorKind::AlreadyExists => return Err(e),
        _ => {}
    }
    if !real_dir(d) {
        return Err(std::io::Error::other(format!(
            "not a folder: {}",
            d.display()
        )));
    }
    Ok(())
}

/// Random bytes for a name nobody can guess.
fn getrandom_fill(buf: &mut [u8]) {
    use rand::RngCore;
    rand::thread_rng().fill_bytes(buf);
}

/// Whether `p` is a folder itself, not a link to one.
fn real_dir(p: &Path) -> bool {
    std::fs::symlink_metadata(p).is_ok_and(|m| m.is_dir())
}

/// Write a clock reading `at` to `clock`.
fn write_clock(clock: &Path, at: i64) -> bool {
    write_private(clock, format!("{{\"last_used\": {at}}}\n").as_bytes()).is_ok()
}

fn read_clock(p: &Path) -> Option<i64> {
    if !std::fs::symlink_metadata(p).is_ok_and(|m| m.is_file()) {
        return None;
    }
    let text = std::fs::read_to_string(p).ok()?;
    serde_json::from_str::<serde_json::Value>(&text).ok()?["last_used"].as_i64()
}

/// Make `dir` (and its parents) with mode 0700 for the ones made here,
/// refusing a link in its place.
pub(crate) fn private_dir(dir: &Path) -> std::io::Result<()> {
    if let Some(p) = dir.parent() {
        std::fs::create_dir_all(p)?;
    }
    let mut b = std::fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        b.mode(0o700);
    }
    match b.create(dir) {
        Err(e) if e.kind() != std::io::ErrorKind::AlreadyExists => return Err(e),
        _ => {}
    }
    let m = std::fs::symlink_metadata(dir)?;
    if !m.is_dir() {
        return Err(std::io::Error::other(format!(
            "not a folder: {}",
            dir.display()
        )));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if m.permissions().mode() & 0o777 != 0o700 {
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
        }
    }
    Ok(())
}

/// Write `bytes` to `path` through a temporary file, mode 0600.
pub(crate) fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let dir = path.parent().unwrap_or(Path::new("."));
    let tmp = dir.join(format!(".write.{}.tmp", crate::paths::random_token(6)));
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    let r = o.open(&tmp).and_then(|mut f| {
        f.write_all(bytes)?;
        f.sync_all()?;
        std::fs::rename(&tmp, path)
    });
    if r.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    r
}

/// Open `path` for reading only when it's a regular file itself, not a
/// link to one.
pub fn open_regular(path: &Path) -> std::io::Result<std::fs::File> {
    let mut o = std::fs::OpenOptions::new();
    o.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC);
    }
    let f = o.open(path)?;
    if !f.metadata()?.is_file() {
        return Err(std::io::Error::other("not a regular file"));
    }
    Ok(f)
}

#[cfg(test)]
#[path = "session_bucket_tests.rs"]
mod tests;
