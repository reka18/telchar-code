//! The broker's store (SQLite, written by the broker alone): messages
//! until they are handled or expire, and the name each session holds.
//! Everything a broker accepts is here before it
//! is acknowledged, so a broker that dies loses nothing it said it took.

use super::protocol::{Kind, Message};
use anyhow::{Context, Result};
use rusqlite::{params, Connection, OptionalExtension};
use std::path::Path;

/// How long a message is kept, handled or not.
pub const KEEP_MS: i64 = 7 * 24 * 3600 * 1000;
/// How long a session that hasn't been on the bus keeps its name.
pub const NAME_MS: i64 = 30 * 24 * 3600 * 1000;

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS message (
    id TEXT PRIMARY KEY,
    kind TEXT NOT NULL,
    from_session TEXT NOT NULL,
    from_name TEXT NOT NULL,
    to_session TEXT NOT NULL,
    to_name TEXT NOT NULL,
    reply_to TEXT,
    body TEXT NOT NULL,
    sent INTEGER NOT NULL,
    hop INTEGER NOT NULL DEFAULT 0,
    project TEXT NOT NULL DEFAULT '',
    via TEXT,
    relay_key TEXT,
    state TEXT NOT NULL DEFAULT 'queued',
    answered INTEGER NOT NULL DEFAULT 0,
    from_kind TEXT,
    repo TEXT,
    task TEXT
);
CREATE INDEX IF NOT EXISTS message_to ON message (to_session, state);
CREATE INDEX IF NOT EXISTS message_reply ON message (reply_to);
CREATE UNIQUE INDEX IF NOT EXISTS message_key ON message (relay_key) WHERE relay_key IS NOT NULL;
CREATE TABLE IF NOT EXISTS name (
    name TEXT PRIMARY KEY,
    session TEXT NOT NULL UNIQUE,
    project TEXT NOT NULL DEFAULT '',
    seen INTEGER NOT NULL
);
-- Sessions shared to relays, gone with tailbus's bridges (D101). A
-- mailbox from before keeps its rows only until this runs. `relay_key`
-- above stays, unused, so an older broker can still open the file.
DROP TABLE IF EXISTS share;
";

pub struct Mailbox {
    conn: Connection,
}

/// A message's state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Queued,
    Delivered,
    Acked,
}

impl State {
    pub fn as_str(self) -> &'static str {
        match self {
            State::Queued => "queued",
            State::Delivered => "delivered",
            State::Acked => "acked",
        }
    }
}

fn row(r: &rusqlite::Row) -> rusqlite::Result<Message> {
    let kind: String = r.get("kind")?;
    Ok(Message {
        id: r.get("id")?,
        kind: Kind::parse(&kind).unwrap_or(Kind::Request),
        from: r.get("from_session")?,
        from_name: r.get("from_name")?,
        to: r.get("to_session")?,
        to_name: r.get("to_name")?,
        reply_to: r.get("reply_to")?,
        body: r.get("body")?,
        sent: r.get("sent")?,
        hop: r.get::<_, i64>("hop")? as u32,
        project: r.get("project")?,
        via: r.get("via")?,
        from_kind: r
            .get::<_, Option<String>>("from_kind")?
            .as_deref()
            .and_then(super::protocol::SessionKind::parse),
        repo: r.get("repo")?,
        task: r.get("task")?,
    })
}

/// A mailbox an older broker made has no `from_kind` column (D101), nor
/// `repo` and `task` (D110): add them. An older broker still opens it, as
/// it names the columns it reads and writes.
fn add_from_kind(conn: &Connection) -> Result<()> {
    for col in ["from_kind", "repo", "task"] {
        let has: bool = conn
            .prepare("SELECT 1 FROM pragma_table_info('message') WHERE name = ?1")?
            .exists([col])?;
        if !has {
            conn.execute_batch(&format!("ALTER TABLE message ADD COLUMN {col} TEXT"))?;
        }
    }
    Ok(())
}

impl Mailbox {
    /// Open (creating, 0600 in a 0700 directory) the mailbox at `path`.
    pub fn open(path: &Path) -> Result<Mailbox> {
        if let Some(dir) = path.parent() {
            crate::daemon::fs::secure_dir(dir)
                .with_context(|| format!("the bus directory {}", dir.display()))?;
        }
        let new = !path.exists();
        let conn = Connection::open(path).with_context(|| format!("opening {}", path.display()))?;
        if new {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
        }
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        let _: String = conn.query_row("PRAGMA journal_mode=WAL", [], |r| r.get(0))?;
        conn.execute_batch(SCHEMA)?;
        add_from_kind(&conn)?;
        Ok(Mailbox { conn })
    }

    /// An in-memory mailbox, for tests.
    pub fn memory() -> Result<Mailbox> {
        let conn = Connection::open_in_memory()?;
        conn.execute_batch(SCHEMA)?;
        Ok(Mailbox { conn })
    }

    pub fn insert(&self, m: &Message, state: State) -> Result<()> {
        self.conn.execute(
            "INSERT INTO message (id, kind, from_session, from_name, to_session, to_name,
                reply_to, body, sent, hop, project, via, state, from_kind, repo, task)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)",
            params![
                m.id,
                m.kind.as_str(),
                m.from,
                m.from_name,
                m.to,
                m.to_name,
                m.reply_to,
                m.body,
                m.sent,
                m.hop as i64,
                m.project,
                m.via,
                state.as_str(),
                m.from_kind.map(|k| k.as_str()),
                m.repo,
                m.task
            ],
        )?;
        Ok(())
    }

    pub fn get(&self, id: &str) -> Result<Option<Message>> {
        Ok(self
            .conn
            .query_row("SELECT * FROM message WHERE id = ?1", [id], row)
            .optional()?)
    }

    pub fn set_state(&self, id: &str, state: State) -> Result<()> {
        self.conn.execute(
            "UPDATE message SET state = ?2 WHERE id = ?1",
            params![id, state.as_str()],
        )?;
        Ok(())
    }

    /// Message `id`'s state, if it's kept.
    pub fn state_of(&self, id: &str) -> Result<Option<State>> {
        let s: Option<String> = self
            .conn
            .query_row("SELECT state FROM message WHERE id = ?1", [id], |r| {
                r.get(0)
            })
            .optional()?;
        Ok(s.map(|s| match s.as_str() {
            "queued" => State::Queued,
            "delivered" => State::Delivered,
            _ => State::Acked,
        }))
    }

    /// Mark request (or ask) `id` answered; false if it already was.
    pub fn mark_answered(&self, id: &str) -> Result<bool> {
        let n = self.conn.execute(
            "UPDATE message SET answered = 1 WHERE id = ?1 AND answered = 0",
            [id],
        )?;
        Ok(n == 1)
    }

    pub fn answered(&self, id: &str) -> Result<bool> {
        Ok(self
            .conn
            .query_row("SELECT answered FROM message WHERE id = ?1", [id], |r| {
                r.get::<_, i64>(0)
            })
            .optional()?
            .is_some_and(|a| a != 0))
    }

    /// Mark ask `id`'s answer taken back by its asker (#245): only once,
    /// and only after `answerer` (the session asked) answered it. False
    /// otherwise. (`answered` 2: an older broker's `mark_answered` still
    /// refuses another answer to it.)
    pub fn mark_revoked(&self, id: &str, answerer: &str) -> Result<bool> {
        let n = self.conn.execute(
            "UPDATE message SET answered = 2 WHERE id = ?1 AND answered = 1 AND EXISTS (
                SELECT 1 FROM message a WHERE a.reply_to = ?1 AND a.kind = 'answer'
                AND a.from_session = ?2)",
            params![id, answerer],
        )?;
        Ok(n == 1)
    }

    /// Messages to `session` not yet handled, in the order they were sent
    /// (ids made in the same millisecond don't sort by time); requests only
    /// when `requests`.
    pub fn pending(&self, session: &str, requests: bool) -> Result<Vec<Message>> {
        let mut st = self.conn.prepare(
            "SELECT * FROM message WHERE to_session = ?1 AND state != 'acked'
               AND (?2 OR kind != 'request') ORDER BY rowid",
        )?;
        let rows = st.query_map(params![session, requests], row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Messages not yet handled, across every session.
    pub fn unhandled(&self) -> Result<i64> {
        Ok(self.conn.query_row(
            "SELECT COUNT(*) FROM message WHERE state != 'acked'",
            [],
            |r| r.get(0),
        )?)
    }

    /// Requests `session` sent since `since`.
    pub fn requests_since(&self, session: &str, since: i64) -> Result<i64> {
        Ok(self.conn.query_row(
            "SELECT COUNT(*) FROM message WHERE from_session = ?1 AND kind = 'request' AND sent >= ?2",
            params![session, since],
            |r| r.get(0),
        )?)
    }

    /// Drop messages older than [`KEEP_MS`] and names unused for
    /// [`NAME_MS`].
    pub fn prune(&self, now: i64) -> Result<usize> {
        let n = self
            .conn
            .execute("DELETE FROM message WHERE sent < ?1", [now - KEEP_MS])?;
        self.conn
            .execute("DELETE FROM name WHERE seen < ?1", [now - NAME_MS])?;
        Ok(n)
    }

    // --- names ---

    /// The session holding `name`.
    pub fn name_owner(&self, name: &str) -> Result<Option<String>> {
        Ok(self
            .conn
            .query_row("SELECT session FROM name WHERE name = ?1", [name], |r| {
                r.get(0)
            })
            .optional()?)
    }

    /// The name `session` holds.
    pub fn name_of(&self, session: &str) -> Result<Option<String>> {
        Ok(self
            .conn
            .query_row("SELECT name FROM name WHERE session = ?1", [session], |r| {
                r.get(0)
            })
            .optional()?)
    }

    /// Give `name` to `session` (taking it from whoever held it, and
    /// dropping the session's old name).
    pub fn set_name(&self, session: &str, name: &str, project: &str, now: i64) -> Result<()> {
        let tx = self.conn.unchecked_transaction()?;
        tx.execute(
            "DELETE FROM name WHERE session = ?1 OR name = ?2",
            params![session, name],
        )?;
        tx.execute(
            "INSERT INTO name (name, session, project, seen) VALUES (?1, ?2, ?3, ?4)",
            params![name, session, project, now],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn touch_name(&self, session: &str, now: i64) -> Result<()> {
        self.conn.execute(
            "UPDATE name SET seen = ?2 WHERE session = ?1",
            params![session, now],
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bus::protocol::new_id;

    fn msg(kind: Kind, from: &str, to: &str, sent: i64) -> Message {
        Message {
            id: new_id(),
            kind,
            from: from.into(),
            from_name: from.into(),
            to: to.into(),
            to_name: to.into(),
            reply_to: None,
            body: "b".into(),
            sent,
            hop: 0,
            repo: None,
            task: None,
            project: "/p".into(),
            via: None,
            from_kind: None,
        }
    }

    #[test]
    fn pending_is_in_order_and_skips_handled() {
        let mb = Mailbox::memory().unwrap();
        let mut ids = vec![];
        for i in 0..5 {
            let m = msg(Kind::Request, "a", "b", i);
            mb.insert(&m, State::Queued).unwrap();
            ids.push(m.id);
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        let p = mb.pending("b", true).unwrap();
        assert_eq!(p.iter().map(|m| m.id.clone()).collect::<Vec<_>>(), ids);
        mb.set_state(&ids[1], State::Acked).unwrap();
        mb.set_state(&ids[2], State::Delivered).unwrap();
        let p = mb.pending("b", true).unwrap();
        assert_eq!(p.len(), 4, "delivered but not handled stays pending");
        assert!(
            mb.pending("b", false).unwrap().is_empty(),
            "no requests asked for"
        );
        assert_eq!(mb.unhandled().unwrap(), 4);
    }

    #[test]
    fn a_request_is_answered_once() {
        let mb = Mailbox::memory().unwrap();
        let m = msg(Kind::Request, "a", "b", 1);
        mb.insert(&m, State::Queued).unwrap();
        assert!(!mb.answered(&m.id).unwrap());
        assert!(mb.mark_answered(&m.id).unwrap());
        assert!(!mb.mark_answered(&m.id).unwrap());
        assert!(mb.answered(&m.id).unwrap());
    }

    #[test]
    fn names_move_and_are_unique() {
        let mb = Mailbox::memory().unwrap();
        mb.set_name("s1", "reviewer", "/p", 1).unwrap();
        assert_eq!(mb.name_owner("reviewer").unwrap().as_deref(), Some("s1"));
        // A session renamed drops its old name.
        mb.set_name("s1", "critic", "/p", 2).unwrap();
        assert_eq!(mb.name_owner("reviewer").unwrap(), None);
        // Another session taking a name takes it whole.
        mb.set_name("s2", "critic", "/p", 3).unwrap();
        assert_eq!(mb.name_owner("critic").unwrap().as_deref(), Some("s2"));
        assert_eq!(mb.name_of("s1").unwrap(), None);
    }

    /// D101: a mailbox from before, with sessions shared to relays and a
    /// relayed message, opens; the `share` table is dropped, and the
    /// messages and names are kept.
    #[test]
    fn an_old_mailbox_with_shares_still_opens() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("bus").join("mailbox.db");
        {
            let mb = Mailbox::open(&path).unwrap();
            mb.set_name("s1", "reviewer", "/p", 1).unwrap();
            mb.insert(&msg(Kind::Request, "a", "s1", 1), State::Queued)
                .unwrap();
        }
        {
            let c = Connection::open(&path).unwrap();
            c.execute_batch(
                "CREATE TABLE share (name TEXT PRIMARY KEY, session TEXT NOT NULL UNIQUE,
                    project TEXT NOT NULL DEFAULT '', created INTEGER NOT NULL,
                    env TEXT NOT NULL DEFAULT '{}');
                 INSERT INTO share VALUES ('reviewer', 's1', '/p', 1, '{\"HOME\":\"/h\"}');
                 UPDATE message SET relay_key = 'tb-1';",
            )
            .unwrap();
        }
        let mb = Mailbox::open(&path).unwrap();
        let tables: i64 = mb
            .conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'share'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(tables, 0, "the share table is dropped");
        assert_eq!(mb.name_owner("reviewer").unwrap().as_deref(), Some("s1"));
        assert_eq!(mb.pending("s1", true).unwrap().len(), 1);
        // Names prune as before, with no share table to keep one.
        mb.prune(NAME_MS + 2).unwrap();
        assert_eq!(mb.name_owner("reviewer").unwrap(), None);
        // The old message expired with it; a new one, with no relay key,
        // goes in as before.
        assert!(mb.pending("s1", true).unwrap().is_empty());
        let m = msg(Kind::Request, "a", "s1", NAME_MS + 3);
        mb.insert(&m, State::Queued).unwrap();
        assert_eq!(mb.pending("s1", true).unwrap()[0].id, m.id);
    }

    #[test]
    fn old_messages_expire() {
        let mb = Mailbox::memory().unwrap();
        let now = 10 * KEEP_MS;
        let old = msg(Kind::Request, "a", "b", now - KEEP_MS - 1);
        let new = msg(Kind::Request, "a", "b", now - 1);
        mb.insert(&old, State::Queued).unwrap();
        mb.insert(&new, State::Queued).unwrap();
        assert_eq!(mb.prune(now).unwrap(), 1);
        assert!(mb.get(&old.id).unwrap().is_none());
        assert!(mb.get(&new.id).unwrap().is_some());
    }

    #[test]
    fn the_file_is_private() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("bus").join("mailbox.db");
        Mailbox::open(&path).unwrap();
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        let dmode = std::fs::metadata(path.parent().unwrap())
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(dmode & 0o777, 0o700);
    }

    /// A message's sender kind is kept (D101), and a mailbox an older
    /// broker made gets the column without losing what it holds.
    #[test]
    fn the_senders_kind_is_kept_and_an_older_mailbox_is_upgraded() {
        use crate::bus::protocol::SessionKind;
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("bus/mailbox.db");
        {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            let conn = Connection::open(&path).unwrap();
            let old = SCHEMA.replace(
                ",\n    from_kind TEXT,\n    repo TEXT,\n    task TEXT\n",
                "\n",
            );
            assert!(!old.contains("from_kind"));
            conn.execute_batch(&old).unwrap();
            conn.execute(
                "INSERT INTO message (id, kind, from_session, from_name, to_session, to_name, body, sent)
                 VALUES ('01OLD', 'request', 'a', 'a', 'b', 'b', 'x', 1)",
                [],
            )
            .unwrap();
        }
        let mb = Mailbox::open(&path).unwrap();
        assert_eq!(mb.get("01OLD").unwrap().unwrap().from_kind, None);
        let mut m = msg(Kind::Request, "a", "b", 2);
        m.from_kind = Some(SessionKind::Interactive);
        mb.insert(&m, State::Queued).unwrap();
        assert_eq!(
            mb.get(&m.id).unwrap().unwrap().from_kind,
            Some(SessionKind::Interactive)
        );
        drop(mb);
        // Opening it again changes nothing.
        let mb = Mailbox::open(&path).unwrap();
        assert_eq!(
            mb.get(&m.id).unwrap().unwrap().from_kind,
            Some(SessionKind::Interactive)
        );
    }
    /// D110: a request's `repo` and `task` are kept, and a mailbox from
    /// before them (with `from_kind`) gets both columns, keeping what it
    /// holds; opening it again changes nothing.
    #[test]
    fn a_requests_repo_and_task_are_kept_and_an_older_mailbox_is_upgraded() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("bus/mailbox.db");
        {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            let conn = Connection::open(&path).unwrap();
            let old = SCHEMA.replace(",\n    repo TEXT,\n    task TEXT\n", "\n");
            assert!(!old.contains("repo TEXT") && old.contains("from_kind"));
            conn.execute_batch(&old).unwrap();
            conn.execute(
                "INSERT INTO message (id, kind, from_session, from_name, to_session, to_name, body, sent)
                 VALUES ('01OLD', 'request', 'a', 'a', 'b', 'b', 'x', 1)",
                [],
            )
            .unwrap();
        }
        for _ in 0..2 {
            let mb = Mailbox::open(&path).unwrap();
            let old = mb.get("01OLD").unwrap().unwrap();
            assert_eq!((old.repo, old.task), (None, None));
            let mut m = msg(Kind::Request, "a", "b", 2);
            m.repo = Some("/w/repo-a/src".into());
            m.task = Some("fix-date".into());
            mb.insert(&m, State::Queued).unwrap();
            let got = mb.get(&m.id).unwrap().unwrap();
            assert_eq!(got, m);
        }
    }

    /// Both D101 migrations at once: a mailbox from before either, with
    /// sessions shared to relays, a relayed message and no `from_kind`
    /// column, opens with the `share` table gone, the column added and
    /// its messages and names kept; opening it again changes nothing.
    #[test]
    fn a_mailbox_from_before_both_migrations_opens() {
        use crate::bus::protocol::SessionKind;
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("bus/mailbox.db");
        {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            let conn = Connection::open(&path).unwrap();
            let old = SCHEMA
                .replace(
                    ",\n    from_kind TEXT,\n    repo TEXT,\n    task TEXT\n",
                    "\n",
                )
                .replace("DROP TABLE IF EXISTS share;", "");
            assert!(!old.contains("from_kind") && !old.contains("TABLE IF EXISTS share"));
            conn.execute_batch(&old).unwrap();
            conn.execute_batch(
                "CREATE TABLE share (name TEXT PRIMARY KEY, session TEXT NOT NULL UNIQUE,
                    project TEXT NOT NULL DEFAULT '', created INTEGER NOT NULL,
                    env TEXT NOT NULL DEFAULT '{}');
                 INSERT INTO share VALUES ('reviewer', 's1', '/p', 1, '{\"HOME\":\"/h\"}');
                 INSERT INTO name VALUES ('reviewer', 's1', '/p', 1);
                 INSERT INTO message (id, kind, from_session, from_name, to_session, to_name,
                    body, sent, relay_key)
                 VALUES ('01OLD', 'request', 'relay-1', 'tailbus', 's1', 'reviewer', 'x', 1, 'tb-1');",
            )
            .unwrap();
        }
        for round in 0..2 {
            let mb = Mailbox::open(&path).unwrap();
            let shares: i64 = mb
                .conn
                .query_row(
                    "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'share'",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(shares, 0, "round {round}");
            let old = mb.get("01OLD").unwrap().unwrap();
            assert_eq!((old.from_kind, old.to.as_str()), (None, "s1"));
            assert_eq!(mb.name_owner("reviewer").unwrap().as_deref(), Some("s1"));
            let mut m = msg(Kind::Request, "a", "s1", 2 + round);
            m.from_kind = Some(SessionKind::Background);
            mb.insert(&m, State::Queued).unwrap();
            assert_eq!(
                mb.get(&m.id).unwrap().unwrap().from_kind,
                Some(SessionKind::Background)
            );
            assert_eq!(mb.pending("s1", true).unwrap().len(), 2 + round as usize);
        }
    }
}
