//! What the commands that only read sessions say about the session
//! database (where it is, that it isn't there, that nothing in it matches),
//! and `session list --children`'s tree.
//!
//! Those commands never create the database (D73): one run in the wrong
//! place used to leave an empty `telchar.db` there and say "No
//! sessions.", which reads like an answer about the database that was
//! meant.

use anyhow::{Context, Result};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use telchar_core::store::{Info, Location, Store};

/// The session database at `loc`, opened as every command opens it, or
/// `None` when nothing is there (and then nothing is created).
pub(crate) fn open_existing(loc: &Location) -> Result<Option<Store>> {
    Store::open_existing(&loc.path)
        .with_context(|| format!("session store {}", shown(&absolute(&loc.path))))
}

/// `path` made absolute against the current folder (a relative
/// `TELCHAR_DB` is relative to where the command runs), unchanged when
/// that fails.
pub(crate) fn absolute(path: &Path) -> PathBuf {
    std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf())
}

/// `path` as one line of terminal text: control characters, line breaks
/// and the characters that reorder or hide text are written as visible
/// escapes, so a path can't move the cursor or fake another line.
pub(crate) fn shown(path: &Path) -> String {
    one_line(&path.display().to_string())
}

/// `s` on one line, made safe for a terminal (see [`crate::render::safe`]).
pub(crate) fn one_line(s: &str) -> String {
    crate::render::safe(s)
        .replace('\n', "\\n")
        .replace('\t', "\\t")
}

/// Where the database is and what chose it, for `debug paths`.
pub(crate) fn describe(loc: &Location) -> String {
    let from = if loc.from_env {
        "set by TELCHAR_DB"
    } else {
        "the data folder's; TELCHAR_DB isn't set"
    };
    let there = if loc.path.exists() {
        ""
    } else {
        "; not created yet"
    };
    format!("{}  ({from}{there})", shown(&absolute(&loc.path)))
}

/// Why there's nothing to read: "there's no session database at PATH",
/// with what chose that path.
pub(crate) fn missing(loc: &Location) -> String {
    let path = shown(&absolute(&loc.path));
    if loc.from_env {
        format!("there's no session database at {path} (set by TELCHAR_DB)")
    } else {
        format!(
            "there's no session database at {path} (set TELCHAR_DB to read another one, such as a bridge run's)"
        )
    }
}

/// What `session list` says when the database is there but nothing in it
/// is listed.
pub(crate) fn none_listed(
    loc: &Location,
    all: bool,
    archived: bool,
    search: Option<&str>,
) -> String {
    let mut s = String::from("No ");
    if archived {
        s.push_str("archived ");
    }
    s.push_str("sessions");
    if let Some(t) = search {
        s.push_str(&format!(" matching \"{}\"", one_line(t)));
    }
    if !all {
        s.push_str(" for this folder");
    }
    s.push_str(&format!(" in {}", shown(&absolute(&loc.path))));
    if !all {
        s.push_str(" (--all lists every folder's)");
    }
    s.push('.');
    s
}

/// `list` (newest first) as a tree: each session followed by its subagent
/// sessions (oldest first, as they were started), each with its depth. A
/// session whose parent isn't in `list` starts a tree of its own, and so
/// does one caught in a loop of parents (a damaged database), so every
/// session appears exactly once.
pub(crate) fn tree(list: Vec<Info>) -> Vec<(usize, Info)> {
    let ids: HashSet<&str> = list.iter().map(|i| i.id.as_str()).collect();
    let mut kids: HashMap<&str, Vec<usize>> = HashMap::new();
    let mut roots = Vec::new();
    for (n, i) in list.iter().enumerate() {
        match i.parent_id.as_deref().filter(|p| ids.contains(p)) {
            Some(p) => kids.entry(p).or_default().push(n),
            None => roots.push(n),
        }
    }
    for v in kids.values_mut() {
        v.sort_by(|&a, &b| (list[a].created, &list[a].id).cmp(&(list[b].created, &list[b].id)));
    }
    let mut order: Vec<(usize, usize)> = Vec::with_capacity(list.len());
    let mut seen = vec![false; list.len()];
    // Then whatever only a loop of parents reaches, in list order.
    let starts: Vec<usize> = roots.into_iter().chain(0..list.len()).collect();
    for start in starts {
        // Depth first, without recursion: nesting can be deep.
        let mut stack = vec![(start, 0)];
        while let Some((n, depth)) = stack.pop() {
            if std::mem::replace(&mut seen[n], true) {
                continue;
            }
            order.push((n, depth));
            if let Some(k) = kids.get(list[n].id.as_str()) {
                stack.extend(k.iter().rev().map(|&c| (c, depth + 1)));
            }
        }
    }
    drop((kids, ids));
    let mut slots: Vec<Option<Info>> = list.into_iter().map(Some).collect();
    order
        .into_iter()
        .map(|(n, depth)| (depth, slots[n].take().expect("each session once")))
        .collect()
}

/// One `session list` line: id, time and title (and folder with `--all`),
/// indented under its parent at `depth`; a subagent session listed without
/// its parent names it.
pub(crate) fn line(depth: usize, s: &Info, when: &str, all: bool) -> String {
    let mut out = String::new();
    if depth > 0 {
        out.push_str(&"  ".repeat(depth - 1));
        out.push_str("  └ ");
    }
    let title = s.title.as_deref().map(one_line);
    out.push_str(&format!(
        "{}  {when}  {}",
        one_line(&s.id),
        title.as_deref().unwrap_or("(untitled)")
    ));
    if all {
        out.push_str(&format!("  \x1b[2m{}\x1b[0m", one_line(&s.directory)));
    }
    if depth == 0 {
        if let Some(p) = &s.parent_id {
            out.push_str(&format!("  (subagent of {})", one_line(p)));
        }
    }
    out
}

/// Session `s`'s bucket (D106), when it has items: its own, or for a
/// subagent's session its root session's.
pub(crate) fn bucket(
    db: &Store,
    buckets: &telchar_core::session_bucket::Buckets,
    s: &Info,
) -> Option<telchar_core::artifact::Summary> {
    let owner = telchar_core::session_bucket::owner_of(Some(db), &s.id);
    telchar_core::artifact::summary(db, buckets, &owner)
}

/// `s` as `session list --json` shows it: its fields, and `bucket` when
/// it has one (D106).
pub(crate) fn with_bucket(
    s: &Info,
    bucket: Option<&telchar_core::artifact::Summary>,
) -> anyhow::Result<serde_json::Value> {
    let mut v = serde_json::to_value(s)?;
    if let Some(b) = bucket {
        v["bucket"] = b.json();
    }
    Ok(v)
}

/// What a `session list` line adds for a bucket whose unsaved items
/// expire within 7 days at `now` (D106): `  · 3 artifacts expire on 4
/// January`, in yellow on a terminal (`colour`). `None` when it isn't
/// flagged.
pub(crate) fn flag(b: &telchar_core::artifact::Summary, now: i64, colour: bool) -> Option<String> {
    if !b.flagged(now) {
        return None;
    }
    let text = b.flag_text()?;
    Some(if colour {
        format!("  \x1b[33m· {text}\x1b[0m")
    } else {
        format!("  · {text}")
    })
}

/// How many of Claude Code's background agents run in each session, as
/// the processes holding them recorded (D109); a crashed holder's rows
/// aren't counted, and are cleared.
pub(crate) fn agent_counts(db: &Store) -> HashMap<String, usize> {
    let mut out: HashMap<String, usize> = HashMap::new();
    for r in telchar_core::claude_agents::recorded(db) {
        *out.entry(r.session_id).or_default() += 1;
    }
    out
}

/// What a `session list` line adds for a session with background agents
/// running (D109): `  · 2 background agents running`; nothing for none.
pub(crate) fn agents_flag(n: usize) -> String {
    if n == 0 {
        return String::new();
    }
    format!(
        "  · {} running",
        telchar_core::claude_agents::count_words(n)
    )
}

#[cfg(test)]
#[path = "sessionctl_tests.rs"]
mod tests;
