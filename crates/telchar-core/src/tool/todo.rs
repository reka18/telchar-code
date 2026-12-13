//! `todowrite`: the agent's working plan, shown to the user. Ported from
//! OpenCode's todo tool. The list lives in the session; the session handles
//! the call, this module defines the schema and formatting.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

pub const DESCRIPTION: &str = "Create and update a todo list for the current session. The user sees it as your working plan.

Use it proactively when a task has 3 or more distinct steps, or when the user gives several tasks or asks for a todo list. Skip it for a single simple task or a purely conversational request. When in doubt, use it.

- Send the full list on every call; it replaces the previous one.
- Mark items `in_progress` when you start them and `completed` as soon as they're actually done.
- Only call it when the list changes.";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Pending,
    InProgress,
    Completed,
    Cancelled,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Todo {
    pub content: String,
    pub status: Status,
}

pub fn spec() -> (String, Value) {
    (
        DESCRIPTION.into(),
        json!({
            "type": "object",
            "properties": {
                "todos": {
                    "type": "array",
                    "description": "The updated todo list",
                    "items": {
                        "type": "object",
                        "properties": {
                            "content": {"type": "string", "description": "Brief description of the task"},
                            "status": {"type": "string", "enum": ["pending", "in_progress", "completed", "cancelled"], "description": "Current status of the task: pending, in_progress, completed, cancelled"}
                        },
                        "required": ["content", "status"]
                    }
                }
            },
            "required": ["todos"]
        }),
    )
}

pub fn parse(input: &Value) -> Result<Vec<Todo>, String> {
    let todos = input
        .get("todos")
        .ok_or("Missing required parameter `todos`")?;
    serde_json::from_value(todos.clone()).map_err(|e| format!("Invalid todos: {e}"))
}

/// The todo list a `todowrite` call in a history wrote ([`latest`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Written {
    /// The index of the message with the call.
    pub at: usize,
    /// The call's id.
    pub id: String,
    pub todos: Vec<Todo>,
}

/// The list a session's history last left: the input of its latest
/// `todowrite` call that succeeded (its result, before any later call with
/// the same id, is not an error): what a session reads when no list was
/// stored ([`current`], #379), as one stored before Telchar kept them
/// (#370); `None` when no call in the history set one (none made, or
/// compacted away).
///
/// The input is repaired as the live call's was (against the tool's schema,
/// then [`super::repair`]), so a list the model sent as a string, or one
/// item where the list belongs, reads as it ran. What history can't show
/// is not reproduced: a plugin's `tool_before` hook that rewrote the input,
/// or a context hook that renamed the tool, ran on the live call only.
pub fn latest(messages: &[telchar_ai::Message]) -> Option<Written> {
    use telchar_ai::Part;
    let schema = spec().1;
    for (i, m) in messages.iter().enumerate().rev() {
        for (pi, p) in m.parts.iter().enumerate().rev() {
            let Part::ToolCall {
                id, name, input, ..
            } = p
            else {
                continue;
            };
            if name != "todowrite" || crate::runner::invalid_json(input).is_some() {
                continue;
            }
            // The call's result is the first one with its id after it,
            // before another call reuses the id (ids can repeat across
            // turns).
            let ok = messages[i..]
                .iter()
                .enumerate()
                .flat_map(|(k, m)| m.parts.iter().enumerate().map(move |(j, p)| (k, j, p)))
                .filter(|(k, j, _)| *k > 0 || *j > pi)
                .find_map(|(_, _, p)| match p {
                    Part::ToolResult {
                        id: r, is_error, ..
                    } if r == id => Some(!is_error),
                    Part::ToolCall { id: c, .. } if c == id => Some(false),
                    _ => None,
                })
                .unwrap_or(false);
            if !ok {
                continue;
            }
            let repaired = super::repair(&super::input_repair::repair(input, &schema));
            if let Ok(todos) = parse(&repaired) {
                return Some(Written {
                    at: i,
                    id: id.clone(),
                    todos,
                });
            }
        }
    }
    None
}

/// The latest todo list a log stored ([`crate::store::Record::Todos`],
/// #379) that no undo hid.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stored {
    /// The record's sequence number.
    pub at: i64,
    /// The message it was kept with: the one with the call's result.
    pub seq: i64,
    pub todos: Vec<Todo>,
}

/// The latest visible [`Stored`] list of a log; `None` for a log with none
/// (one stored before Telchar kept them, or by Telchar 1.0). A list whose
/// items don't read as [`Todo`]s (a newer Telchar's status) is passed
/// over, as if it weren't stored: an earlier one, or the history's
/// ([`current`]), stands.
pub fn stored(entries: &[crate::store::Entry]) -> Option<Stored> {
    let hidden = crate::store::hidden_ranges(entries);
    entries.iter().rev().find_map(|e| match &e.record {
        crate::store::Record::Todos { seq, todos }
            if !hidden.iter().any(|(f, t)| e.seq >= *f && e.seq < *t) =>
        {
            Some(Stored {
                at: e.seq,
                seq: *seq,
                todos: from_stored(todos)?,
            })
        }
        _ => None,
    })
}

/// A list as a [`crate::store::Record::Todos`] keeps it.
pub fn to_stored(todos: &[Todo]) -> Vec<Value> {
    todos
        .iter()
        .map(|t| serde_json::to_value(t).unwrap_or_default())
        .collect()
}

/// A stored list's items as [`Todo`]s; `None` when one doesn't read.
pub fn from_stored(items: &[Value]) -> Option<Vec<Todo>> {
    items
        .iter()
        .map(|v| serde_json::from_value(v.clone()).ok())
        .collect()
}

/// A session's todo list, and where it came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Current {
    pub todos: Vec<Todo>,
    /// The stored list's message ([`Stored::seq`]), when the list is the
    /// stored one; `None` when it was read from the history.
    pub seq: Option<i64>,
}

/// The session's todo list (#379): the latest one stored, as the call
/// applied it, compaction or not. A log without one (stored before Telchar
/// kept them), or whose history has a later call (an older Telchar wrote
/// it, keeping no list), falls back to the history's ([`latest`]).
/// `messages` is the history and `seqs` their sequence numbers.
pub fn current(
    stored: Option<Stored>,
    messages: &[telchar_ai::Message],
    seqs: &[Option<i64>],
) -> Option<Current> {
    let written = latest(messages);
    let later = |w: &Written, s: &Stored| {
        seqs.get(w.at)
            .copied()
            .flatten()
            .is_some_and(|seq| seq > s.at)
    };
    match (stored, written) {
        (Some(s), Some(w)) if later(&w, &s) => Some(Current {
            todos: w.todos,
            seq: None,
        }),
        (Some(s), _) => Some(Current {
            todos: s.todos,
            seq: Some(s.seq),
        }),
        (None, Some(w)) => Some(Current {
            todos: w.todos,
            seq: None,
        }),
        (None, None) => None,
    }
}

/// The model-facing summary (OpenCode's `summarize`).
pub fn summarize(todos: &[Todo]) -> String {
    if todos.is_empty() {
        return "Todos cleared".into();
    }
    let count = |s: Status| todos.iter().filter(|t| t.status == s).count();
    let mut counts = vec![format!(
        "{}/{} completed",
        count(Status::Completed),
        todos.len()
    )];
    for (s, label) in [
        (Status::InProgress, "in progress"),
        (Status::Pending, "pending"),
        (Status::Cancelled, "cancelled"),
    ] {
        if count(s) > 0 {
            counts.push(format!("{} {label}", count(s)));
        }
    }
    let active: Vec<String> = todos
        .iter()
        .filter(|t| t.status == Status::InProgress)
        .map(|t| serde_json::to_string(&t.content).unwrap())
        .collect();
    let mut out = format!("Todos updated: {}", counts.join(", "));
    if !active.is_empty() {
        out.push_str(&format!(". In progress: {}", active.join(", ")));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(c: &str, s: Status) -> Todo {
        Todo {
            content: c.into(),
            status: s,
        }
    }

    #[test]
    fn summaries() {
        assert_eq!(summarize(&[]), "Todos cleared");
        let list = [
            t("a", Status::Completed),
            t("b", Status::InProgress),
            t("c", Status::Pending),
            t("d", Status::Pending),
        ];
        assert_eq!(
            summarize(&list),
            "Todos updated: 1/4 completed, 1 in progress, 2 pending. In progress: \"b\""
        );
        assert_eq!(
            summarize(&[t("x", Status::Cancelled)]),
            "Todos updated: 0/1 completed, 1 cancelled"
        );
    }

    fn call(id: &str, input: Value) -> telchar_ai::Message {
        telchar_ai::Message {
            role: telchar_ai::Role::Assistant,
            parts: vec![telchar_ai::Part::tool_call(id, "todowrite", input)],
        }
    }

    fn list(content: &str) -> Value {
        json!({"todos": [{"content": content, "status": "pending"}]})
    }

    fn result(id: &str, is_error: bool) -> telchar_ai::Message {
        telchar_ai::Message {
            role: telchar_ai::Role::User,
            parts: vec![telchar_ai::Part::ToolResult {
                id: id.into(),
                name: "todowrite".into(),
                content: String::new(),
                is_error,
                media: vec![],
            }],
        }
    }

    fn contents(h: &[telchar_ai::Message]) -> Option<(usize, Vec<Todo>)> {
        latest(h).map(|w| (w.at, w.todos))
    }

    /// #370: the list is the latest call's that took, whichever turn (or
    /// process) made it; a refused or unanswered call changed nothing.
    #[test]
    fn the_latest_list_is_the_last_call_that_took() {
        let first = vec![t("first", Status::Pending)];
        assert_eq!(latest(&[telchar_ai::Message::user("hi")]), None);
        let mut h = vec![call("a", list("first")), result("a", false)];
        assert_eq!(
            latest(&h),
            Some(Written {
                at: 0,
                id: "a".into(),
                todos: first.clone()
            })
        );
        // Refused: the list stays.
        h.extend([call("b", list("refused")), result("b", true)]);
        assert_eq!(contents(&h), Some((0, first.clone())));
        // No result (a stopped turn): it stays too.
        h.push(call("c", list("unanswered")));
        assert_eq!(contents(&h), Some((0, first.clone())));
        // An id used again later: its own result counts, not an earlier one.
        h.extend([call("a", list("again")), result("a", true)]);
        assert_eq!(contents(&h), Some((0, first.clone())));
        h.extend([call("d", list("latest")), result("d", false)]);
        assert_eq!(contents(&h), Some((7, vec![t("latest", Status::Pending)])));
    }

    /// #370 review: a call with no result of its own never takes the
    /// result of a later call that reused its id (`call_0` in two turns).
    #[test]
    fn a_reused_id_takes_no_later_calls_result() {
        let other = telchar_ai::Message {
            role: telchar_ai::Role::Assistant,
            parts: vec![telchar_ai::Part::tool_call(
                "call_0",
                "read",
                json!({"path": "x"}),
            )],
        };
        let h = vec![
            call("call_1", list("kept")),
            result("call_1", false),
            // Stopped before its result.
            call("call_0", list("unanswered")),
            other,
            result("call_0", false),
        ];
        assert_eq!(contents(&h), Some((0, vec![t("kept", Status::Pending)])));
        // Two todowrite calls with the same id: each its own result.
        let h = vec![
            call("call_0", list("one")),
            result("call_0", false),
            call("call_0", list("two")),
            result("call_0", true),
        ];
        assert_eq!(contents(&h), Some((0, vec![t("one", Status::Pending)])));
    }

    /// #370 review: the input is repaired as the live call's was, so a list
    /// sent as a string, or one item where the list belongs, is the list.
    #[test]
    fn the_list_is_read_as_the_live_call_repaired_it() {
        let old = [call("a", list("old")), result("a", false)];
        let stringified = json!({"todos": "[{\"content\":\"new\",\"status\":\"pending\"}]"});
        let single = json!({"todos": {"content": "new", "status": "pending"}});
        for input in [stringified, single] {
            // As the live call ran it.
            let live = super::super::repair(&super::super::input_repair::repair(&input, &spec().1));
            assert_eq!(
                parse(&live).unwrap(),
                vec![t("new", Status::Pending)],
                "{input}"
            );
            let mut h = old.to_vec();
            h.extend([call("b", input.clone()), result("b", false)]);
            assert_eq!(
                contents(&h),
                Some((2, vec![t("new", Status::Pending)])),
                "{input}"
            );
        }
    }

    #[test]
    fn parsing() {
        let v = json!({"todos": [{"content": "Write tests", "status": "in_progress"}]});
        assert_eq!(
            parse(&v).unwrap(),
            vec![t("Write tests", Status::InProgress)]
        );
        assert!(
            parse(&json!({"todos": [{"content": "x", "status": "doing"}]}))
                .unwrap_err()
                .starts_with("Invalid todos")
        );
        assert!(parse(&json!({})).is_err());
    }
}
