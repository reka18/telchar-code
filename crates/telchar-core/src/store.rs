//! Durable sessions in SQLite: one row per session and an append-only log of
//! records (messages and compaction checkpoints). History for the model is
//! rebuilt from the log, starting at the latest checkpoint.

use anyhow::{anyhow, Context, Result};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use telchar_ai::{Message, Usage};

const SCHEMA_VERSION: i32 = 1;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Info {
    pub id: String,
    pub directory: String,
    pub title: Option<String>,
    pub agent: String,
    pub model: String,
    pub parent_id: Option<String>,
    pub created: i64,
    pub updated: i64,
    pub usage: Usage,
}

/// One entry in a session's log.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Record {
    Message {
        message: Message,
    },
    /// A summary replacing everything before `keep_from` (a record sequence number).
    Checkpoint {
        summary: String,
        keep_from: i64,
    },
    /// The provider's own compaction (see [`telchar_ai::Part::Compaction`]):
    /// `window` replaces everything before `keep_from`, and replays only on
    /// `model` (its spec without the variant), the model that made it.
    /// `sources` (#340) gives, for each message of `window` in order, the
    /// sequence number of the stored message it is a copy of (`None` for
    /// the provider's own items; empty for a window recorded before
    /// Telchar kept them): the copy has no sequence number in the history,
    /// and what was recorded about the stored message (whose words its
    /// prompt is, D113) is read for it through this. Older Telchar ignores
    /// the field.
    Native {
        window: Vec<Message>,
        model: String,
        keep_from: i64,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        sources: Vec<Option<i64>>,
    },
    /// The start of a turn's file checkpoint ([`crate::snapshot`], D111):
    /// `tree` is its start point. An older Telchar recorded a git tree
    /// here, which names no checkpoint.
    Snapshot {
        tree: String,
    },
    /// The end of a turn's checkpoint, as a point diffs compare with: no
    /// copy is saved; a file's state there is the next turn's copy, or the
    /// file now.
    TurnEnd {
        tree: String,
    },
    /// Undo: everything from `from_seq` up to this record is hidden, and the
    /// files were restored. `after` is the redo point: the files as the
    /// undo found them, in a checkpoint of the undoing session's own.
    Revert {
        from_seq: i64,
        after: String,
    },
    /// Redo of the revert at `revert_seq`.
    Redo {
        revert_seq: i64,
    },
    /// Token usage of one model step (for `telchar stats`).
    Step {
        model: String,
        usage: Usage,
    },
    /// One tool call: how long it took and whether it failed.
    Tool {
        name: String,
        ms: u64,
        error: bool,
    },
    /// The text of a file an edit, write or patch call `call` changed,
    /// before (`None`: it was new) and after (empty when a patch deleted
    /// it), so a replay can show the diff. A patch records one per file.
    /// Recorded only while both fit in [`CHANGE_MAX`].
    Change {
        call: String,
        path: PathBuf,
        old: Option<String>,
        new: String,
    },
    /// An instruction state change (see [`crate::instruction_state`]):
    /// the values that changed and the ones removed. A `baseline` starts the
    /// state over with these values (the session's first, or after an undo
    /// dropped the state); `text` is the update the model sees here as a
    /// system message, absent for a baseline and a silent update. A `fork`
    /// baseline keeps the updates the fork copied in view.
    Instructions {
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        changed: BTreeMap<String, serde_json::Value>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        removed: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        text: Option<String>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        baseline: bool,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        fork: bool,
    },
    /// Metadata a plugin's prompt hook kept with the message at `seq`,
    /// for later context hooks; never sent to the model.
    Metadata {
        seq: i64,
        metadata: serde_json::Value,
    },
    /// The prompt exactly as the user typed it, for the message at `seq`,
    /// when that message's text differs (a skill, a command's template or
    /// a mentioned file joined in). Shown to phones (remote access); never
    /// sent to the model.
    Typed {
        seq: i64,
        text: String,
    },
    /// Whose words the prompt in the message at `seq` is (D113): `mark`
    /// `user` for the user's own, `bus` for a bus or tailbus frame (whose
    /// header says whose), with the words themselves. Auto mode's
    /// classifier reads only these of a conversation opened again: a
    /// command's expansion, a plugin's continuation or a skill's text has
    /// none and counts as nobody's. Never sent to the model.
    Said {
        seq: i64,
        mark: String,
        text: String,
    },
    /// Context imported from another session (see
    /// `docs/design/context-import.md` and [`crate::context`]): `text` is
    /// exactly what the model sees, as one user-role message at this place
    /// in the log, wrapper included. A checkpoint after it replaces it, as
    /// it replaces messages; undo removes it as it removes a message. Older
    /// Telchar reads it as [`Record::Unknown`] and leaves it out.
    Import {
        /// The context store's id (`telchar`, `claude-code`, …).
        store: String,
        /// The session's id in that store.
        session: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        /// The folder the session recorded.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        folder: Option<String>,
        /// When the source session was last updated (ms).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        source_updated: Option<i64>,
        /// `summary`, `last` or `full`.
        mode: String,
        /// Turns used, of the session's total.
        turns: (u32, u32),
        /// How many secrets were redacted.
        redacted: u32,
        /// The model that wrote a summary.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<String>,
        text: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        media: Vec<telchar_ai::Media>,
    },
    /// The todo list a `todowrite` call applied (#379), as the panels got
    /// it (after the plugins' hooks and the input's repair), kept with the
    /// message at `seq` that holds the call's result and written in the
    /// same transaction. The session's list is the latest visible one
    /// ([`crate::tool::todo::current`]): a compaction leaves it, an undo
    /// hides it with its turn, a fork copies it with its message. Telchar
    /// 1.0 reads it as [`Record::Unknown`] and leaves it out. The items
    /// are kept as JSON and read as [`crate::tool::todo::Todo`]s only when
    /// the list is used, so one this Telchar can't read (a status or a
    /// field from a newer one) never makes the log unreadable: that list
    /// is passed over ([`crate::tool::todo::stored`]).
    Todos {
        seq: i64,
        todos: Vec<serde_json::Value>,
    },
    /// A record kind from a newer Telchar; ignored.
    #[serde(other)]
    Unknown,
}

/// A message's text as stored: its text parts, joined by blank lines,
/// without the engine's own (a mentioned skill's content, which views
/// leave out too).
pub fn stored_text(m: &Message) -> String {
    m.parts
        .iter()
        .filter_map(|p| match p {
            telchar_ai::Part::Text(t) if !crate::runner::is_engine_text(t) => Some(t.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// The most text (before and after together) a [`Record::Change`] keeps.
pub const CHANGE_MAX: usize = 256 * 1024;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    pub seq: i64,
    pub created: i64,
    pub record: Record,
}

/// A whole session, for export and import.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Export {
    pub info: Info,
    pub entries: Vec<Entry>,
}

pub struct Store {
    conn: std::sync::Mutex<Connection>,
    /// Whether records keep their media in the blob store (see
    /// [`crate::blob`]); on unless `media.blob` is false.
    media_blob: std::sync::atomic::AtomicBool,
}

/// Session meta key: when the session was archived (ms).
pub const ARCHIVED_META: &str = "archived";

/// Session meta keys of its read state (OpenCode's `time.idle`,
/// `time.viewed` and `outcome`): when its last turn ended (ms), the idle
/// time a viewer last saw, and how that turn ended.
pub const IDLE_META: &str = "idle";
pub const VIEWED_META: &str = "viewed";
pub const OUTCOME_META: &str = "outcome";

/// Session meta key: the session's own permission rules (JSON), which a
/// child starts with and a fork copies (see [`Store::set_permissions`]).
pub const PERMISSIONS_META: &str = "permissions";

/// How a session's last turn ended, and whether anyone has seen it since
/// (see [`Store::view`]).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct ReadState {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub idle: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub viewed: Option<i64>,
    /// `succeeded`, `failed` or `interrupted`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub outcome: Option<String>,
}

impl ReadState {
    /// A finished turn nobody has seen.
    pub fn unread(&self) -> bool {
        self.idle.is_some_and(|i| self.viewed.is_none_or(|v| i > v))
    }
}

/// No such session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotFound {
    pub session: String,
}

impl std::fmt::Display for NotFound {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "no session {}", self.session)
    }
}

impl std::error::Error for NotFound {}

impl std::fmt::Debug for Store {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Store")
    }
}

/// Whether `title` contains `search` (OpenCode's session title search):
/// case-insensitive beyond ASCII, with SQL `LIKE` wildcards (`%` any run,
/// `_` any one character); everything else, `*` and `?` included, is
/// literal.
pub fn title_matches(title: &str, search: &str) -> bool {
    let fold = |s: &str| -> Vec<char> { s.chars().flat_map(char::to_lowercase).collect() };
    let (t, p) = (fold(title), fold(search));
    // `%search%`, matched with one row of the usual wildcard table.
    let mut pat = vec!['%'];
    pat.extend(p);
    pat.push('%');
    let mut row = vec![false; t.len() + 1];
    row[0] = true;
    for c in &pat {
        let mut next = vec![false; t.len() + 1];
        match c {
            '%' => {
                let mut any = false;
                for i in 0..=t.len() {
                    any |= row[i];
                    next[i] = any;
                }
            }
            _ => {
                for i in 1..=t.len() {
                    next[i] = row[i - 1] && (*c == '_' || t[i - 1] == *c);
                }
            }
        }
        row = next;
    }
    row[t.len()]
}

pub fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// `$TELCHAR_DB`, else `<data dir>/telchar.db`.
pub fn default_path() -> PathBuf {
    location().path
}

/// Where the session database is, and what chose it.
#[derive(Debug, Clone, PartialEq)]
pub struct Location {
    pub path: PathBuf,
    /// `$TELCHAR_DB` named it (a bridge run's database is wherever its
    /// bridge points this), rather than the data folder.
    pub from_env: bool,
}

/// `$TELCHAR_DB` when it's set and not empty (as an empty `XDG_*`
/// variable means its default), else `telchar.db` in the data folder
/// (`$XDG_DATA_HOME/telchar`, else `~/.local/share/telchar`).
pub fn location() -> Location {
    location_from(std::env::var_os("TELCHAR_DB"), || {
        crate::paths::data_dir().join("telchar.db")
    })
}

fn location_from(var: Option<std::ffi::OsString>, data: impl FnOnce() -> PathBuf) -> Location {
    match var.filter(|v| !v.is_empty()) {
        Some(v) => Location {
            path: PathBuf::from(v),
            from_env: true,
        },
        None => Location {
            path: data(),
            from_env: false,
        },
    }
}

/// How long [`checkpoint`] waits for other connections at most, per lock.
pub const CHECKPOINT_WAIT: std::time::Duration = std::time::Duration::from_millis(500);

/// Copy the database's write-ahead log into the file and empty it, so the
/// file alone holds every session: a copy of `telchar.db` needs no
/// `-wal` beside it. Best effort and bounded: it waits at most `wait` for
/// another connection's lock, and a database that's missing, busy or not
/// in WAL mode is left as it is (whatever the log holds stays valid).
/// True when the log was emptied. It never creates the database.
pub fn checkpoint(path: &Path, wait: std::time::Duration) -> bool {
    use rusqlite::OpenFlags;
    let Ok(conn) = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    ) else {
        return false;
    };
    if conn.busy_timeout(wait).is_err() {
        return false;
    }
    // (busy, log frames, frames checkpointed): busy is 1 when a reader or
    // writer kept it from finishing, with as much copied as could be.
    let row = |mode: &str| {
        conn.query_row(&format!("PRAGMA wal_checkpoint({mode})"), [], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?))
        })
    };
    match row("TRUNCATE") {
        // Not in WAL mode (-1 frames): there's no log to empty.
        Ok((0, log)) => log <= 0,
        _ => {
            // Copy what no reader still needs, without waiting.
            let _ = row("PASSIVE");
            false
        }
    }
}

/// The text the model sees for a checkpoint.
pub fn checkpoint_text(summary: &str) -> String {
    format!(
        "<conversation-checkpoint>\n<summary>\n{}\n</summary>\n</conversation-checkpoint>",
        summary.trim()
    )
}

/// Switch to write-ahead logging. SQLite answers "database is locked" at
/// once, without waiting out the busy timeout, when another connection
/// holds the new database while the mode changes (the UI and its automation
/// scheduler open it together on first run), so retry for a while.
fn wal(conn: &Connection) -> rusqlite::Result<()> {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        match conn.execute_batch("PRAGMA journal_mode=WAL;") {
            Err(rusqlite::Error::SqliteFailure(e, _))
                if matches!(
                    e.code,
                    rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked
                ) && std::time::Instant::now() < deadline =>
            {
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            r => return r,
        }
    }
}

const LEASE_TABLE: &str = "CREATE TABLE IF NOT EXISTS session_lease (
    session_id TEXT PRIMARY KEY, holder TEXT NOT NULL, expires INTEGER NOT NULL);";

/// Values a front end keeps with a session (such as the directories an
/// editor granted it), by key.
const META_TABLE: &str = "CREATE TABLE IF NOT EXISTS session_meta (
    session_id TEXT NOT NULL, key TEXT NOT NULL, value TEXT NOT NULL,
    PRIMARY KEY (session_id, key));";

/// Context entries a host attached to a session (OpenCode's instruction
/// entries); a removed one stays until its removal is announced.
const CONTEXT_TABLE: &str = "CREATE TABLE IF NOT EXISTS session_context (
    session_id TEXT NOT NULL, key TEXT NOT NULL, value TEXT, removed INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (session_id, key));";

/// Claude Code's background agents running now, recorded by the process
/// holding each session (D109) so `telchar session list` can say so: each
/// row with its holder's pid and start time, so a row a crashed holder
/// left is told apart (and cleared when read).
const AGENTS_TABLE: &str = "CREATE TABLE IF NOT EXISTS session_agents (
    session_id TEXT NOT NULL, task_id TEXT NOT NULL, description TEXT NOT NULL,
    started INTEGER NOT NULL, pid INTEGER NOT NULL, pid_start INTEGER NOT NULL,
    PRIMARY KEY (session_id, task_id));";

/// The most background agents recorded per session: past it the newest
/// are left out (the count stays right up to it).
pub const MAX_AGENT_ROWS: usize = 256;

/// The process holding a session, as its background agents' rows name it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Holder {
    pub pid: u32,
    /// When it started (a platform clock; 0 when unknown), so a reused pid
    /// is not taken for it.
    pub start: i64,
}

/// One of Claude Code's background agents a process recorded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentRow {
    pub session_id: String,
    pub task_id: String,
    pub description: String,
    /// When it started, in ms since the epoch.
    pub started: i64,
    pub holder: Holder,
}

/// Whether the database has table `name`.
fn has_table(conn: &Connection, name: &str) -> rusqlite::Result<bool> {
    conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1)",
        [name],
        |r| r.get(0),
    )
}

/// A context entry's value is larger than [`crate::instruction_state::MAX_ENTRY_BYTES`].
#[derive(Debug)]
pub struct ValueTooLarge {
    pub actual: usize,
    pub max: usize,
}

impl std::fmt::Display for ValueTooLarge {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "Instruction entry value is {} bytes; the limit is {} bytes",
            self.actual, self.max
        )
    }
}

impl std::error::Error for ValueTooLarge {}

/// The busy timeout every connection to the database starts with: how
/// long a statement waits for another connection's lock before it fails.
const BUSY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

/// How long one try of a retried write ([`Store::write_within`]) waits for
/// another connection's lock. Between tries the store is let go of, so the
/// rest of this process (its reads, which never wait in WAL mode) isn't
/// held up behind a write that waits.
const TRY_WAIT: std::time::Duration = std::time::Duration::from_millis(100);

/// How long a write a person waits on (a delete, a rename, an archive, a
/// switch of model; from the TUI, `telchar serve` or the phone) waits for
/// another connection at most before it fails with "database is locked".
/// Every write transaction in Telchar lasts milliseconds, and a checkpoint
/// blocks writers for at most [`CHECKPOINT_WAIT`], so this is many times
/// what a busy database ever needs; and short enough that a request or a
/// key press that can't go through says so while the user still waits for
/// it, rather than after half a minute.
pub const USER_WRITE_WAIT: std::time::Duration = std::time::Duration::from_secs(10);

/// How long a write nobody waits on (a turn's records, a turn lease, an
/// automation's admission) waits for another connection at most: losing
/// it costs more than waiting.
pub const BACKGROUND_WRITE_WAIT: std::time::Duration = std::time::Duration::from_secs(30);

/// Whether `e` is SQLite's "database is locked" from another connection
/// holding a lock (`SQLITE_BUSY`), which goes away when it lets go. Not
/// `SQLITE_LOCKED`: without a shared cache (Telchar never uses one) that is
/// a conflict within one connection, which waiting never clears.
fn is_busy(e: &rusqlite::Error) -> bool {
    matches!(e, rusqlite::Error::SqliteFailure(e, _) if e.code == rusqlite::ErrorCode::DatabaseBusy)
}

/// Call `f` until it doesn't fail with a busy database ([`is_busy`]) or
/// `deadline` passes, a little apart; any other error is returned at
/// once. `f` ends its transaction before it returns an error (a dropped
/// [`rusqlite::Transaction`] rolls back), so no lock is held while this
/// sleeps between tries.
fn retry_busy_until<T>(
    deadline: std::time::Instant,
    mut f: impl FnMut() -> rusqlite::Result<T>,
) -> Result<T> {
    loop {
        match f() {
            Err(e) if is_busy(&e) && std::time::Instant::now() < deadline => {
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            r => return Ok(r?),
        }
    }
}

/// Run `f` in a transaction that takes the write lock first (`BEGIN
/// IMMEDIATE`), so the busy timeout applies to it.
fn immediate<T>(
    conn: &mut Connection,
    f: &mut impl FnMut(&Connection) -> rusqlite::Result<T>,
) -> rusqlite::Result<T> {
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let r = f(&tx)?;
    tx.commit()?;
    Ok(r)
}

/// A session is running a turn in another process (or another session
/// object), and the caller asked not to wait.
#[derive(Debug)]
pub struct Busy {
    pub session: String,
}

impl std::fmt::Display for Busy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "session {} is busy running another turn", self.session)
    }
}

impl std::error::Error for Busy {}

/// How long a turn lease lasts without renewal, and how often it is renewed.
pub const TURN_LEASE_MS: i64 = 30_000;
const TURN_RENEW: std::time::Duration = std::time::Duration::from_secs(10);

/// The turn lease on one session, held while a turn runs. It is renewed in
/// the background and released when dropped (also when the turn's future
/// is cancelled).
pub struct TurnLease {
    store: std::sync::Arc<Store>,
    id: String,
    holder: String,
    renew: tokio::task::JoinHandle<()>,
}

impl TurnLease {
    /// Take the lease on session `id` in the database at `path`. When
    /// another holder has it: with `wait`, call `waiting` once and poll
    /// until it is free; without, fail with [`Busy`].
    pub async fn acquire(
        path: &Path,
        id: &str,
        holder: &str,
        wait: bool,
        waiting: impl FnOnce(),
    ) -> Result<TurnLease> {
        let store = std::sync::Arc::new(Store::open(path)?);
        let mut waiting = Some(waiting);
        loop {
            let taken = {
                let st = store.clone();
                let (sid, who) = (id.to_string(), holder.to_string());
                let job = tokio::task::spawn_blocking(move || {
                    st.lease_session(&sid, &who, TURN_LEASE_MS)
                });
                // A turn cancelled while this runs drops the wait, not the
                // job: the lease it then takes would have no holder left to
                // release it, and the session's next turn would wait out
                // its expiry. Release it once the job is done.
                let mut guard = InFlight {
                    job: Some(job),
                    store: store.clone(),
                    id: id.to_string(),
                    holder: holder.to_string(),
                };
                let r = guard.job.as_mut().expect("just set").await;
                guard.job = None;
                r??
            };
            if taken {
                break;
            }
            if !wait {
                return Err(Busy {
                    session: id.to_string(),
                }
                .into());
            }
            if let Some(w) = waiting.take() {
                w();
            }
            tokio::time::sleep(std::time::Duration::from_millis(250)).await;
        }
        let renew = {
            let st = store.clone();
            let (id, holder) = (id.to_string(), holder.to_string());
            tokio::spawn(async move {
                loop {
                    tokio::time::sleep(TURN_RENEW).await;
                    let (st, id, holder) = (st.clone(), id.clone(), holder.clone());
                    let _ = tokio::task::spawn_blocking(move || {
                        st.lease_session(&id, &holder, TURN_LEASE_MS)
                    })
                    .await;
                }
            })
        };
        Ok(TurnLease {
            store,
            id: id.to_string(),
            holder: holder.to_string(),
            renew,
        })
    }
}

/// A lease being taken; see [`TurnLease::acquire`].
struct InFlight {
    job: Option<tokio::task::JoinHandle<Result<bool>>>,
    store: std::sync::Arc<Store>,
    id: String,
    holder: String,
}

impl Drop for InFlight {
    fn drop(&mut self) {
        let Some(job) = self.job.take() else { return };
        let (store, id, holder) = (self.store.clone(), self.id.clone(), self.holder.clone());
        if let Ok(rt) = tokio::runtime::Handle::try_current() {
            rt.spawn(async move {
                if let Ok(Ok(true)) = job.await {
                    let _ =
                        tokio::task::spawn_blocking(move || store.release_session(&id, &holder))
                            .await;
                }
            });
        }
    }
}

impl Drop for TurnLease {
    fn drop(&mut self) {
        self.renew.abort();
        // Dropped on a runtime's thread or a UI's: one short try here, and
        // while another connection holds the database, the release waits
        // its turn in the background. Failing that, the lease only lasts
        // until it expires.
        if self
            .store
            .release_session_within(&self.id, &self.holder, TRY_WAIT)
            .is_ok()
        {
            return;
        }
        if let Ok(rt) = tokio::runtime::Handle::try_current() {
            let (store, id, holder) = (self.store.clone(), self.id.clone(), self.holder.clone());
            rt.spawn_blocking(move || {
                store.release_session_within(&id, &holder, BACKGROUND_WRITE_WAIT)
            });
        }
    }
}

impl Store {
    /// [`Store::open`], only when something is already at `path`: `None`
    /// when nothing is, so a command that only reads sessions never
    /// creates the database (and its folder). An existing database is
    /// opened as [`Store::open`] opens it.
    pub fn open_existing(path: &Path) -> Result<Option<Store>> {
        // This follows a symlink: a dangling one is nothing there, and
        // opening it would create its target. A path that can't be looked
        // at (a folder without access, a name too long) is an error, not
        // "nothing there".
        if !path
            .try_exists()
            .with_context(|| format!("looking for {}", path.display()))?
        {
            return Ok(None);
        }
        Self::open(path).map(Some)
    }

    /// Open (or create) the database at `path`. Sessions hold code and
    /// possibly secrets, so the file is owner-only (0600) — an existing one
    /// that others can read is tightened — and so is the data directory
    /// when the database lives there.
    pub fn open(path: &Path) -> Result<Store> {
        crate::paths::ensure_parent(path)
            .with_context(|| format!("creating {}", path.parent().unwrap_or(path).display()))?;
        if !path.exists() {
            crate::paths::creating_database();
            // Never truncating: another process may have created and
            // written the database since `exists` said nothing was there.
            let _ = crate::paths::create_private_new(path);
        }
        let conn = Connection::open(path).with_context(|| format!("opening {}", path.display()))?;
        let store = Self::init(conn)?;
        let name = path.as_os_str().to_owned();
        for suffix in ["", "-wal", "-shm", "-journal"] {
            let mut p = name.clone();
            p.push(suffix);
            crate::paths::tighten(Path::new(&p))
                .with_context(|| format!("restricting {}", Path::new(&p).display()))?;
        }
        Ok(store)
    }

    /// Run `f` with the connection (for other tables kept in the same database).
    pub fn with_conn<T>(&self, f: impl FnOnce(&Connection) -> Result<T>) -> Result<T> {
        let conn = self.conn.lock().unwrap();
        f(&conn)
    }

    /// Run `f` in a write transaction that takes the write lock first
    /// (`BEGIN IMMEDIATE`), tried again while another connection (another
    /// process, an automation runner, a stopped turn's lease work) holds
    /// it, for [`USER_WRITE_WAIT`] at most; `f` may run more than once.
    /// Every write a user can make goes through here, so it waits its turn
    /// rather than failing with "database is locked" at once (#386).
    pub(crate) fn write<T>(&self, f: impl FnMut(&Connection) -> rusqlite::Result<T>) -> Result<T> {
        self.write_within(USER_WRITE_WAIT, f)
    }

    /// [`Store::write`], waiting `within` at most. Each try waits
    /// [`TRY_WAIT`] at most for the lock, holding the store; between tries
    /// the store is free for the rest of the process.
    pub(crate) fn write_within<T>(
        &self,
        within: std::time::Duration,
        mut f: impl FnMut(&Connection) -> rusqlite::Result<T>,
    ) -> Result<T> {
        let deadline = std::time::Instant::now() + within;
        retry_busy_until(deadline, || {
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            let mut conn = self.conn.lock().unwrap();
            conn.busy_timeout(left.min(TRY_WAIT))?;
            let r = immediate(&mut conn, &mut f);
            let restored = conn.busy_timeout(BUSY_TIMEOUT);
            let r = r?;
            restored?;
            Ok(r)
        })
    }

    /// The database file, or `None` for an in-memory store.
    pub fn path(&self) -> Option<PathBuf> {
        self.conn
            .lock()
            .unwrap()
            .path()
            .filter(|p| !p.is_empty())
            .map(PathBuf::from)
    }

    pub fn memory() -> Result<Store> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(conn: Connection) -> Result<Store> {
        // The busy timeout comes first so a second process opening a new
        // database waits for the first instead of failing.
        conn.busy_timeout(BUSY_TIMEOUT)?;
        wal(&conn)?;
        conn.execute_batch("PRAGMA foreign_keys=ON;")?;
        let version: i32 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        if version > SCHEMA_VERSION {
            return Err(anyhow!("database schema {version} is newer than this telchar understands ({SCHEMA_VERSION}); upgrade telchar"));
        }
        if version < 1 {
            // IF NOT EXISTS: two connections (`serve`'s scheduler and its
            // first request) can both find a new database at version 0.
            conn.execute_batch(
                "CREATE TABLE IF NOT EXISTS session (
                    id TEXT PRIMARY KEY,
                    directory TEXT NOT NULL,
                    title TEXT,
                    agent TEXT NOT NULL,
                    model TEXT NOT NULL,
                    parent_id TEXT,
                    created INTEGER NOT NULL,
                    updated INTEGER NOT NULL,
                    usage TEXT NOT NULL DEFAULT '{}'
                );
                CREATE INDEX IF NOT EXISTS session_directory ON session(directory, updated);
                CREATE TABLE IF NOT EXISTS record (
                    session_id TEXT NOT NULL REFERENCES session(id) ON DELETE CASCADE,
                    seq INTEGER NOT NULL,
                    created INTEGER NOT NULL,
                    body TEXT NOT NULL,
                    PRIMARY KEY (session_id, seq)
                );
                PRAGMA user_version = 1;",
            )?;
        }
        conn.execute_batch(crate::blob::TABLES)?;
        Ok(Store {
            conn: std::sync::Mutex::new(conn),
            media_blob: std::sync::atomic::AtomicBool::new(true),
        })
    }

    pub fn create(&self, info: &Info) -> Result<()> {
        let usage = serde_json::to_string(&info.usage)?;
        self.write(|c| {
            c.execute(
                "INSERT INTO session (id, directory, title, agent, model, parent_id, created, updated, usage) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                params![info.id, info.directory, info.title, info.agent, info.model, info.parent_id, info.created, info.updated, usage],
            )?;
            Ok(())
        })
    }

    fn row(r: &rusqlite::Row) -> rusqlite::Result<Info> {
        let usage: String = r.get(8)?;
        Ok(Info {
            id: r.get(0)?,
            directory: r.get(1)?,
            title: r.get(2)?,
            agent: r.get(3)?,
            model: r.get(4)?,
            parent_id: r.get(5)?,
            created: r.get(6)?,
            updated: r.get(7)?,
            usage: serde_json::from_str(&usage).unwrap_or_default(),
        })
    }

    const COLUMNS: &'static str =
        "id, directory, title, agent, model, parent_id, created, updated, usage";

    pub fn get(&self, id: &str) -> Result<Option<Info>> {
        let conn = self.conn.lock().unwrap();
        Ok(conn
            .query_row(
                &format!("SELECT {} FROM session WHERE id = ?1", Self::COLUMNS),
                [id],
                Self::row,
            )
            .optional()?)
    }

    /// Sessions, newest first; only top-level ones unless `children`.
    pub fn list(&self, directory: Option<&str>, children: bool) -> Result<Vec<Info>> {
        let conn = self.conn.lock().unwrap();
        let mut sql = format!("SELECT {} FROM session WHERE 1=1", Self::COLUMNS);
        if directory.is_some() {
            sql.push_str(" AND directory = ?1");
        }
        if !children {
            sql.push_str(" AND parent_id IS NULL");
        }
        sql.push_str(" ORDER BY updated DESC");
        let mut stmt = conn.prepare(&sql)?;
        let rows = match directory {
            Some(d) => stmt
                .query_map([d], Self::row)?
                .collect::<rusqlite::Result<Vec<_>>>()?,
            None => stmt
                .query_map([], Self::row)?
                .collect::<rusqlite::Result<Vec<_>>>()?,
        };
        Ok(rows)
    }

    /// The most recently updated top-level session in `directory` that is
    /// not archived.
    /// The most recently updated top-level session that
    /// [`Store::set_meta`] kept `value` with under `key`, such as the
    /// session a headless agent last ran as (D91).
    pub fn latest_with_meta(&self, key: &str, value: &str) -> Result<Option<String>> {
        let conn = self.conn.lock().unwrap();
        if !has_table(&conn, "session_meta")? {
            return Ok(None);
        }
        Ok(conn
            .query_row(
                "SELECT s.id FROM session s JOIN session_meta m ON m.session_id = s.id
                 WHERE m.key = ?1 AND m.value = ?2 AND s.parent_id IS NULL
                 ORDER BY s.updated DESC LIMIT 1",
                params![key, value],
                |r| r.get(0),
            )
            .optional()?)
    }

    /// The most recently updated top-level session with every `key =
    /// value` of `with` kept ([`Store::set_meta`]) and none of the keys in
    /// `without` (a headless agent's sessions per repository, D110).
    pub fn latest_matching(
        &self,
        with: &[(&str, &str)],
        without: &[&str],
    ) -> Result<Option<String>> {
        self.latest_matching_except(with, without, &[])
    }

    /// [`Store::latest_matching`], passing over the sessions in `except`
    /// (a headless agent's sessions in use by its running requests, D110
    /// stage 3).
    pub fn latest_matching_except(
        &self,
        with: &[(&str, &str)],
        without: &[&str],
        except: &[String],
    ) -> Result<Option<String>> {
        let conn = self.conn.lock().unwrap();
        if !has_table(&conn, "session_meta")? {
            return Ok(None);
        }
        let mut sql = String::from("SELECT s.id FROM session s WHERE s.parent_id IS NULL");
        let mut args: Vec<&str> = Vec::new();
        for (k, v) in with {
            args.push(k);
            args.push(v);
            sql.push_str(&format!(
                " AND EXISTS (SELECT 1 FROM session_meta m WHERE m.session_id = s.id AND m.key = ?{} AND m.value = ?{})",
                args.len() - 1,
                args.len()
            ));
        }
        for k in without {
            args.push(k);
            sql.push_str(&format!(
                " AND NOT EXISTS (SELECT 1 FROM session_meta m WHERE m.session_id = s.id AND m.key = ?{})",
                args.len()
            ));
        }
        for id in except {
            args.push(id);
            sql.push_str(&format!(" AND s.id <> ?{}", args.len()));
        }
        sql.push_str(" ORDER BY s.updated DESC LIMIT 1");
        Ok(conn
            .query_row(&sql, rusqlite::params_from_iter(args), |r| r.get(0))
            .optional()?)
    }

    /// A session (stored or not) that has `key = value` kept, if any.
    pub fn meta_owner(&self, key: &str, value: &str) -> Result<Option<String>> {
        let conn = self.conn.lock().unwrap();
        if !has_table(&conn, "session_meta")? {
            return Ok(None);
        }
        Ok(conn
            .query_row(
                "SELECT session_id FROM session_meta WHERE key = ?1 AND value = ?2 LIMIT 1",
                params![key, value],
                |r| r.get(0),
            )
            .optional()?)
    }

    pub fn latest(&self, directory: &str) -> Result<Option<Info>> {
        Ok(self
            .list_archived(Some(directory), false, Some(false))?
            .into_iter()
            .next())
    }

    pub fn append(&self, id: &str, record: &Record) -> Result<i64> {
        self.append_at(id, record, now())
    }

    /// Append with an explicit time (milliseconds), e.g. when importing.
    ///
    /// The next sequence number is read and the record written in one
    /// `BEGIN IMMEDIATE` transaction, so two connections (a UI and an
    /// automation in another process) appending to the same session cannot
    /// pick the same number.
    ///
    /// With the blob store on, the record's inline media is stored once as
    /// blobs and the record keeps references (see [`crate::blob`]); a
    /// message also ends any undone turn's chance of a redo, so the blobs
    /// only those turns named are let go.
    pub fn append_at(&self, id: &str, record: &Record, t: i64) -> Result<i64> {
        let blobs = self.media_blob();
        self.write_within(BACKGROUND_WRITE_WAIT, |tx| {
            insert_record(tx, id, record, t, blobs)
        })
    }

    /// Append `record` and what is kept with it (`kept`, given its
    /// sequence number) in one transaction, so a reader never sees one
    /// without the other. Returns both sequence numbers.
    pub fn append_kept(
        &self,
        id: &str,
        record: &Record,
        kept: impl Fn(i64) -> Record,
    ) -> Result<(i64, i64)> {
        let blobs = self.media_blob();
        self.write_within(BACKGROUND_WRITE_WAIT, |tx| {
            let t = now();
            let seq = insert_record(tx, id, record, t, blobs)?;
            let with = insert_record(tx, id, &kept(seq), t, blobs)?;
            Ok((seq, with))
        })
    }

    /// Hand a prompt to session `id` durably, as one transaction: `commit`
    /// runs first (an automation's compare-and-set on its own tables; when
    /// it returns false nothing is written), then the session row `info` is
    /// added unless it exists, then the user message `message`, tagged
    /// `key` in a [`Record::Metadata`] after it, unless a message with that
    /// tag is already there (insert-if-absent). Returns the message's
    /// sequence number, or `None` when `commit` declined.
    pub fn admit(
        &self,
        info: Option<&Info>,
        id: &str,
        message: &Message,
        key: &str,
        metadata: serde_json::Value,
        commit: impl Fn(&Connection) -> Result<bool>,
    ) -> Result<Option<i64>> {
        let blobs = self.media_blob();
        let record = Record::Message {
            message: message.clone(),
        };
        self.write_within(BACKGROUND_WRITE_WAIT, |tx| {
            if !commit(tx).map_err(sql_err)? {
                return Ok(None);
            }
            if let Some(info) = info {
                tx.execute(
                    "INSERT OR IGNORE INTO session (id, directory, title, agent, model, parent_id, created, updated, usage) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                    params![info.id, info.directory, info.title, info.agent, info.model, info.parent_id, info.created, info.updated, serde_json::to_string(&info.usage).map_err(|e| sql_err(e.into()))?],
                )?;
            }
            let seq = match tagged(tx, id, key)? {
                Some(seq) => seq,
                None => {
                    let t = now();
                    let seq = insert_record(tx, id, &record, t, blobs)?;
                    let mut meta = metadata.clone();
                    meta["automation"]["message"] = serde_json::Value::String(key.to_string());
                    insert_record(
                        tx,
                        id,
                        &Record::Metadata {
                            seq,
                            metadata: meta,
                        },
                        t,
                        blobs,
                    )?;
                    seq
                }
            };
            Ok(Some(seq))
        })
    }

    /// The sequence number of the message a [`Store::admit`] tagged `key`
    /// in session `id`.
    pub fn tagged_message(&self, id: &str, key: &str) -> Result<Option<i64>> {
        let conn = self.conn.lock().unwrap();
        Ok(tagged(&conn, id, key)?)
    }

    /// Whether session `id` has an answer after the message at `seq`: its
    /// latest message from then on is the model's, with no tool calls
    /// left to run.
    pub fn replied_after(&self, id: &str, seq: i64) -> Result<bool> {
        let after: Vec<Message> = self
            .entries(id)?
            .into_iter()
            .filter(|e| e.seq >= seq)
            .filter_map(|e| match e.record {
                Record::Message { message } => Some(message),
                _ => None,
            })
            .collect();
        Ok(after.len() > 1 && !awaits_reply(&after))
    }

    /// Whether new records keep their media in the blob store.
    pub fn media_blob(&self) -> bool {
        self.media_blob.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Store new records' media as blobs (`true`, the default) or inline
    /// (config `media.blob: false`). Records already written read either way.
    pub fn set_media_blob(&self, on: bool) {
        self.media_blob
            .store(on, std::sync::atomic::Ordering::Relaxed);
    }

    /// Keep `bytes` as a blob `owner` references (a job's result), and
    /// return its hash; `None` past [`crate::blob::MAX_BYTES`].
    pub fn put_blob(&self, owner: &str, bytes: &[u8], mime: &str) -> Result<Option<String>> {
        self.write(|c| {
            let Some(h) = crate::blob::put(c, bytes, mime).map_err(sql_err)? else {
                return Ok(None);
            };
            crate::blob::record_refs(c, owner, 0, &[h.clone()].into()).map_err(sql_err)?;
            Ok(Some(h))
        })
    }

    /// A blob's type and bytes, if it is still kept.
    pub fn blob(&self, hash: &str) -> Result<Option<(String, Vec<u8>)>> {
        let conn = self.conn.lock().unwrap();
        crate::blob::get(&conn, hash)
    }

    /// Drop every reference `owner` holds, and the blobs nothing else names.
    pub fn release_blobs(&self, owner: &str) -> Result<()> {
        self.write(|c| crate::blob::release(c, owner, None).map_err(sql_err))
    }

    /// Move session `id`'s inline media (records written inline, before the
    /// blob store or with it off) into blobs, whatever `media.blob` says:
    /// an offline backfill. Returns how many records were rewritten.
    pub fn migrate_media(&self, id: &str) -> Result<usize> {
        self.write_within(BACKGROUND_WRITE_WAIT, |tx| {
            let rows: Vec<(i64, String)> = {
                let mut stmt = tx.prepare(
                    "SELECT seq, body FROM record WHERE session_id = ?1 AND body LIKE '%\"base64\"%' ORDER BY seq",
                )?;
                let rows = stmt.query_map([id], |r| Ok((r.get(0)?, r.get(1)?)))?;
                rows.collect::<rusqlite::Result<_>>()?
            };
            let mut moved = 0;
            for (seq, body) in rows {
                let Ok(mut record) = serde_json::from_str::<Record>(&body) else {
                    continue;
                };
                if !crate::blob::has_inline(&record) {
                    continue;
                }
                let hashes = crate::blob::externalize(tx, &mut record).map_err(sql_err)?;
                let stored = serde_json::to_string(&record).map_err(|e| sql_err(e.into()))?;
                if stored == body {
                    continue;
                }
                tx.execute(
                    "UPDATE record SET body = ?3 WHERE session_id = ?1 AND seq = ?2",
                    params![id, seq, stored],
                )?;
                crate::blob::record_refs(tx, id, seq, &hashes).map_err(sql_err)?;
                moved += 1;
            }
            Ok(moved)
        })
    }

    /// The seq of session `id`'s newest record, at or below `upto`, that
    /// changed its history other than by appending: a compaction (a
    /// checkpoint or a provider's own), an undo or a redo. 0 with none.
    /// Records are only ever appended, so it changes exactly when such a
    /// record is added.
    pub fn history_changed_seq(&self, id: &str, upto: i64) -> Result<i64> {
        let conn = self.conn.lock().unwrap();
        Ok(conn.query_row(
            "SELECT COALESCE(MAX(seq), 0) FROM record WHERE session_id = ?1 AND seq <= ?2
             AND json_extract(body, '$.kind') IN ('checkpoint', 'native', 'revert', 'redo')",
            params![id, upto],
            |r| r.get(0),
        )?)
    }

    /// The newest record's sequence number in a session (0 if none).
    pub fn last_seq(&self, id: &str) -> Result<i64> {
        let conn = self.conn.lock().unwrap();
        Ok(conn.query_row(
            "SELECT COALESCE(MAX(seq), 0) FROM record WHERE session_id = ?1",
            [id],
            |r| r.get(0),
        )?)
    }

    /// Take or renew the turn lease on a session for `ttl` ms: true if
    /// `holder` has it now. A session runs one turn at a time across every
    /// process sharing the database; an expired lease (its holder died) is
    /// taken over.
    pub fn lease_session(&self, id: &str, holder: &str, ttl: i64) -> Result<bool> {
        let now = now();
        self.write_within(BACKGROUND_WRITE_WAIT, |tx| {
            tx.execute_batch(LEASE_TABLE)?;
            tx.execute(
                "INSERT INTO session_lease (session_id, holder, expires) VALUES (?1, ?2, ?3)
                 ON CONFLICT(session_id) DO UPDATE SET holder = ?2, expires = ?3
                 WHERE session_lease.expires < ?4 OR session_lease.holder = ?2",
                params![id, holder, now + ttl, now],
            )?;
            let h: String = tx.query_row(
                "SELECT holder FROM session_lease WHERE session_id = ?1",
                [id],
                |r| r.get(0),
            )?;
            Ok(h == holder)
        })
    }

    /// Record `agents` (task id, description, start) as the background
    /// agents `holder` runs for session `id` now, replacing what it
    /// recorded before (D109). An empty list clears them.
    pub fn set_agents(
        &self,
        id: &str,
        holder: Holder,
        agents: &[(String, String, i64)],
    ) -> Result<()> {
        self.write_within(BACKGROUND_WRITE_WAIT, |tx| {
            tx.execute_batch(AGENTS_TABLE)?;
            tx.execute(
                "DELETE FROM session_agents WHERE session_id = ?1 AND pid = ?2 AND pid_start = ?3",
                params![id, holder.pid, holder.start],
            )?;
            for (task, description, started) in agents.iter().take(MAX_AGENT_ROWS) {
                tx.execute(
                    "INSERT OR REPLACE INTO session_agents
                     (session_id, task_id, description, started, pid, pid_start)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                    params![id, task, description, started, holder.pid, holder.start],
                )?;
            }
            Ok(())
        })
    }

    /// The background agents recorded for every session (D109), those
    /// whose holder `alive` says is gone left out and deleted.
    pub fn agents(&self, alive: &dyn Fn(Holder) -> bool) -> Result<Vec<AgentRow>> {
        let conn = self.conn.lock().unwrap();
        if !has_table(&conn, "session_agents")? {
            return Ok(Vec::new());
        }
        let rows: Vec<AgentRow> = {
            let mut q = conn.prepare(
                "SELECT session_id, task_id, description, started, pid, pid_start
                 FROM session_agents ORDER BY started, task_id",
            )?;
            let it = q.query_map([], |r| {
                Ok(AgentRow {
                    session_id: r.get(0)?,
                    task_id: r.get(1)?,
                    description: r.get(2)?,
                    started: r.get(3)?,
                    holder: Holder {
                        pid: r.get(4)?,
                        start: r.get(5)?,
                    },
                })
            })?;
            it.collect::<rusqlite::Result<_>>()?
        };
        let mut keep = Vec::new();
        let mut gone: Vec<Holder> = Vec::new();
        for r in rows {
            if gone.contains(&r.holder) {
                continue;
            }
            if alive(r.holder) {
                keep.push(r);
            } else {
                gone.push(r.holder);
            }
        }
        for h in gone {
            // Best effort: a read-only database still lists the live ones.
            let _ = conn.execute(
                "DELETE FROM session_agents WHERE pid = ?1 AND pid_start = ?2",
                params![h.pid, h.start],
            );
        }
        Ok(keep)
    }

    /// Give up the turn lease if `holder` has it.
    pub fn release_session(&self, id: &str, holder: &str) -> Result<()> {
        self.release_session_within(id, holder, USER_WRITE_WAIT)
    }

    /// [`Store::release_session`], waiting `within` at most for the lock.
    fn release_session_within(
        &self,
        id: &str,
        holder: &str,
        within: std::time::Duration,
    ) -> Result<()> {
        self.write_within(within, |c| {
            c.execute_batch(LEASE_TABLE)?;
            c.execute(
                "DELETE FROM session_lease WHERE session_id = ?1 AND holder = ?2",
                params![id, holder],
            )?;
            Ok(())
        })
    }

    /// Who is running a turn in the session now (an unexpired lease).
    pub fn session_holder(&self, id: &str) -> Result<Option<String>> {
        let conn = self.conn.lock().unwrap();
        conn.execute_batch(LEASE_TABLE)?;
        Ok(conn
            .query_row(
                "SELECT holder FROM session_lease WHERE session_id = ?1 AND expires >= ?2",
                params![id, now()],
                |r| r.get(0),
            )
            .optional()?)
    }

    pub fn entries(&self, id: &str) -> Result<Vec<Entry>> {
        self.entries_with(id, true)
    }

    /// [`Store::entries`] without the blobs' bytes: a record's media in
    /// the blob store stay `media:<hash>` references (one whose blob is
    /// gone reads as the same note), so a reader that wants one image
    /// fetches it alone ([`Store::blob`]).
    pub fn entries_light(&self, id: &str) -> Result<Vec<Entry>> {
        self.entries_with(id, false)
    }

    /// A blob's type, its size, and at most its first `n` bytes.
    pub fn blob_head(&self, hash: &str, n: usize) -> Result<Option<(String, usize, Vec<u8>)>> {
        let conn = self.conn.lock().unwrap();
        crate::blob::head(&conn, hash, n)
    }

    fn entries_with(&self, id: &str, hydrate: bool) -> Result<Vec<Entry>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn
            .prepare("SELECT seq, created, body FROM record WHERE session_id = ?1 ORDER BY seq")?;
        let rows = stmt.query_map([id], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, String>(2)?,
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (seq, created, body) = row?;
            let mut record: Record =
                serde_json::from_str(&body).with_context(|| format!("record {seq} of {id}"))?;
            if body.contains(crate::blob::PREFIX) {
                if hydrate {
                    crate::blob::hydrate(&conn, &mut record)?;
                } else {
                    crate::blob::mark_missing(&conn, &mut record)?;
                }
            }
            out.push(Entry {
                seq,
                created,
                record,
            });
        }
        Ok(out)
    }

    /// The conversation the model should see: the latest checkpoint (as a user
    /// message) followed by every message from its `keep_from` on.
    pub fn history(&self, id: &str) -> Result<Vec<Message>> {
        Ok(history_of(&self.entries(id)?))
    }

    pub fn set_title(&self, id: &str, title: &str) -> Result<()> {
        self.write(|c| {
            c.execute(
                "UPDATE session SET title = ?2 WHERE id = ?1",
                params![id, title],
            )?;
            Ok(())
        })
    }

    /// Move session `id` (and its child sessions) to `directory`, where it
    /// is resumed from now on. False when there is no such session.
    pub fn set_directory(&self, id: &str, directory: &str) -> Result<bool> {
        let n = self.write(|c| {
            c.execute(
                "WITH RECURSIVE family(id) AS (
                    SELECT ?1 UNION SELECT s.id FROM session s JOIN family f ON s.parent_id = f.id
                ) UPDATE session SET directory = ?2 WHERE id IN family",
                params![id, directory],
            )
        })?;
        Ok(n > 0)
    }

    /// Record a switch of agent and model, so a reopened session keeps them.
    pub fn set_selection(&self, id: &str, agent: &str, model: &str) -> Result<()> {
        self.write(|c| {
            c.execute(
                "UPDATE session SET agent = ?2, model = ?3 WHERE id = ?1",
                params![id, agent, model],
            )?;
            Ok(())
        })
    }

    pub fn set_usage(&self, id: &str, usage: &Usage) -> Result<()> {
        let usage = serde_json::to_string(usage)?;
        self.write(|c| {
            c.execute(
                "UPDATE session SET usage = ?2 WHERE id = ?1",
                params![id, usage],
            )?;
            Ok(())
        })
    }

    /// Delete a session and, recursively, its child sessions, with each
    /// one's bucket beside the database (its shared files, D105, and its
    /// artifacts, D106; see [`crate::session_bucket`]) and the bucket's
    /// index ([`crate::artifact`]). Each session goes in a short write of
    /// its own, children before their parent, so the write lock is never
    /// held for a whole family (other processes' writers would wait on
    /// it). A delete that fails partway leaves the sessions it hadn't
    /// reached whole: a parent may have fewer children, and no child is
    /// left without its parent. A child added while it runs is deleted too.
    pub fn delete(&self, id: &str) -> Result<bool> {
        let buckets = self
            .path()
            .map(|db| crate::session_bucket::Buckets::beside(&db));
        let mut done = std::collections::HashSet::new();
        let mut gone = false;
        'family: loop {
            let family = self.family(id)?;
            let members: std::collections::HashSet<&str> =
                family.iter().map(String::as_str).collect();
            for s in &family {
                if done.contains(s) {
                    continue;
                }
                let deleted = self.write(|c| {
                    // A child the family read didn't find was added since:
                    // read it again.
                    let mut q = c.prepare_cached("SELECT id FROM session WHERE parent_id = ?1")?;
                    let children = q
                        .query_map([s], |r| r.get::<_, String>(0))?
                        .collect::<rusqlite::Result<Vec<_>>>()?;
                    if children.iter().any(|k| !members.contains(k.as_str())) {
                        return Ok(None);
                    }
                    delete_rows(c, s).map(Some)
                })?;
                let Some(deleted) = deleted else {
                    continue 'family;
                };
                if s == id {
                    gone = deleted;
                }
                done.insert(s.clone());
                // The bucket goes after the rows, best effort: a bucket
                // that can't be deleted now is swept when its clock runs
                // out, and never keeps a row behind (there's no log to
                // note it in that every frontend shows, so it isn't
                // reported).
                if let Some(b) = &buckets {
                    let _ = b.delete(s);
                }
            }
            return Ok(gone);
        }
    }

    /// Session `id` and its child sessions, recursively, from one read of
    /// the session table: each one after its children, every one once.
    fn family(&self, id: &str) -> Result<Vec<String>> {
        let mut children: std::collections::HashMap<String, Vec<String>> = Default::default();
        {
            let conn = self.conn.lock().unwrap();
            let mut q =
                conn.prepare("SELECT id, parent_id FROM session WHERE parent_id IS NOT NULL")?;
            let rows = q.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
            for row in rows {
                let (child, parent) = row?;
                children.entry(parent).or_default().push(child);
            }
        }
        let mut seen = std::collections::HashSet::from([id.to_string()]);
        let mut family = vec![id.to_string()];
        let mut next = 0;
        while next < family.len() {
            for child in children.get(&family[next]).into_iter().flatten() {
                if seen.insert(child.clone()) {
                    family.push(child.clone());
                }
            }
            next += 1;
        }
        family.reverse();
        Ok(family)
    }

    /// Keep `value` with session `id` under `key` (`None` removes it). The
    /// session need not be stored yet.
    pub fn set_meta(&self, id: &str, key: &str, value: Option<&str>) -> Result<()> {
        self.write(|c| {
            c.execute_batch(META_TABLE)?;
            match value {
                Some(v) => c.execute(
                    "INSERT INTO session_meta (session_id, key, value) VALUES (?1, ?2, ?3)
                     ON CONFLICT(session_id, key) DO UPDATE SET value = ?3",
                    params![id, key, v],
                )?,
                None => c.execute(
                    "DELETE FROM session_meta WHERE session_id = ?1 AND key = ?2",
                    params![id, key],
                )?,
            };
            Ok(())
        })
    }

    /// What [`Store::set_meta`] kept with session `id` under `key`. A
    /// read: when nothing was ever kept, the table isn't created here, so
    /// `session list` reads a read-only copy, or a database another
    /// process is writing, without waiting for the write lock.
    pub fn meta(&self, id: &str, key: &str) -> Result<Option<String>> {
        let conn = self.conn.lock().unwrap();
        if !has_table(&conn, "session_meta")? {
            return Ok(None);
        }
        Ok(conn
            .query_row(
                "SELECT value FROM session_meta WHERE session_id = ?1 AND key = ?2",
                params![id, key],
                |r| r.get(0),
            )
            .optional()?)
    }

    /// Attach `value` to session `id` under `key` as context the model sees
    /// (OpenCode's `InstructionEntry.put`): in the system prompt when the
    /// session's instruction baseline is made, else as an update at the next
    /// step. Fails with [`ValueTooLarge`] past 256 KiB of JSON.
    pub fn put_context(&self, id: &str, key: &str, value: &serde_json::Value) -> Result<()> {
        let json = serde_json::to_string(value)?;
        let max = crate::instruction_state::MAX_ENTRY_BYTES;
        if json.len() > max {
            return Err(ValueTooLarge {
                actual: json.len(),
                max,
            }
            .into());
        }
        self.write(|c| {
            c.execute_batch(CONTEXT_TABLE)?;
            c.execute(
                "INSERT INTO session_context (session_id, key, value, removed) VALUES (?1, ?2, ?3, 0)
                 ON CONFLICT(session_id, key) DO UPDATE SET value = ?3, removed = 0",
                params![id, key, json],
            )?;
            Ok(())
        })
    }

    /// Detach the context under `key`; the model is told it no longer applies.
    pub fn remove_context(&self, id: &str, key: &str) -> Result<()> {
        self.write(|c| {
            c.execute_batch(CONTEXT_TABLE)?;
            c.execute(
                "UPDATE session_context SET value = NULL, removed = 1 WHERE session_id = ?1 AND key = ?2",
                params![id, key],
            )?;
            Ok(())
        })
    }

    /// The context attached to session `id`, by key; with `removed`, the
    /// detached entries too.
    pub fn context(
        &self,
        id: &str,
        removed: bool,
    ) -> Result<Vec<crate::instruction_state::ContextEntry>> {
        let conn = self.conn.lock().unwrap();
        conn.execute_batch(CONTEXT_TABLE)?;
        let mut stmt = conn.prepare(
            "SELECT key, value, removed FROM session_context WHERE session_id = ?1 ORDER BY key",
        )?;
        let rows = stmt.query_map([id], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, Option<String>>(1)?,
                r.get::<_, bool>(2)?,
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (key, value, gone) = row?;
            if gone && !removed {
                continue;
            }
            let value = match value {
                Some(v) => serde_json::from_str(&v)?,
                None => serde_json::Value::Null,
            };
            out.push(crate::instruction_state::ContextEntry {
                key,
                value,
                removed: gone,
            });
        }
        Ok(out)
    }

    /// Fork session `from` into a new session `to` through its latest
    /// message (see [`Store::fork_at`]).
    pub fn fork(&mut self, from: &str, to: &str) -> Result<Info> {
        self.fork_at(from, to, None)
    }

    /// Fork session `from` into a new top-level session `to`, as OpenCode's
    /// `Session.fork` does: its settled history through the latest message,
    /// or up to the message recorded at `before` (see [`crate::fork`]); its
    /// attached context and session meta; and an instruction baseline
    /// holding the newest values, so the fork starts from what its source
    /// last said (OpenCode seeds a fork the same way) while the copied
    /// updates stay in view. The fork starts with no usage and gives the
    /// model [`crate::fork::NOTICE`] before its first prompt. Fails with
    /// [`crate::fork::Empty`] for a session with no messages and
    /// [`crate::fork::MessageNotFound`] for a `before` that is not one.
    pub fn fork_at(&mut self, from: &str, to: &str, before: Option<i64>) -> Result<Info> {
        let parent = self
            .get(from)?
            .ok_or_else(|| anyhow!("no session {from}"))?;
        let entries = self.entries(from)?;
        let boundary = crate::fork::boundary(from, &entries, before)?;
        let t = now();
        let info = Info {
            id: to.to_string(),
            directory: parent.directory.clone(),
            title: crate::fork::title(parent.title.as_deref()),
            agent: parent.agent.clone(),
            model: parent.model.clone(),
            parent_id: None,
            created: t,
            updated: t,
            usage: Usage::default(),
        };
        self.import(&Export {
            info: info.clone(),
            entries: crate::fork::copied(&entries, boundary),
        })?;
        if let Some(state) = crate::instruction_state::fold(&entries) {
            self.append(
                to,
                &Record::Instructions {
                    changed: state.current,
                    removed: Vec::new(),
                    text: None,
                    baseline: true,
                    fork: true,
                },
            )?;
        }
        for c in self.context(from, true)? {
            if c.removed {
                self.write(|conn| {
                    conn.execute(
                        "INSERT INTO session_context (session_id, key, value, removed) VALUES (?1, ?2, NULL, 1)",
                        params![to, c.key],
                    )
                })?;
            } else {
                self.put_context(to, &c.key, &c.value)?;
            }
        }
        self.write(|conn| {
            conn.execute_batch(META_TABLE)?;
            // The parent's billing split, origin, archiving and read state
            // are not the fork's.
            conn.execute(
                "INSERT INTO session_meta (session_id, key, value)
                 SELECT ?2, key, value FROM session_meta
                 WHERE session_id = ?1
                   AND key NOT IN ('unbilled_usage', ?3, ?4, ?5, ?6, ?7, ?8)",
                params![
                    from,
                    to,
                    crate::fork::ORIGIN_META,
                    crate::fork::NOTICE_META,
                    ARCHIVED_META,
                    IDLE_META,
                    VIEWED_META,
                    OUTCOME_META
                ],
            )
        })?;
        let origin = crate::fork::Origin {
            session: from.to_string(),
            boundary,
        };
        self.set_meta(
            to,
            crate::fork::ORIGIN_META,
            Some(&serde_json::to_string(&origin)?),
        )?;
        self.set_meta(to, crate::fork::NOTICE_META, Some("1"))?;
        Ok(info)
    }

    /// Archive session `id` (OpenCode's `Session.archive`): it stays, with
    /// its history, but lists leave it out unless asked for archived ones.
    /// Archiving it again keeps the first time. Fails with [`NotFound`].
    pub fn archive(&self, id: &str) -> Result<()> {
        if self.get(id)?.is_none() {
            return Err(NotFound { session: id.into() }.into());
        }
        if self.archived(id)?.is_none() {
            self.set_meta(id, ARCHIVED_META, Some(&now().to_string()))?;
        }
        Ok(())
    }

    /// Bring archived session `id` back. Fails with [`NotFound`].
    pub fn unarchive(&self, id: &str) -> Result<()> {
        if self.get(id)?.is_none() {
            return Err(NotFound { session: id.into() }.into());
        }
        self.set_meta(id, ARCHIVED_META, None)
    }

    /// Replace session `id`'s own permission rules (OpenCode's
    /// `Session.setPermissions`); a session open elsewhere takes them
    /// from its next turn. Fails with [`NotFound`].
    pub fn set_permissions(&self, id: &str, rules: &[crate::permission::Rule]) -> Result<()> {
        if self.get(id)?.is_none() {
            return Err(NotFound { session: id.into() }.into());
        }
        self.set_meta(id, PERMISSIONS_META, Some(&serde_json::to_string(rules)?))
    }

    /// Session `id`'s own permission rules, if it has any.
    pub fn permissions(&self, id: &str) -> Result<Option<Vec<crate::permission::Rule>>> {
        Ok(match self.meta(id, PERMISSIONS_META)? {
            Some(v) => Some(serde_json::from_str(&v)?),
            None => None,
        })
    }

    /// Record that session `id`'s turn ended with `outcome` (`succeeded`,
    /// `failed`, `interrupted`): its idle time moves forward, always past
    /// the last one, so a viewer's watermark from before it stays behind.
    /// The session's recency (`updated`) is left alone.
    pub fn set_idle(&self, id: &str, outcome: &str) -> Result<i64> {
        let last = self.read_state(id)?.idle.unwrap_or(0);
        let at = now().max(last + 1);
        self.set_meta(id, IDLE_META, Some(&at.to_string()))?;
        self.set_meta(id, OUTCOME_META, Some(outcome))?;
        Ok(at)
    }

    /// Session `id`'s read state.
    pub fn read_state(&self, id: &str) -> Result<ReadState> {
        let num =
            |k: &str| -> Result<Option<i64>> { Ok(self.meta(id, k)?.and_then(|v| v.parse().ok())) };
        Ok(ReadState {
            idle: num(IDLE_META)?,
            viewed: num(VIEWED_META)?,
            outcome: self.meta(id, OUTCOME_META)?,
        })
    }

    /// A viewer saw session `id` as of its idle time `idle` (OpenCode's
    /// `Session.view`): the viewed watermark moves to it, never past the
    /// session's idle time and never back, so a turn that ended after the
    /// viewer looked stays unread. Fails with [`NotFound`].
    pub fn view(&self, id: &str, idle: i64) -> Result<()> {
        if self.get(id)?.is_none() {
            return Err(NotFound { session: id.into() }.into());
        }
        let state = self.read_state(id)?;
        let fits = state.idle.is_some_and(|i| idle > 0 && idle <= i);
        if fits && state.viewed.is_none_or(|v| idle > v) {
            self.set_meta(id, VIEWED_META, Some(&idle.to_string()))?;
        }
        Ok(())
    }

    /// [`Store::list`] of the project at `root`, only the sessions started
    /// in its folder `subpath` (OpenCode's `subpath` filter). `subpath` is
    /// relative and stays inside the project.
    pub fn list_subpath(&self, root: &Path, subpath: &str, children: bool) -> Result<Vec<Info>> {
        let rel = Path::new(subpath);
        if rel.is_absolute()
            || rel
                .components()
                .any(|c| !matches!(c, std::path::Component::Normal(_)))
        {
            return Err(anyhow!("{subpath:?} is not a folder inside the project"));
        }
        self.list(Some(&root.join(rel).display().to_string()), children)
    }

    /// [`Store::list`], only the sessions whose title contains `text` (see
    /// [`title_matches`]).
    pub fn search(&self, directory: Option<&str>, children: bool, text: &str) -> Result<Vec<Info>> {
        let mut all = self.list(directory, children)?;
        all.retain(|i| i.title.as_deref().is_some_and(|t| title_matches(t, text)));
        Ok(all)
    }

    /// When session `id` was archived, if it is.
    pub fn archived(&self, id: &str) -> Result<Option<i64>> {
        Ok(self.meta(id, ARCHIVED_META)?.and_then(|v| v.parse().ok()))
    }

    /// [`Store::list`], only the archived sessions (`Some(true)`) or only
    /// the others (`Some(false)`).
    pub fn list_archived(
        &self,
        directory: Option<&str>,
        children: bool,
        archived: Option<bool>,
    ) -> Result<Vec<Info>> {
        let list = self.list(directory, children)?;
        let Some(want) = archived else {
            return Ok(list);
        };
        let mut out = Vec::new();
        for i in list {
            if self.archived(&i.id)?.is_some() == want {
                out.push(i);
            }
        }
        Ok(out)
    }

    /// Where session `id` was forked from, if it is a fork.
    pub fn fork_origin(&self, id: &str) -> Result<Option<crate::fork::Origin>> {
        Ok(self
            .meta(id, crate::fork::ORIGIN_META)?
            .and_then(|v| serde_json::from_str(&v).ok()))
    }

    /// Take the fork notice still owed to session `id`: true once, the
    /// first time after it was forked.
    pub fn take_fork_notice(&self, id: &str) -> Result<bool> {
        let n = self.write(|c| {
            c.execute_batch(META_TABLE)?;
            c.execute(
                "DELETE FROM session_meta WHERE session_id = ?1 AND key = ?2",
                params![id, crate::fork::NOTICE_META],
            )
        })?;
        Ok(n > 0)
    }

    pub fn export(&self, id: &str) -> Result<Export> {
        let info = self.get(id)?.ok_or_else(|| anyhow!("no session {id}"))?;
        Ok(Export {
            info,
            entries: self.entries(id)?,
        })
    }

    pub fn import(&mut self, e: &Export) -> Result<()> {
        if self.get(&e.info.id)?.is_some() {
            return Err(anyhow!("session {} already exists", e.info.id));
        }
        let usage = serde_json::to_string(&e.info.usage)?;
        let blobs = self.media_blob();
        self.write(|tx| {
            tx.execute(
                "INSERT INTO session (id, directory, title, agent, model, parent_id, created, updated, usage) VALUES (?1, ?2, ?3, ?4, ?5, NULL, ?6, ?7, ?8)",
                params![e.info.id, e.info.directory, e.info.title, e.info.agent, e.info.model, e.info.created, e.info.updated, usage],
            )?;
            for en in &e.entries {
                // References carried in never reach blobs this session didn't
                // hold: they read as unavailable. Its own inline media becomes
                // blobs it references.
                let mut record = en.record.clone();
                if !crate::blob::hashes(&record).is_empty() {
                    crate::blob::resolve(&mut record, &Default::default());
                }
                let hashes = if blobs {
                    crate::blob::externalize(tx, &mut record).map_err(sql_err)?
                } else {
                    Default::default()
                };
                tx.execute(
                    "INSERT INTO record (session_id, seq, created, body) VALUES (?1, ?2, ?3, ?4)",
                    params![
                        e.info.id,
                        en.seq,
                        en.created,
                        serde_json::to_string(&record).map_err(|e| sql_err(e.into()))?
                    ],
                )?;
                crate::blob::record_refs(tx, &e.info.id, en.seq, &hashes).map_err(sql_err)?;
            }
            Ok(())
        })
    }
}

/// An error inside a write transaction, as SQLite's so the busy retry
/// passes it on.
/// Write `record` as the next record of session `id` inside `tx` (see
/// [`Store::append_at`]).
fn insert_record(
    tx: &Connection,
    id: &str,
    record: &Record,
    t: i64,
    blobs: bool,
) -> rusqlite::Result<i64> {
    let blobs = blobs && crate::blob::has_inline(record);
    let ends_redo = matches!(
        record,
        Record::Message { .. }
            | Record::Checkpoint { .. }
            | Record::Native { .. }
            | Record::Import { .. }
    );
    let seq: i64 = tx.query_row(
        "SELECT COALESCE(MAX(seq), 0) + 1 FROM record WHERE session_id = ?1",
        [id],
        |r| r.get(0),
    )?;
    let (body, hashes) = if blobs {
        let mut stored = record.clone();
        let hashes = crate::blob::externalize(tx, &mut stored).map_err(sql_err)?;
        (
            serde_json::to_string(&stored).map_err(|e| sql_err(e.into()))?,
            hashes,
        )
    } else {
        (
            serde_json::to_string(record).map_err(|e| sql_err(e.into()))?,
            crate::blob::hashes(record),
        )
    };
    tx.execute(
        "INSERT INTO record (session_id, seq, created, body) VALUES (?1, ?2, ?3, ?4)",
        params![id, seq, t, body],
    )?;
    crate::blob::record_refs(tx, id, seq, &hashes).map_err(sql_err)?;
    if ends_redo {
        crate::blob::release_undone(tx, id).map_err(sql_err)?;
    }
    tx.execute(
        "UPDATE session SET updated = ?2 WHERE id = ?1",
        params![id, t],
    )?;
    Ok(seq)
}

/// The sequence number of the message in session `id` that a
/// [`Store::admit`] tagged `key`, if there is one.
fn tagged(tx: &Connection, id: &str, key: &str) -> rusqlite::Result<Option<i64>> {
    tx.query_row(
        "SELECT json_extract(body, '$.seq') FROM record WHERE session_id = ?1
         AND json_extract(body, '$.kind') = 'metadata'
         AND json_extract(body, '$.metadata.automation.message') = ?2 LIMIT 1",
        params![id, key],
        |r| r.get(0),
    )
    .optional()
}

/// Whether a conversation still waits for the model: it ends with a
/// prompt or tool results, or with a response whose tool calls have no
/// results yet (not with a finished answer).
pub fn awaits_reply(messages: &[Message]) -> bool {
    messages.last().is_some_and(|m| {
        m.role != telchar_ai::Role::Assistant
            || m.parts
                .iter()
                .any(|p| matches!(p, telchar_ai::Part::ToolCall { .. }))
    })
}

fn sql_err(e: anyhow::Error) -> rusqlite::Error {
    rusqlite::Error::ToSqlConversionFailure(e.into())
}

/// Delete session `id`'s own rows (its meta, context, blob references and
/// bucket index, then the session and so its records) inside `c`'s
/// transaction. Whether there was such a session.
fn delete_rows(c: &Connection, id: &str) -> rusqlite::Result<bool> {
    c.execute_batch(META_TABLE)?;
    c.execute("DELETE FROM session_meta WHERE session_id = ?1", [id])?;
    c.execute_batch(CONTEXT_TABLE)?;
    c.execute("DELETE FROM session_context WHERE session_id = ?1", [id])?;
    crate::blob::release(c, id, None).map_err(sql_err)?;
    // Its bucket's index (D106): the bucket itself goes after.
    crate::artifact::forget(c, id)?;
    Ok(c.execute("DELETE FROM session WHERE id = ?1", [id])? > 0)
}

/// Rebuild the model's view of a log.
pub fn history_of(entries: &[Entry]) -> Vec<Message> {
    history_with_seqs(entries)
        .into_iter()
        .map(|(_, m)| m)
        .collect()
}

/// The model's view of a log, each message with its sequence number (`None`
/// for the checkpoint that opens it).
pub fn history_with_seqs(entries: &[Entry]) -> Vec<(Option<i64>, Message)> {
    history_for(entries, None)
}

/// [`history_with_seqs`] for `model` (a model spec): a native window
/// another model made cannot be replayed, so history then starts from the
/// latest checkpoint that can (an earlier native window of this model, or a
/// summary), with the original messages the skipped window stood for.
pub fn history_for(entries: &[Entry], model: Option<&str>) -> Vec<(Option<i64>, Message)> {
    history_sourced(entries, model).0
}

/// A history: each message with its sequence number ([`history_for`]).
pub type History = Vec<(Option<i64>, Message)>;

/// [`history_for`], and when it starts with a native window, the stored
/// message each of the window's messages is a copy of, in order
/// ([`Record::Native`]'s `sources`, #340): the window's messages have no
/// sequence number in the history, and this is how what was recorded
/// about the stored message (whose words its prompt is, D113) reaches its
/// copy. `None` for the provider's own items; empty when the history
/// doesn't start with a native window, or with one recorded before
/// Telchar kept its sources.
pub fn history_sourced(entries: &[Entry], model: Option<&str>) -> (History, Vec<Option<i64>>) {
    let hidden = hidden_ranges(entries);
    let visible = |seq: i64| !hidden.iter().any(|(from, to)| seq >= *from && seq < *to);
    let (mut out, keep_from, sources) = match opening(entries, model, &hidden) {
        Some(Record::Checkpoint { summary, keep_from }) => (
            vec![(None, Message::user(checkpoint_text(summary)))],
            *keep_from,
            Vec::new(),
        ),
        Some(Record::Native {
            window,
            keep_from,
            sources,
            ..
        }) => (
            window.iter().map(|m| (None, m.clone())).collect(),
            *keep_from,
            sources.iter().take(window.len()).copied().collect(),
        ),
        _ => (Vec::new(), 0, Vec::new()),
    };
    // Instruction updates before the baseline's epoch are part of it.
    let epoch = crate::instruction_state::fold(entries).map_or(i64::MAX, |s| s.epoch);
    for e in entries {
        if e.seq < keep_from || !visible(e.seq) {
            continue;
        }
        match &e.record {
            Record::Message { message } => out.push((Some(e.seq), message.clone())),
            Record::Import { text, media, .. } => {
                out.push((Some(e.seq), import_message(text, media)))
            }
            Record::Instructions {
                text: Some(text), ..
            } if e.seq >= epoch => out.push((Some(e.seq), Message::system(text.clone()))),
            _ => {}
        }
    }
    (out, sources)
}

/// The checkpoint [`history_for`] starts from for `model`: the latest
/// visible summary, or native window that model can replay.
fn opening<'a>(
    entries: &'a [Entry],
    model: Option<&str>,
    hidden: &[(i64, i64)],
) -> Option<&'a Record> {
    let visible = |seq: i64| !hidden.iter().any(|(from, to)| seq >= *from && seq < *to);
    let base = model.map(|m| crate::config::split_variant(m).0);
    let usable = |r: &Record| match r {
        Record::Checkpoint { .. } => true,
        Record::Native { model: made, .. } => base.is_none_or(|b| b == made),
        _ => false,
    };
    entries
        .iter()
        .rev()
        .find(|e| usable(&e.record) && visible(e.seq))
        .map(|e| &e.record)
}

/// The user-role message an import record stands for in history: its text
/// (the wrapper included) and, when it kept any, its images.
pub fn import_message(text: &str, media: &[telchar_ai::Media]) -> Message {
    let mut m = Message::user(text);
    m.parts
        .extend(media.iter().cloned().map(telchar_ai::Part::Media));
    m
}

/// `[from, to)` sequence ranges hidden by reverts that have not been redone.
pub fn hidden_ranges(entries: &[Entry]) -> Vec<(i64, i64)> {
    hidden_ranges_except(entries, None)
}

/// The end-of-turn trees recorded after the turn snapshot at `from_seq`,
/// treating the revert at `except` (if any) as not applied. Empty for
/// turns recorded before end snapshots existed, or stopped before the end.
pub fn turn_ends(entries: &[Entry], from_seq: i64, except: Option<i64>) -> Vec<String> {
    let hidden = hidden_ranges_except(entries, except);
    let visible = |seq: i64| !hidden.iter().any(|(from, to)| seq >= *from && seq < *to);
    entries
        .iter()
        .filter(|e| e.seq > from_seq && except.is_none_or(|r| e.seq < r) && visible(e.seq))
        .filter_map(|e| match &e.record {
            Record::TurnEnd { tree } => Some(tree.clone()),
            _ => None,
        })
        .collect()
}

fn hidden_ranges_except(entries: &[Entry], except: Option<i64>) -> Vec<(i64, i64)> {
    let redone: Vec<i64> = entries
        .iter()
        .filter_map(|e| {
            if let Record::Redo { revert_seq } = e.record {
                Some(revert_seq)
            } else {
                None
            }
        })
        .collect();
    entries
        .iter()
        .filter_map(|e| match e.record {
            Record::Revert { from_seq, .. }
                if !redone.contains(&e.seq) && Some(e.seq) != except =>
            {
                Some((from_seq, e.seq))
            }
            _ => None,
        })
        .collect()
}

/// What `undo` would revert: the newest visible turn that has messages,
/// as (its snapshot record's seq, the snapshot tree).
pub fn undo_target(entries: &[Entry]) -> Option<(i64, String)> {
    let hidden = hidden_ranges(entries);
    let visible = |seq: i64| !hidden.iter().any(|(from, to)| seq >= *from && seq < *to);
    entries
        .iter()
        .enumerate()
        .rev()
        .find_map(|(i, e)| match &e.record {
            Record::Snapshot { tree } if visible(e.seq) => {
                let has_messages = entries[i + 1..].iter().any(|n| {
                    matches!(n.record, Record::Message { .. } | Record::Import { .. })
                        && visible(n.seq)
                });
                has_messages.then(|| (e.seq, tree.clone()))
            }
            _ => None,
        })
}

/// What `redo` would restore: the newest revert not yet redone, as long as
/// no new messages were added after it. Returns (its seq, the tree to restore).
pub fn redo_target(entries: &[Entry]) -> Option<(i64, String)> {
    let redone: Vec<i64> = entries
        .iter()
        .filter_map(|e| {
            if let Record::Redo { revert_seq } = e.record {
                Some(revert_seq)
            } else {
                None
            }
        })
        .collect();
    for e in entries.iter().rev() {
        match &e.record {
            Record::Message { .. }
            | Record::Checkpoint { .. }
            | Record::Native { .. }
            | Record::Import { .. } => return None,
            Record::Revert { after, .. } if !redone.contains(&e.seq) => {
                return Some((e.seq, after.clone()))
            }
            _ => {}
        }
    }
    None
}

/// Plugins' own key-value storage (OpenCode's plugin storage), one
/// namespace per plugin id.
const PLUGIN_TABLE: &str = "CREATE TABLE IF NOT EXISTS plugin_storage (
    plugin TEXT NOT NULL, key TEXT NOT NULL, value TEXT NOT NULL,
    PRIMARY KEY (plugin, key));";

impl Store {
    /// What plugin `plugin` stored under `key`. A read creates no table
    /// (see [`Store::meta`]).
    pub fn plugin_get(&self, plugin: &str, key: &str) -> Result<Option<serde_json::Value>> {
        let conn = self.conn.lock().unwrap();
        if !has_table(&conn, "plugin_storage")? {
            return Ok(None);
        }
        let v: Option<String> = conn
            .query_row(
                "SELECT value FROM plugin_storage WHERE plugin = ?1 AND key = ?2",
                params![plugin, key],
                |r| r.get(0),
            )
            .optional()?;
        Ok(v.and_then(|v| serde_json::from_str(&v).ok()))
    }

    /// Store `value` for plugin `plugin` under `key`.
    pub fn plugin_set(&self, plugin: &str, key: &str, value: &serde_json::Value) -> Result<()> {
        let json = serde_json::to_string(value)?;
        self.write(|c| {
            c.execute_batch(PLUGIN_TABLE)?;
            c.execute(
                "INSERT INTO plugin_storage (plugin, key, value) VALUES (?1, ?2, ?3)
                 ON CONFLICT(plugin, key) DO UPDATE SET value = ?3",
                params![plugin, key, json],
            )?;
            Ok(())
        })
    }

    pub fn plugin_remove(&self, plugin: &str, key: &str) -> Result<()> {
        self.write(|c| {
            c.execute_batch(PLUGIN_TABLE)?;
            c.execute(
                "DELETE FROM plugin_storage WHERE plugin = ?1 AND key = ?2",
                params![plugin, key],
            )?;
            Ok(())
        })
    }

    /// Plugin `plugin`'s entries whose keys start with `prefix`, by key. A
    /// read creates no table: the goals plugin scans whenever config loads,
    /// `session export` and `stats` included (see [`Store::meta`]).
    pub fn plugin_scan(
        &self,
        plugin: &str,
        prefix: &str,
    ) -> Result<Vec<(String, serde_json::Value)>> {
        let conn = self.conn.lock().unwrap();
        if !has_table(&conn, "plugin_storage")? {
            return Ok(Vec::new());
        }
        let mut stmt = conn.prepare(
            "SELECT key, value FROM plugin_storage WHERE plugin = ?1 AND substr(key, 1, length(?2)) = ?2 ORDER BY key",
        )?;
        let rows = stmt
            .query_map(params![plugin, prefix], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows
            .into_iter()
            .filter_map(|(k, v)| Some((k, serde_json::from_str(&v).ok()?)))
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use telchar_ai::{Part, Role};

    /// Regression: `append_at` read MAX(seq) and inserted outside a
    /// transaction, so two connections appending to one session could pick
    /// the same number and fail with "UNIQUE constraint failed".
    #[test]
    fn concurrent_appends_from_two_connections_get_distinct_seqs() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s.db");
        let db = Store::open(&path).unwrap();
        db.create(&Info {
            id: "s".into(),
            directory: "/p".into(),
            title: None,
            agent: "build".into(),
            model: "m".into(),
            parent_id: None,
            created: 0,
            updated: 0,
            usage: Usage::default(),
        })
        .unwrap();
        let threads: Vec<_> = (0..4)
            .map(|_| {
                let path = path.clone();
                std::thread::spawn(move || {
                    let st = Store::open(&path).unwrap();
                    for _ in 0..50 {
                        st.append("s", &Record::Unknown).unwrap();
                    }
                })
            })
            .collect();
        for t in threads {
            t.join().unwrap();
        }
        let seqs: Vec<i64> = db.entries("s").unwrap().iter().map(|e| e.seq).collect();
        assert_eq!(seqs, (1..=200).collect::<Vec<_>>());
        assert_eq!(db.last_seq("s").unwrap(), 200);
    }

    #[test]
    fn an_admission_writes_its_prompt_once_and_only_with_its_commit() {
        let db = Store::memory().unwrap();
        let child = info("c", "/p", 1);
        let prompt = Message::user("run 1");
        let meta = serde_json::json!({"automation": {"id": "aut_1", "run": 1}});
        // A refused commit writes nothing, not even the session.
        assert_eq!(
            db.admit(Some(&child), "c", &prompt, "auto_1", meta.clone(), |_| Ok(
                false
            ))
            .unwrap(),
            None
        );
        assert!(db.get("c").unwrap().is_none());
        // A commit that fails rolls the session and prompt back.
        assert!(db
            .admit(Some(&child), "c", &prompt, "auto_1", meta.clone(), |_| Err(
                anyhow!("x")
            ))
            .is_err());
        assert!(db.get("c").unwrap().is_none());
        let seq = db
            .admit(Some(&child), "c", &prompt, "auto_1", meta.clone(), |_| {
                Ok(true)
            })
            .unwrap()
            .unwrap();
        assert_eq!(db.tagged_message("c", "auto_1").unwrap(), Some(seq));
        // Admitting the same key again adopts the message.
        let again = db
            .admit(Some(&child), "c", &prompt, "auto_1", meta, |_| Ok(true))
            .unwrap();
        assert_eq!(again, Some(seq));
        assert_eq!(db.history("c").unwrap(), vec![prompt.clone()]);
        assert!(!db.replied_after("c", seq).unwrap());
        let call = Message {
            role: telchar_ai::Role::Assistant,
            parts: vec![telchar_ai::Part::ToolCall {
                id: "1".into(),
                name: "read".into(),
                input: serde_json::json!({}),
                meta: None,
            }],
        };
        db.append("c", &Record::Message { message: call }).unwrap();
        assert!(
            !db.replied_after("c", seq).unwrap(),
            "a tool call is not an answer"
        );
        let answer = Message {
            role: telchar_ai::Role::Assistant,
            parts: vec![telchar_ai::Part::text("done")],
        };
        db.append("c", &Record::Message { message: answer })
            .unwrap();
        assert!(db.replied_after("c", seq).unwrap());
    }

    #[test]
    fn session_turn_leases() {
        let db = Store::memory().unwrap();
        assert_eq!(db.session_holder("s").unwrap(), None);
        assert!(db.lease_session("s", "a", 10_000).unwrap());
        assert!(db.lease_session("s", "a", 10_000).unwrap(), "renewing");
        assert!(!db.lease_session("s", "b", 10_000).unwrap());
        assert_eq!(db.session_holder("s").unwrap().as_deref(), Some("a"));
        db.release_session("s", "b").unwrap();
        assert_eq!(
            db.session_holder("s").unwrap().as_deref(),
            Some("a"),
            "only the holder releases"
        );
        db.release_session("s", "a").unwrap();
        assert!(db.lease_session("s", "b", -1).unwrap());
        assert_eq!(db.session_holder("s").unwrap(), None, "expired");
        assert!(
            db.lease_session("s", "a", 10_000).unwrap(),
            "an expired lease is taken over"
        );
    }

    #[tokio::test]
    async fn a_turn_lease_is_exclusive_and_released_on_drop() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s.db");
        let lease = TurnLease::acquire(&path, "s", "a", false, || {})
            .await
            .unwrap();
        let busy = TurnLease::acquire(&path, "s", "b", false, || {}).await;
        assert!(busy.err().unwrap().downcast_ref::<Busy>().is_some());
        drop(lease);
        let _b = TurnLease::acquire(&path, "s", "b", false, || {})
            .await
            .unwrap();
    }

    /// Regression: a turn cancelled while its lease was being taken (an ACP
    /// `session/cancel` right after the prompt) left the lease taken with
    /// no one to release it, so the session's next turn waited 30 seconds
    /// for it to expire.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_lease_taken_by_a_cancelled_acquire_is_released() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s.db");
        drop(Store::open(&path).unwrap());
        for _ in 0..20 {
            {
                let acquire = TurnLease::acquire(&path, "s", "a", false, || {});
                tokio::pin!(acquire);
                // Started (the lease is being taken), then cancelled.
                let _ = futures_util::poll!(acquire.as_mut());
            }
            // The next turn gets it well before the 30-second expiry.
            let next = tokio::time::timeout(
                std::time::Duration::from_secs(10),
                TurnLease::acquire(&path, "s", "b", true, || {}),
            )
            .await
            .expect("the lease was never released");
            drop(next.unwrap());
        }
    }

    /// Regression: a second process opening a new database while the first
    /// was creating its tables failed with "table session already exists"
    /// (`serve`'s scheduler and its first request did this).
    #[test]
    fn opening_a_database_another_opener_is_still_creating() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s.db");
        let first = Store::open(&path).unwrap();
        first
            .with_conn(|c| Ok(c.execute_batch("PRAGMA user_version = 0;")?))
            .unwrap();
        let second = Store::open(&path).unwrap();
        second.create(&info("a", "/d", 1)).unwrap();
        assert_eq!(first.get("a").unwrap().unwrap().id, "a");
    }

    /// Regression (#365): an opener that found no database, and then
    /// created its file after another opener had already created the
    /// database and saved a session in it, truncated the file: the session
    /// was gone, and every process still reported success.
    #[test]
    fn an_opener_that_comes_second_to_creating_the_file_keeps_what_the_first_saved() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s.db");
        let p = path.clone();
        crate::paths::before_creating_database(move || {
            let other = Store::open(&p).unwrap();
            other.create(&info("a", "/d", 1)).unwrap();
        });
        let late = Store::open(&path).unwrap();
        late.create(&info("b", "/d", 2)).unwrap();
        drop(late);
        let ids: Vec<String> = Store::open(&path)
            .unwrap()
            .list(None, false)
            .unwrap()
            .into_iter()
            .map(|i| i.id)
            .collect();
        assert_eq!(ids, ["b", "a"]);
    }

    /// As above, with the first opener still open and writing after the
    /// late one has opened: both see every session, and the database is
    /// sound.
    #[test]
    fn an_opener_that_comes_second_to_creating_the_file_shares_it_with_the_first() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s.db");
        let p = path.clone();
        let first: std::rc::Rc<std::cell::RefCell<Option<Store>>> = Default::default();
        let keep = first.clone();
        crate::paths::before_creating_database(move || {
            let other = Store::open(&p).unwrap();
            other.create(&info("a", "/d", 1)).unwrap();
            *keep.borrow_mut() = Some(other);
        });
        let late = Store::open(&path).unwrap();
        let first = first.borrow_mut().take().expect("the first opener ran");
        late.create(&info("b", "/d", 2)).unwrap();
        first.create(&info("c", "/d", 3)).unwrap();
        for s in [&first, &late] {
            let ids: Vec<String> = s
                .list(None, false)
                .unwrap()
                .into_iter()
                .map(|i| i.id)
                .collect();
            assert_eq!(ids, ["c", "b", "a"]);
        }
        let ok: String = late
            .with_conn(|c| Ok(c.query_row("PRAGMA integrity_check", [], |r| r.get(0))?))
            .unwrap();
        assert_eq!(ok, "ok");
    }

    #[test]
    fn set_directory_moves_a_session_and_its_children() {
        let db = Store::memory().unwrap();
        db.create(&info("p", "/a", 1)).unwrap();
        let mut child = info("c", "/a", 2);
        child.parent_id = Some("p".into());
        db.create(&child).unwrap();
        db.create(&info("other", "/a", 3)).unwrap();
        assert!(db.set_directory("p", "/b").unwrap());
        assert_eq!(db.get("p").unwrap().unwrap().directory, "/b");
        assert_eq!(db.get("c").unwrap().unwrap().directory, "/b");
        assert_eq!(db.get("other").unwrap().unwrap().directory, "/a");
        assert!(!db.set_directory("missing", "/b").unwrap());
    }

    fn info(id: &str, dir: &str, updated: i64) -> Info {
        Info {
            id: id.into(),
            directory: dir.into(),
            title: None,
            agent: "build".into(),
            model: "p/m".into(),
            parent_id: None,
            created: updated,
            updated,
            usage: Usage::default(),
        }
    }

    fn msg(role: Role, t: &str) -> Record {
        Record::Message {
            message: Message {
                role,
                parts: vec![Part::Text(t.into())],
            },
        }
    }

    #[test]
    fn create_append_and_reload() {
        let s = Store::memory().unwrap();
        s.create(&info("a", "/p", 1)).unwrap();
        assert_eq!(s.append("a", &msg(Role::User, "hi")).unwrap(), 1);
        assert_eq!(s.append("a", &msg(Role::Assistant, "hello")).unwrap(), 2);
        let h = s.history("a").unwrap();
        assert_eq!(h.len(), 2);
        assert_eq!(h[1].parts[0], Part::Text("hello".into()));
        assert!(
            s.get("a").unwrap().unwrap().updated > 1,
            "append touches updated"
        );
        assert!(s.get("zzz").unwrap().is_none());
    }

    #[test]
    fn history_changed_seq_moves_only_on_compactions_undos_and_redos() {
        let s = Store::memory().unwrap();
        s.create(&info("a", "/p", 1)).unwrap();
        s.create(&info("b", "/p", 1)).unwrap();
        let hc = |upto| s.history_changed_seq("a", upto).unwrap();
        assert_eq!(hc(i64::MAX), 0, "an empty session");
        for i in 0..3 {
            s.append("a", &msg(Role::User, &format!("m{i}"))).unwrap();
        }
        s.append("a", &Record::TurnEnd { tree: "t".into() })
            .unwrap();
        assert_eq!(hc(i64::MAX), 0, "appending changes nothing");
        let cp = s
            .append(
                "a",
                &Record::Checkpoint {
                    summary: "S".into(),
                    keep_from: 2,
                },
            )
            .unwrap();
        s.append("a", &msg(Role::User, "after")).unwrap();
        assert_eq!(hc(i64::MAX), cp, "a checkpoint");
        assert_eq!(hc(cp - 1), 0, "bounded by upto");
        let native = s
            .append(
                "a",
                &Record::Native {
                    window: vec![],
                    model: "p/m".into(),
                    keep_from: cp,
                    sources: Vec::new(),
                },
            )
            .unwrap();
        assert_eq!(hc(i64::MAX), native, "a provider's own compaction");
        let undo = s
            .append(
                "a",
                &Record::Revert {
                    from_seq: native,
                    after: "t".into(),
                },
            )
            .unwrap();
        assert_eq!(hc(i64::MAX), undo, "an undo");
        assert_eq!(hc(undo), undo, "upto is inclusive");
        let redo = s.append("a", &Record::Redo { revert_seq: undo }).unwrap();
        s.append("a", &msg(Role::User, "later")).unwrap();
        assert_eq!(hc(i64::MAX), redo, "a redo");
        assert_eq!(
            s.history_changed_seq("b", i64::MAX).unwrap(),
            0,
            "another session's records don't count"
        );
        assert_eq!(s.history_changed_seq("nope", i64::MAX).unwrap(), 0);
    }

    #[test]
    fn checkpoint_replaces_older_history() {
        let s = Store::memory().unwrap();
        s.create(&info("a", "/p", 1)).unwrap();
        for i in 0..4 {
            s.append("a", &msg(Role::User, &format!("m{i}"))).unwrap();
        }
        s.append(
            "a",
            &Record::Checkpoint {
                summary: "S1".into(),
                keep_from: 3,
            },
        )
        .unwrap();
        s.append("a", &msg(Role::User, "after")).unwrap();
        let h = s.history("a").unwrap();
        let texts: Vec<String> = h
            .iter()
            .map(|m| match &m.parts[0] {
                Part::Text(t) => t.to_string(),
                _ => String::new(),
            })
            .collect();
        assert_eq!(texts[0], checkpoint_text("S1"));
        assert_eq!(&texts[1..], ["m2", "m3", "after"]);
        s.append(
            "a",
            &Record::Checkpoint {
                summary: "S2".into(),
                keep_from: 7,
            },
        )
        .unwrap();
        let h = s.history("a").unwrap();
        assert_eq!(h.len(), 1, "a newer checkpoint wins");
        assert!(matches!(&h[0].parts[0], Part::Text(t) if t.contains("S2")));
    }

    fn entry(seq: i64, record: Record) -> Entry {
        Entry {
            seq,
            created: 0,
            record,
        }
    }

    #[test]
    fn undo_and_redo_targets() {
        let snap = |s: &str| Record::Snapshot { tree: s.into() };
        let mut log = vec![
            entry(1, snap("t1")),
            entry(2, msg(Role::User, "first")),
            entry(3, msg(Role::Assistant, "done 1")),
            entry(4, snap("t2")),
            entry(5, msg(Role::User, "second")),
            entry(6, msg(Role::Assistant, "done 2")),
        ];
        assert_eq!(undo_target(&log), Some((4, "t2".into())));
        assert_eq!(redo_target(&log), None);
        log.push(entry(
            7,
            Record::Revert {
                from_seq: 4,
                after: "t3".into(),
            },
        ));
        assert_eq!(history_of(&log).len(), 2, "the second turn is hidden");
        assert_eq!(
            undo_target(&log),
            Some((1, "t1".into())),
            "a second undo goes further back"
        );
        assert_eq!(redo_target(&log), Some((7, "t3".into())));
        log.push(entry(
            8,
            Record::Revert {
                from_seq: 1,
                after: "t2b".into(),
            },
        ));
        assert!(history_of(&log).is_empty());
        assert_eq!(undo_target(&log), None);
        assert_eq!(
            redo_target(&log),
            Some((8, "t2b".into())),
            "redo pops the newest undo first"
        );
        log.push(entry(9, Record::Redo { revert_seq: 8 }));
        assert_eq!(history_of(&log).len(), 2);
        assert_eq!(redo_target(&log), Some((7, "t3".into())));
        log.push(entry(10, Record::Redo { revert_seq: 7 }));
        assert_eq!(history_of(&log).len(), 4);
        assert_eq!(redo_target(&log), None);
    }

    #[test]
    fn a_new_turn_after_undo_makes_it_permanent() {
        let log = vec![
            entry(1, Record::Snapshot { tree: "t1".into() }),
            entry(2, msg(Role::User, "a")),
            entry(
                3,
                Record::Revert {
                    from_seq: 1,
                    after: "t2".into(),
                },
            ),
            entry(4, Record::Snapshot { tree: "t1".into() }),
            entry(5, msg(Role::User, "b")),
        ];
        assert_eq!(redo_target(&log), None);
        assert_eq!(history_of(&log).len(), 1);
    }

    #[test]
    fn hidden_checkpoints_are_ignored() {
        let log = vec![
            entry(1, msg(Role::User, "a")),
            entry(2, Record::Snapshot { tree: "t".into() }),
            entry(3, msg(Role::User, "b")),
            entry(
                4,
                Record::Checkpoint {
                    summary: "S".into(),
                    keep_from: 3,
                },
            ),
            entry(
                5,
                Record::Revert {
                    from_seq: 2,
                    after: "t2".into(),
                },
            ),
        ];
        let h = history_of(&log);
        assert_eq!(h.len(), 1);
        assert!(matches!(&h[0].parts[0], Part::Text(t) if t == "a"));
    }

    #[test]
    fn latest_and_listing() {
        let s = Store::memory().unwrap();
        s.create(&info("old", "/p", 1)).unwrap();
        s.create(&info("new", "/p", 5)).unwrap();
        s.create(&info("other", "/q", 9)).unwrap();
        let mut child = info("kid", "/p", 10);
        child.parent_id = Some("new".into());
        s.create(&child).unwrap();
        assert_eq!(s.latest("/p").unwrap().unwrap().id, "new");
        assert_eq!(
            s.list(Some("/p"), false)
                .unwrap()
                .iter()
                .map(|i| i.id.as_str())
                .collect::<Vec<_>>(),
            ["new", "old"]
        );
        assert_eq!(s.list(None, true).unwrap().len(), 4);
        assert!(s.latest("/none").unwrap().is_none());
    }

    #[test]
    fn title_usage_and_delete_cascade() {
        let s = Store::memory().unwrap();
        s.create(&info("p", "/p", 1)).unwrap();
        let mut c = info("c", "/p", 2);
        c.parent_id = Some("p".into());
        s.create(&c).unwrap();
        s.append("c", &msg(Role::User, "x")).unwrap();
        s.set_title("p", "Config refactor").unwrap();
        s.set_usage(
            "p",
            &Usage {
                input: 5,
                output: 6,
                cache_read: 7,
                cache_write: 8,
                ..Default::default()
            },
        )
        .unwrap();
        let p = s.get("p").unwrap().unwrap();
        assert_eq!(p.title.as_deref(), Some("Config refactor"));
        assert_eq!(p.usage.cache_read, 7);
        assert!(s.delete("p").unwrap());
        assert!(s.get("c").unwrap().is_none(), "children go too");
        assert!(s.entries("c").unwrap().is_empty(), "records cascade");
        assert!(!s.delete("p").unwrap());
    }

    #[test]
    fn export_import_round_trip() {
        let s = Store::memory().unwrap();
        s.create(&info("a", "/p", 1)).unwrap();
        s.append("a", &msg(Role::User, "hi")).unwrap();
        s.append(
            "a",
            &Record::Checkpoint {
                summary: "S".into(),
                keep_from: 2,
            },
        )
        .unwrap();
        let e = s.export("a").unwrap();
        let text = serde_json::to_string(&e).unwrap();
        let mut t = Store::memory().unwrap();
        t.import(&serde_json::from_str(&text).unwrap()).unwrap();
        assert_eq!(t.export("a").unwrap(), e);
        assert!(t.import(&e).is_err(), "no duplicate ids");
    }

    #[test]
    fn reopening_a_file_keeps_data() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("db/telchar.db");
        {
            let s = Store::open(&path).unwrap();
            s.create(&info("a", "/p", 1)).unwrap();
            s.append("a", &msg(Role::User, "persisted")).unwrap();
        }
        let s = Store::open(&path).unwrap();
        assert_eq!(s.history("a").unwrap().len(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn database_files_are_owner_only() {
        use std::os::unix::fs::PermissionsExt;
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("telchar.db");
        {
            let s = Store::open(&path).unwrap();
            s.create(&info("a", "/p", 1)).unwrap();
            assert_eq!(mode(&path), 0o600, "a new database is created 0600");
            let wal = d.path().join("telchar.db-wal");
            if wal.exists() {
                assert_eq!(mode(&wal), 0o600);
            }
        }
        // An existing world-readable database is tightened on open.
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        let s = Store::open(&path).unwrap();
        assert_eq!(mode(&path), 0o600);
        assert_eq!(s.history("a").unwrap().len(), 0);
    }

    #[test]
    fn newer_schema_is_refused() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("PRAGMA user_version = 99;").unwrap();
        assert!(Store::init(conn).unwrap_err().to_string().contains("newer"));
    }

    #[test]
    fn session_meta_is_kept_and_deleted_with_the_session() {
        let d = tempfile::tempdir().unwrap();
        let st = Store::open(&d.path().join("s.db")).unwrap();
        assert_eq!(st.meta("s", "k").unwrap(), None);
        st.set_meta("s", "k", Some("a")).unwrap();
        st.set_meta("s", "k", Some("b")).unwrap();
        assert_eq!(st.meta("s", "k").unwrap().as_deref(), Some("b"));
        st.set_meta("s", "k", None).unwrap();
        assert_eq!(st.meta("s", "k").unwrap(), None);
        st.set_meta("s", "k", Some("c")).unwrap();
        st.delete("s").unwrap();
        assert_eq!(st.meta("s", "k").unwrap(), None);
    }

    fn wal_of(path: &Path) -> PathBuf {
        let mut p = path.as_os_str().to_owned();
        p.push("-wal");
        PathBuf::from(p)
    }

    fn wal_len(path: &Path) -> u64 {
        std::fs::metadata(wal_of(path))
            .map(|m| m.len())
            .unwrap_or(0)
    }

    #[test]
    fn telchar_db_names_the_database_unless_empty() {
        let data = || PathBuf::from("/data/telchar/telchar.db");
        let l = location_from(Some("/run/1/telchar.db".into()), data);
        assert_eq!(l.path, PathBuf::from("/run/1/telchar.db"));
        assert!(l.from_env);
        // Empty means unset, as an empty XDG_* variable does (it used to
        // open a temporary database that vanished with the process).
        for var in [None, Some(std::ffi::OsString::new())] {
            let l = location_from(var, data);
            assert_eq!(l.path, data());
            assert!(!l.from_env);
        }
        // Unicode and spaces are kept as given.
        let l = location_from(Some("/tmp/ünï cødé/ŝ.db".into()), data);
        assert_eq!(l.path, PathBuf::from("/tmp/ünï cødé/ŝ.db"));
    }

    /// Regression: `session list` under the wrong data folder created an
    /// empty database (and its folder) there and said "No sessions.".
    #[test]
    fn open_existing_creates_nothing_when_nothing_is_there() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("missing/dir/telchar.db");
        assert!(Store::open_existing(&path).unwrap().is_none());
        assert!(!path.exists());
        assert!(!d.path().join("missing").exists());
        // A dangling symlink is nothing there either; its target isn't
        // created.
        #[cfg(unix)]
        {
            let link = d.path().join("link.db");
            let target = d.path().join("target.db");
            std::os::unix::fs::symlink(&target, &link).unwrap();
            assert!(Store::open_existing(&link).unwrap().is_none());
            assert!(!target.exists());
        }
        // An existing database opens as `open` opens it.
        let path = d.path().join("s.db");
        Store::open(&path)
            .unwrap()
            .create(&info("s", "/p", 1))
            .unwrap();
        let st = Store::open_existing(&path).unwrap().unwrap();
        assert_eq!(st.get("s").unwrap().unwrap().id, "s");
    }

    /// An existing database from before the schema (no tables) is
    /// migrated as `open` always did; a newer one is refused, naming what
    /// to do.
    #[test]
    fn open_existing_keeps_opens_migration_and_its_refusal() {
        let d = tempfile::tempdir().unwrap();
        let old = d.path().join("old.db");
        Connection::open(&old)
            .unwrap()
            .execute_batch("CREATE TABLE unrelated (x);")
            .unwrap();
        let st = Store::open_existing(&old).unwrap().unwrap();
        assert!(st.list(None, true).unwrap().is_empty());
        let newer = d.path().join("newer.db");
        Connection::open(&newer)
            .unwrap()
            .execute_batch("PRAGMA user_version = 99;")
            .unwrap();
        let err = Store::open_existing(&newer).err().unwrap().to_string();
        assert!(
            err.contains("newer") && err.contains("upgrade telchar"),
            "{err}"
        );
    }

    #[test]
    fn a_checkpoint_empties_the_log_so_the_file_alone_has_everything() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("s.db");
        let st = Store::open(&path).unwrap();
        st.create(&info("s", "/p", 1)).unwrap();
        st.append("s", &msg(Role::User, "ünïcødé ✓")).unwrap();
        assert!(wal_len(&path) > 0, "the write went to the log");
        // With this process's own connection still open, as a run's is.
        assert!(checkpoint(&path, CHECKPOINT_WAIT));
        assert_eq!(wal_len(&path), 0);
        let copy = d.path().join("copy.db");
        std::fs::copy(&path, &copy).unwrap();
        let c = Store::open(&copy).unwrap();
        assert_eq!(c.entries("s").unwrap().len(), 1);
        drop(st);
    }

    /// Regression: `session list` asks whether each session is archived,
    /// and that read created the `session_meta` table, so it failed on a
    /// read-only copy ("attempt to write a readonly database") and waited
    /// out the busy timeout, then failed, while a run held the write lock.
    /// The goals plugin's scan at every config load did the same with
    /// `plugin_storage`.
    #[test]
    fn reads_create_no_tables() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("s.db");
        Store::open(&path)
            .unwrap()
            .create(&info("s", "/p", 1))
            .unwrap();
        let writer = Connection::open(&path).unwrap();
        writer.execute_batch("BEGIN IMMEDIATE;").unwrap();
        let st = Store::open(&path).unwrap();
        let t = std::time::Instant::now();
        assert_eq!(st.archived("s").unwrap(), None);
        assert_eq!(st.list_archived(None, false, Some(false)).unwrap().len(), 1);
        assert!(st.plugin_scan("goal", "").unwrap().is_empty());
        assert_eq!(st.plugin_get("goal", "k").unwrap(), None);
        assert!(
            t.elapsed() < std::time::Duration::from_secs(2),
            "{:?}",
            t.elapsed()
        );
        writer.execute_batch("COMMIT;").unwrap();
        // A read-only connection, as a read-only file gets.
        let ro =
            Connection::open_with_flags(&path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        let st = Store {
            conn: std::sync::Mutex::new(ro),
            media_blob: std::sync::atomic::AtomicBool::new(true),
        };
        assert_eq!(st.meta("s", ARCHIVED_META).unwrap(), None);
        assert!(st.plugin_scan("goal", "").unwrap().is_empty());
        // Once something is kept, it's read back as before.
        let rw = Store::open(&path).unwrap();
        rw.archive("s").unwrap();
        rw.plugin_set("goal", "k", &serde_json::json!(1)).unwrap();
        assert!(st.archived("s").unwrap().is_some());
        assert_eq!(
            st.plugin_get("goal", "k").unwrap(),
            Some(serde_json::json!(1))
        );
        assert_eq!(st.plugin_scan("goal", "").unwrap().len(), 1);
    }

    #[test]
    fn a_checkpoint_never_creates_a_database() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("none/s.db");
        assert!(!checkpoint(&path, CHECKPOINT_WAIT));
        assert!(!path.exists() && !d.path().join("none").exists());
        // Nor turns a database without a log into WAL mode.
        let plain = d.path().join("plain.db");
        let c = Connection::open(&plain).unwrap();
        c.execute_batch("CREATE TABLE t (x); INSERT INTO t VALUES (1);")
            .unwrap();
        assert!(checkpoint(&plain, CHECKPOINT_WAIT));
        let mode: String = c
            .query_row("PRAGMA journal_mode", [], |r| r.get(0))
            .unwrap();
        assert_eq!(mode, "delete");
        assert!(!wal_of(&plain).exists());
    }

    /// Another connection in the middle of a read keeps the log from being
    /// emptied: the checkpoint gives up within its bound instead of
    /// waiting, and the log still holds everything.
    #[test]
    fn a_checkpoint_gives_up_within_its_bound_when_a_reader_holds_the_log() {
        for _ in 0..5 {
            let d = tempfile::tempdir().unwrap();
            let path = d.path().join("s.db");
            let st = Store::open(&path).unwrap();
            st.create(&info("s", "/p", 1)).unwrap();
            let reader = Connection::open(&path).unwrap();
            reader
                .execute_batch("BEGIN; SELECT * FROM session;")
                .unwrap();
            st.append("s", &msg(Role::User, "after the read began"))
                .unwrap();
            let t = std::time::Instant::now();
            assert!(!checkpoint(&path, std::time::Duration::from_millis(100)));
            assert!(
                t.elapsed() < std::time::Duration::from_secs(5),
                "{:?}",
                t.elapsed()
            );
            reader.execute_batch("COMMIT;").unwrap();
            assert_eq!(st.entries("s").unwrap().len(), 1);
            // Once the reader is done, it goes through.
            assert!(checkpoint(&path, CHECKPOINT_WAIT));
            assert_eq!(wal_len(&path), 0);
        }
    }

    /// The wait `telchar run` gives its checkpoint is the one D73 and the
    /// docs promise (half a second per lock), and with a reader holding
    /// the log it gives up well within a few of them. Regression guard: the
    /// run's own wait was untested, so a store-sized wait (5 s) passed.
    #[test]
    fn the_wait_a_run_gives_its_checkpoint_is_half_a_second_per_lock() {
        assert!(
            CHECKPOINT_WAIT <= std::time::Duration::from_millis(500),
            "{CHECKPOINT_WAIT:?}"
        );
        for _ in 0..5 {
            let d = tempfile::tempdir().unwrap();
            let path = d.path().join("s.db");
            let st = Store::open(&path).unwrap();
            st.create(&info("s", "/p", 1)).unwrap();
            let reader = Connection::open(&path).unwrap();
            reader
                .execute_batch("BEGIN; SELECT * FROM session;")
                .unwrap();
            st.append("s", &msg(Role::User, "after the read began"))
                .unwrap();
            let t = std::time::Instant::now();
            assert!(!checkpoint(&path, CHECKPOINT_WAIT));
            // Two locks at most (writers, then readers), with room for a
            // slow machine; a 5 s wait can't pass.
            assert!(
                t.elapsed() < std::time::Duration::from_millis(2500),
                "{:?}",
                t.elapsed()
            );
            reader.execute_batch("COMMIT;").unwrap();
        }
    }

    /// Hold the write lock on the database at `path` from now for `ms`,
    /// as another process writing would; joining the handle waits until
    /// it's let go.
    fn hold_write_lock(path: &Path, ms: u64) -> std::thread::JoinHandle<()> {
        let c = Connection::open(path).unwrap();
        c.execute_batch("BEGIN IMMEDIATE;").unwrap();
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(ms));
            c.execute_batch("COMMIT;").unwrap();
        })
    }

    /// Regression (#386): the artifact index's one-time setup, which a
    /// session's delete runs on a database that never kept an artifact,
    /// read and then wrote in a deferred transaction. SQLite refuses that
    /// upgrade at once, without the busy wait, while another connection
    /// writes (here, as in the issue, a stopped automation's lease work),
    /// so the delete failed with "database is locked". It takes the write
    /// lock first now, and waits its turn.
    #[test]
    fn the_artifact_index_setup_waits_for_another_writer() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("s.db");
        let st = Store::open(&path).unwrap();
        st.create(&info("s", "/p", 1)).unwrap();
        // The index's tables are there and its path index isn't, as on a
        // new database just after the setup created them (or an old one).
        st.with_conn(|c| {
            c.execute_batch(crate::artifact::TABLE)?;
            Ok(c.execute_batch(crate::artifact::VERSIONS_TABLE)?)
        })
        .unwrap();
        let writer = hold_write_lock(&path, 300);
        let r = st.with_conn(|c| Ok(crate::artifact::forget(c, "s")?));
        writer.join().unwrap();
        r.unwrap();
        let indexed: bool = st
            .with_conn(|c| {
                Ok(c.query_row(
                    "SELECT EXISTS (SELECT 1 FROM sqlite_master WHERE name = 'artifact_live_path')",
                    [],
                    |r| r.get(0),
                )?)
            })
            .unwrap();
        assert!(indexed);
        // And a delete on such a database goes through while another
        // connection writes.
        st.with_conn(|c| Ok(c.execute_batch("DROP INDEX artifact_live_path;")?))
            .unwrap();
        let writer = hold_write_lock(&path, 300);
        let r = st.delete("s");
        writer.join().unwrap();
        assert!(r.unwrap());
    }

    /// A user's writes (delete, rename, permissions, archive, import, a
    /// fork, ...) wait out another connection's write lock past the busy
    /// timeout and then go through, as appends do (#386), instead of
    /// failing with "database is locked".
    #[test]
    fn user_writes_wait_out_another_writer_past_the_busy_timeout() {
        type Write = Box<dyn Fn(&mut Store) -> Result<()>>;
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("s.db");
        // The lock is held past the busy timeout's share of one try
        // (`TRY_WAIT`), so each write goes through only by trying again.
        let mut st = Store::open(&path).unwrap();
        let writes: Vec<(&str, Write)> = vec![
            ("create", Box::new(|s| s.create(&info("s", "/p", 1)))),
            (
                "create a child",
                Box::new(|s| {
                    s.create(&Info {
                        parent_id: Some("s".into()),
                        ..info("c", "/p", 1)
                    })
                }),
            ),
            (
                "append",
                Box::new(|s| s.append("s", &msg(Role::User, "hi")).map(|_| ())),
            ),
            ("set_title", Box::new(|s| s.set_title("s", "t"))),
            (
                "set_directory",
                Box::new(|s| s.set_directory("s", "/q").map(|_| ())),
            ),
            (
                "set_selection",
                Box::new(|s| s.set_selection("s", "a", "m")),
            ),
            (
                "set_usage",
                Box::new(|s| s.set_usage("s", &Usage::default())),
            ),
            ("set_meta", Box::new(|s| s.set_meta("s", "k", Some("v")))),
            ("set_permissions", Box::new(|s| s.set_permissions("s", &[]))),
            ("archive", Box::new(|s| s.archive("s"))),
            ("unarchive", Box::new(|s| s.unarchive("s"))),
            (
                "set_idle",
                Box::new(|s| s.set_idle("s", "succeeded").map(|_| ())),
            ),
            (
                "view",
                Box::new(|s| {
                    let idle = s.read_state("s")?.idle.unwrap();
                    s.view("s", idle)
                }),
            ),
            (
                "put_context",
                Box::new(|s| s.put_context("s", "k", &serde_json::json!(1))),
            ),
            ("remove_context", Box::new(|s| s.remove_context("s", "k"))),
            (
                "lease_session",
                Box::new(|s| s.lease_session("s", "me", 1000).map(|_| ())),
            ),
            (
                "release_session",
                Box::new(|s| s.release_session("s", "me")),
            ),
            (
                "plugin_set",
                Box::new(|s| s.plugin_set("p", "k", &serde_json::json!(1))),
            ),
            ("plugin_remove", Box::new(|s| s.plugin_remove("p", "k"))),
            (
                "put_blob",
                Box::new(|s| s.put_blob("job", b"bytes", "text/plain").map(|_| ())),
            ),
            ("release_blobs", Box::new(|s| s.release_blobs("job"))),
            (
                "migrate_media",
                Box::new(|s| s.migrate_media("s").map(|_| ())),
            ),
            ("fork", Box::new(|s| s.fork("s", "f").map(|_| ()))),
            (
                "take_fork_notice",
                Box::new(|s| s.take_fork_notice("f").map(|_| ())),
            ),
            (
                "import",
                Box::new(|s| {
                    s.import(&Export {
                        info: info("i", "/p", 1),
                        entries: Vec::new(),
                    })
                }),
            ),
            (
                "delete",
                Box::new(|s| {
                    assert!(s.delete("s")?);
                    Ok(())
                }),
            ),
        ];
        for (what, write) in writes {
            let writer = hold_write_lock(&path, 200);
            let r = write(&mut st);
            writer.join().unwrap();
            r.unwrap_or_else(|e| panic!("{what}: {e:#}"));
        }
        assert!(st.get("s").unwrap().is_none());
        assert!(st.get("c").unwrap().is_none(), "its child went with it");
        assert_eq!(st.meta("s", "k").unwrap(), None);
        assert!(st.get("f").unwrap().is_some() && st.get("i").unwrap().is_some());
    }

    /// A write that fails for a reason other than a busy database fails at
    /// once, with that reason, and a delete that fails leaves the session
    /// whole: its rows go in one transaction.
    #[test]
    fn a_write_refused_for_another_reason_fails_at_once() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("s.db");
        let st = Store::open(&path).unwrap();
        st.create(&info("s", "/p", 1)).unwrap();
        st.set_meta("s", "k", Some("v")).unwrap();
        st.with_conn(|c| {
            Ok(c.execute_batch(
                "CREATE TRIGGER refuse BEFORE DELETE ON session
                 BEGIN SELECT RAISE(ABORT, 'refused by a trigger'); END;
                 CREATE TRIGGER refuse_title BEFORE UPDATE OF title ON session
                 BEGIN SELECT RAISE(ABORT, 'refused by a trigger'); END;",
            )?)
        })
        .unwrap();
        let t = std::time::Instant::now();
        let e = st.delete("s").unwrap_err();
        assert!(format!("{e:#}").contains("refused by a trigger"), "{e:#}");
        let e = st.set_title("s", "t").unwrap_err();
        assert!(format!("{e:#}").contains("refused by a trigger"), "{e:#}");
        assert!(
            t.elapsed() < std::time::Duration::from_secs(2),
            "{:?}",
            t.elapsed()
        );
        assert!(st.get("s").unwrap().is_some());
        assert_eq!(st.meta("s", "k").unwrap().as_deref(), Some("v"));
    }

    /// The retry only retries a busy database, and only until it's free.
    #[test]
    fn the_busy_retry_retries_only_a_busy_database() {
        let err = |code| rusqlite::Error::SqliteFailure(rusqlite::ffi::Error::new(code), None);
        let mut tries = 0;
        let soon = std::time::Instant::now() + std::time::Duration::from_secs(30);
        let r: Result<()> = retry_busy_until(soon, || {
            tries += 1;
            Err(err(rusqlite::ffi::SQLITE_CONSTRAINT))
        });
        assert!(r.is_err());
        assert_eq!(tries, 1);
        // SQLITE_LOCKED is a conflict within one connection (no shared
        // cache): waiting never clears it.
        let mut tries = 0;
        let r: Result<()> = retry_busy_until(soon, || {
            tries += 1;
            Err(err(rusqlite::ffi::SQLITE_LOCKED))
        });
        assert!(r.is_err());
        assert_eq!(tries, 1);
        let mut tries = 0;
        retry_busy_until(soon, || {
            tries += 1;
            if tries < 3 {
                Err(err(rusqlite::ffi::SQLITE_BUSY))
            } else {
                Ok(())
            }
        })
        .unwrap();
        assert_eq!(tries, 3);
    }

    /// A write waiting for another connection's lock lets go of the store
    /// between tries, so a read on the same store from another thread
    /// goes through at once instead of waiting with it (it waited out the
    /// whole retry, up to half a minute).
    #[test]
    fn a_read_goes_through_while_a_write_on_the_same_store_waits() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("s.db");
        let st = std::sync::Arc::new(Store::open(&path).unwrap());
        st.create(&info("s", "/p", 1)).unwrap();
        let writer = hold_write_lock(&path, 2000);
        let waiting = {
            let st = st.clone();
            std::thread::spawn(move || st.set_title("s", "renamed"))
        };
        std::thread::sleep(std::time::Duration::from_millis(300));
        let t = std::time::Instant::now();
        assert_eq!(st.get("s").unwrap().unwrap().title, None);
        assert!(st.meta("s", "k").unwrap().is_none());
        assert!(
            t.elapsed() < std::time::Duration::from_millis(1000),
            "{:?}",
            t.elapsed()
        );
        assert!(!waiting.is_finished(), "the write still waits");
        writer.join().unwrap();
        waiting.join().unwrap().unwrap();
        assert_eq!(
            st.get("s").unwrap().unwrap().title.as_deref(),
            Some("renamed")
        );
    }

    /// A write gives up once its bound has passed, with "database is
    /// locked", not long after; a person's writes have the shorter bound.
    #[test]
    fn a_write_gives_up_within_its_bound() {
        assert!(USER_WRITE_WAIT < BACKGROUND_WRITE_WAIT);
        assert!(USER_WRITE_WAIT <= std::time::Duration::from_secs(10));
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("s.db");
        let st = Store::open(&path).unwrap();
        st.create(&info("s", "/p", 1)).unwrap();
        let writer = hold_write_lock(&path, 2000);
        let t = std::time::Instant::now();
        let e = st
            .write_within(std::time::Duration::from_millis(300), |c| {
                c.execute("UPDATE session SET title = 't' WHERE id = 's'", [])
            })
            .unwrap_err();
        let took = t.elapsed();
        writer.join().unwrap();
        assert!(format!("{e:#}").contains("locked"), "{e:#}");
        assert!(
            took >= std::time::Duration::from_millis(300)
                && took < std::time::Duration::from_millis(1200),
            "{took:?}"
        );
    }

    /// Dropping a turn lease while another connection holds the database
    /// doesn't block the thread dropping it (a runtime's, a UI's): one
    /// short try, then the release waits its turn in the background.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_dropped_lease_never_waits_long_for_the_lock() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("s.db");
        let st = Store::open(&path).unwrap();
        st.create(&info("s", "/p", 1)).unwrap();
        let lease = TurnLease::acquire(&path, "s", "me", false, || {})
            .await
            .unwrap();
        assert_eq!(st.session_holder("s").unwrap().as_deref(), Some("me"));
        let writer = hold_write_lock(&path, 1500);
        let t = std::time::Instant::now();
        drop(lease);
        assert!(
            t.elapsed() < std::time::Duration::from_millis(800),
            "{:?}",
            t.elapsed()
        );
        tokio::task::spawn_blocking(move || writer.join().unwrap())
            .await
            .unwrap();
        let end = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while st.session_holder("s").unwrap().is_some() {
            assert!(
                std::time::Instant::now() < end,
                "the lease was never released"
            );
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    }

    /// A family of `n` children (half of them with a child of their own)
    /// under session `root`, each with a meta row and a bucket.
    fn family(st: &Store, path: &Path, root: &str, n: usize) -> Vec<String> {
        let buckets = crate::session_bucket::Buckets::beside(path);
        let mut all = vec![root.to_string()];
        st.create(&info(root, "/p", 1)).unwrap();
        for i in 0..n {
            let parent = if i % 2 == 1 {
                format!("{root}_c{}", i - 1)
            } else {
                root.to_string()
            };
            let id = format!("{root}_c{i}");
            st.create(&Info {
                parent_id: Some(parent),
                ..info(&id, "/p", 1)
            })
            .unwrap();
            all.push(id);
        }
        for id in &all {
            st.set_meta(id, "k", Some("v")).unwrap();
            buckets.make(id).unwrap();
        }
        all
    }

    /// Give each of `ids` `n` records of about 1 KB, in one transaction.
    fn add_records(st: &Store, ids: &[String], n: i64) {
        let body = serde_json::to_string(&Record::Message {
            message: Message::user("x".repeat(1000)),
        })
        .unwrap();
        st.with_conn(|c| {
            c.execute_batch("BEGIN")?;
            for id in ids {
                for seq in 1..=n {
                    c.execute(
                        "INSERT INTO record (session_id, seq, created, body) VALUES (?1, ?2, 1, ?3)",
                        params![id, seq, body],
                    )?;
                }
            }
            Ok(c.execute_batch("COMMIT")?)
        })
        .unwrap();
    }

    /// Deleting a large family never holds the write lock for all of it,
    /// only for one session at a time: the lock is free again between one
    /// session's delete and the next. Measured from another connection
    /// that tries for the lock without waiting, about every millisecond:
    /// between the first probe that found it taken and the last, it must
    /// find it free again, in separate stretches, at least once in every
    /// 40 probes. A probe misses most gaps between two sessions' writes
    /// (they're short: only the session's bucket goes between), so it
    /// can't count one per session: on a Mac it sees about one in 5. Held
    /// for the whole family in one transaction, as the delete was before,
    /// it sees none, and a delete in a few large transactions only a few.
    /// Families are deleted until the probes taken while they were being
    /// deleted are enough to judge by (#434's review: a fast delete or a
    /// starved prober takes few). Not judged by how long one taken stretch
    /// lasts: on a shared CI runner one scheduling stall makes a stretch
    /// many times one session's delete (#434). A writer waiting on
    /// SQLite's busy timeout instead backs off between polls and can lose
    /// to a run of short transactions on a slow machine, which is no
    /// measure of the hold (#389's CI).
    #[test]
    fn a_family_delete_holds_the_lock_for_one_session_at_a_time() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("s.db");
        let st = Store::open(&path).unwrap();
        let buckets = crate::session_bucket::Buckets::beside(&path);
        // Probes taken while families were deleted (from the first that
        // found the lock taken to the last), and the free stretches among
        // them: each a release of the lock between two writes.
        let (mut during, mut released, mut free, mut taken) = (0, 0, 0, 0);
        let mut rounds = 0;
        while during < 300 {
            if rounds == 10 {
                assert!(taken > 0, "no probe ever found the lock taken");
                panic!(
                    "only {during} probes while {rounds} families were deleted: too few to judge"
                );
            }
            let root = format!("root{rounds}");
            rounds += 1;
            let all = family(&st, &path, &root, 400);
            add_records(&st, &all, 200);
            let probe = Connection::open(&path).unwrap();
            probe.busy_timeout(std::time::Duration::ZERO).unwrap();
            let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let prober = {
                let stop = stop.clone();
                std::thread::spawn(move || {
                    // Each probe in order: whether it found the lock free.
                    let mut seen = Vec::new();
                    while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                        match probe.execute_batch("BEGIN IMMEDIATE; ROLLBACK;") {
                            Ok(()) => seen.push(true),
                            Err(e) if is_busy(&e) => seen.push(false),
                            Err(e) => panic!("{e}"),
                        }
                        std::thread::sleep(std::time::Duration::from_millis(1));
                    }
                    seen
                })
            };
            std::thread::sleep(std::time::Duration::from_millis(20));
            assert!(st.delete(&root).unwrap());
            stop.store(true, std::sync::atomic::Ordering::Relaxed);
            let seen = prober.join().unwrap();
            for id in &all {
                assert!(st.get(id).unwrap().is_none(), "{id}");
                assert!(!buckets.exists(id), "{id}");
            }
            free += seen.iter().filter(|&&f| f).count();
            taken += seen.iter().filter(|&&f| !f).count();
            // A delete too fast for any probe to find the lock taken
            // tells nothing: the next family is judged instead.
            let Some(first) = seen.iter().position(|&f| !f) else {
                continue;
            };
            let last = seen.iter().rposition(|&f| !f).unwrap();
            during += last + 1 - first;
            released += seen[first..=last]
                .windows(2)
                .filter(|w| !w[0] && w[1])
                .count();
        }
        assert!(
            released > 0 && released * 40 >= during,
            "the lock was seen released {released} times in {during} probes while {rounds} \
             families of 401 sessions were deleted ({} probes in all: {free} found it free, \
             {taken} taken)",
            free + taken
        );
    }

    /// A family delete that fails at the parent has deleted its children
    /// (rows and buckets): the parent, its meta and its bucket stay, and
    /// deleting it again finishes the job.
    #[test]
    fn a_family_delete_that_fails_at_the_parent_keeps_the_parent_whole() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("s.db");
        let st = Store::open(&path).unwrap();
        let all = family(&st, &path, "p", 4);
        let buckets = crate::session_bucket::Buckets::beside(&path);
        st.with_conn(|c| {
            Ok(c.execute_batch(
                "CREATE TRIGGER refuse BEFORE DELETE ON session WHEN OLD.id = 'p'
                 BEGIN SELECT RAISE(ABORT, 'refused by a trigger'); END;",
            )?)
        })
        .unwrap();
        let e = st.delete("p").unwrap_err();
        assert!(format!("{e:#}").contains("refused by a trigger"), "{e:#}");
        for child in &all[1..] {
            assert!(st.get(child).unwrap().is_none(), "{child}");
            assert_eq!(st.meta(child, "k").unwrap(), None);
            assert!(!buckets.exists(child), "{child}");
        }
        assert!(st.get("p").unwrap().is_some());
        assert_eq!(st.meta("p", "k").unwrap().as_deref(), Some("v"));
        assert!(buckets.exists("p"));
        st.with_conn(|c| Ok(c.execute_batch("DROP TRIGGER refuse;")?))
            .unwrap();
        assert!(st.delete("p").unwrap());
        assert!(st.get("p").unwrap().is_none() && !buckets.exists("p"));
    }

    /// A family delete that fails at a child leaves that child, its bucket
    /// and its parent whole: no parent is deleted before its children.
    #[test]
    fn a_family_delete_that_fails_at_a_child_keeps_it_and_its_parent() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("s.db");
        let st = Store::open(&path).unwrap();
        family(&st, &path, "p", 2);
        let buckets = crate::session_bucket::Buckets::beside(&path);
        // p_c1 is p_c0's child.
        st.with_conn(|c| {
            Ok(c.execute_batch(
                "CREATE TRIGGER refuse BEFORE DELETE ON session WHEN OLD.id = 'p_c1'
                 BEGIN SELECT RAISE(ABORT, 'refused by a trigger'); END;",
            )?)
        })
        .unwrap();
        assert!(st.delete("p").is_err());
        for id in ["p", "p_c0", "p_c1"] {
            assert!(st.get(id).unwrap().is_some(), "{id}");
            assert_eq!(st.meta(id, "k").unwrap().as_deref(), Some("v"), "{id}");
            assert!(buckets.exists(id), "{id}");
        }
    }

    /// A child added between the family's read and its parent's delete is
    /// deleted too, never left without its parent.
    #[test]
    fn a_child_added_during_a_family_delete_goes_too() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("s.db");
        let st = Store::open(&path).unwrap();
        family(&st, &path, "p", 2);
        // A child of p appears the moment p_c1's row goes.
        st.with_conn(|c| {
            Ok(c.execute_batch(
                "CREATE TRIGGER late AFTER DELETE ON session WHEN OLD.id = 'p_c1'
                 BEGIN INSERT INTO session (id, directory, title, agent, model, parent_id, created, updated, usage)
                 VALUES ('p_late', '/p', NULL, 'build', 'p/m', 'p', 1, 1, '{}'); END;",
            )?)
        })
        .unwrap();
        assert!(st.delete("p").unwrap());
        for id in ["p", "p_c0", "p_c1", "p_late"] {
            assert!(st.get(id).unwrap().is_none(), "{id}");
        }
    }
}
