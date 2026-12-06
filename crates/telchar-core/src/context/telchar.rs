//! The Telchar context store: this Telchar's session database, and
//! `telchar session export` files (how a session from another machine
//! comes in).
//!
//! Read as text for another model, not copied (that's `/fork` and
//! `session import`): user and assistant messages; tool calls with their
//! results; images named; hosted tools as a call and result; the `task`
//! tool's call and answer as a sub-agent; the latest checkpoint's summary
//! standing for what came before it. A provider's native compaction window
//! can't be read as text, so the messages it replaced are read instead.
//! Reasoning, system and engine messages, and undone turns, are left out.
//! Child sessions are sub-agents, whose answer their parent's `task`
//! result already holds, so they aren't listed.
//!
//! The database is opened read-only, with a busy timeout, since a running
//! Telchar may be writing it.

use super::{Block, ContextStore, Entry, Env, Limits, SessionRef, Transcript, Who};
use crate::store::{self, Record};
use anyhow::{anyhow, Context, Result};
use rusqlite::{Connection, OpenFlags, OptionalExtension};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use telchar_ai::{Message, Part, Role};

pub struct Telchar;

pub const ID: &str = "telchar";

impl ContextStore for Telchar {
    fn id(&self) -> &'static str {
        ID
    }

    fn name(&self) -> &str {
        "Telchar"
    }

    /// `$TELCHAR_DB`, else `telchar.db` in the data folder
    /// (`$XDG_DATA_HOME/telchar`, else `~/.local/share/telchar`), as
    /// [`crate::store::default_path`] finds it.
    fn roots(&self, env: &Env) -> Vec<PathBuf> {
        if let Some(db) = env.var("TELCHAR_DB") {
            return vec![PathBuf::from(db)];
        }
        let data = env
            .var("XDG_DATA_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| env.home.join(".local/share"));
        vec![data.join("telchar").join("telchar.db")]
    }

    fn list(&self, root: &Path, limits: &Limits) -> Result<Vec<SessionRef>> {
        if is_database(root)? {
            list_db(root, limits)
        } else {
            Ok(vec![export_ref(root, limits)?])
        }
    }

    fn read(&self, session: &SessionRef, limits: &Limits) -> Result<Transcript> {
        if is_database(&session.path)? {
            read_db(session, limits)
        } else {
            read_export(&session.path, limits)
        }
    }

    /// Telchar's own data: no ask (an export file you name is yours to
    /// read).
    fn asks(&self) -> bool {
        false
    }
}

/// Whether `path` is an SQLite database (by its header), not an export.
fn is_database(path: &Path) -> Result<bool> {
    use std::io::Read;
    let mut head = [0u8; 16];
    let mut f = std::fs::File::open(path).with_context(|| path.display().to_string())?;
    let n = f.read(&mut head)?;
    Ok(n == 16 && &head == b"SQLite format 3\0")
}

fn open_db(path: &Path) -> Result<Connection> {
    let conn = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .with_context(|| format!("opening {}", path.display()))?;
    conn.busy_timeout(std::time::Duration::from_secs(5))?;
    let tables: i64 = conn.query_row(
        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name IN ('session', 'record')",
        [],
        |r| r.get(0),
    )?;
    if tables != 2 {
        return Err(anyhow!(
            "{} isn't a Telchar session database",
            path.display()
        ));
    }
    Ok(conn)
}

fn list_db(path: &Path, limits: &Limits) -> Result<Vec<SessionRef>> {
    let conn = open_db(path)?;
    let mut stmt = conn.prepare(
        "SELECT s.id, s.directory, s.title, s.created, s.updated,
                (SELECT COALESCE(SUM(length(r.body)), 0) FROM record r WHERE r.session_id = s.id)
         FROM session s WHERE s.parent_id IS NULL
         ORDER BY s.updated DESC, s.id LIMIT ?1",
    )?;
    let rows = stmt.query_map([limits.sessions as i64], |r| {
        Ok(SessionRef {
            store: ID,
            id: r.get(0)?,
            path: path.to_path_buf(),
            cwd: Some(PathBuf::from(r.get::<_, String>(1)?)),
            title: r.get(2)?,
            created: Some(r.get(3)?),
            updated: r.get(4)?,
            bytes: r.get::<_, i64>(5)?.max(0) as u64,
            parent: None,
            unopened: false,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

fn read_db(session: &SessionRef, limits: &Limits) -> Result<Transcript> {
    let conn = open_db(&session.path)?;
    let found: Option<(String, Option<String>, i64)> = conn
        .query_row(
            "SELECT directory, title, updated FROM session WHERE id = ?1",
            [&session.id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    let Some((directory, title, updated)) = found else {
        return Err(anyhow!(
            "no session {} in {}",
            session.id,
            session.path.display()
        ));
    };
    let size: i64 = conn.query_row(
        "SELECT COALESCE(SUM(length(body)), 0) FROM record WHERE session_id = ?1",
        [&session.id],
        |r| r.get(0),
    )?;
    if size as u64 > limits.file_bytes {
        return Err(super::too_big(
            Path::new(&format!("session {}", session.id)),
            size as u64,
            limits.file_bytes,
        ));
    }
    let mut skipped: BTreeMap<&'static str, usize> = BTreeMap::new();
    let mut entries = Vec::new();
    let mut stmt = conn.prepare(
        "SELECT seq, created, CASE WHEN length(body) > ?2 THEN NULL ELSE body END
         FROM record WHERE session_id = ?1 ORDER BY seq",
    )?;
    let rows = stmt.query_map(
        rusqlite::params![&session.id, limits.line_bytes as i64],
        |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, Option<String>>(2)?,
            ))
        },
    )?;
    for row in rows {
        let (seq, created, body) = row?;
        let Some(body) = body else {
            *skipped.entry("over the size limit").or_default() += 1;
            continue;
        };
        match serde_json::from_str::<Record>(&body) {
            Ok(Record::Unknown) => *skipped.entry("unknown kind").or_default() += 1,
            Ok(record) => entries.push(store::Entry {
                seq,
                created,
                record,
            }),
            Err(_) => *skipped.entry("malformed").or_default() += 1,
        }
    }
    let mut s = session.clone();
    s.cwd = Some(PathBuf::from(directory));
    s.title = title;
    s.updated = updated;
    Ok(transcript_of(s, &entries, skipped))
}

/// An export file's session, from its `info`.
fn export_ref(path: &Path, limits: &Limits) -> Result<SessionRef> {
    Ok(parse_export(path, limits)?.0)
}

fn read_export(path: &Path, limits: &Limits) -> Result<Transcript> {
    let (s, entries, skipped) = parse_export(path, limits)?;
    Ok(transcript_of(s, &entries, skipped))
}

/// A `session export` file, read within `limits`: its session and the
/// records that parse (each on its own, so one bad record skips only
/// itself).
#[allow(clippy::type_complexity)]
pub fn parse_export(
    path: &Path,
    limits: &Limits,
) -> Result<(SessionRef, Vec<store::Entry>, BTreeMap<&'static str, usize>)> {
    let bytes = super::read_bounded(path, limits)?;
    let not_export = || anyhow!("{} isn't a Telchar session export", path.display());
    let v: Value = serde_json::from_slice(&bytes).map_err(|_| not_export())?;
    let info: store::Info = serde_json::from_value(v.get("info").cloned().ok_or_else(not_export)?)
        .map_err(|_| not_export())?;
    let mut skipped: BTreeMap<&'static str, usize> = BTreeMap::new();
    let mut entries = Vec::new();
    for e in v
        .get("entries")
        .and_then(Value::as_array)
        .ok_or_else(not_export)?
    {
        match serde_json::from_value::<store::Entry>(e.clone()) {
            Ok(store::Entry {
                record: Record::Unknown,
                ..
            }) => *skipped.entry("unknown kind").or_default() += 1,
            Ok(en) => entries.push(en),
            Err(_) => *skipped.entry("malformed").or_default() += 1,
        }
    }
    entries.sort_by_key(|e| e.seq);
    let s = SessionRef {
        store: ID,
        id: info.id,
        path: path.to_path_buf(),
        cwd: Some(PathBuf::from(info.directory)),
        title: info.title,
        created: Some(info.created),
        updated: info.updated,
        bytes: bytes.len() as u64,
        parent: info.parent_id,
        unopened: false,
    };
    Ok((s, entries, skipped))
}

/// Text in a user message that isn't the user's: the engine's notes, a
/// checkpoint, a reminder, a shell job's notice.
fn engine_text(t: &str) -> bool {
    t.trim().is_empty()
        || crate::runner::is_engine_message(t)
        || t.starts_with("<shell ")
        || t.starts_with("<system-reminder>")
        || t.starts_with("<conversation-checkpoint>")
}

/// A session's records as a transcript (see the module docs).
pub fn transcript_of(
    session: SessionRef,
    entries: &[store::Entry],
    skipped: BTreeMap<&'static str, usize>,
) -> Transcript {
    let hidden = store::hidden_ranges(entries);
    let visible = |seq: i64| !hidden.iter().any(|(f, t)| seq >= *f && seq < *t);
    let checkpoint = entries.iter().rev().find_map(|e| match &e.record {
        Record::Checkpoint { summary, keep_from } if visible(e.seq) => {
            Some((summary.clone(), *keep_from, e.created))
        }
        _ => None,
    });
    let mut b = Builder::default();
    let keep_from = match checkpoint {
        Some((summary, keep_from, time)) => {
            b.entries.push(Entry {
                who: Who::User,
                time: Some(time),
                blocks: vec![Block::Summary(summary)],
            });
            keep_from
        }
        None => 0,
    };
    for e in entries {
        if e.seq < keep_from || !visible(e.seq) {
            continue;
        }
        match &e.record {
            Record::Message { message } => b.message(message, e.created),
            Record::Import { text, store, .. } => b.entries.push(Entry {
                who: Who::User,
                time: Some(e.created),
                blocks: vec![Block::Text(format!(
                    "[context imported from {}]\n{text}",
                    super::store_name(store)
                ))],
            }),
            _ => {}
        }
    }
    Transcript {
        session,
        tool_version: None,
        turns: b.entries,
        skipped,
    }
}

/// Builds entries from messages, placing each tool result after its call.
#[derive(Default)]
struct Builder {
    entries: Vec<Entry>,
    /// Calls waiting for a result, by call id: (entry, block, name, input).
    calls: HashMap<String, (usize, usize, String, Value)>,
}

impl Builder {
    fn message(&mut self, m: &Message, time: i64) {
        if m.role == Role::System || crate::runner::is_engine(m) {
            return;
        }
        let who = match m.role {
            Role::User => Who::User,
            _ => Who::Assistant,
        };
        let mut blocks = Vec::new();
        let mut results = Vec::new();
        let at = self.entries.len();
        for p in &m.parts {
            match p {
                Part::Text(t) if who == Who::User => {
                    if let Some(shown) = crate::user_shell::parse(t) {
                        blocks.push(Block::ToolCall {
                            name: "shell".into(),
                            input: shown.command,
                        });
                        blocks.push(Block::ToolResult {
                            name: Some("shell".into()),
                            output: shown.text,
                            error: shown.failed,
                        });
                    } else if !engine_text(t) && t.report.is_none() {
                        blocks.push(Block::Text(t.text.clone()));
                    }
                }
                Part::Text(t) if !t.text.trim().is_empty() => {
                    blocks.push(Block::Text(t.text.clone()))
                }
                Part::ToolCall {
                    id, name, input, ..
                } => {
                    self.calls
                        .insert(id.clone(), (at, blocks.len(), name.clone(), input.clone()));
                    blocks.push(Block::ToolCall {
                        name: name.clone(),
                        input: input.to_string(),
                    });
                }
                Part::ToolResult {
                    id,
                    name,
                    content,
                    is_error,
                    media,
                } => results.push((id, name, content, *is_error, media)),
                Part::Media(md) => blocks.push(image(md)),
                Part::Hosted(h) => {
                    blocks.push(Block::ToolCall {
                        name: h.name.clone(),
                        input: h.input.to_string(),
                    });
                    blocks.push(Block::ToolResult {
                        name: Some(h.name.clone()),
                        output: h.summary().unwrap_or_else(|| "(no result)".into()),
                        error: h.result.as_ref().is_some_and(|r| r.is_error),
                    });
                }
                // Reasoning, provider checkpoints, effort changes.
                _ => {}
            }
        }
        if !blocks.is_empty() {
            self.entries.push(Entry {
                who,
                time: Some(time),
                blocks,
            });
        }
        for (id, name, content, error, media) in results {
            let mut output = content.clone();
            for md in media {
                output.push_str(&format!("\n{}", crate::media::label(md)));
            }
            self.result(id, name, output, error);
        }
    }

    /// A tool's result, after its call (the `task` tool's as a sub-agent).
    fn result(&mut self, id: &str, name: &str, output: String, error: bool) {
        let Some((e, b, call_name, input)) = self.calls.remove(id) else {
            // A result whose call isn't there (undone, or before a
            // checkpoint): kept with the latest answer.
            let block = Block::ToolResult {
                name: Some(name.to_string()),
                output,
                error,
            };
            match self.entries.last_mut() {
                Some(last) if last.who == Who::Assistant => last.blocks.push(block),
                _ => self.entries.push(Entry {
                    who: Who::Assistant,
                    time: None,
                    blocks: vec![block],
                }),
            }
            return;
        };
        let blocks = &mut self.entries[e].blocks;
        if call_name == "task" && !error {
            let task = ["description", "prompt"]
                .iter()
                .find_map(|k| input.get(*k).and_then(Value::as_str))
                .map(str::to_string)
                .unwrap_or_else(|| input.to_string());
            blocks[b] = Block::SubAgent {
                task,
                result: output,
            };
            return;
        }
        blocks.insert(
            b + 1,
            Block::ToolResult {
                name: Some(name.to_string()),
                output,
                error,
            },
        );
        // Later calls of that entry moved one along.
        for (e2, b2, ..) in self.calls.values_mut() {
            if *e2 == e && *b2 > b {
                *b2 += 1;
            }
        }
    }
}

fn image(m: &telchar_ai::Media) -> Block {
    Block::Image {
        mime: m.mime.clone(),
        name: m.filename.clone(),
        data: None,
    }
}
