//! `remote.db`: paired devices, their grants, the audit log, push tokens
//! and unlock keys. SQLite, owner-only (0600), like the session store.
//!
//! A device's id is the node id its connection authenticated, never
//! anything a device says about itself.

use anyhow::{anyhow, Context, Result};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

const SCHEMA_VERSION: i32 = 1;

/// What a grant gives: control of the session, always (D62). There's no
/// watch-only grant. It's still written as `"scope": "control"` (in
/// remote.db, on the control socket and to phones) so older readers keep
/// working, and it reads only `"control"`: anything else is refused,
/// never taken as control.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Control;

impl Control {
    pub const NAME: &'static str = "control";
}

impl Serialize for Control {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(Control::NAME)
    }
}

impl<'de> Deserialize<'de> for Control {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Control, D::Error> {
        let s = String::deserialize(d)?;
        if s == Control::NAME {
            Ok(Control)
        } else {
            Err(serde::de::Error::custom(format!(
                "a grant's scope is \"control\", not {s:?}: watch-only grants are no longer supported"
            )))
        }
    }
}

/// The audit detail of a watch grant deleted as remote.db opens.
pub const WATCH_REMOVED: &str = "watch grants are no longer supported";

/// The session of an all-sessions grant, which earlier builds made and
/// which is no longer allowed (D81): such a row is deleted as remote.db
/// opens, is never read, and can't be written.
pub const ALL_SESSIONS: &str = "*";

/// The audit detail of an all-sessions grant deleted as remote.db opens.
pub const ALL_REMOVED: &str = "all-sessions grants are no longer supported";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Grant {
    /// A session id (never [`ALL_SESSIONS`], D81).
    pub session: String,
    /// Always `control`; written for older readers.
    #[serde(default)]
    pub scope: Control,
    pub granted: i64,
}

/// What [`Store::grant`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GrantResult {
    /// The device has the session now, and didn't before.
    Added,
    /// It already had it: nothing changed.
    Already,
    /// It isn't a paired, unrevoked device.
    NotPaired,
}

/// A passkey the device registered for unlocking terminals (T4): ES256,
/// its DER SubjectPublicKeyInfo as standard base64 with padding.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnlockKey {
    pub alg: String,
    pub spki: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Device {
    /// The device's node id, lower-case hex.
    pub id: String,
    pub name: String,
    pub platform: String,
    pub paired: i64,
    /// When it was revoked; a revoked device is no longer paired.
    pub revoked: Option<i64>,
    pub unlock_key: Option<UnlockKey>,
    pub grants: Vec<Grant>,
}

/// A push token a device registered (`push` in its claim).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Push {
    pub kind: String,
    pub token: String,
}

/// One audit entry: what a device (or the terminal) did, never content.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Audit {
    pub ts: i64,
    pub device: Option<String>,
    pub action: String,
    pub session: Option<String>,
    pub detail: Option<String>,
}

pub struct Store {
    conn: Mutex<Connection>,
    /// The time in milliseconds: [`now_ms`], or a test's clock.
    clock: Clock,
    /// Opened read-only (`telchar remote log`): never pruned or written.
    read_only: bool,
    /// When the audit log was last pruned (or a prune last tried), by
    /// `clock`; none yet.
    pruned: Mutex<Option<i64>>,
    /// The most rows one prune deletes per rule.
    batch: i64,
    /// Set once a failed prune has been reported on stderr.
    warned: &'static AtomicBool,
}

type Clock = Box<dyn Fn() -> i64 + Send + Sync>;

/// How a store is opened: its clock, how many rows one prune deletes per
/// rule, whether opening prunes the audit log, and the flag that says a
/// failed prune was reported. Tests set their own.
struct Opening {
    clock: Clock,
    batch: i64,
    prune: bool,
    warned: &'static AtomicBool,
}

impl Opening {
    fn new() -> Opening {
        Opening {
            clock: Box::new(now_ms),
            batch: AUDIT_PRUNE_BATCH,
            prune: true,
            warned: &PRUNE_FAILURE_REPORTED,
        }
    }
}

/// Whether this process has reported a failed prune: only the first is.
static PRUNE_FAILURE_REPORTED: AtomicBool = AtomicBool::new(false);

/// The most read marks one device keeps (the oldest go first).
pub const MAX_READ_MARKS: usize = 5000;

/// How long an audit entry is kept, of every action (#299).
pub const AUDIT_KEEP_DAYS: i64 = 90;

/// The audit actions an owner's own decision makes, at the terminal or with
/// a `telchar remote` command, or that change which devices may connect:
/// pairings, grants, revokes and refused pairings. They're never cut by
/// count, only aged out, so no flood of other entries can push this record
/// out.
const AUDIT_OWNER_ACTIONS: &[&str] = &[
    "paired",
    "grant_added",
    "grant_removed",
    "revoked",
    "pairing_refused",
];

/// Failed pairing claims, which a phone can cause without the owner: kept
/// to [`AUDIT_MAX_CLAIM_ROWS`] of their own, so they can't push other
/// entries out, nor other entries them.
const AUDIT_CLAIM_ACTIONS: &[&str] = &["claim_failed", "claim_locked"];

/// The most claim entries ([`AUDIT_CLAIM_ACTIONS`]) kept (#299).
pub const AUDIT_MAX_CLAIM_ROWS: i64 = 10_000;

/// The most entries of every other action kept that name no device (the
/// gateway's own, #299): past it, the oldest go. Every action not named in
/// [`AUDIT_OWNER_ACTIONS`] or [`AUDIT_CLAIM_ACTIONS`] counts here or in
/// [`AUDIT_MAX_DEVICE_ROWS`], a new one included, until someone decides
/// to list it there.
pub const AUDIT_MAX_ROWS: i64 = 10_000;

/// The most entries of every other action kept per device (D124): a
/// device that floods can push out only its own record. A session a phone
/// started writes `grant_started`, counted here, not `grant_added`.
pub const AUDIT_MAX_DEVICE_ROWS: i64 = 5_000;

/// How often a write prunes the audit log, at most.
const AUDIT_PRUNE_EVERY_MS: i64 = 60 * 60 * 1000;

/// The most rows one prune deletes, per rule, so a prune's work stays
/// bounded however big an older Telchar let the table grow; the next
/// prune takes the rest.
const AUDIT_PRUNE_BATCH: i64 = 5_000;

pub fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

/// `actions` as SQL string literals, comma-separated. They're constants
/// here, plain lower-case words, never anything a phone sent.
fn sql_list(actions: &[&str]) -> String {
    debug_assert!(actions
        .iter()
        .all(|a| a.bytes().all(|b| b.is_ascii_lowercase() || b == b'_')));
    actions
        .iter()
        .map(|a| format!("'{a}'"))
        .collect::<Vec<_>>()
        .join(", ")
}

/// The line reporting a failed prune, the first time `reported` is asked
/// in this process; none after. It names the error, never a row.
fn first_prune_failure(reported: &AtomicBool, e: &anyhow::Error) -> Option<String> {
    (!reported.swap(true, Ordering::SeqCst)).then(|| {
        format!(
            "telchar: couldn't prune the audit log in remote.db (said once; it's tried again later): {e:#}"
        )
    })
}

impl Store {
    /// Open (creating, owner-only) the database at `path`.
    pub fn open(path: &Path) -> Result<Store> {
        Store::open_with(path, Opening::new())
    }

    /// [`Store::open`], for a command that only reads: it still creates and
    /// migrates, but doesn't prune the audit log (`telchar remote devices`
    /// and `status`).
    pub fn open_unpruned(path: &Path) -> Result<Store> {
        Store::open_with(
            path,
            Opening {
                prune: false,
                ..Opening::new()
            },
        )
    }

    fn open_with(path: &Path, opening: Opening) -> Result<Store> {
        crate::paths::ensure_parent(path)
            .with_context(|| format!("creating {}", path.parent().unwrap_or(path).display()))?;
        if !path.exists() {
            crate::paths::creating_database();
            // Never truncating: another process may have created and
            // written the database since `exists` said nothing was there.
            let _ = crate::paths::create_private_new(path);
        }
        let conn = Connection::open(path).with_context(|| format!("opening {}", path.display()))?;
        let store = Store::init_with(conn, opening)?;
        let name = path.as_os_str().to_owned();
        for suffix in ["", "-wal", "-shm", "-journal"] {
            let mut p = name.clone();
            p.push(suffix);
            crate::paths::tighten(Path::new(&p))?;
        }
        Ok(store)
    }

    /// Every device's id and name, revoked ones too, from the database at
    /// `path`, opened read-only: nothing is created, migrated, pruned or
    /// written (`telchar remote log`, D121).
    pub fn read_names(path: &Path) -> Result<Vec<(String, String)>> {
        let s = Store::open_read_only(path, Opening::new())?;
        let conn = s.conn.lock().unwrap();
        let mut st = conn.prepare("SELECT id, name FROM devices ORDER BY id")?;
        let rows = st
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<Vec<(String, String)>>>()?;
        Ok(rows)
    }

    /// The database at `path`, opened read-only: nothing is created,
    /// migrated, pruned or written.
    fn open_read_only(path: &Path, opening: Opening) -> Result<Store> {
        let conn = Connection::open_with_flags(
            path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .with_context(|| format!("opening {}", path.display()))?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        Ok(Store::opened(conn, opening, true))
    }

    /// An in-memory store, for tests.
    pub fn memory() -> Result<Store> {
        Store::init_with(Connection::open_in_memory()?, Opening::new())
    }

    /// The store on `conn`, its audit log pruned when `opening` says so,
    /// unless it's read-only.
    fn opened(conn: Connection, opening: Opening, read_only: bool) -> Store {
        let s = Store {
            conn: Mutex::new(conn),
            clock: opening.clock,
            read_only,
            pruned: Mutex::new(None),
            batch: opening.batch,
            warned: opening.warned,
        };
        if opening.prune {
            s.prune_audit();
        }
        s
    }

    fn init_with(conn: Connection, opening: Opening) -> Result<Store> {
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        let _ = conn.execute_batch("PRAGMA journal_mode = WAL;");
        let version: i32 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        if version > SCHEMA_VERSION {
            return Err(anyhow!(
                "remote.db is from a newer Telchar (schema {version}); upgrade to use it"
            ));
        }
        // IMMEDIATE takes the write lock first, so the busy timeout applies:
        // a deferred transaction that reads and then writes fails at once in
        // WAL mode when another connection wrote in between.
        conn.execute_batch(
            "BEGIN IMMEDIATE;
             CREATE TABLE IF NOT EXISTS devices (
               id TEXT PRIMARY KEY,
               name TEXT NOT NULL,
               platform TEXT NOT NULL,
               paired INTEGER NOT NULL,
               revoked INTEGER,
               unlock_alg TEXT,
               unlock_spki TEXT
             );
             CREATE TABLE IF NOT EXISTS grants (
               device TEXT NOT NULL,
               session TEXT NOT NULL,
               scope TEXT NOT NULL,
               granted INTEGER NOT NULL,
               PRIMARY KEY (device, session)
             );
             CREATE TABLE IF NOT EXISTS audit (
               id INTEGER PRIMARY KEY AUTOINCREMENT,
               ts INTEGER NOT NULL,
               device TEXT,
               action TEXT NOT NULL,
               session TEXT,
               detail TEXT
             );
             CREATE TABLE IF NOT EXISTS push_tokens (
               device TEXT PRIMARY KEY,
               kind TEXT NOT NULL,
               token TEXT NOT NULL,
               updated INTEGER NOT NULL
             );
             CREATE TABLE IF NOT EXISTS read_marks (
               device TEXT NOT NULL,
               session TEXT NOT NULL,
               seq INTEGER NOT NULL,
               at INTEGER NOT NULL,
               PRIMARY KEY (device, session)
             );
             PRAGMA user_version = 1;
             COMMIT;",
        )?;
        Store::drop_watch_grants(&conn, (opening.clock)())?;
        Ok(Store::opened(conn, opening, false))
    }

    /// Delete every grant that isn't `control` (D62) or is on every
    /// session (`*`, D81), each with a `grant_removed` audit entry. Only
    /// development builds made `watch` grants; one is never turned into
    /// control, which would grant more than the person allowed. An
    /// all-sessions grant becomes nothing: the device stays paired with
    /// its grants on single sessions. The schema is unchanged, so an older
    /// Telchar still opens the file.
    fn drop_watch_grants(conn: &Connection, now: i64) -> Result<()> {
        conn.execute_batch("BEGIN IMMEDIATE;")?;
        let r = (|| -> Result<()> {
            conn.execute(
                "INSERT INTO audit (ts, device, action, session, detail)
                 SELECT ?1, device, 'grant_removed', session,
                   CASE WHEN scope IS NOT 'control' THEN ?2 ELSE ?3 END FROM grants
                 WHERE scope IS NOT 'control' OR session = ?4 ORDER BY device, session",
                params![now, WATCH_REMOVED, ALL_REMOVED, ALL_SESSIONS],
            )?;
            conn.execute(
                "DELETE FROM grants WHERE scope IS NOT 'control' OR session = ?1",
                [ALL_SESSIONS],
            )?;
            Ok(())
        })();
        match r {
            Ok(()) => conn.execute_batch("COMMIT;")?,
            Err(e) => {
                let _ = conn.execute_batch("ROLLBACK;");
                return Err(e);
            }
        }
        Ok(())
    }

    /// Record a pairing the terminal allowed: the device (new, or paired
    /// again after a revoke), and `grant`, which replaces any grant it had
    /// on the same session (`grant` is its session: a grant is always
    /// control, and never on every session, D81). Its unlock key and push
    /// token are replaced when the claim carried new ones.
    pub fn pair(
        &self,
        id: &str,
        name: &str,
        platform: &str,
        unlock_key: Option<&UnlockKey>,
        push: Option<&Push>,
        grant: Option<&str>,
    ) -> Result<()> {
        if grant == Some(ALL_SESSIONS) {
            return Err(anyhow!("{ALL_REMOVED}"));
        }
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let now = now_ms();
        let active: bool = tx
            .query_row(
                "SELECT revoked IS NULL FROM devices WHERE id = ?1",
                [id],
                |r| r.get(0),
            )
            .optional()?
            .unwrap_or(false);
        if active {
            tx.execute(
                "UPDATE devices SET name = ?2, platform = ?3 WHERE id = ?1",
                params![id, name, platform],
            )?;
        } else {
            tx.execute("DELETE FROM grants WHERE device = ?1", [id])?;
            tx.execute(
                "INSERT INTO devices (id, name, platform, paired, revoked, unlock_alg, unlock_spki)
                 VALUES (?1, ?2, ?3, ?4, NULL, NULL, NULL)
                 ON CONFLICT(id) DO UPDATE SET name = ?2, platform = ?3, paired = ?4,
                   revoked = NULL, unlock_alg = NULL, unlock_spki = NULL",
                params![id, name, platform, now],
            )?;
        }
        if let Some(k) = unlock_key {
            tx.execute(
                "UPDATE devices SET unlock_alg = ?2, unlock_spki = ?3 WHERE id = ?1",
                params![id, k.alg, k.spki],
            )?;
        }
        if let Some(p) = push {
            tx.execute(
                "INSERT INTO push_tokens (device, kind, token, updated) VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(device) DO UPDATE SET kind = ?2, token = ?3, updated = ?4",
                params![id, p.kind, p.token, now],
            )?;
        }
        if let Some(session) = grant {
            tx.execute(
                "INSERT INTO grants (device, session, scope, granted) VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(device, session) DO UPDATE SET scope = ?3, granted = ?4",
                params![id, session, Control::NAME, now],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Give the paired, unrevoked device `id` a grant on `session` (a
    /// session `/mobile` shares, D81): whether it was added, was already
    /// there (nothing changes), or the device isn't paired.
    pub fn grant(&self, id: &str, session: &str) -> Result<GrantResult> {
        if session == ALL_SESSIONS {
            return Err(anyhow!("{ALL_REMOVED}"));
        }
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let paired = tx
            .query_row(
                "SELECT 1 FROM devices WHERE id = ?1 AND revoked IS NULL",
                [id],
                |_| Ok(()),
            )
            .optional()?
            .is_some();
        if !paired {
            return Ok(GrantResult::NotPaired);
        }
        let had = tx
            .query_row(
                "SELECT 1 FROM grants WHERE device = ?1 AND session = ?2 AND scope = 'control'",
                params![id, session],
                |_| Ok(()),
            )
            .optional()?
            .is_some();
        if had {
            return Ok(GrantResult::Already);
        }
        tx.execute(
            "INSERT INTO grants (device, session, scope, granted) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(device, session) DO UPDATE SET scope = ?3, granted = ?4",
            params![id, session, Control::NAME, now_ms()],
        )?;
        tx.commit()?;
        Ok(GrantResult::Added)
    }

    /// Take every device's grant on `session` away (#448: a session that
    /// was never saved, now held by no process): the devices that had one.
    pub fn drop_grants_on(&self, session: &str) -> Result<Vec<String>> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let devices: Vec<String> = {
            let mut q =
                tx.prepare("SELECT device FROM grants WHERE session = ?1 ORDER BY device")?;
            let rows = q.query_map([session], |r| r.get(0))?;
            rows.collect::<rusqlite::Result<_>>()?
        };
        tx.execute("DELETE FROM grants WHERE session = ?1", [session])?;
        tx.commit()?;
        Ok(devices)
    }

    /// Revoke a device: it's no longer paired, and its grants and push
    /// token are gone. `false` when it wasn't paired.
    pub fn revoke(&self, id: &str) -> Result<bool> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let n = tx.execute(
            "UPDATE devices SET revoked = ?2 WHERE id = ?1 AND revoked IS NULL",
            params![id, now_ms()],
        )?;
        tx.execute("DELETE FROM grants WHERE device = ?1", [id])?;
        tx.execute("DELETE FROM push_tokens WHERE device = ?1", [id])?;
        tx.execute("DELETE FROM read_marks WHERE device = ?1", [id])?;
        tx.commit()?;
        Ok(n > 0)
    }

    /// Mark `session` read by `device` up to record `seq`; a mark only
    /// goes forward. The mark kept. Each device keeps its
    /// [`MAX_READ_MARKS`] most recent marks.
    pub fn mark_read(&self, device: &str, session: &str, seq: i64) -> Result<i64> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        tx.execute(
            "INSERT INTO read_marks (device, session, seq, at) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT (device, session) DO UPDATE
               SET seq = max(seq, excluded.seq), at = excluded.at",
            params![device, session, seq, now_ms()],
        )?;
        tx.execute(
            "DELETE FROM read_marks WHERE device = ?1 AND session NOT IN
               (SELECT session FROM read_marks WHERE device = ?1 ORDER BY at DESC, session LIMIT ?2)",
            params![device, MAX_READ_MARKS as i64],
        )?;
        let kept: i64 = tx.query_row(
            "SELECT seq FROM read_marks WHERE device = ?1 AND session = ?2",
            params![device, session],
            |r| r.get(0),
        )?;
        tx.commit()?;
        Ok(kept)
    }

    /// `device`'s read marks, by session.
    pub fn read_marks(&self, device: &str) -> Result<std::collections::HashMap<String, i64>> {
        let conn = self.conn.lock().unwrap();
        let mut st = conn.prepare("SELECT session, seq FROM read_marks WHERE device = ?1")?;
        let rows = st.query_map([device], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Whether `id` is a paired, unrevoked device.
    pub fn is_paired(&self, id: &str) -> Result<bool> {
        let conn = self.conn.lock().unwrap();
        Ok(conn
            .query_row(
                "SELECT 1 FROM devices WHERE id = ?1 AND revoked IS NULL",
                [id],
                |_| Ok(()),
            )
            .optional()?
            .is_some())
    }

    /// One device, revoked or not.
    pub fn device(&self, id: &str) -> Result<Option<Device>> {
        Ok(self.devices(true)?.into_iter().find(|d| d.id == id))
    }

    /// The paired devices (and with `revoked`, the revoked ones too),
    /// most recently paired first.
    pub fn devices(&self, revoked: bool) -> Result<Vec<Device>> {
        let conn = self.conn.lock().unwrap();
        let mut q = conn.prepare(
            "SELECT id, name, platform, paired, revoked, unlock_alg, unlock_spki FROM devices
             WHERE ?1 OR revoked IS NULL ORDER BY paired DESC, id",
        )?;
        let mut out: Vec<Device> = q
            .query_map([revoked], |r| {
                let alg: Option<String> = r.get(5)?;
                let spki: Option<String> = r.get(6)?;
                Ok(Device {
                    id: r.get(0)?,
                    name: r.get(1)?,
                    platform: r.get(2)?,
                    paired: r.get(3)?,
                    revoked: r.get(4)?,
                    unlock_key: alg.zip(spki).map(|(alg, spki)| UnlockKey { alg, spki }),
                    grants: vec![],
                })
            })?
            .collect::<rusqlite::Result<_>>()?;
        // Only control grants on one session: one an older Telchar writes
        // while this one runs (a `watch` grant, or one on `*`) is never
        // read. It's deleted the next time remote.db opens.
        let mut g = conn.prepare(
            "SELECT session, granted FROM grants WHERE device = ?1 AND scope = 'control'
             AND session != '*' ORDER BY session",
        )?;
        for d in &mut out {
            d.grants = g
                .query_map([&d.id], |r| {
                    Ok(Grant {
                        session: r.get(0)?,
                        scope: Control,
                        granted: r.get(1)?,
                    })
                })?
                .collect::<rusqlite::Result<_>>()?;
        }
        Ok(out)
    }

    /// Every grant row as it is in the file, `(device, session, scope)`.
    #[cfg(test)]
    pub fn grant_rows_all(&self) -> Vec<(String, String, String)> {
        let conn = self.conn.lock().unwrap();
        let mut q = conn
            .prepare("SELECT device, session, scope FROM grants ORDER BY device, session")
            .unwrap();
        q.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap()
    }

    /// The push token a device registered.
    pub fn push(&self, id: &str) -> Result<Option<Push>> {
        let conn = self.conn.lock().unwrap();
        Ok(conn
            .query_row(
                "SELECT kind, token FROM push_tokens WHERE device = ?1",
                [id],
                |r| {
                    Ok(Push {
                        kind: r.get(0)?,
                        token: r.get(1)?,
                    })
                },
            )
            .optional()?)
    }

    /// The device `query` names: its full id, a unique id prefix of at
    /// least 4 characters, or its exact name when only one paired device
    /// has it.
    pub fn find(&self, query: &str) -> Result<Device> {
        let q = query.trim();
        let all = self.devices(false)?;
        if let Some(d) = all.iter().find(|d| d.id == q.to_ascii_lowercase()) {
            return Ok(d.clone());
        }
        let lower = q.to_ascii_lowercase();
        let by_id: Vec<&Device> = if q.len() >= 4 && lower.bytes().all(|b| b.is_ascii_hexdigit()) {
            all.iter().filter(|d| d.id.starts_with(&lower)).collect()
        } else {
            vec![]
        };
        let by_name: Vec<&Device> = all.iter().filter(|d| d.name == q).collect();
        match (by_id.as_slice(), by_name.as_slice()) {
            ([d], []) | ([], [d]) => Ok((*d).clone()),
            ([a], [b]) if a.id == b.id => Ok((*a).clone()),
            ([], []) => Err(anyhow!("no paired device is {q:?}")),
            _ => Err(anyhow!(
                "{q:?} names more than one device; give more of its id"
            )),
        }
    }

    /// Add an audit entry. Past an hour since the last prune, the audit
    /// log is pruned after it ([`Store::prune_audit`]); a failed prune
    /// never fails the write.
    pub fn audit(
        &self,
        device: Option<&str>,
        action: &str,
        session: Option<&str>,
        detail: Option<&str>,
    ) -> Result<()> {
        let now = (self.clock)();
        self.conn.lock().unwrap().execute(
            "INSERT INTO audit (ts, device, action, session, detail) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![now, device, action, session, detail],
        )?;
        let due = match *self.pruned.lock().unwrap() {
            Some(last) => now < last || now - last >= AUDIT_PRUNE_EVERY_MS,
            None => true,
        };
        if due {
            self.prune_audit();
        }
        Ok(())
    }

    /// Keep the audit log to the entries of the last [`AUDIT_KEEP_DAYS`]
    /// days, with at most the newest [`AUDIT_MAX_CLAIM_ROWS`] claim entries,
    /// and of every other action but the owner's, which only age out
    /// (#299), the newest [`AUDIT_MAX_DEVICE_ROWS`] of each device (D124)
    /// and [`AUDIT_MAX_ROWS`] of those that name none. Each rule deletes at most `batch` rows; the next
    /// prune takes the rest. Runs when the store is opened for writing and
    /// at most once an hour after a write; never on a read-only store. A
    /// failure never fails an open or a write: the first in this process
    /// is reported on stderr, and the next prune tries again.
    fn prune_audit(&self) {
        if self.read_only {
            return;
        }
        let now = (self.clock)();
        *self.pruned.lock().unwrap() = Some(now);
        if let Err(e) = self.try_prune_audit(now) {
            if let Some(line) = first_prune_failure(self.warned, &e) {
                eprintln!("{line}");
            }
        }
    }

    fn try_prune_audit(&self, now: i64) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        let claims = format!("action IN ({})", sql_list(AUDIT_CLAIM_ACTIONS));
        let others = format!(
            "action NOT IN ({}, {})",
            sql_list(AUDIT_OWNER_ACTIONS),
            sql_list(AUDIT_CLAIM_ACTIONS)
        );
        // Each device's own rows (D124): the newest `cap` of each.
        conn.execute(
            &format!(
                "DELETE FROM audit WHERE id IN (
                   SELECT id FROM (
                     SELECT id, ROW_NUMBER() OVER (
                       PARTITION BY device ORDER BY id DESC) AS n
                     FROM audit WHERE device IS NOT NULL AND {others})
                   WHERE n > ?1 ORDER BY id LIMIT ?2)"
            ),
            params![AUDIT_MAX_DEVICE_ROWS, self.batch],
        )?;
        let gateway = format!("device IS NULL AND {others}");
        for (filter, cap) in [(claims, AUDIT_MAX_CLAIM_ROWS), (gateway, AUDIT_MAX_ROWS)] {
            // The newest `cap` rows of the class by id, which only grows.
            conn.execute(
                &format!(
                    "DELETE FROM audit WHERE id IN (
                       SELECT id FROM audit WHERE {filter} AND id <= (
                         SELECT id FROM audit WHERE {filter}
                         ORDER BY id DESC LIMIT 1 OFFSET ?1)
                       ORDER BY id LIMIT ?2)"
                ),
                params![cap, self.batch],
            )?;
        }
        let cutoff = now - AUDIT_KEEP_DAYS * 24 * 60 * 60 * 1000;
        conn.execute(
            "DELETE FROM audit WHERE id IN (
               SELECT id FROM audit WHERE ts < ?1 ORDER BY id LIMIT ?2)",
            params![cutoff, self.batch],
        )?;
        Ok(())
    }

    /// The newest `limit` audit entries (of one device, when given),
    /// oldest first.
    pub fn log(&self, device: Option<&str>, limit: usize) -> Result<Vec<Audit>> {
        let conn = self.conn.lock().unwrap();
        let mut q = conn.prepare(
            "SELECT ts, device, action, session, detail FROM audit
             WHERE ?1 IS NULL OR device = ?1 ORDER BY id DESC LIMIT ?2",
        )?;
        let mut out: Vec<Audit> = q
            .query_map(params![device, limit as i64], |r| {
                Ok(Audit {
                    ts: r.get(0)?,
                    device: r.get(1)?,
                    action: r.get(2)?,
                    session: r.get(3)?,
                    detail: r.get(4)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?;
        out.reverse();
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // D53: a mark only goes forward, is per device and session, is capped
    // per device (the oldest go), and goes with a revoke.
    #[test]
    fn read_marks_go_forward_are_capped_and_go_with_a_revoke() {
        let s = Store::memory().unwrap();
        s.pair("d1", "P", "ios", None, None, None).unwrap();
        assert_eq!(s.mark_read("d1", "ses_a", 5).unwrap(), 5);
        assert_eq!(s.mark_read("d1", "ses_a", 3).unwrap(), 5);
        assert_eq!(s.mark_read("d1", "ses_a", 9).unwrap(), 9);
        assert_eq!(s.mark_read("d2", "ses_a", 1).unwrap(), 1);
        assert_eq!(s.read_marks("d1").unwrap()["ses_a"], 9);
        for i in 0..MAX_READ_MARKS + 10 {
            s.mark_read("d1", &format!("ses_{i:05}"), 1).unwrap();
        }
        let m = s.read_marks("d1").unwrap();
        assert_eq!(m.len(), MAX_READ_MARKS);
        assert!(
            m.contains_key(&format!("ses_{:05}", MAX_READ_MARKS + 9)),
            "the newest kept"
        );
        assert_eq!(
            s.read_marks("d2").unwrap().len(),
            1,
            "another device's untouched"
        );
        s.revoke("d1").unwrap();
        assert!(s.read_marks("d1").unwrap().is_empty());
    }

    fn id(c: char) -> String {
        c.to_string().repeat(64)
    }

    /// Regression (#365): an opener that found no remote.db, and then
    /// created the file after another opener had created the database and
    /// paired a device in it, truncated the file and lost the device.
    #[test]
    fn an_opener_that_comes_second_to_creating_the_file_keeps_what_the_first_saved() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("remote.db");
        let p = path.clone();
        crate::paths::before_creating_database(move || {
            let other = Store::open(&p).unwrap();
            other.pair(&id('a'), "A", "ios", None, None, None).unwrap();
        });
        let late = Store::open(&path).unwrap();
        late.pair(&id('b'), "B", "ios", None, None, None).unwrap();
        drop(late);
        let s = Store::open(&path).unwrap();
        assert!(
            s.device(&id('a')).unwrap().is_some(),
            "the first opener's device"
        );
        assert!(s.device(&id('b')).unwrap().is_some());
    }

    // Separate processes (the gateway, `telchar remote devices`, a pairing
    // dialog) open remote.db and write to it at once. Every open and write
    // must wait its turn rather than fail with "database is locked", which a
    // deferred transaction that reads and then writes does in WAL mode.
    #[test]
    fn concurrent_opens_and_writes_wait_their_turn() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("remote.db");
        Store::open(&path).unwrap();
        let threads: Vec<_> = (0..12)
            .map(|t| {
                let path = path.clone();
                std::thread::spawn(move || -> Result<()> {
                    for i in 0..15 {
                        let s = Store::open(&path)?;
                        let dev = format!("{t:02}{i:02}").repeat(16);
                        s.pair(&dev, "Phone", "ios", None, None, Some("ses_1"))?;
                        s.revoke(&dev)?;
                    }
                    Ok(())
                })
            })
            .collect();
        for t in threads {
            t.join().unwrap().unwrap();
        }
    }

    #[test]
    fn pairing_grants_and_pairing_again_adds_only_the_new_grant() {
        let s = Store::memory().unwrap();
        let k = UnlockKey {
            alg: "ES256".into(),
            spki: "AAAA".into(),
        };
        s.pair(&id('a'), "Phone", "ios", Some(&k), None, Some("ses_1"))
            .unwrap();
        assert!(s.is_paired(&id('a')).unwrap());
        assert!(!s.is_paired(&id('b')).unwrap());
        s.pair(&id('a'), "Phone", "ios", None, None, Some("ses_2"))
            .unwrap();
        let d = s.device(&id('a')).unwrap().unwrap();
        assert_eq!(d.unlock_key, Some(k), "kept when the claim carries none");
        let g: Vec<&str> = d.grants.iter().map(|g| g.session.as_str()).collect();
        assert_eq!(g, ["ses_1", "ses_2"]);
        // The same session again replaces its grant.
        s.pair(&id('a'), "Phone", "ios", None, None, Some("ses_1"))
            .unwrap();
        let d = s.device(&id('a')).unwrap().unwrap();
        assert_eq!(d.grants.len(), 2);
        assert_eq!(d.grants[0].scope, Control);
    }

    #[test]
    fn revoking_ends_the_pairing_and_its_grants() {
        let s = Store::memory().unwrap();
        let push = Push {
            kind: "apns".into(),
            token: "t".into(),
        };
        let k = UnlockKey {
            alg: "ES256".into(),
            spki: "AAAA".into(),
        };
        s.pair(
            &id('a'),
            "P",
            "android",
            Some(&k),
            Some(&push),
            Some("ses_1"),
        )
        .unwrap();
        assert_eq!(s.push(&id('a')).unwrap(), Some(push));
        assert!(s.revoke(&id('a')).unwrap());
        assert!(!s.revoke(&id('a')).unwrap(), "already revoked");
        assert!(!s.is_paired(&id('a')).unwrap());
        assert!(s.devices(false).unwrap().is_empty());
        let d = s.devices(true).unwrap().pop().unwrap();
        assert!(d.revoked.is_some() && d.grants.is_empty());
        assert_eq!(s.push(&id('a')).unwrap(), None);
        // Paired again, it starts afresh: the old unlock key is not revived.
        s.pair(&id('a'), "P", "android", None, None, Some("ses_9"))
            .unwrap();
        let d = s.device(&id('a')).unwrap().unwrap();
        assert_eq!(d.revoked, None);
        assert_eq!(d.unlock_key, None);
        assert_eq!(d.grants.len(), 1);
    }

    #[test]
    fn finding_a_device_by_id_prefix_or_name() {
        let s = Store::memory().unwrap();
        s.pair(
            &format!("ab{}", "1".repeat(62)),
            "Team's iPhone",
            "ios",
            None,
            None,
            None,
        )
        .unwrap();
        s.pair(
            &format!("ac{}", "2".repeat(62)),
            "Pixel",
            "android",
            None,
            None,
            None,
        )
        .unwrap();
        assert_eq!(s.find("ab11").unwrap().name, "Team's iPhone");
        assert_eq!(s.find("AB11").unwrap().name, "Team's iPhone");
        assert_eq!(s.find("Pixel").unwrap().platform, "android");
        assert!(s.find("a").is_err(), "too short");
        assert!(s.find("nobody").is_err());
        s.pair(
            &format!("ad{}", "3".repeat(62)),
            "Pixel",
            "android",
            None,
            None,
            None,
        )
        .unwrap();
        assert!(s.find("Pixel").is_err(), "ambiguous");
    }

    #[test]
    fn the_audit_log_keeps_order_and_filters() {
        let s = Store::memory().unwrap();
        s.audit(Some(&id('a')), "paired", Some("ses_1"), Some("control"))
            .unwrap();
        s.audit(None, "revoked", None, None).unwrap();
        s.audit(Some(&id('b')), "paired", None, None).unwrap();
        let all = s.log(None, 10).unwrap();
        assert_eq!(
            all.iter().map(|a| a.action.as_str()).collect::<Vec<_>>(),
            ["paired", "revoked", "paired"]
        );
        assert_eq!(s.log(Some(&id('a')), 10).unwrap().len(), 1);
        assert_eq!(s.log(None, 2).unwrap()[0].action, "revoked");
    }

    // #299: the audit log is pruned to 90 days, with claim entries and
    // other entries each cut to 10,000 and the owner's never cut by count;
    // on open and at most once an hour after a write, never on a read-only
    // open, and a failed prune never fails the write. Times come from a
    // test clock, never from sleeping.
    const HOUR: i64 = 60 * 60 * 1000;
    const DAY: i64 = 24 * HOUR;
    /// A start far from 0, so "100 days before" is still positive.
    const T0: i64 = 1_000 * DAY;

    fn test_clock(at: i64) -> (std::sync::Arc<std::sync::atomic::AtomicI64>, Clock) {
        let t = std::sync::Arc::new(std::sync::atomic::AtomicI64::new(at));
        let c = t.clone();
        (
            t,
            Box::new(move || c.load(std::sync::atomic::Ordering::SeqCst)),
        )
    }

    /// An opening with `clock` and a failure flag of its own.
    fn opening(clock: Clock) -> Opening {
        Opening {
            clock,
            warned: Box::leak(Box::new(AtomicBool::new(false))),
            ..Opening::new()
        }
    }

    fn mem(clock: Clock) -> Store {
        Store::init_with(Connection::open_in_memory().unwrap(), opening(clock)).unwrap()
    }

    fn set(t: &std::sync::atomic::AtomicI64, at: i64) {
        t.store(at, std::sync::atomic::Ordering::SeqCst);
    }

    /// Add an audit row as it was written at `ts`, bypassing [`Store::audit`].
    fn raw_row(s: &Store, ts: i64, detail: &str) {
        raw_rows(s, ts, None, "x", detail, 1);
    }

    /// Add `n` audit rows of `action` written at `ts`, in one transaction.
    fn raw_rows(s: &Store, ts: i64, device: Option<&str>, action: &str, detail: &str, n: i64) {
        let mut conn = s.conn.lock().unwrap();
        let tx = conn.transaction().unwrap();
        for _ in 0..n {
            tx.execute(
                "INSERT INTO audit (ts, device, action, detail) VALUES (?1, ?2, ?3, ?4)",
                params![ts, device, action, detail],
            )
            .unwrap();
        }
        tx.commit().unwrap();
    }

    fn details(s: &Store) -> Vec<String> {
        s.log(None, 1_000_000)
            .unwrap()
            .into_iter()
            .map(|a| a.detail.unwrap_or_default())
            .collect()
    }

    /// How many audit rows have `action`.
    fn count(s: &Store, action: &str) -> i64 {
        s.log(None, 1_000_000)
            .unwrap()
            .iter()
            .filter(|a| a.action == action)
            .count() as i64
    }

    #[test]
    fn audit_rows_older_than_90_days_go_and_newer_ones_stay() {
        let (t, clock) = test_clock(T0);
        let s = mem(clock);
        set(&t, T0 + DAY);
        s.audit(None, "x", None, Some("old")).unwrap();
        // An owner's entry ages out too.
        s.audit(None, "paired", None, Some("old paired")).unwrap();
        set(&t, T0 + 50 * DAY);
        s.audit(None, "x", None, Some("mid")).unwrap();
        // 90 days to the millisecond after "mid": kept (only older goes).
        set(&t, T0 + 140 * DAY);
        s.audit(None, "x", None, Some("new")).unwrap();
        assert_eq!(details(&s), ["mid", "new"]);
        set(&t, T0 + 140 * DAY + HOUR);
        s.audit(None, "x", None, Some("newer")).unwrap();
        assert_eq!(details(&s), ["new", "newer"], "a row past 90 days goes");
    }

    #[test]
    fn more_than_10000_other_audit_rows_are_cut_to_the_newest_10000() {
        let (t, clock) = test_clock(T0);
        let s = mem(clock);
        {
            let mut conn = s.conn.lock().unwrap();
            let tx = conn.transaction().unwrap();
            for i in 0..AUDIT_MAX_ROWS + 5 {
                tx.execute(
                    "INSERT INTO audit (ts, action, detail) VALUES (?1, 'x', ?2)",
                    params![T0, i.to_string()],
                )
                .unwrap();
            }
            tx.commit().unwrap();
        }
        set(&t, T0 + HOUR);
        s.audit(None, "x", None, Some("last")).unwrap();
        let d = details(&s);
        assert_eq!(d.len() as i64, AUDIT_MAX_ROWS);
        assert_eq!(d[0], "6", "the oldest six went");
        assert_eq!(d.last().unwrap(), "last");
    }

    #[test]
    fn a_flood_of_other_rows_leaves_owner_and_claim_rows() {
        let (t, clock) = test_clock(T0);
        let s = mem(clock);
        for a in AUDIT_OWNER_ACTIONS {
            raw_rows(&s, T0 - 80 * DAY, None, a, "owner", 1);
        }
        raw_rows(&s, T0 - 80 * DAY, None, "claim_failed", "claim", 3);
        raw_rows(&s, T0, None, "prompt_sent", "flood", AUDIT_MAX_ROWS + 50);
        set(&t, T0 + HOUR);
        s.audit(None, "prompt_sent", None, Some("flood")).unwrap();
        for a in AUDIT_OWNER_ACTIONS {
            assert_eq!(count(&s, a), 1, "{a} kept");
        }
        assert_eq!(count(&s, "claim_failed"), 3);
        assert_eq!(count(&s, "prompt_sent"), AUDIT_MAX_ROWS, "cut to its cap");
    }

    #[test]
    fn a_flood_of_claim_rows_leaves_owner_and_other_rows() {
        let (t, clock) = test_clock(T0);
        let s = mem(clock);
        raw_rows(&s, T0 - 80 * DAY, None, "paired", "owner", 2);
        raw_rows(&s, T0 - 80 * DAY, None, "prompt_sent", "other", 4);
        raw_rows(&s, T0, None, "claim_failed", "flood", AUDIT_MAX_CLAIM_ROWS);
        raw_rows(&s, T0, None, "claim_locked", "flood", 30);
        set(&t, T0 + HOUR);
        s.audit(None, "claim_failed", None, Some("flood")).unwrap();
        assert_eq!(count(&s, "paired"), 2);
        assert_eq!(count(&s, "prompt_sent"), 4);
        assert_eq!(
            count(&s, "claim_failed") + count(&s, "claim_locked"),
            AUDIT_MAX_CLAIM_ROWS,
            "claims cut to their own cap"
        );
        assert_eq!(count(&s, "claim_locked"), 30, "the newest kept");
    }

    #[test]
    fn owner_rows_are_never_cut_by_count_only_by_age() {
        let (t, clock) = test_clock(T0);
        let s = mem(clock);
        raw_rows(&s, T0 - 100 * DAY, None, "grant_added", "aged", 3);
        raw_rows(&s, T0, None, "grant_added", "new", AUDIT_MAX_ROWS + 5);
        set(&t, T0 + HOUR);
        s.audit(None, "revoked", None, None).unwrap();
        assert_eq!(count(&s, "grant_added"), AUDIT_MAX_ROWS + 5);
        assert_eq!(count(&s, "revoked"), 1);
    }

    /// How many audit rows `device` has of `action`.
    fn count_of(s: &Store, device: &str, action: &str) -> i64 {
        s.log(Some(device), 1_000_000)
            .unwrap()
            .iter()
            .filter(|a| a.action == action)
            .count() as i64
    }

    // D124: one device's flood pushes out only its own rows, never another
    // device's, the gateway's own or any owner row.
    #[test]
    fn the_count_cap_is_per_device_and_keeps_owner_rows() {
        let (t, clock) = test_clock(T0);
        let s = mem(clock);
        let (a, b) = (id('a'), id('b'));
        for act in AUDIT_OWNER_ACTIONS {
            raw_rows(&s, T0 - 80 * DAY, Some(&a), act, "owner", 1);
        }
        raw_rows(&s, T0 - 80 * DAY, Some(&b), "prompt_sent", "other", 7);
        raw_rows(&s, T0 - 80 * DAY, None, "gateway_started", "own", 9);
        raw_rows(
            &s,
            T0,
            Some(&a),
            "file_opened",
            "flood",
            AUDIT_MAX_DEVICE_ROWS + 30,
        );
        set(&t, T0 + HOUR);
        s.audit(Some(&a), "file_opened", None, Some("flood"))
            .unwrap();
        assert_eq!(
            count_of(&s, &a, "file_opened"),
            AUDIT_MAX_DEVICE_ROWS,
            "cut to the device's own cap"
        );
        for act in AUDIT_OWNER_ACTIONS {
            assert_eq!(count_of(&s, &a, act), 1, "{act} kept");
        }
        assert_eq!(count_of(&s, &b, "prompt_sent"), 7, "another device's kept");
        assert_eq!(count(&s, "gateway_started"), 9, "the gateway's kept");
        // The newest are the ones kept.
        let newest = s.log(Some(&a), 1).unwrap();
        assert_eq!(newest[0].detail.as_deref(), Some("flood"));
    }

    // D124: each device keeps up to its cap, however many devices there are
    // (no longer 10,000 for all together), and the gateway's own rows keep
    // their 10,000.
    #[test]
    fn each_device_keeps_its_own_cap_and_the_gateway_its_10000() {
        let (t, clock) = test_clock(T0);
        let s = mem(clock);
        let devices = [id('a'), id('b'), id('c')];
        for d in &devices {
            raw_rows(&s, T0, Some(d), "prompt_sent", "x", AUDIT_MAX_DEVICE_ROWS);
        }
        raw_rows(&s, T0, None, "relay_changed", "x", AUDIT_MAX_ROWS + 3);
        set(&t, T0 + HOUR);
        s.audit(None, "relay_changed", None, Some("x")).unwrap();
        for d in &devices {
            assert_eq!(count_of(&s, d, "prompt_sent"), AUDIT_MAX_DEVICE_ROWS);
        }
        assert_eq!(count(&s, "relay_changed"), AUDIT_MAX_ROWS);
    }

    // D124: a session the phone started is the device's own act: its
    // `grant_started` rows are capped with its others, while the owner's
    // `grant_added` never is.
    #[test]
    fn grant_started_is_capped_with_the_devices_rows() {
        let (t, clock) = test_clock(T0);
        let s = mem(clock);
        let a = id('a');
        raw_rows(&s, T0, Some(&a), "grant_added", "owner", 3);
        raw_rows(
            &s,
            T0,
            Some(&a),
            "grant_started",
            "started",
            AUDIT_MAX_DEVICE_ROWS + 10,
        );
        set(&t, T0 + HOUR);
        s.audit(Some(&a), "rate_limited", None, Some("start"))
            .unwrap();
        assert_eq!(count_of(&s, &a, "grant_added"), 3);
        assert_eq!(
            count_of(&s, &a, "grant_started") + count_of(&s, &a, "rate_limited"),
            AUDIT_MAX_DEVICE_ROWS
        );
        assert_eq!(count_of(&s, &a, "rate_limited"), 1, "the newest kept");
    }

    // `telchar remote revoke` opens remote.db, which prunes, then writes
    // `revoked`: a device's own flood mustn't cost it its trail.
    #[test]
    fn a_revoke_after_a_flood_keeps_the_devices_trail() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("remote.db");
        let dev = id('a');
        let (_, clock) = test_clock(T0);
        let s = Store::open_with(&p, opening(clock)).unwrap();
        s.pair(&dev, "Phone", "ios", None, None, Some("ses_1"))
            .unwrap();
        s.audit(Some(&dev), "paired", Some("ses_1"), None).unwrap();
        s.audit(Some(&dev), "grant_added", Some("ses_2"), None)
            .unwrap();
        raw_rows(
            &s,
            T0,
            Some(&dev),
            "prompt_sent",
            "flood",
            AUDIT_MAX_DEVICE_ROWS + 20,
        );
        drop(s);
        // As `telchar remote revoke` does it.
        let (_, clock) = test_clock(T0 + HOUR);
        let s = Store::open_with(&p, opening(clock)).unwrap();
        let found = s.find("Phone").unwrap();
        s.revoke(&found.id).unwrap();
        s.audit(Some(&found.id), "revoked", None, None).unwrap();
        let trail: Vec<String> = s
            .log(Some(&dev), 1_000_000)
            .unwrap()
            .into_iter()
            .map(|a| a.action)
            .filter(|a| a != "prompt_sent")
            .collect();
        assert_eq!(trail, ["paired", "grant_added", "revoked"]);
        // Cut to the device's own cap (D124).
        assert_eq!(count(&s, "prompt_sent"), AUDIT_MAX_DEVICE_ROWS);
    }

    #[test]
    fn a_prune_that_fails_never_fails_the_open_or_the_write_and_is_reported_once() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE audit (
               id INTEGER PRIMARY KEY AUTOINCREMENT,
               ts INTEGER NOT NULL,
               device TEXT,
               action TEXT NOT NULL,
               session TEXT,
               detail TEXT
             );
             CREATE TRIGGER no_prune BEFORE DELETE ON audit
             BEGIN SELECT RAISE(ABORT, 'prune refused'); END;",
        )
        .unwrap();
        conn.execute(
            "INSERT INTO audit (ts, action, detail) VALUES (?1, 'x', 'old')",
            [T0 - 100 * DAY],
        )
        .unwrap();
        let (t, clock) = test_clock(T0);
        let o = opening(clock);
        let warned = o.warned;
        let s = Store::init_with(conn, o).expect("the open's failed prune is ignored");
        assert!(warned.load(Ordering::SeqCst), "the failure was reported");
        set(&t, T0 + HOUR);
        s.audit(None, "x", None, Some("new"))
            .expect("the write's failed prune is ignored");
        assert_eq!(
            details(&s),
            ["old", "new"],
            "the prune failed, the write didn't"
        );
        let e = anyhow!("prune refused");
        assert_eq!(first_prune_failure(warned, &e), None, "only the first");
    }

    #[test]
    fn a_failed_prune_is_reported_once_per_flag_without_row_contents() {
        let flag = AtomicBool::new(false);
        let line = first_prune_failure(&flag, &anyhow!("disk I/O error")).unwrap();
        assert!(
            line.contains("disk I/O error") && !line.contains('\n'),
            "{line}"
        );
        assert_eq!(first_prune_failure(&flag, &anyhow!("again")), None);
    }

    #[test]
    fn a_write_prunes_at_most_once_an_hour() {
        let (t, clock) = test_clock(T0);
        let s = mem(clock);
        raw_row(&s, T0 - 100 * DAY, "old");
        set(&t, T0 + HOUR - 1);
        s.audit(None, "x", None, Some("a")).unwrap();
        assert_eq!(details(&s), ["old", "a"], "within the hour: no prune");
        set(&t, T0 + HOUR);
        s.audit(None, "x", None, Some("b")).unwrap();
        assert_eq!(details(&s), ["a", "b"], "an hour on: pruned");
        raw_row(&s, T0 - 100 * DAY, "old2");
        set(&t, T0 + 2 * HOUR - 1);
        s.audit(None, "x", None, Some("c")).unwrap();
        assert_eq!(
            details(&s),
            ["a", "b", "old2", "c"],
            "not again within the hour"
        );
    }

    #[test]
    fn a_clock_that_went_back_prunes_on_the_next_write() {
        let (t, clock) = test_clock(T0);
        let s = mem(clock);
        raw_row(&s, T0 - 100 * DAY, "old");
        set(&t, T0 - 60_000);
        s.audit(None, "x", None, Some("a")).unwrap();
        assert_eq!(
            details(&s),
            ["a"],
            "an earlier time than the last prune prunes"
        );
        set(&t, T0 - 30_000);
        raw_row(&s, T0 - 100 * DAY, "old2");
        s.audit(None, "x", None, Some("b")).unwrap();
        assert_eq!(details(&s), ["a", "old2", "b"], "then hourly again");
    }

    #[test]
    fn a_table_bigger_than_a_batch_is_cleared_over_several_prunes() {
        let (t, clock) = test_clock(T0);
        let conn = Connection::open_in_memory().unwrap();
        let s = Store::init_with(conn, opening(Box::new(|| T0 - 200 * DAY))).unwrap();
        raw_rows(&s, T0 - 100 * DAY, None, "x", "old", 7);
        raw_rows(&s, T0, None, "x", "new", AUDIT_MAX_ROWS + 4);
        let conn = s.conn.into_inner().unwrap();
        let s = Store::init_with(
            conn,
            Opening {
                batch: 3,
                ..opening(clock)
            },
        )
        .unwrap();
        // The open's prune: 3 cut by count (all "old", the oldest), 3 by age.
        assert_eq!(
            (count_detail(&s, "old"), count_detail(&s, "new")),
            (1, AUDIT_MAX_ROWS + 4)
        );
        set(&t, T0 + HOUR);
        s.audit(None, "x", None, Some("new")).unwrap();
        // 3 more by count: the last "old" and 2 "new"; none left by age.
        assert_eq!(
            (count_detail(&s, "old"), count_detail(&s, "new")),
            (0, AUDIT_MAX_ROWS + 3)
        );
        set(&t, T0 + 2 * HOUR);
        s.audit(None, "x", None, Some("new")).unwrap();
        assert_eq!(count_detail(&s, "new"), AUDIT_MAX_ROWS + 1);
        set(&t, T0 + 3 * HOUR);
        s.audit(None, "x", None, Some("new")).unwrap();
        assert_eq!(count_detail(&s, "new"), AUDIT_MAX_ROWS, "cleared");
    }

    fn count_detail(s: &Store, detail: &str) -> i64 {
        details(s).iter().filter(|d| *d == detail).count() as i64
    }

    #[test]
    fn a_read_only_open_never_prunes() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("remote.db");
        let (_, clock) = test_clock(T0);
        let s = Store::open_with(&p, opening(clock)).unwrap();
        s.pair(&id('a'), "Phone", "ios", None, None, None).unwrap();
        raw_row(&s, T0 - 100 * DAY, "old");
        raw_rows(&s, T0, None, "x", "many", AUDIT_MAX_ROWS + 1);
        drop(s);
        let (_, clock) = test_clock(T0 + 200 * DAY);
        let ro = Store::open_read_only(&p, opening(clock)).unwrap();
        assert_eq!(*ro.pruned.lock().unwrap(), None, "no prune was tried");
        drop(ro);
        assert_eq!(Store::read_names(&p).unwrap(), [(id('a'), "Phone".into())]);
        // Still there, read read-only after `read_names`.
        let (_, clock) = test_clock(T0 + 200 * DAY);
        let ro = Store::open_read_only(&p, opening(clock)).unwrap();
        assert_eq!(count_detail(&ro, "old"), 1);
        assert_eq!(count_detail(&ro, "many"), AUDIT_MAX_ROWS + 1);
    }

    #[test]
    fn an_unpruned_open_migrates_but_keeps_every_row() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("remote.db");
        let s = Store::open(&p).unwrap();
        raw_row(&s, 1, "ancient");
        drop(s);
        let s = Store::open_unpruned(&p).unwrap();
        assert_eq!(details(&s), ["ancient"]);
        assert_eq!(*s.pruned.lock().unwrap(), None);
    }

    /// A remote.db as a development build before D62 left it: the same
    /// schema, with `watch` grants beside `control` ones.
    fn old_db(path: &Path, grants: &[(&str, &str, &str)]) {
        drop(Store::open(path).unwrap());
        let c = Connection::open(path).unwrap();
        for (dev, session, scope) in grants {
            c.execute(
                "INSERT OR IGNORE INTO devices (id, name, platform, paired) VALUES (?1, 'P', 'ios', 1)",
                [dev],
            )
            .unwrap();
            c.execute(
                "INSERT INTO grants (device, session, scope, granted) VALUES (?1, ?2, ?3, 1)",
                params![dev, session, scope],
            )
            .unwrap();
        }
    }

    // D62: a watch grant is deleted as remote.db opens, with an audit entry
    // for each, and never becomes control. Control grants and the devices
    // stay.
    #[test]
    fn watch_grants_are_deleted_and_audited_on_open_never_promoted() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("remote.db");
        let (a, b) = (id('a'), id('b'));
        old_db(
            &p,
            &[
                (&a, "ses_1", "watch"),
                (&a, "ses_2", "control"),
                (&b, "*", "watch"),
            ],
        );
        let s = Store::open(&p).unwrap();
        let da = s.device(&a).unwrap().unwrap();
        assert_eq!(
            da.grants
                .iter()
                .map(|g| g.session.as_str())
                .collect::<Vec<_>>(),
            ["ses_2"]
        );
        let db = s.device(&b).unwrap().unwrap();
        assert!(db.grants.is_empty(), "not promoted: {:?}", db.grants);
        assert!(s.is_paired(&b).unwrap(), "the device stays paired");
        let log = s.log(None, 10).unwrap();
        let removed: Vec<(Option<&str>, Option<&str>, Option<&str>)> = log
            .iter()
            .filter(|e| e.action == "grant_removed")
            .map(|e| {
                (
                    e.device.as_deref(),
                    e.session.as_deref(),
                    e.detail.as_deref(),
                )
            })
            .collect();
        assert_eq!(
            removed,
            [
                (Some(a.as_str()), Some("ses_1"), Some(WATCH_REMOVED)),
                (Some(b.as_str()), Some("*"), Some(WATCH_REMOVED)),
            ]
        );
        assert_eq!(WATCH_REMOVED, "watch grants are no longer supported");
        // The rows are gone, not hidden: opening again audits nothing more.
        drop(s);
        let s = Store::open(&p).unwrap();
        assert_eq!(
            s.log(None, 10)
                .unwrap()
                .iter()
                .filter(|e| e.action == "grant_removed")
                .count(),
            2
        );
        let c = Connection::open(&p).unwrap();
        let left: i64 = c
            .query_row(
                "SELECT COUNT(*) FROM grants WHERE scope != 'control'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(left, 0);
    }

    // D81: an all-sessions grant an earlier build made becomes nothing as
    // remote.db opens, with a `grant_removed` audit entry: the device stays
    // paired with its grants on single sessions (or none). Opening again
    // changes nothing more, and one can't be written any more.
    #[test]
    fn all_sessions_grants_are_removed_on_open_and_the_device_stays_paired() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("remote.db");
        let (a, b) = (id('a'), id('b'));
        old_db(
            &p,
            &[
                (&a, "*", "control"),
                (&a, "ses_1", "control"),
                (&b, "*", "control"),
            ],
        );
        let s = Store::open(&p).unwrap();
        assert!(s.is_paired(&a).unwrap() && s.is_paired(&b).unwrap());
        let sessions = |dev: &str| -> Vec<String> {
            s.device(dev)
                .unwrap()
                .unwrap()
                .grants
                .into_iter()
                .map(|g| g.session)
                .collect()
        };
        assert_eq!(sessions(&a), ["ses_1"]);
        assert!(sessions(&b).is_empty());
        assert_eq!(
            s.grant_rows_all(),
            [(a.clone(), "ses_1".to_string(), "control".to_string())]
        );
        let removed = |s: &Store| -> Vec<(Option<String>, Option<String>, Option<String>)> {
            s.log(None, 100)
                .unwrap()
                .into_iter()
                .filter(|e| e.action == "grant_removed")
                .map(|e| (e.device, e.session, e.detail))
                .collect()
        };
        let want = vec![
            (
                Some(a.clone()),
                Some("*".into()),
                Some(ALL_REMOVED.to_string()),
            ),
            (
                Some(b.clone()),
                Some("*".into()),
                Some(ALL_REMOVED.to_string()),
            ),
        ];
        assert_eq!(removed(&s), want);
        assert_eq!(ALL_REMOVED, "all-sessions grants are no longer supported");
        drop(s);
        let s = Store::open(&p).unwrap();
        assert_eq!(removed(&s), want, "nothing more the second time");
        // Never written again, by pairing or by sharing.
        assert!(s.pair(&a, "P", "ios", None, None, Some("*")).is_err());
        assert!(s.grant(&a, "*").is_err());
        // One an older build writes while the file is open isn't read.
        Connection::open(&p)
            .unwrap()
            .execute(
                "INSERT INTO grants (device, session, scope, granted) VALUES (?1, '*', 'control', 1)",
                [&b],
            )
            .unwrap();
        assert!(s.device(&b).unwrap().unwrap().grants.is_empty());
    }

    // D81: sharing a session (`/mobile` in it) adds a grant to a paired
    // device, idempotently; a revoked or unknown device gets nothing.
    #[test]
    fn sharing_grants_a_paired_device_only() {
        let s = Store::memory().unwrap();
        s.pair(&id('a'), "P", "ios", None, None, Some("ses_1"))
            .unwrap();
        s.pair(&id('b'), "Q", "ios", None, None, Some("ses_1"))
            .unwrap();
        s.revoke(&id('b')).unwrap();
        assert_eq!(s.grant(&id('a'), "ses_2").unwrap(), GrantResult::Added);
        assert_eq!(
            s.grant(&id('a'), "ses_2").unwrap(),
            GrantResult::Already,
            "again: nothing changes"
        );
        assert_eq!(
            s.grant(&id('a'), "ses_1").unwrap(),
            GrantResult::Already,
            "the session it paired from"
        );
        assert_eq!(s.grant(&id('b'), "ses_2").unwrap(), GrantResult::NotPaired);
        assert_eq!(s.grant(&id('c'), "ses_2").unwrap(), GrantResult::NotPaired);
        assert_eq!(
            s.grant_rows_all(),
            [
                (id('a'), "ses_1".to_string(), "control".to_string()),
                (id('a'), "ses_2".to_string(), "control".to_string())
            ]
        );
    }

    // #448: an unsaved session's grants go from every device, and only
    // that session's.
    #[test]
    fn dropping_a_sessions_grants_takes_only_that_session() {
        let s = Store::memory().unwrap();
        s.pair(&id('a'), "P", "ios", None, None, Some("ses_1"))
            .unwrap();
        s.pair(&id('b'), "Q", "ios", None, None, Some("ses_1"))
            .unwrap();
        s.grant(&id('a'), "ses_2").unwrap();
        assert_eq!(s.drop_grants_on("ses_1").unwrap(), [id('a'), id('b')]);
        assert_eq!(
            s.grant_rows_all(),
            [(id('a'), "ses_2".to_string(), "control".to_string())]
        );
        assert!(s.drop_grants_on("ses_1").unwrap().is_empty(), "again");
        assert!(s.is_paired(&id('b')).unwrap(), "still paired");
    }

    // Older Telchars still open the file: the schema version and the
    // scope column are as they were, and every grant written says
    // `control`. A watch grant an older one writes while this one has the
    // file open is never read as control.
    #[test]
    fn older_binaries_still_open_it_and_their_watch_grants_are_ignored() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("remote.db");
        let s = Store::open(&p).unwrap();
        s.pair(&id('a'), "P", "ios", None, None, Some("ses_1"))
            .unwrap();
        let c = Connection::open(&p).unwrap();
        let v: i32 = c
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(v, 1);
        let scope: String = c
            .query_row("SELECT scope FROM grants", [], |r| r.get(0))
            .unwrap();
        assert_eq!(scope, "control");
        // An older binary adds a watch grant meanwhile.
        c.execute(
            "INSERT INTO grants (device, session, scope, granted) VALUES (?1, 'ses_2', 'watch', 1)",
            [id('a')],
        )
        .unwrap();
        let g = s.device(&id('a')).unwrap().unwrap().grants;
        assert_eq!(g.len(), 1);
        assert_eq!(g[0].session, "ses_1");
    }

    // Bounded property: whatever an older or damaged file holds in
    // `scope` (empty, odd case, unicode, huge), only exactly `control`
    // survives an open, and each other row is audited once.
    #[test]
    fn only_exactly_control_survives_any_scope_value() {
        let odd = [
            "watch",
            "Watch",
            "CONTROL",
            "control ",
            " control",
            "",
            "controlled",
            "contrôl",
            "control\0",
            "null",
            "*",
        ];
        let huge = "w".repeat(100_000);
        let mut seed: u64 = 0x5eed;
        for round in 0..20 {
            let d = tempfile::tempdir().unwrap();
            let p = d.path().join("remote.db");
            let mut rows: Vec<(String, String, String)> = Vec::new();
            for i in 0..8u8 {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                let scope = match seed % 14 {
                    0..=2 => "control".to_string(),
                    13 => huge.clone(),
                    n => odd[(n as usize) % odd.len()].to_string(),
                };
                rows.push((
                    id(char::from(b'a' + i % 3)),
                    format!("ses_{round}_{i}"),
                    scope,
                ));
            }
            let refs: Vec<(&str, &str, &str)> = rows
                .iter()
                .map(|(a, b, c)| (a.as_str(), b.as_str(), c.as_str()))
                .collect();
            old_db(&p, &refs);
            let s = Store::open(&p).unwrap();
            let mut kept: Vec<String> = s
                .devices(true)
                .unwrap()
                .into_iter()
                .flat_map(|d| d.grants.into_iter().map(|g| g.session))
                .collect();
            kept.sort();
            let mut want: Vec<String> = rows
                .iter()
                .filter(|r| r.2 == "control")
                .map(|r| r.1.clone())
                .collect();
            want.sort();
            assert_eq!(kept, want, "round {round}");
            let removed = s
                .log(None, 100)
                .unwrap()
                .into_iter()
                .filter(|e| e.action == "grant_removed")
                .count();
            assert_eq!(removed, rows.len() - want.len(), "round {round}");
        }
    }

    #[test]
    fn a_grant_reads_and_writes_only_control() {
        assert_eq!(serde_json::to_value(Control).unwrap(), "control");
        assert_eq!(
            serde_json::from_str::<Control>("\"control\"").unwrap(),
            Control
        );
        for bad in ["\"watch\"", "\"Control\"", "\"\"", "null", "1", "{}"] {
            assert!(serde_json::from_str::<Control>(bad).is_err(), "{bad}");
        }
        let g: Grant = serde_json::from_str(r#"{"session": "s", "granted": 1}"#).unwrap();
        assert_eq!(g.scope, Control);
        assert!(serde_json::from_str::<Grant>(
            r#"{"session": "s", "scope": "watch", "granted": 1}"#
        )
        .is_err());
        assert_eq!(
            serde_json::to_value(&g).unwrap(),
            serde_json::json!({"session": "s", "scope": "control", "granted": 1})
        );
    }

    #[test]
    fn the_file_is_private() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("data/remote.db");
        let s = Store::open(&p).unwrap();
        s.audit(None, "x", None, None).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&p).unwrap().permissions().mode();
            assert_eq!(mode & 0o077, 0);
        }
        drop(s);
        assert_eq!(Store::open(&p).unwrap().log(None, 5).unwrap().len(), 1);
    }
}
