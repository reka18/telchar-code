//! What Claude Code runs besides its turn (D109): its subagents, background
//! shells, monitors and workflows, as its task events report them.
//!
//! Claude Code 2.1.337 sends four `system` messages per task, whether a turn
//! is open or not (read from the SDK schemas in its bundled JS):
//!
//! - `task_started`: `task_id`, `description`, `task_type` (`local_agent`,
//!   `local_bash`, `local_workflow`, `monitor`, `mcp_task`, …),
//!   `subagent_type`, `tool_use_id` (the call that started it),
//!   `is_backgrounded` (true for a background agent, false for one its
//!   turn waits on) and, for a subagent another subagent started,
//!   `parent_task_id` (that agent's task id) and `spawn_depth`. A resumed
//!   subagent sends it again for the same id.
//! - `task_progress`: `usage` (`total_tokens`, `tool_uses`,
//!   `duration_ms`), `last_tool_name` and, with progress summaries on, a
//!   `summary`.
//! - `task_updated`: a `patch` of what changed: `status` (`killed` or
//!   `stopped` among them; the table keeps `killed` as `stopped`,
//!   [`ended_status`]), `is_backgrounded` (moved to the background),
//!   `description`, `end_time`.
//! - `task_notification`: the task ended, with `status` (`completed`,
//!   `failed`, `stopped`) and `summary`; except that a subagent that
//!   finished a turn but waits for agents it started sends `completed`
//!   with `summary_ends_in_waiting_note` or `waiting_on_agents`: it hasn't
//!   ended.
//!
//! For a subagent the task id is its agent id, which `can_use_tool` carries
//! as `agent_id`. [`Table`] keeps a row per task; what keeps a process alive
//! ([`Table::holding`]) is a running background agent or workflow, never a
//! background shell or monitor (Q4: they need not end).

use serde_json::Value;
use std::collections::HashMap;

/// The task types whose background runs keep the process alive.
pub const HOLDING_KINDS: &[&str] = &["local_agent", "local_workflow"];

/// The most rows a table keeps: past it, the oldest ended ones go, so a
/// session that starts thousands of shells stays bounded. Running tasks are
/// never dropped.
pub const MAX_ROWS: usize = 512;

/// The longest description kept, in characters.
pub const MAX_DESCRIPTION: usize = 200;

/// One task, as its events left it.
#[derive(Debug, Clone, PartialEq)]
pub struct Task {
    pub id: String,
    /// `task_type`: `local_agent`, `local_bash`, `local_workflow`, … (empty
    /// when Claude Code didn't say).
    pub kind: String,
    pub description: String,
    pub subagent_type: Option<String>,
    /// The tool call that started it.
    pub tool_use_id: Option<String>,
    /// The subagent that started it (`parent_task_id`), for one nested in
    /// another.
    pub parent: Option<String>,
    /// When its `task_started` arrived, in milliseconds since the epoch.
    pub started: u64,
    /// When it ended, in milliseconds since the epoch; `None` while it runs.
    pub ended: Option<u64>,
    /// Runs in the background: nothing waits on it.
    pub background: bool,
    pub running: bool,
    /// How it ended (`completed`, `failed`, `stopped`), by
    /// [`ended_status`]: never `killed`.
    pub status: Option<String>,
    pub tokens: u64,
    pub tool_uses: u64,
    pub last_tool: Option<String>,
    pub summary: Option<String>,
    /// Why Telchar stopped it, when Telchar did ("Stopped: Telchar closed
    /// the session").
    pub why: Option<String>,
    /// The order rows were made in, for dropping the oldest.
    seq: u64,
}

impl Task {
    /// Whether it keeps its process alive: a running background agent or
    /// workflow.
    pub fn holds(&self) -> bool {
        self.running && self.background && HOLDING_KINDS.contains(&self.kind.as_str())
    }
}

/// What an event changed, for whoever shows it.
#[derive(Debug, Clone, PartialEq)]
pub enum Change {
    Started(String),
    Progress(String),
    Updated(String),
    Ended(String),
}

/// The tasks of one Claude Code process.
#[derive(Debug, Default)]
pub struct Table {
    rows: HashMap<String, Task>,
    next: u64,
}

/// Text Claude Code wrote, kept to one line of at most `max` characters:
/// controls (newlines included) become spaces, so it can't break the line
/// it's shown on.
pub fn one_line(s: &str, max: usize) -> String {
    let mut out = String::new();
    let mut last_space = true;
    let mut n = 0;
    for c in s.chars() {
        let c = if c.is_control() || c.is_whitespace() {
            ' '
        } else {
            c
        };
        if c == ' ' && last_space {
            continue;
        }
        if n == max {
            out.push('…');
            break;
        }
        last_space = c == ' ';
        out.push(c);
        n += 1;
    }
    out.trim_end().to_string()
}

/// How a task ended, as every front end shows it (#497): Claude Code's
/// status kept to one line, except `killed`, which is `stopped`. Claude
/// Code reports a task someone stopped first as `killed`, in a
/// `task_updated`, then as `stopped`, in its `task_notification`; a
/// process that ends between the two leaves only `killed`, and the
/// terminal, the report and the phones must still agree it was stopped.
/// A task that failed stays `failed`.
pub fn ended_status(s: &str) -> String {
    let s = one_line(s, 20);
    if s == "killed" {
        "stopped".into()
    } else {
        s
    }
}

fn text(v: &Value) -> Option<String> {
    v.as_str().map(|s| one_line(s, MAX_DESCRIPTION))
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Whether `m` is one of Claude Code's task events.
pub fn is_task_event(m: &Value) -> bool {
    m["type"] == "system"
        && matches!(
            m["subtype"].as_str(),
            Some("task_started" | "task_progress" | "task_updated" | "task_notification")
        )
}

impl Table {
    /// Take one message; what it changed, if it was a task event.
    pub fn apply(&mut self, m: &Value) -> Option<Change> {
        if !is_task_event(m) {
            return None;
        }
        let id = m["task_id"].as_str().filter(|s| !s.is_empty())?.to_string();
        match m["subtype"].as_str()? {
            "task_started" => {
                self.next += 1;
                let seq = self.next;
                let row = self.rows.entry(id.clone()).or_insert_with(|| Task {
                    id: id.clone(),
                    kind: String::new(),
                    description: String::new(),
                    subagent_type: None,
                    tool_use_id: None,
                    parent: None,
                    started: now_ms(),
                    ended: None,
                    background: false,
                    running: true,
                    status: None,
                    tokens: 0,
                    tool_uses: 0,
                    last_tool: None,
                    summary: None,
                    why: None,
                    seq,
                });
                // A resumed subagent starts again under its id: running
                // again, in the background (Claude Code always resumes one
                // there), with its earlier description kept if none comes.
                row.running = true;
                row.status = None;
                row.ended = None;
                if let Some(k) = text(&m["task_type"]) {
                    row.kind = k;
                }
                if let Some(d) = text(&m["description"]).filter(|d| !d.is_empty()) {
                    row.description = d;
                }
                if let Some(t) = text(&m["subagent_type"]) {
                    row.subagent_type = Some(t);
                }
                if let Some(t) = text(&m["tool_use_id"]) {
                    row.tool_use_id = Some(t);
                }
                if let Some(t) = text(&m["parent_task_id"]).filter(|t| !t.is_empty() && *t != id) {
                    row.parent = Some(t);
                }
                row.background = m["is_backgrounded"] == true;
                self.trim();
                Some(Change::Started(id))
            }
            "task_progress" => {
                let row = self.rows.get_mut(&id)?;
                let usage = &m["usage"];
                if let Some(t) = usage["total_tokens"].as_u64() {
                    row.tokens = t;
                }
                if let Some(t) = usage["tool_uses"].as_u64() {
                    row.tool_uses = t;
                }
                if let Some(t) = text(&m["last_tool_name"]) {
                    row.last_tool = Some(t);
                }
                if let Some(s) = text(&m["summary"]) {
                    row.summary = Some(s);
                }
                if let Some(d) = text(&m["description"]).filter(|d| !d.is_empty()) {
                    row.description = d;
                }
                Some(Change::Progress(id))
            }
            "task_updated" => {
                let row = self.rows.get_mut(&id)?;
                let patch = &m["patch"];
                if let Some(b) = patch["is_backgrounded"].as_bool() {
                    row.background = b;
                }
                if let Some(d) = text(&patch["description"]).filter(|d| !d.is_empty()) {
                    row.description = d;
                }
                match patch["status"].as_str() {
                    Some(s @ ("killed" | "stopped" | "completed" | "failed")) if row.running => {
                        row.running = false;
                        row.ended = Some(now_ms());
                        row.status = Some(ended_status(s));
                        return Some(Change::Ended(id));
                    }
                    Some("running" | "pending" | "paused") if !row.running => {
                        row.running = true;
                        row.ended = None;
                        row.status = None;
                    }
                    _ => {}
                }
                Some(Change::Updated(id))
            }
            "task_notification" => {
                let waiting =
                    m["summary_ends_in_waiting_note"] == true || m["waiting_on_agents"] == true;
                let row = self.rows.get_mut(&id)?;
                if let Some(s) = text(&m["summary"]) {
                    row.summary = Some(s);
                }
                if let Some(t) = m["usage"]["total_tokens"].as_u64() {
                    row.tokens = t;
                }
                if waiting {
                    return Some(Change::Progress(id));
                }
                let was = row.running;
                row.running = false;
                if was {
                    row.ended = Some(now_ms());
                }
                row.status = Some(
                    m["status"]
                        .as_str()
                        .map(ended_status)
                        .unwrap_or_else(|| "completed".into()),
                );
                was.then_some(Change::Ended(id))
            }
            _ => None,
        }
    }

    /// Drop the oldest ended rows past [`MAX_ROWS`].
    fn trim(&mut self) {
        if self.rows.len() <= MAX_ROWS {
            return;
        }
        let mut ended: Vec<(u64, String)> = self
            .rows
            .values()
            .filter(|t| !t.running)
            .map(|t| (t.seq, t.id.clone()))
            .collect();
        ended.sort();
        let excess = self.rows.len() - MAX_ROWS;
        for (_, id) in ended.into_iter().take(excess) {
            self.rows.remove(&id);
        }
    }

    pub fn get(&self, id: &str) -> Option<&Task> {
        self.rows.get(id)
    }

    /// How many tasks keep the process alive ([`Task::holds`]).
    pub fn holding(&self) -> usize {
        self.rows.values().filter(|t| t.holds()).count()
    }

    /// The running background agents and workflows, oldest first.
    pub fn agents(&self) -> Vec<Task> {
        let mut v: Vec<Task> = self.rows.values().filter(|t| t.holds()).cloned().collect();
        v.sort_by_key(|t| t.seq);
        v
    }

    /// Every task, oldest first.
    pub fn all(&self) -> Vec<Task> {
        let mut v: Vec<Task> = self.rows.values().cloned().collect();
        v.sort_by_key(|t| t.seq);
        v
    }

    /// The description of the running background agent `id`, if it is one:
    /// how its prompts are headed. `None` for a foreground subagent, an
    /// ended one, or an id no task has (a forged one).
    pub fn background_agent(&self, id: &str) -> Option<String> {
        let t = self.rows.get(id)?;
        (t.running && t.background && t.kind == "local_agent").then(|| t.description.clone())
    }

    /// `id` and the subagents above it, nearest first (bounded, so a cycle
    /// in what Claude Code reported can't loop).
    fn chain(&self, id: &str) -> Vec<&Task> {
        let mut out: Vec<&Task> = Vec::new();
        let mut next = self.rows.get(id);
        while let Some(t) = next {
            if out.len() == 32 || out.iter().any(|o| o.id == t.id) {
                break;
            }
            out.push(t);
            next = t.parent.as_deref().and_then(|p| self.rows.get(p));
        }
        out
    }

    /// The running background agent or workflow `id` runs under: itself, or
    /// the nearest subagent above it that is one. Its prompts are a
    /// background agent's, never the turn on screen's.
    pub fn under_background(&self, id: &str) -> Option<&Task> {
        self.chain(id).into_iter().find(|t| t.holds())
    }

    /// The top of `id`'s chain of subagents: the one a turn's call started.
    pub fn root(&self, id: &str) -> Option<&Task> {
        self.chain(id).pop()
    }

    /// Note why Telchar stops a task, before it asks Claude Code to.
    pub fn set_why(&mut self, id: &str, why: &str) {
        if let Some(t) = self.rows.get_mut(id) {
            t.why = Some(why.to_string());
        }
    }

    /// Forget why Telchar stopped `id` while it still runs: the stop
    /// failed, so the reason noted for it was never true.
    pub fn clear_why(&mut self, id: &str) {
        if let Some(t) = self.rows.get_mut(id).filter(|t| t.running) {
            t.why = None;
        }
    }

    /// The process ended: nothing it ran runs any more.
    pub fn end_all(&mut self, status: &str) -> Vec<String> {
        let mut ended = Vec::new();
        for t in self.rows.values_mut().filter(|t| t.running) {
            t.running = false;
            t.ended = Some(now_ms());
            t.status = Some(ended_status(status));
            ended.push(t.id.clone());
        }
        ended
    }
}

#[cfg(test)]
#[path = "tasks_tests.rs"]
mod tests;
