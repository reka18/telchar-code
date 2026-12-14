//! Files a phone shares with a session (D105): uploads in pieces that
//! survive a dropped connection and a gateway restart, then a checked file
//! in the session's shared folder ([`crate::session_bucket`]).
//!
//! Each upload is two files in `remote-shares` beside `remote.db` (mode
//! 0700): `<id>.json`, what the phone declared (and, once it's done, where
//! the file went), and `<id>.part`, the bytes so far, both mode 0600. The
//! upload stands at the part's length, so a piece is written once or not
//! at all, and an upload is resumed from what's on disk. One that gets no
//! piece for [`Limits::keep`] is deleted, as are its device's when the
//! device is revoked. A finished one's record stays as long, so a message
//! can name it.
//!
//! When the last piece arrives the whole file's SHA-256 is checked, then
//! its type (by its signature, or as UTF-8 text), and it's linked into the
//! shared folder under its cleaned name, never over a file already there
//! (`NAME (1).ext`).

use super::http::Response;
use super::session_files::{confirm_needed, too_large, Transfer, CONFIRM_OVER};
use crate::session_bucket::Buckets;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

/// The folder's name, beside `remote.db`.
pub const DIR: &str = super::SHARES_DIR;
/// The most one piece may be.
pub const CHUNK: usize = 1024 * 1024;
/// The most one file may be.
pub const MAX_SIZE: u64 = super::session_files::MAX_OPEN;
/// The most characters a cleaned name keeps.
pub const MAX_NAME: usize = 128;
/// The longest a shared file's name may be in bytes (UTF-8): 255, the
/// most a file name may take on the file systems Telchar runs on.
pub const MAX_NAME_BYTES: usize = 255;
/// The most shared files one message may name.
pub const MAX_PER_MESSAGE: usize = 10;

/// How long a failed upload's id is remembered, so its device's pieces
/// still in flight cost nothing (D124, #393).
pub const FAILED_KEPT: Duration = Duration::from_secs(10 * 60);

/// The most failed uploads remembered; past it, the oldest go.
pub const FAILED_MAX: usize = 256;

/// What may be shared, by extension (lower case).
pub const EXTENSIONS: &[&str] = &[
    "pdf", "xlsx", "csv", "tsv", "md", "markdown", "txt", "json", "png", "jpg", "jpeg", "gif",
    "webp", "heic",
];

#[derive(Debug, Clone)]
pub struct Limits {
    /// How long an upload is kept after its last piece (and a finished
    /// one's record after it finished).
    pub keep: Duration,
    /// Uploads one device may have in progress.
    pub per_device: usize,
    /// Their declared sizes, in all.
    pub per_device_bytes: u64,
    /// Every device's uploads in progress, in all.
    pub total_bytes: u64,
}

impl Default for Limits {
    fn default() -> Limits {
        Limits {
            keep: Duration::from_secs(24 * 3600),
            per_device: 3,
            per_device_bytes: 500 * 1024 * 1024,
            total_bytes: 2 * 1024 * 1024 * 1024,
        }
    }
}

/// An upload's record, as kept on disk.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Record {
    pub id: String,
    pub device: String,
    pub session: String,
    pub name: String,
    pub size: u64,
    pub sha256: String,
    pub created: i64,
    #[serde(default)]
    pub done: Option<Done>,
}

/// Where a finished upload went.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Done {
    pub path: PathBuf,
    pub bytes: u64,
    /// The bucket it went to: the session's, or its root session's.
    pub bucket: String,
}

/// A finished upload a message names: what the session is told.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shared {
    pub id: String,
    pub name: String,
    pub path: PathBuf,
    pub bytes: u64,
}

/// What `POST …/uploads` declares.
#[derive(Debug, Clone)]
pub struct Begin {
    pub name: String,
    pub size: u64,
    pub sha256: String,
    pub confirmed: bool,
}

impl Begin {
    /// From the request's body.
    pub fn parse(body: &[u8]) -> Result<Begin, Response> {
        let v: Value =
            serde_json::from_slice(body).map_err(|_| bad("the body must be a JSON object"))?;
        let name = v["name"]
            .as_str()
            .ok_or_else(|| bad("name is the file's name"))?
            .to_string();
        let size = v["size"]
            .as_u64()
            .ok_or_else(|| bad("size is the file's size in bytes"))?;
        let sha256 = v["sha256"]
            .as_str()
            .filter(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
            .ok_or_else(|| bad("sha256 is the file's SHA-256, 64 hex digits"))?
            .to_ascii_lowercase();
        let confirmed = match &v["confirmed"] {
            Value::Null => false,
            Value::Bool(b) => *b,
            _ => return Err(bad("confirmed is true or false")),
        };
        Ok(Begin {
            name,
            size,
            sha256,
            confirmed,
        })
    }
}

fn bad(m: &str) -> Response {
    Response::error(400, "bad_request", m)
}

fn not_found() -> Response {
    Response::error(404, "not_found", "no such upload")
}

fn unsupported() -> Response {
    Response::error(
        415,
        "unsupported_type",
        "only documents (.pdf, .xlsx, .csv, .tsv, .md, .markdown, .txt, .json) and images (.png, .jpg, .jpeg, .gif, .webp, .heic) may be shared",
    )
}

/// A shared file's name for people and the shared folder: no control or
/// text-direction characters, no `/` or `\`, no leading dot, at most
/// [`MAX_NAME`] characters and [`MAX_NAME_BYTES`] bytes of UTF-8, what
/// file systems allow (the stem is cut on a character boundary, the
/// extension kept). `None` when no allowed extension is left.
pub fn clean_name(given: &str) -> Option<String> {
    let n: String = given
        .chars()
        .filter(|c| {
            !c.is_control()
                && !matches!(c, '/' | '\\')
                && !matches!(*c as u32, 0x200e | 0x200f | 0x202a..=0x202e | 0x2066..=0x2069)
        })
        .collect();
    let n = n.trim().trim_start_matches('.').trim();
    let (stem, ext) = n.rsplit_once('.')?;
    let ext_l = ext.to_ascii_lowercase();
    if !EXTENSIONS.contains(&ext_l.as_str()) {
        return None;
    }
    let stem = stem.trim();
    if stem.is_empty() {
        return None;
    }
    let room = MAX_NAME.saturating_sub(ext.chars().count() + 1);
    let room_bytes = MAX_NAME_BYTES.saturating_sub(ext.len() + 1);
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
    Some(format!("{cut}.{ext}"))
}

/// The lower-case extension of a cleaned name.
fn extension(name: &str) -> String {
    name.rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase())
        .unwrap_or_default()
}

/// Whether the file at `path` is what extension `ext` says: by its
/// signature, or as UTF-8 text.
pub fn type_matches(ext: &str, path: &Path) -> bool {
    let Ok(mut f) = std::fs::File::open(path) else {
        return false;
    };
    match ext {
        "csv" | "tsv" | "md" | "markdown" | "txt" | "json" => utf8(&mut f),
        _ => {
            let mut head = [0u8; 512];
            let mut n = 0;
            while n < head.len() {
                match f.read(&mut head[n..]) {
                    Ok(0) | Err(_) => break,
                    Ok(k) => n += k,
                }
            }
            signature(ext, &head[..n])
        }
    }
}

/// Whether `head` (a file's first bytes) starts as extension `ext`'s
/// files do.
pub fn signature(ext: &str, head: &[u8]) -> bool {
    match ext {
        "pdf" => head.starts_with(b"%PDF-"),
        "png" => head.starts_with(b"\x89PNG\r\n\x1a\n"),
        "jpg" | "jpeg" => head.starts_with(&[0xff, 0xd8, 0xff]),
        "gif" => head.starts_with(b"GIF87a") || head.starts_with(b"GIF89a"),
        "webp" => head.len() >= 12 && &head[..4] == b"RIFF" && &head[8..12] == b"WEBP",
        "heic" => heic(head),
        "xlsx" => xlsx(head),
        _ => false,
    }
}

/// An ISO media file whose brands include an HEIF image's.
fn heic(head: &[u8]) -> bool {
    const BRANDS: &[&[u8]] = &[
        b"heic", b"heix", b"heim", b"heis", b"hevc", b"hevx", b"mif1", b"msf1",
    ];
    if head.len() < 16 || &head[4..8] != b"ftyp" {
        return false;
    }
    let size = u32::from_be_bytes([head[0], head[1], head[2], head[3]]) as usize;
    let end = size.clamp(16, head.len());
    // The major brand, then the compatible ones after the minor version.
    std::iter::once(&head[8..12])
        .chain((16..end).step_by(4).filter_map(|i| head.get(i..i + 4)))
        .any(|b| BRANDS.contains(&b))
}

/// A zip whose first entry is a spreadsheet's.
fn xlsx(head: &[u8]) -> bool {
    if head.len() < 30 || !head.starts_with(b"PK\x03\x04") {
        return false;
    }
    let len = u16::from_le_bytes([head[26], head[27]]) as usize;
    let Some(name) = head.get(30..30 + len) else {
        return false;
    };
    name == b"[Content_Types].xml"
        || name == b"_rels/.rels"
        || name.starts_with(b"docProps/")
        || name.starts_with(b"xl/")
}

/// Whether all of `r` is UTF-8, read in pieces.
fn utf8(r: &mut impl Read) -> bool {
    let mut buf = vec![0u8; 64 * 1024];
    let mut carry: Vec<u8> = Vec::new();
    loop {
        let n = match r.read(&mut buf) {
            Ok(0) => return carry.is_empty(),
            Ok(n) => n,
            Err(_) => return false,
        };
        carry.extend_from_slice(&buf[..n]);
        match std::str::from_utf8(&carry) {
            Ok(_) => carry.clear(),
            // Cut mid-character: the rest comes with the next piece.
            Err(e) if e.error_len().is_none() && carry.len() - e.valid_up_to() < 4 => {
                carry.drain(..e.valid_up_to());
            }
            Err(_) => return false,
        }
    }
}

/// `NAME`, else `NAME (1).ext`, `NAME (2).ext` and so on.
pub fn numbered(name: &str, n: usize) -> String {
    if n == 0 {
        return name.to_string();
    }
    match name.rsplit_once('.') {
        Some((stem, ext)) => format!("{stem} ({n}).{ext}"),
        None => format!("{name} ({n})"),
    }
}

/// Uploads in progress and finished ones' records.
pub struct Shares {
    dir: PathBuf,
    limits: Limits,
    /// Each upload's record and when it last moved (ms).
    index: Mutex<HashMap<String, (Record, i64)>>,
    /// Uploads a piece is being written to now.
    busy: Mutex<HashSet<String>>,
    /// Uploads that failed lately, oldest first: their id, device and
    /// session, and when (ms). See [`Shares::owns_piece`].
    failed: Mutex<std::collections::VecDeque<(String, String, String, i64)>>,
}

/// What happened to a piece.
#[derive(Debug)]
pub enum Put {
    /// Written; the upload isn't whole yet.
    Moved(Value),
    /// The last piece: the file is in the shared folder.
    Finished(Value),
    /// The upload had finished already: its answer again (the last
    /// piece's was lost, or the piece was sent twice).
    Again(Value),
    /// Refused, and nothing written: an error answer.
    Refused(Response),
    /// The whole file failed its checks, or couldn't be put in the shared
    /// folder, and the upload was deleted: `422 checksum`,
    /// `415 unsupported_type` or `500 internal`.
    Failed(Response),
}

impl Shares {
    /// The uploads kept in `dir` (made owner-only), what's expired or
    /// half-there deleted.
    pub fn open(dir: &Path, limits: Limits) -> std::io::Result<Shares> {
        private_dir(dir)?;
        let s = Shares {
            dir: dir.to_path_buf(),
            limits,
            index: Mutex::default(),
            busy: Mutex::default(),
            failed: Mutex::default(),
        };
        s.load();
        s.sweep();
        Ok(s)
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn limits(&self) -> &Limits {
        &self.limits
    }

    fn json_path(&self, id: &str) -> PathBuf {
        self.dir.join(format!("{id}.json"))
    }

    fn part_path(&self, id: &str) -> PathBuf {
        self.dir.join(format!("{id}.part"))
    }

    /// Read the records on disk; a file that isn't one of a pair, or isn't
    /// a regular file, goes.
    fn load(&self) {
        let Ok(rd) = std::fs::read_dir(&self.dir) else {
            return;
        };
        let mut index = self.index.lock().unwrap();
        let mut seen: Vec<PathBuf> = Vec::new();
        for e in rd.flatten() {
            let p = e.path();
            seen.push(p.clone());
            let Some(name) = p.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            let Some(id) = name.strip_suffix(".json") else {
                continue;
            };
            if !valid_id(id) {
                continue;
            }
            let Ok(f) = crate::session_bucket::open_regular(&p) else {
                continue;
            };
            let Ok(r) = serde_json::from_reader::<_, Record>(f) else {
                continue;
            };
            if r.id != id {
                continue;
            }
            let part = self.part_path(id);
            let moved = mtime_ms(&p).max(mtime_ms(&part));
            if r.done.is_none() && !regular(&part) {
                continue;
            }
            index.insert(id.to_string(), (r, moved));
        }
        // Whatever isn't a kept upload's goes.
        for p in seen {
            let keep = p
                .file_name()
                .and_then(|n| n.to_str())
                .and_then(|n| n.strip_suffix(".json").or_else(|| n.strip_suffix(".part")))
                .and_then(|id| index.get(id))
                .is_some_and(|(r, _)| {
                    r.done.is_none() || p.extension().is_some_and(|e| e == "json")
                });
            if !keep {
                remove(&p);
            }
        }
    }

    fn save(&self, r: &Record) -> std::io::Result<()> {
        let tmp = self.dir.join(format!("{}.json.tmp", r.id));
        write_private(&tmp, &serde_json::to_vec(r).unwrap_or_default())?;
        std::fs::rename(&tmp, self.json_path(&r.id))
    }

    fn forget(&self, id: &str) {
        self.index.lock().unwrap().remove(id);
        remove(&self.part_path(id));
        remove(&self.json_path(id));
    }

    /// Delete uploads that haven't moved for [`Limits::keep`] by `now`
    /// (ms). Their ids.
    pub fn sweep_at(&self, now: i64) -> Vec<String> {
        let keep = self.limits.keep.as_millis() as i64;
        let old: Vec<String> = self
            .index
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, (_, moved))| now.saturating_sub(*moved) >= keep)
            .map(|(id, _)| id.clone())
            .collect();
        for id in &old {
            if !self.busy.lock().unwrap().contains(id) {
                self.forget(id);
            }
        }
        old
    }

    pub fn sweep(&self) -> Vec<String> {
        self.sweep_at(crate::session_bucket::now_ms())
    }

    /// Delete a revoked device's uploads in progress.
    pub fn drop_device(&self, device: &str) {
        let ids: Vec<String> = self
            .index
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, (r, _))| r.device == device)
            .map(|(id, _)| id.clone())
            .collect();
        for id in ids {
            self.forget(&id);
        }
    }

    /// Uploads in progress, and their declared bytes: of `device`, and of
    /// every device.
    pub fn in_progress(&self, device: &str) -> (usize, u64, u64) {
        let index = self.index.lock().unwrap();
        let mut mine = (0, 0);
        let mut all = 0;
        for (r, _) in index.values().filter(|(r, _)| r.done.is_none()) {
            all += r.size;
            if r.device == device {
                mine.0 += 1;
                mine.1 += r.size;
            }
        }
        (mine.0, mine.1, all)
    }

    /// Start an upload for `device` to `session`: 201's body, or a
    /// refusal (415, 400, 413, 409 `confirm_needed`, 429).
    pub fn begin(&self, device: &str, session: &str, b: &Begin) -> Result<Value, Response> {
        let name = clean_name(&b.name).ok_or_else(unsupported)?;
        if b.size == 0 {
            return Err(bad("an empty file isn't shared"));
        }
        if b.size > MAX_SIZE {
            return Err(too_large(&name, b.size, MAX_SIZE));
        }
        if b.size > CONFIRM_OVER && !b.confirmed {
            return Err(confirm_needed(&name, b.size, Transfer::Send));
        }
        let mut index = self.index.lock().unwrap();
        let (mut n, mut bytes, mut all) = (0, 0u64, 0u64);
        for (r, _) in index.values().filter(|(r, _)| r.done.is_none()) {
            all += r.size;
            if r.device == device {
                n += 1;
                bytes += r.size;
            }
        }
        if n >= self.limits.per_device || bytes + b.size > self.limits.per_device_bytes {
            return Err(Response::error(
                429,
                "too_many_uploads",
                &format!(
                    "a device may have {} uploads in progress and {} MiB of them; finish or delete one first",
                    self.limits.per_device,
                    self.limits.per_device_bytes / (1024 * 1024)
                ),
            ));
        }
        if all + b.size > self.limits.total_bytes {
            return Err(Response::error(
                429,
                "too_many_uploads",
                "the machine has as many uploads in progress as it takes; try again later",
            ));
        }
        let id = new_id();
        let r = Record {
            id: id.clone(),
            device: device.to_string(),
            session: session.to_string(),
            name,
            size: b.size,
            sha256: b.sha256.clone(),
            created: crate::session_bucket::now_ms(),
            done: None,
        };
        let made = write_private(&self.part_path(&id), b"").and_then(|_| self.save(&r));
        if made.is_err() {
            remove(&self.part_path(&id));
            remove(&self.json_path(&id));
            return Err(Response::error(
                500,
                "internal",
                "the machine couldn't keep the upload",
            ));
        }
        index.insert(id.clone(), (r.clone(), crate::session_bucket::now_ms()));
        Ok(json!({
            "id": id,
            "name": r.name,
            "size": r.size,
            "offset": 0,
            "chunk": CHUNK,
            "expires_in": self.limits.keep.as_secs(),
        }))
    }

    /// Whether a piece for upload `id` of `session` is one of `device`'s
    /// own uploads (D124, #393): one in progress, finished, or failed in
    /// the last [`FAILED_KEPT`]. Such pieces cost the device nothing; any
    /// other is a read. Decided from memory alone, before the piece is read.
    pub fn owns_piece(&self, device: &str, session: &str, id: &str) -> bool {
        let mine = |d: &str, s: &str| d == device && s == session;
        if let Some((r, _)) = self.index.lock().unwrap().get(id) {
            return mine(&r.device, &r.session);
        }
        let since = crate::session_bucket::now_ms() - FAILED_KEPT.as_millis() as i64;
        self.failed
            .lock()
            .unwrap()
            .iter()
            .any(|(i, d, s, at)| i == id && mine(d, s) && *at >= since)
    }

    /// Upload `r` failed: remember it for [`Shares::owns_piece`], then
    /// delete it.
    fn fail(&self, r: &Record) {
        {
            let now = crate::session_bucket::now_ms();
            let since = now - FAILED_KEPT.as_millis() as i64;
            let mut f = self.failed.lock().unwrap();
            while f.front().is_some_and(|e| e.3 < since) || f.len() >= FAILED_MAX {
                f.pop_front();
            }
            f.push_back((r.id.clone(), r.device.clone(), r.session.clone(), now));
        }
        self.forget(&r.id);
    }

    /// The upload `id` of `device` and `session`, if there is one.
    pub fn record(&self, device: &str, session: &str, id: &str) -> Option<(Record, i64)> {
        self.index
            .lock()
            .unwrap()
            .get(id)
            .filter(|(r, _)| r.device == device && r.session == session)
            .cloned()
    }

    fn offset(&self, id: &str) -> u64 {
        std::fs::symlink_metadata(self.part_path(id))
            .map(|m| m.len())
            .unwrap_or(0)
    }

    fn expires_in(&self, moved: i64) -> u64 {
        let keep = self.limits.keep.as_millis() as i64;
        let left = moved
            .saturating_add(keep)
            .saturating_sub(crate::session_bucket::now_ms());
        (left.max(0) / 1000) as u64
    }

    /// Where upload `id` stands (`GET`).
    pub fn status(
        &self,
        device: &str,
        session: &str,
        id: &str,
        buckets: &Buckets,
    ) -> Result<Value, Response> {
        let (r, moved) = self.record(device, session, id).ok_or_else(not_found)?;
        Ok(match &r.done {
            Some(d) => finished(&r, d, buckets),
            None => json!({
                "id": r.id,
                "name": r.name,
                "size": r.size,
                "offset": self.offset(id),
                "complete": false,
                "expires_in": self.expires_in(moved),
            }),
        })
    }

    /// Throw upload `id` away (`DELETE`). A finished one's file stays in
    /// the shared folder; only its record goes.
    pub fn delete(&self, device: &str, session: &str, id: &str) -> Result<(), Response> {
        self.record(device, session, id).ok_or_else(not_found)?;
        if self.busy.lock().unwrap().contains(id) {
            return Err(Response::error(
                409,
                "busy",
                "a piece of this upload is being written",
            ));
        }
        self.forget(id);
        Ok(())
    }

    /// A piece of upload `id` at `offset` (`PUT`). The last one puts the
    /// file in bucket `bucket`'s shared folder in `buckets`.
    #[allow(clippy::too_many_arguments)]
    pub fn put(
        &self,
        device: &str,
        session: &str,
        id: &str,
        offset: u64,
        body: &[u8],
        buckets: &Buckets,
        bucket: &str,
    ) -> Put {
        let Some((r, _)) = self.record(device, session, id) else {
            return Put::Refused(not_found());
        };
        if let Some(d) = &r.done {
            // The last piece's answer was lost: it's answered again.
            return Put::Again(finished(&r, d, buckets));
        }
        if body.len() > CHUNK {
            return Put::Refused(Response::error(
                413,
                "too_large",
                &format!("a piece is at most {CHUNK} bytes"),
            ));
        }
        if !self.busy.lock().unwrap().insert(id.to_string()) {
            return Put::Refused(Response::error(
                409,
                "busy",
                "another piece of this upload is being written; ask where it stands",
            ));
        }
        // As it stands now that no other piece is being written.
        let out = match self.record(device, session, id) {
            None => Put::Refused(not_found()),
            Some((r, _)) => match &r.done {
                Some(d) => Put::Again(finished(&r, d, buckets)),
                None => self.put_held(&r, offset, body, buckets, bucket),
            },
        };
        self.busy.lock().unwrap().remove(id);
        out
    }

    fn put_held(
        &self,
        r: &Record,
        offset: u64,
        body: &[u8],
        buckets: &Buckets,
        bucket: &str,
    ) -> Put {
        let part = self.part_path(&r.id);
        let at = self.offset(&r.id);
        if offset != at {
            let mut e = Response::error(
                409,
                "offset",
                &format!("the upload stands at {at}; send from there"),
            );
            e.body["error"]["offset"] = json!(at);
            return Put::Refused(e);
        }
        if at + body.len() as u64 > r.size {
            return Put::Refused(bad(&format!(
                "the piece goes past the file's size ({} bytes)",
                r.size
            )));
        }
        let wrote = std::fs::OpenOptions::new()
            .append(true)
            .custom_flags_nofollow()
            .open(&part)
            .and_then(|mut f| {
                f.write_all(body)?;
                f.sync_data()
            });
        if wrote.is_err() {
            // Whatever part of it went in is cut off again.
            if let Ok(f) = std::fs::OpenOptions::new().write(true).open(&part) {
                let _ = f.set_len(at);
            }
            return Put::Refused(Response::error(
                500,
                "internal",
                "the machine couldn't write the piece",
            ));
        }
        let now = crate::session_bucket::now_ms();
        if let Some(e) = self.index.lock().unwrap().get_mut(&r.id) {
            e.1 = now;
        }
        let offset = at + body.len() as u64;
        if offset < r.size {
            return Put::Moved(json!({
                "id": r.id,
                "offset": offset,
                "complete": false,
                "expires_in": self.limits.keep.as_secs(),
            }));
        }
        self.finish(r, buckets, bucket)
    }

    /// The whole file arrived: check it and move it into the shared folder.
    fn finish(&self, r: &Record, buckets: &Buckets, bucket: &str) -> Put {
        let part = self.part_path(&r.id);
        if sha256_file(&part).as_deref() != Some(r.sha256.as_str()) {
            self.fail(r);
            return Put::Failed(Response::error(
                422,
                "checksum",
                "the file's SHA-256 isn't the one given; start again",
            ));
        }
        if !type_matches(&extension(&r.name), &part) {
            self.fail(r);
            return Put::Failed(Response::error(
                415,
                "unsupported_type",
                "the file isn't the type its name says; start again",
            ));
        }
        // The file can't be put in place: the upload is deleted, so a
        // retry doesn't hash it again and again; the phone starts over.
        let internal = || {
            self.fail(r);
            Put::Failed(Response::error(
                500,
                "internal",
                "the machine couldn't put the file in the session's shared folder; the upload was deleted, start again",
            ))
        };
        let Ok(shared) = buckets.make_shared(bucket) else {
            return internal();
        };
        let Some(path) = place(&part, &shared, &r.name) else {
            return internal();
        };
        remove(&part);
        let done = Done {
            path,
            bytes: r.size,
            bucket: bucket.to_string(),
        };
        let mut r = r.clone();
        r.done = Some(done.clone());
        let _ = self.save(&r);
        // Sharing is a use of the session (D105, D106).
        buckets.touch(bucket);
        let body = finished(&r, &done, buckets);
        self.index
            .lock()
            .unwrap()
            .insert(r.id.clone(), (r, crate::session_bucket::now_ms()));
        Put::Finished(body)
    }

    /// The finished uploads `ids` of `device` and `session`, for a message;
    /// 404 for any that isn't one, or whose file is gone.
    pub fn claim(
        &self,
        device: &str,
        session: &str,
        ids: &[String],
    ) -> Result<Vec<Shared>, Response> {
        let mut out = Vec::new();
        for id in ids {
            let (r, _) = self.record(device, session, id).ok_or_else(|| {
                Response::error(
                    404,
                    "not_found",
                    "a shared file isn't a finished upload of this session",
                )
            })?;
            let Some(d) = r.done else {
                return Err(Response::error(
                    409,
                    "incomplete",
                    "a shared file hasn't finished uploading",
                ));
            };
            if !regular(&d.path) {
                return Err(Response::error(
                    404,
                    "not_found",
                    "a shared file is no longer in the session's shared folder",
                ));
            }
            out.push(Shared {
                id: r.id,
                name: r.name,
                path: d.path,
                bytes: d.bytes,
            });
        }
        Ok(out)
    }

    /// How many uploads are kept, in progress and finished.
    pub fn count(&self) -> (usize, usize) {
        let index = self.index.lock().unwrap();
        let open = index.values().filter(|(r, _)| r.done.is_none()).count();
        (open, index.len() - open)
    }
}

/// A finished upload's answer.
fn finished(r: &Record, d: &Done, buckets: &Buckets) -> Value {
    json!({
        "id": r.id,
        "name": r.name,
        "complete": true,
        "path": d.path,
        "bytes": d.bytes,
        "expires_at": buckets.expires_at(&d.bucket),
    })
}

/// Link (else copy) `part` into `dir` as `name`, never over a file there.
fn place(part: &Path, dir: &Path, name: &str) -> Option<PathBuf> {
    for n in 0..10_000 {
        let dest = dir.join(numbered(name, n));
        match std::fs::hard_link(part, &dest) {
            Ok(()) => {
                set_private(&dest);
                return Some(dest);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            // Another file system: a copy, made only where nothing is.
            Err(_) => {
                let made = std::fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .private_mode()
                    .open(&dest);
                match made {
                    Ok(mut out) => {
                        let copied = std::fs::File::open(part)
                            .and_then(|mut i| std::io::copy(&mut i, &mut out))
                            .and_then(|_| out.sync_all());
                        if copied.is_err() {
                            remove(&dest);
                            return None;
                        }
                        return Some(dest);
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                    Err(_) => return None,
                }
            }
        }
    }
    None
}

fn sha256_file(p: &Path) -> Option<String> {
    let mut f = std::fs::File::open(p).ok()?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 256 * 1024];
    loop {
        match f.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => h.update(&buf[..n]),
            Err(_) => return None,
        }
    }
    Some(hex(&h.finalize()))
}

pub fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// `upl_` and 24 hex digits.
fn new_id() -> String {
    format!("upl_{}", hex(&rand::random::<[u8; 12]>()))
}

/// An upload id: `upl_` and 1 to 64 of `0-9 a-z`.
pub fn valid_id(id: &str) -> bool {
    id.strip_prefix("upl_").is_some_and(|r| {
        (1..=64).contains(&r.len())
            && r.bytes()
                .all(|b| b.is_ascii_digit() || b.is_ascii_lowercase())
    })
}

fn mtime_ms(p: &Path) -> i64 {
    std::fs::symlink_metadata(p)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn regular(p: &Path) -> bool {
    std::fs::symlink_metadata(p).is_ok_and(|m| m.is_file())
}

fn remove(p: &Path) {
    let _ = std::fs::remove_file(p);
}

trait OpenExt {
    fn custom_flags_nofollow(&mut self) -> &mut Self;
    fn private_mode(&mut self) -> &mut Self;
}

impl OpenExt for std::fs::OpenOptions {
    fn custom_flags_nofollow(&mut self) -> &mut Self {
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            self.custom_flags(libc::O_NOFOLLOW);
        }
        self
    }

    fn private_mode(&mut self) -> &mut Self {
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            self.mode(0o600);
        }
        self
    }
}

fn set_private(p: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o600));
    }
    #[cfg(not(unix))]
    let _ = p;
}

fn private_dir(d: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(d)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(d, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

fn write_private(p: &Path, bytes: &[u8]) -> std::io::Result<()> {
    remove(p);
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .private_mode()
        .open(p)?;
    f.write_all(bytes)?;
    f.sync_all()
}

#[cfg(test)]
#[path = "shares_tests.rs"]
mod tests;
