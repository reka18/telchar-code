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

/// The list a session's history last left: the input of its latest
/// `todowrite` call that succeeded (a result with its id after it, not an
/// error), with that call's id. Todos aren't stored as such, so a session
/// opened again, or moved on by another process (#370), reads its list
/// here; `None` when no call in the history set one (none made, or
/// compacted away).
pub fn latest(messages: &[telchar_ai::Message]) -> Option<(String, Vec<Todo>)> {
    use telchar_ai::Part;
    for (i, m) in messages.iter().enumerate().rev() {
        for p in m.parts.iter().rev() {
            let Part::ToolCall {
                id, name, input, ..
            } = p
            else {
                continue;
            };
            if name != "todowrite" {
                continue;
            }
            // A call's result is the first one with its id after it (ids
            // can repeat across turns).
            let ok = messages[i..]
                .iter()
                .flat_map(|m| m.parts.iter())
                .find_map(|p| match p {
                    Part::ToolResult {
                        id: r, is_error, ..
                    } if r == id => Some(!is_error),
                    _ => None,
                })
                .unwrap_or(false);
            if !ok {
                continue;
            }
            if let Ok(todos) = parse(&super::repair(input)) {
                return Some((id.clone(), todos));
            }
        }
    }
    None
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

    /// #370: the list is the latest call's that took, whichever turn (or
    /// process) made it; a refused or unanswered call changed nothing.
    #[test]
    fn the_latest_list_is_the_last_call_that_took() {
        use telchar_ai::{Message, Part, Role};
        let call = |id: &str, content: &str| Message {
            role: Role::Assistant,
            parts: vec![Part::tool_call(
                id,
                "todowrite",
                json!({"todos": [{"content": content, "status": "pending"}]}),
            )],
        };
        let result = |id: &str, is_error: bool| Message {
            role: Role::User,
            parts: vec![Part::ToolResult {
                id: id.into(),
                name: "todowrite".into(),
                content: String::new(),
                is_error,
                media: vec![],
            }],
        };
        assert_eq!(latest(&[Message::user("hi")]), None);
        let mut h = vec![call("a", "first"), result("a", false)];
        assert_eq!(
            latest(&h),
            Some(("a".into(), vec![t("first", Status::Pending)]))
        );
        // Refused: the list stays.
        h.extend([call("b", "refused"), result("b", true)]);
        assert_eq!(latest(&h).unwrap().1, vec![t("first", Status::Pending)]);
        // No result (a stopped turn): it stays too.
        h.push(call("c", "unanswered"));
        assert_eq!(latest(&h).unwrap().1, vec![t("first", Status::Pending)]);
        // An id used again later: its own result counts, not an earlier one.
        h.extend([call("a", "again"), result("a", true)]);
        assert_eq!(latest(&h).unwrap().1, vec![t("first", Status::Pending)]);
        h.extend([call("d", "latest"), result("d", false)]);
        assert_eq!(
            latest(&h),
            Some(("d".into(), vec![t("latest", Status::Pending)]))
        );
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
