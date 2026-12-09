//! What a session's turns changed in its files (`GET
//! /v1/sessions/{id}/diff`, D52), read by the gateway from the session
//! store and the turns' file checkpoints (D111), so it needs no process
//! holding the session and changes nothing.
//!
//! A turn's changes run from its checkpoint's start to its end; the
//! session's, from the first visible turn's start to the last one's end.
//! Undone turns are skipped. Files a secret-file guard covers are listed
//! as withheld, never diffed, and the diff is bounded.

use crate::snapshot::Snapshots;
use crate::store::{hidden_ranges, Entry, Record};
use serde_json::{json, Value};
use std::path::Path;

/// The most a diff may be; a longer one is cut at a line.
pub const MAX: usize = 1024 * 1024;

/// Which changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    Turn,
    Session,
}

impl Scope {
    pub fn parse(s: Option<&str>) -> Option<Scope> {
        match s {
            None | Some("turn") => Some(Scope::Turn),
            Some("session") => Some(Scope::Session),
            _ => None,
        }
    }
    fn name(self) -> &'static str {
        match self {
            Scope::Turn => "turn",
            Scope::Session => "session",
        }
    }
}

/// The trees `scope` runs between, in `entries`: none when no visible
/// turn ended with a snapshot.
pub fn range(entries: &[Entry], scope: Scope) -> Option<(String, String)> {
    let hidden = hidden_ranges(entries);
    let visible = |seq: i64| !hidden.iter().any(|(from, to)| seq >= *from && seq < *to);
    // Each visible turn as (start, end): a snapshot, then the last end
    // before the next snapshot.
    let mut turns: Vec<(String, Option<String>)> = Vec::new();
    for e in entries.iter().filter(|e| visible(e.seq)) {
        match &e.record {
            Record::Snapshot { tree } => turns.push((tree.clone(), None)),
            Record::TurnEnd { tree } => {
                if let Some(t) = turns.last_mut() {
                    t.1 = Some(tree.clone());
                }
            }
            _ => {}
        }
    }
    let ended: Vec<(String, String)> = turns
        .into_iter()
        .filter_map(|(s, e)| Some((s, e?)))
        .collect();
    match scope {
        Scope::Turn => ended.last().cloned(),
        Scope::Session => Some((ended.first()?.0.clone(), ended.last()?.1.clone())),
    }
}

fn status(c: char) -> &'static str {
    match c {
        'A' => "added",
        'D' => "deleted",
        _ => "modified",
    }
}

/// The answer for `scope` of a session whose project is at `root`, with
/// its records `entries` and snapshots `snaps`.
pub fn answer(
    entries: &[Entry],
    chain: &[String],
    scope: Scope,
    snaps: &Snapshots,
    root: &Path,
) -> anyhow::Result<Value> {
    let empty = json!({"scope": scope.name(), "files": [], "diff": "", "truncated": false});
    let Some((from, to)) = range(entries, scope) else {
        return Ok(empty);
    };
    let mut files = Vec::new();
    let mut shown = Vec::new();
    for c in snaps.changes(chain, &from, &to)? {
        let withheld = super::diff::guarded(&root.join(&c.path));
        let mut f = json!({"path": c.path, "status": status(c.status)});
        if withheld {
            f["withheld"] = json!(true);
        } else {
            shown.push(c.path.clone());
        }
        files.push(f);
    }
    let (diff, truncated) = if shown.is_empty() {
        (String::new(), false)
    } else {
        bounded_diff(snaps, chain, &from, &to, &shown)?
    };
    Ok(json!({"scope": scope.name(), "files": files, "diff": diff, "truncated": truncated}))
}

/// The diff `from` to `to` of `paths` only, up to [`MAX`] and cut at a
/// line.
fn bounded_diff(
    snaps: &Snapshots,
    chain: &[String],
    from: &str,
    to: &str,
    paths: &[String],
) -> anyhow::Result<(String, bool)> {
    let mut out = String::new();
    for f in snaps.files(chain, from, to)? {
        if !paths.contains(&f.change.path) {
            continue;
        }
        out.push_str(&f.patch(3));
        if out.len() > MAX {
            break;
        }
    }
    Ok(cut(out))
}

/// `diff` cut to at most [`MAX`] bytes, at a line, and whether it was.
fn cut(mut diff: String) -> (String, bool) {
    if diff.len() <= MAX {
        return (diff, false);
    }
    let mut end = MAX;
    while !diff.is_char_boundary(end) {
        end -= 1;
    }
    let line = diff[..end].rfind('\n').map_or(0, |i| i + 1);
    diff.truncate(line);
    (diff, true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(seq: i64, record: Record) -> Entry {
        Entry {
            seq,
            created: 0,
            record,
        }
    }

    #[test]
    fn the_range_of_a_turn_and_of_the_session() {
        let snap = |t: &str| Record::Snapshot { tree: t.into() };
        let end = |t: &str| Record::TurnEnd { tree: t.into() };
        let e = vec![
            entry(1, snap("a")),
            entry(2, end("b")),
            entry(3, snap("b")),
            entry(4, end("c")),
            entry(5, end("d")),
            // A turn that never ended doesn't count.
            entry(6, snap("d")),
        ];
        assert_eq!(range(&e, Scope::Turn), Some(("b".into(), "d".into())));
        assert_eq!(range(&e, Scope::Session), Some(("a".into(), "d".into())));
        assert_eq!(range(&[], Scope::Turn), None);
        assert_eq!(range(&e[5..], Scope::Session), None);
        assert_eq!(Scope::parse(Some("x")), None);
        assert_eq!(Scope::parse(None), Some(Scope::Turn));
    }
}
