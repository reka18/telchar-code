//! The gateway's connection log (D94, D121): one line per event, for
//! working out why a phone can't connect. It says when, which device (the
//! first 10 characters of its node id), on which protocol, by which path (a
//! direct address or a relay) and changes of path, whether it's paired, how
//! and why the connection ended and after how long; refusals, summed up per
//! address (or relay) once a minute by kind, with a line of their own for a
//! device the machine knows; and the gateway's own start, port, relay and
//! stop. Never anything a phone sent, not even its close reason's text, and
//! never a device's name: `telchar remote log` adds names when it prints.
//!
//! In the state folder as `remote/gateway.log` (only readable by you),
//! kept under [`MAX`]: past it, the file moves to `gateway.log.1` (the one
//! before that is dropped). Lines older than [`KEEP_DAYS`] days are dropped
//! from both parts on each rotation, when the gateway starts, and once a
//! day while it runs ([`Log::prune`]).

use chrono::{DateTime, TimeZone, Utc};
use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// How big the log grows before it's rotated.
pub const MAX: u64 = 1024 * 1024;

/// How long a line is kept (D121).
pub const KEEP_DAYS: i64 = 30;

/// The most `path` lines a connection writes a minute (D121); past it, one
/// `changes=N` line at the end of the minute.
pub const PATH_LINES: u32 = 10;

const MINUTE: Duration = Duration::from_secs(60);

/// Where the gateway logs, by default.
pub fn default_path() -> PathBuf {
    crate::paths::state_dir().join("remote").join("gateway.log")
}

/// The log: a file, or nowhere.
///
/// It keeps the log file and its lock file open between lines (#413), so a
/// line, the gateway's `stopped` one above all, is still written when the
/// process has run out of file descriptors. Each is opened again when the
/// file at its path is no longer the one held (rotated, pruned or removed),
/// and when that fails the one held is used.
pub struct Log {
    path: Option<PathBuf>,
    held: Mutex<Held>,
}

/// The files a [`Log`] keeps open.
#[derive(Default)]
struct Held {
    file: Option<std::fs::File>,
    lock: Option<std::fs::File>,
}

impl Log {
    /// A log written to `path`, or none.
    pub fn new(path: Option<PathBuf>) -> Log {
        Log {
            path,
            held: Mutex::new(Held::default()),
        }
    }

    /// Append `event` with its fields, as `<UTC time> <event> k=v …`. A value
    /// with spaces or quotes is quoted. Failing to write is ignored: the log
    /// never stops the gateway.
    pub fn line(&self, event: &str, fields: &[(&str, String)]) {
        self.line_at(Utc::now(), event, fields);
    }

    /// [`Log::line`] with the time given (for tests).
    pub fn line_at(&self, time: DateTime<Utc>, event: &str, fields: &[(&str, String)]) {
        let Some(path) = &self.path else { return };
        let mut held = self.held.lock().unwrap_or_else(|e| e.into_inner());
        let held = &mut *held;
        let _f = file_lock(path, &mut held.lock);
        let mut s = format(time, event, fields);
        s.push('\n');
        let _ = append(path, &s, &mut held.file);
    }

    /// Drop the lines older than [`KEEP_DAYS`] days from both parts. A
    /// failure is ignored, as a failed write is.
    pub fn prune(&self) {
        let Some(path) = &self.path else { return };
        let mut held = self.held.lock().unwrap_or_else(|e| e.into_inner());
        let held = &mut *held;
        let _f = file_lock(path, &mut held.lock);
        prune(path, Utc::now());
    }
}

/// The log's lock file, beside it.
pub fn lock_path(path: &Path) -> PathBuf {
    let mut p = path.as_os_str().to_owned();
    p.push(".lock");
    PathBuf::from(p)
}

/// Whether `held` is the file at `path` now (the same inode on the same
/// device). Needs no new descriptor.
fn same_file(held: &std::fs::File, path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        match (held.metadata(), std::fs::metadata(path)) {
            (Ok(a), Ok(b)) => a.ino() == b.ino() && a.dev() == b.dev(),
            _ => false,
        }
    }
    #[cfg(not(unix))]
    {
        let _ = (held, path);
        false
    }
}

/// `held` if it's still the file at `path`, else the file `open` opens
/// there, kept in `held`; the stale one when that fails, so running out of
/// descriptors never loses a line (#413).
fn current<'a>(
    held: &'a mut Option<std::fs::File>,
    path: &Path,
    open: impl FnOnce() -> std::io::Result<std::fs::File>,
) -> std::io::Result<&'a std::fs::File> {
    if !held.as_ref().is_some_and(|f| same_file(f, path)) {
        match open() {
            Ok(f) => *held = Some(f),
            Err(e) if held.is_none() => return Err(e),
            Err(_) => {}
        }
    }
    Ok(held.as_ref().expect("a file is held"))
}

/// An advisory lock (`flock`) on the log's lock file, held until it's
/// dropped, so two gateway processes (one taking over from the other) never
/// write between a prune's read and its rewrite, and a line is never lost.
/// `None` when it can't be had: the line is written anyway.
struct Locked<'a>(&'a std::fs::File);

impl Drop for Locked<'_> {
    fn drop(&mut self) {
        #[cfg(unix)]
        {
            use std::os::fd::AsRawFd;
            // SAFETY: flock on a descriptor this process owns.
            unsafe { libc::flock(self.0.as_raw_fd(), libc::LOCK_UN) };
        }
    }
}

fn file_lock<'a>(path: &Path, held: &'a mut Option<std::fs::File>) -> Option<Locked<'a>> {
    #[cfg(unix)]
    {
        use std::os::fd::AsRawFd;
        use std::os::unix::fs::OpenOptionsExt;
        if let Some(dir) = path.parent() {
            crate::daemon::fs::secure_dir(dir).ok()?;
        }
        let lock = lock_path(path);
        let f = current(held, &lock, || {
            std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .mode(0o600)
                .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
                .open(&lock)
        })
        .ok()?;
        // SAFETY: flock on a descriptor this process owns.
        let locked = unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX) } == 0;
        locked.then_some(Locked(f))
    }
    #[cfg(not(unix))]
    {
        let _ = (path, held);
        None
    }
}

/// A line as the log writes it (without its line break): `<UTC time>
/// <event> k=v …`.
pub fn format(time: DateTime<Utc>, event: &str, fields: &[(&str, String)]) -> String {
    let mut s = format!("{} {event}", time.format("%Y-%m-%dT%H:%M:%S%.3fZ"));
    for (k, v) in fields {
        s.push(' ');
        s.push_str(k);
        s.push('=');
        s.push_str(&value(v));
    }
    s
}

/// A field's value as written: bare when it's one plain word, else quoted
/// with `"` and `\` escaped, and line breaks never written raw.
pub fn value(v: &str) -> String {
    let plain = !v.is_empty()
        && v.chars()
            .all(|c| !c.is_whitespace() && c != '"' && c != '\\' && !c.is_control());
    if plain {
        return v.to_string();
    }
    let mut q = String::from("\"");
    for c in v.chars() {
        match c {
            '"' => q.push_str("\\\""),
            '\\' => q.push_str("\\\\"),
            '\n' => q.push_str("\\n"),
            '\r' => q.push_str("\\r"),
            c if c.is_control() => q.push(' '),
            c => q.push(c),
        }
    }
    q.push('"');
    q
}

/// A node id as the log shows it: its first 10 characters.
pub fn short(id: &str) -> String {
    id.chars().take(10).collect()
}

fn append(path: &Path, line: &str, held: &mut Option<std::fs::File>) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        #[cfg(unix)]
        crate::daemon::fs::secure_dir(dir)?;
        #[cfg(not(unix))]
        std::fs::create_dir_all(dir)?;
    }
    if std::fs::metadata(path).is_ok_and(|m| m.len() + line.len() as u64 > MAX) {
        let _ = std::fs::rename(path, older(path));
        // Each rotation drops what's past its time from both parts (D121).
        prune(path, Utc::now());
    }
    let f = current(held, path, || {
        let mut o = std::fs::OpenOptions::new();
        o.create(true).append(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            o.mode(0o600);
        }
        o.open(path)
    })?;
    // Opened to append, so each write lands at the end, whoever else
    // writes the file.
    let mut f: &std::fs::File = f;
    f.write_all(line.as_bytes())
}

/// The rotated part before the log at `path`.
pub fn older(path: &Path) -> PathBuf {
    let mut old = path.as_os_str().to_owned();
    old.push(".1");
    PathBuf::from(old)
}

/// Drop the lines of both parts that are older than [`KEEP_DAYS`] days at
/// `now`, or whose time can't be read (D121).
pub fn prune(path: &Path, now: DateTime<Utc>) {
    let cutoff = now - chrono::Duration::days(KEEP_DAYS);
    let _ = prune_file(&older(path), cutoff);
    let _ = prune_file(path, cutoff);
}

fn prune_file(path: &Path, cutoff: DateTime<Utc>) -> std::io::Result<()> {
    let text = match std::fs::read(path) {
        Ok(b) => String::from_utf8_lossy(&b).into_owned(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    let total = text.lines().count();
    let kept: Vec<&str> = text
        .lines()
        .filter(|l| time_of(l).is_some_and(|t| t >= cutoff))
        .collect();
    if kept.len() == total {
        return Ok(());
    }
    if kept.is_empty() {
        return std::fs::remove_file(path);
    }
    let mut body = kept.join("\n");
    body.push('\n');
    // Written beside it and moved over it, so a crash never leaves half.
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    let _ = std::fs::remove_file(&tmp);
    let mut o = std::fs::OpenOptions::new();
    o.create_new(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    let written = o.open(&tmp).and_then(|mut f| f.write_all(body.as_bytes()));
    if let Err(e) = written {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    std::fs::rename(&tmp, path)
}

/// Every line of the log at `path`, its rotated part's first.
pub fn read_all(path: &Path) -> Vec<String> {
    let read = |p: &Path| {
        std::fs::read(p)
            .map(|b| {
                String::from_utf8_lossy(&b)
                    .lines()
                    .map(str::to_string)
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default()
    };
    let mut lines = read(&older(path));
    lines.append(&mut read(path));
    lines
}

/// The last `n` lines of the log at `path` (and its rotated part before
/// it, when the current one has fewer).
pub fn tail(path: &Path, n: usize) -> Vec<String> {
    let mut lines = read_all(path);
    let skip = lines.len().saturating_sub(n);
    lines.split_off(skip)
}

/// Following the log as it grows (`telchar remote log -f`): the complete
/// lines added since the last look. A file that was replaced (rotated, or
/// rewritten by a prune) or cut is read again from its top, skipping what
/// was already shown when the last line shown is still in it.
#[derive(Debug, Default)]
pub struct Follow {
    ino: Option<u64>,
    seen: u64,
    last: Option<String>,
}

fn inode(m: &std::fs::Metadata) -> Option<u64> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Some(m.ino())
    }
    #[cfg(not(unix))]
    {
        let _ = m;
        None
    }
}

impl Follow {
    /// Start after what's in the file at `path` now, `last` being the last
    /// line already shown.
    pub fn at_end(path: &Path, last: Option<String>) -> Follow {
        let m = std::fs::metadata(path).ok();
        // Only up to its last whole line: a line being written is shown
        // whole on the next look.
        let seen = std::fs::read(path)
            .map(|b| {
                b.iter()
                    .rposition(|c| *c == b'\n')
                    .map_or(0, |i| i as u64 + 1)
            })
            .unwrap_or(0);
        Follow {
            ino: m.as_ref().and_then(inode),
            seen,
            last,
        }
    }

    /// The whole lines added since the last look.
    pub fn poll(&mut self, path: &Path) -> Vec<String> {
        use std::io::{Read, Seek};
        let Ok(mut f) = std::fs::File::open(path) else {
            return vec![];
        };
        let Ok(m) = f.metadata() else { return vec![] };
        let replaced = inode(&m) != self.ino || m.len() < self.seen;
        if replaced {
            self.ino = inode(&m);
            self.seen = 0;
        }
        if m.len() <= self.seen {
            return vec![];
        }
        let mut new = Vec::new();
        if f.seek(std::io::SeekFrom::Start(self.seen)).is_err() || f.read_to_end(&mut new).is_err()
        {
            return vec![];
        }
        let Some(end) = new.iter().rposition(|c| *c == b'\n') else {
            return vec![];
        };
        self.seen += end as u64 + 1;
        let mut lines: Vec<String> = String::from_utf8_lossy(&new[..end])
            .split('\n')
            .map(str::to_string)
            .collect();
        if replaced {
            if let Some(i) = self
                .last
                .as_ref()
                .and_then(|l| lines.iter().rposition(|x| x == l))
            {
                lines.drain(..=i);
            }
        }
        if let Some(l) = lines.last() {
            self.last = Some(l.clone());
        }
        lines
    }
}

/// A line read back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub time: DateTime<Utc>,
    pub event: String,
    pub fields: Vec<(String, String)>,
}

impl Entry {
    /// The value of field `k`, if it has one.
    pub fn get(&self, k: &str) -> Option<&str> {
        self.fields
            .iter()
            .find(|(key, _)| key == k)
            .map(|(_, v)| v.as_str())
    }

    /// The line as written, with `names` (short id to device name) added
    /// after each `id=` the way `telchar remote log` prints it:
    /// `id=1a2b3c4d5e (phone-a)`. The names are never written to the file.
    pub fn named(&self, names: &HashMap<String, String>) -> String {
        let mut s = format!(
            "{} {}",
            self.time.format("%Y-%m-%dT%H:%M:%S%.3fZ"),
            self.event
        );
        for (k, v) in &self.fields {
            s.push(' ');
            s.push_str(k);
            s.push('=');
            s.push_str(&value(v));
            if k == "id" {
                if let Some(n) = names.get(v) {
                    s.push_str(" (");
                    s.push_str(n);
                    s.push(')');
                }
            }
        }
        s
    }
}

/// The time a line starts with.
fn time_of(line: &str) -> Option<DateTime<Utc>> {
    let t = line.split(' ').next()?;
    DateTime::parse_from_rfc3339(t)
        .ok()
        .map(|t| t.with_timezone(&Utc))
}

/// Read a line back: its time, event and fields, with quoted values
/// unescaped. `None` for a line the log didn't write.
pub fn parse(line: &str) -> Option<Entry> {
    let (time, rest) = line.split_once(' ')?;
    let time = DateTime::parse_from_rfc3339(time).ok()?.with_timezone(&Utc);
    let (event, mut rest) = match rest.split_once(' ') {
        Some((e, r)) => (e, Some(r)),
        None => (rest, None),
    };
    if event.is_empty() || event.contains(['=', '"']) {
        return None;
    }
    let mut fields = vec![];
    while let Some(r) = rest {
        let (k, v) = r.split_once('=')?;
        if k.is_empty() || k.contains([' ', '"', '\\']) {
            return None;
        }
        let (val, after) = if let Some(q) = v.strip_prefix('"') {
            let mut out = String::new();
            let mut chars = q.char_indices();
            let mut end = None;
            while let Some((i, c)) = chars.next() {
                match c {
                    '"' => {
                        end = Some(i + 1);
                        break;
                    }
                    '\\' => match chars.next()?.1 {
                        'n' => out.push('\n'),
                        'r' => out.push('\r'),
                        c @ ('"' | '\\') => out.push(c),
                        _ => return None,
                    },
                    c => out.push(c),
                }
            }
            let after = &q[end?..];
            (out, after)
        } else {
            let n = v.find(' ').unwrap_or(v.len());
            if n == 0 {
                return None;
            }
            (v[..n].to_string(), &v[n..])
        };
        fields.push((k.to_string(), val));
        rest = match after {
            "" => None,
            a => Some(a.strip_prefix(' ')?),
        };
    }
    Some(Entry {
        time,
        event: event.to_string(),
        fields,
    })
}

/// What `telchar remote log` prints of `lines`: with `device` (a short
/// id, or the start of one), only that device's lines; with `since`, only
/// lines from then on; each with `names` added ([`Entry::named`]). A line
/// that can't be read is shown only when nothing filters.
pub fn shown(
    lines: &[String],
    device: Option<&str>,
    since: Option<DateTime<Utc>>,
    names: &HashMap<String, String>,
) -> Vec<String> {
    lines
        .iter()
        .filter_map(|l| match parse(l) {
            Some(e) => {
                if device.is_some_and(|d| !e.get("id").is_some_and(|v| v.starts_with(d))) {
                    return None;
                }
                if since.is_some_and(|s| e.time < s) {
                    return None;
                }
                Some(e.named(names))
            }
            None => (device.is_none() && since.is_none()).then(|| l.clone()),
        })
        .collect()
}

/// How long something lasted, as the log says it: `5m12s`, `2h3m`, `0s`.
pub fn duration(d: Duration) -> String {
    let mut s = d.as_secs();
    let mut out = String::new();
    for (unit, size) in [("d", 86_400), ("h", 3_600), ("m", 60)] {
        if s >= size {
            out.push_str(&format!("{}{unit}", s / size));
            s %= size;
        }
    }
    if s > 0 || out.is_empty() {
        out.push_str(&format!("{s}s"));
    }
    out
}

/// A path's kind: `direct` or `relay` (or the path itself when it's
/// neither).
pub fn path_kind(path: &str) -> &str {
    match path.split_once(':') {
        Some((k @ ("direct" | "relay"), _)) => k,
        _ => path,
    }
}

/// A device's last connection, as the log has it (D121).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Last {
    pub time: DateTime<Utc>,
    /// The path it ended on (or arrived on, while open).
    pub path: String,
    /// How it ended: an `end=` reason, `open`, or `refused (<why>)`.
    pub how: String,
}

/// Each short id's last `connect`, `disconnect` or `refused` line in
/// `lines`, oldest first.
pub fn last_seen(lines: &[String]) -> HashMap<String, Last> {
    let mut out = HashMap::new();
    for l in lines {
        let Some(e) = parse(l) else { continue };
        let Some(id) = e.get("id") else { continue };
        let how = match e.event.as_str() {
            "connect" => "open".to_string(),
            "disconnect" => e.get("end").unwrap_or("unknown").to_string(),
            "refused" => format!("refused ({})", e.get("why").unwrap_or("unknown")),
            _ => continue,
        };
        out.insert(
            id.to_string(),
            Last {
                time: e.time,
                path: e.get("path").unwrap_or("unknown").to_string(),
                how,
            },
        );
    }
    out
}

/// The status line for `last` (`last: 14:02, relay, idle_timeout`), its
/// time in `now`'s zone: the time alone today, else the date too.
pub fn last_text<Tz: TimeZone>(last: &Last, now: &DateTime<Tz>) -> String
where
    Tz::Offset: std::fmt::Display,
{
    let t = last.time.with_timezone(&now.timezone());
    let when = if t.date_naive() == now.date_naive() {
        t.format("%H:%M").to_string()
    } else {
        t.format("%Y-%m-%d %H:%M").to_string()
    };
    format!("last: {when}, {}, {}", path_kind(&last.path), last.how)
}

/// One connection's path, and the `path` lines it may write (D121): at
/// most [`PATH_LINES`] a minute, then one `changes=N` line at the end of
/// the minute for the rest.
#[derive(Debug)]
pub struct PathTrack {
    id: String,
    current: String,
    window: Instant,
    written: u32,
    held: u32,
}

impl PathTrack {
    /// The connection `id` (a short id) arrived on `path` at `now`.
    pub fn new(id: String, path: String, now: Instant) -> PathTrack {
        PathTrack {
            id,
            current: path,
            window: now,
            written: 0,
            held: 0,
        }
    }

    /// The path data goes on now.
    pub fn current(&self) -> &str {
        &self.current
    }

    /// The path carrying data is now `to`: a `path` line from the one
    /// before, unless it's the same or the minute's lines are used up.
    pub fn selected(&mut self, log: &Log, to: String, now: Instant) {
        if to == self.current {
            return;
        }
        self.roll(log, now);
        let from = std::mem::replace(&mut self.current, to.clone());
        if self.take() {
            log.line(
                "path",
                &[("id", self.id.clone()), ("from", from), ("to", to)],
            );
        }
    }

    /// `missed` events were lost; `selected` is the path carrying data now,
    /// when it's known.
    pub fn lagged(&mut self, log: &Log, missed: u64, selected: Option<String>, now: Instant) {
        if let Some(s) = selected {
            self.current = s;
        }
        self.roll(log, now);
        if self.take() {
            log.line(
                "path",
                &[
                    ("id", self.id.clone()),
                    ("lagged", missed.to_string()),
                    ("to", self.current.clone()),
                ],
            );
        }
    }

    /// When the held changes are due to be written: the end of the minute,
    /// when there are any.
    pub fn due(&self) -> Option<Instant> {
        (self.held > 0).then_some(self.window + MINUTE)
    }

    /// At the end of the minute, write the held count and start a new one.
    pub fn roll(&mut self, log: &Log, now: Instant) {
        if now.duration_since(self.window) >= MINUTE {
            self.flush(log);
            self.window = now;
            self.written = 0;
        }
    }

    /// Write the held count now (the connection ended).
    pub fn flush(&mut self, log: &Log) {
        if self.held > 0 {
            log.line(
                "path",
                &[
                    ("id", self.id.clone()),
                    ("changes", self.held.to_string()),
                    ("window", "60s".into()),
                ],
            );
            self.held = 0;
        }
    }

    fn take(&mut self) -> bool {
        if self.written < PATH_LINES {
            self.written += 1;
            true
        } else {
            self.held += 1;
            false
        }
    }
}

#[cfg(test)]
#[path = "gwlog_tests.rs"]
mod tests;
