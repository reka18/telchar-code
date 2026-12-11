//! What the provider keeps: each Telchar session's Claude session and
//! checkpoints (OpenCode's `sync/record`), and access to Claude Code's own
//! transcripts for forking and cleanup (the SDK's session functions).
//!
//! Nothing here is a credential: Claude Code's login stays Claude Code's.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Checkpoint {
    pub hash: String,
    #[serde(
        rename = "claudeMessageID",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub claude_message_id: Option<String>,
}

/// A Telchar session's Claude session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Record {
    #[serde(rename = "claudeSessionID")]
    pub claude_session_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub history: Option<Vec<Checkpoint>>,
    /// After a cancellation Claude owns the partial reply; history ends at
    /// the input it was given.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interrupted: Option<bool>,
}

/// Records under `<storage>/sessions/`, one file per Telchar session.
#[derive(Debug, Clone)]
pub struct Records {
    dir: PathBuf,
}

/// A file name for a key: as-is when plain, else hex.
fn file_name(key: &str) -> String {
    if !key.is_empty()
        && key.len() <= 200
        && key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return format!("{key}.json");
    }
    let hex: String = key.bytes().map(|b| format!("{b:02x}")).collect();
    format!("x{}.json", &hex[..hex.len().min(240)])
}

/// Write `bytes` to `path` readable only by the user, through a temporary
/// file so a reader never sees half of it.
pub(crate) fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension(format!("tmp{}", std::process::id()));
    {
        use std::io::Write;
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut f = opts.open(&tmp)?;
        f.write_all(bytes)?;
    }
    std::fs::rename(&tmp, path)
}

impl Records {
    pub fn new(storage: &Path) -> Records {
        Records {
            dir: storage.join("sessions"),
        }
    }

    pub fn path(&self, session: &str) -> PathBuf {
        self.dir.join(file_name(session))
    }

    /// The saved record; a missing or malformed one is none.
    pub fn get(&self, session: &str) -> Option<Record> {
        let text = std::fs::read_to_string(self.path(session)).ok()?;
        serde_json::from_str(&text).ok()
    }

    pub fn set(&self, session: &str, record: &Record) -> std::io::Result<()> {
        let text = serde_json::to_vec_pretty(record).unwrap_or_default();
        write_private(&self.path(session), &text)
    }

    /// How many records are saved.
    pub fn count(&self) -> usize {
        std::fs::read_dir(&self.dir)
            .map(|d| {
                d.filter_map(Result::ok)
                    .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
                    .count()
            })
            .unwrap_or(0)
    }
}

/// Claude Code's transcripts: `<config>/projects/<project>/<session>.jsonl`,
/// where `<config>` is `$CLAUDE_CONFIG_DIR` or `~/.claude`. Telchar only
/// reads them to fork a session, checks that one exists, and deletes the
/// temporary copies it made itself.
#[derive(Clone)]
pub struct Transcripts {
    pub root: PathBuf,
    /// Told of each fork and removal (for tests).
    pub observe: Option<Observer>,
}

/// A change Telchar made to Claude Code's transcripts.
#[derive(Debug, Clone, PartialEq)]
pub enum Change {
    Forked {
        source: String,
        boundary: String,
        session_id: String,
    },
    Removed(String),
}

pub type Observer = std::sync::Arc<dyn Fn(&Change) + Send + Sync>;

impl std::fmt::Debug for Transcripts {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Transcripts")
            .field("root", &self.root)
            .finish()
    }
}

/// A transcript fork: its session id, and each copied message's new id by
/// the source's.
#[derive(Debug, Clone, PartialEq)]
pub struct Fork {
    pub session_id: String,
    pub messages: HashMap<String, String>,
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

impl Transcripts {
    /// The transcripts of the Claude Code that runs with `env`.
    pub fn for_env(env: &std::collections::BTreeMap<String, String>) -> Transcripts {
        let root = env
            .get("CLAUDE_CONFIG_DIR")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .or_else(|| {
                env.get("HOME")
                    .filter(|v| !v.is_empty())
                    .map(PathBuf::from)
                    .or_else(dirs::home_dir)
                    .map(|h| h.join(".claude"))
            })
            .unwrap_or_else(|| PathBuf::from(".claude"));
        Transcripts {
            root,
            observe: None,
        }
    }

    /// The project folder Claude Code keeps a directory's sessions in.
    pub fn project_dir(&self, cwd: &Path) -> PathBuf {
        let name: String = cwd
            .to_string_lossy()
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
            .collect();
        self.root.join("projects").join(name)
    }

    /// The transcript file of `session`, in whichever project holds it.
    pub fn find(&self, session: &str) -> Option<PathBuf> {
        if !valid_id(session) {
            return None;
        }
        let file = format!("{session}.jsonl");
        let projects = std::fs::read_dir(self.root.join("projects")).ok()?;
        projects
            .filter_map(Result::ok)
            .map(|e| e.path().join(&file))
            .find(|p| p.is_file())
    }

    pub fn exists(&self, session: &str) -> bool {
        self.find(session).is_some()
    }

    pub fn remove(&self, session: &str) -> std::io::Result<()> {
        if let Some(o) = &self.observe {
            o(&Change::Removed(session.to_string()));
        }
        match self.find(session) {
            Some(p) => std::fs::remove_file(p),
            None => Ok(()),
        }
    }

    fn entries(path: &Path) -> std::io::Result<Vec<Value>> {
        let text = std::fs::read_to_string(path)?;
        Ok(text
            .lines()
            .filter(|l| !l.trim().is_empty())
            .filter_map(|l| serde_json::from_str(l).ok())
            .collect())
    }

    /// The entries in the last `max` bytes of `session`'s transcript,
    /// oldest first (a line cut at the start left out), and whether that
    /// was the whole file. Reads only that much, whatever the file's size.
    pub fn tail(&self, session: &str, max: u64) -> std::io::Result<(Vec<Value>, bool)> {
        use std::io::{Read, Seek, SeekFrom};
        let Some(path) = self.find(session) else {
            return Ok((Vec::new(), true));
        };
        let mut f = std::fs::File::open(path)?;
        let len = f.metadata()?.len();
        let from = len.saturating_sub(max);
        f.seek(SeekFrom::Start(from))?;
        let mut bytes = Vec::with_capacity((len - from) as usize);
        f.take(max).read_to_end(&mut bytes)?;
        let mut text = String::from_utf8_lossy(&bytes);
        if from > 0 {
            let cut = text.find('\n').map_or(text.len(), |i| i + 1);
            text = std::borrow::Cow::Owned(text[cut..].to_string());
        }
        let entries = text
            .lines()
            .filter(|l| !l.trim().is_empty())
            .filter_map(|l| serde_json::from_str(l).ok())
            .collect();
        Ok((entries, from == 0))
    }

    /// The conversation of a transcript, oldest first: the chain of user
    /// and assistant messages that ends at its latest one.
    pub fn messages(&self, session: &str) -> std::io::Result<Vec<Value>> {
        let Some(path) = self.find(session) else {
            return Ok(Vec::new());
        };
        Ok(chain(&Self::entries(&path)?))
    }

    /// Copy `session` through `message` into a new session (the SDK's
    /// `forkSession` with `upToMessageId`), with fresh message ids, and
    /// check that the copy holds the same conversation. `None` when the
    /// session or the message is gone, or its history can't be told
    /// apart from what was written after it (the caller starts over).
    pub fn fork(&self, session: &str, message: &str) -> std::io::Result<Option<Fork>> {
        let Some(path) = self.find(session) else {
            return Ok(None);
        };
        // The history the message had when it was written, which after
        // a compaction can differ from the latest chain's (#177).
        let entries = Self::entries(&path)?;
        let index = Index::new(&entries);
        let source = index
            .by_id
            .get(message)
            .filter(|i| conversational(&entries[**i]))
            .and_then(|i| index.history(*i));
        let Some(source) = source else {
            return Ok(None);
        };
        let end = source.len() - 1;
        let id = super::uuid();
        let target = path.with_file_name(format!("{id}.jsonl"));
        let mut messages = HashMap::new();
        let mut out = String::new();
        let mut parent: Option<String> = None;
        for m in &source[..=end] {
            let old = m["uuid"].as_str().unwrap_or_default().to_string();
            let new = super::uuid();
            let mut copy = m.clone();
            copy["uuid"] = Value::String(new.clone());
            copy["parentUuid"] = parent.clone().map_or(Value::Null, Value::String);
            copy["sessionId"] = Value::String(id.clone());
            if copy.get("session_id").is_some() {
                copy["session_id"] = Value::String(id.clone());
            }
            out.push_str(&serde_json::to_string(&copy).unwrap_or_default());
            out.push('\n');
            messages.insert(old, new.clone());
            parent = Some(new);
        }
        write_private(&target, out.as_bytes())?;
        let copied = self.messages(&id)?;
        let same = copied.len() == end + 1
            && copied
                .iter()
                .zip(&source)
                .all(|(a, b)| a["type"] == b["type"] && a["message"] == b["message"]);
        if !same {
            let _ = std::fs::remove_file(&target);
            return Err(std::io::Error::other(
                "Claude fork did not preserve the requested history boundary",
            ));
        }
        if let Some(o) = &self.observe {
            o(&Change::Forked {
                source: session.to_string(),
                boundary: message.to_string(),
                session_id: id.clone(),
            });
        }
        Ok(Some(Fork {
            session_id: id,
            messages,
        }))
    }
}

fn conversational(e: &Value) -> bool {
    matches!(e["type"].as_str(), Some("user" | "assistant")) && e["uuid"].is_string()
}

/// A transcript's entries by uuid (the first copy of each), and where in
/// the file each is.
struct Index<'a> {
    entries: &'a [Value],
    by_id: HashMap<&'a str, usize>,
}

impl<'a> Index<'a> {
    fn new(entries: &'a [Value]) -> Index<'a> {
        let mut by_id = HashMap::new();
        for (i, e) in entries.iter().enumerate() {
            if let Some(u) = e["uuid"].as_str() {
                by_id.entry(u).or_insert(i);
            }
        }
        Index { entries, by_id }
    }

    /// The entries from `from` back to the start of its conversation,
    /// newest first: along `parentUuid`, or the parent `relinks` gives,
    /// until a null or missing parent, or a loop.
    fn walk(&self, relinks: &HashMap<&'a str, &'a str>, from: usize) -> Vec<usize> {
        let mut out = vec![from];
        let mut seen: HashSet<usize> = HashSet::from([from]);
        let mut at = from;
        loop {
            let e = &self.entries[at];
            let parent = e["uuid"]
                .as_str()
                .and_then(|u| relinks.get(u).copied())
                .or_else(|| e["parentUuid"].as_str());
            let Some(p) = parent.and_then(|p| self.by_id.get(p).copied()) else {
                break;
            };
            if !seen.insert(p) {
                break;
            }
            out.push(p);
            at = p;
        }
        out
    }

    /// How Claude Code relinks the compactions written before position
    /// `before`: a compaction's boundary starts the chain again (its
    /// parent is null), the messages it kept verbatim (its preserved
    /// segment) follow its summary (the anchor), and what followed the
    /// summary follows the segment's tail. A later compaction's relinks
    /// win. A segment that isn't whole (an entry missing, its head after
    /// its tail or its tail after its boundary, a tail that doesn't lead
    /// back to its head) is left out.
    fn relinks(&self, before: usize) -> HashMap<&'a str, &'a str> {
        let mut map = HashMap::new();
        for (i, b) in self.entries[..before].iter().enumerate() {
            if b["type"] != "system" || b["subtype"] != "compact_boundary" {
                continue;
            }
            let seg = &b["compactMetadata"]["preservedSegment"];
            let (Some(head), Some(anchor), Some(tail)) = (
                seg["headUuid"].as_str(),
                seg["anchorUuid"].as_str(),
                seg["tailUuid"].as_str(),
            ) else {
                continue;
            };
            let (Some(&h), Some(&t)) = (self.by_id.get(head), self.by_id.get(tail)) else {
                continue;
            };
            if !self.by_id.contains_key(anchor) || h > t || t > i {
                continue;
            }
            if !self.walk(&map, t).contains(&h) {
                continue;
            }
            map.insert(head, anchor);
            for e in self.entries {
                if e["parentUuid"].as_str() == Some(anchor) {
                    if let Some(u) = e["uuid"].as_str().filter(|u| *u != head) {
                        map.insert(u, tail);
                    }
                }
            }
        }
        map
    }

    /// The user and assistant entries of the conversation that ends at
    /// entry `at`, oldest first, as Claude Code had it when `at` was
    /// written: only the compactions written before it apply, so a
    /// message a compaction kept gets the history it had, never a summary
    /// written after it. `None` when the walk would take in anything
    /// written after `at`.
    fn history(&self, at: usize) -> Option<Vec<Value>> {
        let path = self.walk(&self.relinks(at), at);
        if path.iter().any(|&i| i > at) {
            return None;
        }
        Some(self.messages(path))
    }

    fn messages(&self, path: Vec<usize>) -> Vec<Value> {
        path.into_iter()
            .rev()
            .map(|i| &self.entries[i])
            .filter(|e| conversational(e))
            .cloned()
            .collect()
    }
}

/// The user and assistant entries of the conversation that ends at the
/// latest one, oldest first, as Claude Code loads it: the chain passes
/// through its other entries (attachments, hook and system notes), and
/// after compactions it starts at the last one's summary, then the
/// messages that compaction kept, then what came after ([`Index::relinks`]).
fn chain(entries: &[Value]) -> Vec<Value> {
    let index = Index::new(entries);
    let last = entries
        .iter()
        .rev()
        .find(|e| conversational(e))
        .and_then(|e| index.by_id.get(e["uuid"].as_str()?).copied());
    let Some(last) = last else {
        return Vec::new();
    };
    index.messages(index.walk(&index.relinks(entries.len()), last))
}

#[cfg(test)]
mod tail_tests {
    use super::*;
    use serde_json::json;

    /// A transcript of `filler` bytes of other entries between two
    /// notifications of task `a`.
    fn transcript(dir: &Path, filler: usize) -> Transcripts {
        let project = dir.join("projects").join("-work");
        std::fs::create_dir_all(&project).unwrap();
        let note = |uuid: &str| {
            json!({"type": "user", "isMeta": true, "uuid": uuid,
                "message": {"content": "<task-notification><task-id>a</task-id></task-notification>"}})
            .to_string()
        };
        let mut text = note("first") + "\n";
        let line =
            json!({"type": "assistant", "uuid": "x", "message": {"content": "y".repeat(1000)}})
                .to_string();
        while text.len() < filler {
            text.push_str(&line);
            text.push('\n');
        }
        text.push_str(&note("last"));
        text.push('\n');
        std::fs::write(project.join("s1.jsonl"), text).unwrap();
        Transcripts {
            root: dir.to_path_buf(),
            observe: None,
        }
    }

    /// D109: only the end of a transcript is read, as much as asked, the
    /// line cut at its start left out; a small one is read whole.
    #[test]
    fn only_the_tail_is_read() {
        let dir = tempfile::tempdir().unwrap();
        let t = transcript(dir.path(), 64 * 1024);
        let (entries, whole) = t.tail("s1", 8 * 1024).unwrap();
        assert!(!whole);
        assert!(entries.len() <= 8, "{}", entries.len());
        assert_eq!(entries.last().unwrap()["uuid"], "last");
        assert!(entries.iter().all(|e| e["uuid"] != "first"));
        assert!(
            entries.iter().all(|e| e.is_object()),
            "a cut line is left out"
        );
        let (entries, whole) = t.tail("s1", 1 << 20).unwrap();
        assert!(whole);
        assert_eq!(entries[0]["uuid"], "first");
        // A session with no transcript, or a bad id, reads nothing.
        assert_eq!(t.tail("nope", 1024).unwrap(), (Vec::new(), true));
        assert_eq!(t.tail("../x", 1024).unwrap(), (Vec::new(), true));
    }
}

#[cfg(test)]
mod chain_tests {
    use super::*;
    use serde_json::json;

    fn e(kind: &str, uuid: &str, parent: Option<&str>) -> Value {
        json!({"type": kind, "uuid": uuid, "parentUuid": parent})
    }

    fn ids(v: &[Value]) -> Vec<&str> {
        v.iter().map(|m| m["uuid"].as_str().unwrap()).collect()
    }

    fn boundary(head: &str, anchor: &str, tail: &str) -> Value {
        json!({"type": "system", "subtype": "compact_boundary", "uuid": "b",
            "parentUuid": null, "logicalParentUuid": tail,
            "compactMetadata": {"preservedSegment":
                {"headUuid": head, "anchorUuid": anchor, "tailUuid": tail}}})
    }

    /// #177: the chain passes through attachments and other entries, which
    /// Claude Code puts between messages, and keeps only the messages.
    #[test]
    fn attachments_on_the_chain_are_passed_through() {
        let entries = [
            e("user", "u1", None),
            e("attachment", "x1", Some("u1")),
            e("assistant", "a1", Some("x1")),
            e("system", "s1", Some("a1")),
            e("user", "u2", Some("s1")),
            // Not on the chain: an earlier branch, and an entry after it.
            e("assistant", "old", Some("u1")),
            e("assistant", "a2", Some("u2")),
            e("attachment", "x2", Some("a2")),
        ];
        assert_eq!(ids(&chain(&entries)), ["u1", "a1", "u2", "a2"]);
    }

    /// A compacted session starts at its boundary: its summary, then the
    /// messages it kept, then what came after; the history before it
    /// isn't on the chain.
    #[test]
    fn a_compacted_chain_is_summary_kept_messages_then_the_rest() {
        let entries = [
            e("user", "u1", None),
            e("assistant", "a1", Some("u1")),
            e("attachment", "x1", Some("a1")),
            e("user", "u2", Some("x1")),
            boundary("a1", "sum", "u2"),
            e("attachment", "x2", Some("b")),
            e("user", "sum", Some("x2")),
            e("attachment", "x3", Some("sum")),
            e("assistant", "a2", Some("x3")),
        ];
        assert_eq!(ids(&chain(&entries)), ["sum", "a1", "u2", "a2"]);
        // A kept segment that doesn't reach its head, or whose anchor
        // isn't on the chain, is left out.
        let mut broken = entries.clone();
        broken[4] = boundary("gone", "sum", "u2");
        assert_eq!(ids(&chain(&broken)), ["sum", "a2"]);
        broken[4] = boundary("a1", "gone", "u2");
        assert_eq!(ids(&chain(&broken)), ["sum", "a2"]);
        // One that would repeat what follows the boundary, too.
        broken[4] = boundary("sum", "sum", "a2");
        assert_eq!(ids(&chain(&broken)), ["sum", "a2"]);
    }

    /// A parent loop, or a missing parent, ends the chain.
    #[test]
    fn a_loop_or_a_gap_ends_the_chain() {
        let looped = [
            e("user", "u1", Some("a1")),
            e("assistant", "a1", Some("u1")),
        ];
        assert_eq!(ids(&chain(&looped)), ["u1", "a1"]);
        let gap = [e("user", "u1", None), e("assistant", "a1", Some("gone"))];
        assert_eq!(ids(&chain(&gap)), ["a1"]);
        assert!(chain(&[]).is_empty());
    }
}

#[cfg(test)]
mod compaction_tests {
    use super::*;
    use serde_json::json;

    fn e(kind: &str, uuid: &str, parent: Option<&str>) -> Value {
        json!({"type": kind, "uuid": uuid, "parentUuid": parent,
            "message": {"content": [{"type": "text", "text": uuid}]}})
    }

    fn boundary(uuid: &str, head: &str, anchor: &str, tail: &str) -> Value {
        json!({"type": "system", "subtype": "compact_boundary", "uuid": uuid,
            "parentUuid": null, "logicalParentUuid": tail,
            "compactMetadata": {"preservedSegment":
                {"headUuid": head, "anchorUuid": anchor, "tailUuid": tail}}})
    }

    fn ids(v: &[Value]) -> Vec<String> {
        v.iter()
            .map(|m| {
                m["message"]["content"][0]["text"]
                    .as_str()
                    .unwrap()
                    .to_string()
            })
            .collect()
    }

    /// The first compaction of the reviewer's case: `u0 a0 u1 a1 u2`, then
    /// a boundary keeping `a1 u2`, its summary `s1`, `a2`.
    fn once() -> Vec<Value> {
        vec![
            e("user", "u0", None),
            e("assistant", "a0", Some("u0")),
            e("user", "u1", Some("a0")),
            e("assistant", "a1", Some("u1")),
            e("attachment", "x1", Some("a1")),
            e("user", "u2", Some("x1")),
            boundary("b1", "a1", "s1", "u2"),
            e("attachment", "x2", Some("b1")),
            e("user", "s1", Some("x2")),
            e("attachment", "x3", Some("s1")),
            e("assistant", "a2", Some("x3")),
        ]
    }

    /// Then `u3`, a second boundary keeping `a1 u2 a2 u3`, its summary
    /// `s2`, `a3`.
    fn twice() -> Vec<Value> {
        let mut v = once();
        v.extend([
            e("user", "u3", Some("a2")),
            boundary("b2", "a1", "s2", "u3"),
            e("user", "s2", Some("b2")),
            e("assistant", "a3", Some("s2")),
        ]);
        v
    }

    fn transcripts(entries: &[Value]) -> (tempfile::TempDir, Transcripts) {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("projects").join("-work");
        std::fs::create_dir_all(&project).unwrap();
        let text: String = entries.iter().map(|e| format!("{e}\n")).collect();
        std::fs::write(project.join("s1.jsonl"), text).unwrap();
        let t = Transcripts {
            root: dir.path().to_path_buf(),
            observe: None,
        };
        (dir, t)
    }

    fn forked(entries: &[Value], at: &str) -> Option<Vec<String>> {
        let (_dir, t) = transcripts(entries);
        let fork = t.fork("s1", at).unwrap()?;
        Some(ids(&t.messages(&fork.session_id).unwrap()))
    }

    /// #286 review: after two compactions the chain is the last summary,
    /// every message the last one kept (through the first compaction's
    /// relinks), then what came after, as Claude Code loads it.
    #[test]
    fn a_second_compaction_keeps_its_kept_messages() {
        assert_eq!(ids(&chain(&once())), ["s1", "a1", "u2", "a2"]);
        assert_eq!(ids(&chain(&twice())), ["s2", "a1", "u2", "a2", "u3", "a3"]);
    }

    /// A branch at a message the compaction kept, before its tail, gets
    /// the history that message had: no summary written after it.
    #[test]
    fn a_target_in_the_kept_segment_gets_its_own_history() {
        assert_eq!(forked(&once(), "a1").unwrap(), ["u0", "a0", "u1", "a1"]);
        assert_eq!(
            forked(&twice(), "u2").unwrap(),
            ["u0", "a0", "u1", "a1", "u2"]
        );
    }

    /// A branch before the last compaction gets the history it had then:
    /// the first compaction's summary and kept messages, not the second's.
    #[test]
    fn a_target_before_the_last_compaction_gets_the_earlier_summary() {
        assert_eq!(forked(&twice(), "a2").unwrap(), ["s1", "a1", "u2", "a2"]);
        assert_eq!(
            forked(&twice(), "a3").unwrap(),
            ["s2", "a1", "u2", "a2", "u3", "a3"]
        );
        assert_eq!(forked(&twice(), "gone"), None);
    }

    /// A kept segment whose head comes after its tail in the file is
    /// malformed and left out; nothing loops.
    #[test]
    fn a_head_after_its_tail_is_left_out() {
        let mut v = once();
        v[6] = boundary("b1", "u2", "s1", "a1");
        assert_eq!(ids(&chain(&v)), ["s1", "a2"]);
    }

    /// An entry written twice (the same uuid) is taken once.
    #[test]
    fn the_same_uuid_twice_is_taken_once() {
        let mut v = once();
        v.insert(4, v[3].clone());
        let mut again = v.clone();
        again.push(v[11].clone());
        again.push(v[10].clone());
        assert_eq!(ids(&chain(&v)), ["s1", "a1", "u2", "a2"]);
        assert_eq!(ids(&chain(&again)), ["s1", "a1", "u2", "a2"]);
    }
}
