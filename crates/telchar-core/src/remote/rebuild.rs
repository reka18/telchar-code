//! A running turn's messages, rebuilt from its events in serve's message
//! format (S20's `turn.partial`). Only the session's own events count: a
//! subagent's (those with `child`) belong to its own session.

use serde_json::Value;
use telchar_ai::{Message, Part, Reasoning, Role};

/// A message as a snapshot gives it: serve's record format, and for a
/// user's message with text or media also `text`, the prompt as typed
/// (`typed`, when it was kept), else its stored text: `""` for photos sent
/// without any. Tool results have none.
pub fn message_json(m: &Message, typed: Option<&str>) -> Value {
    let mut v = serde_json::to_value(m).unwrap_or_default();
    // A rebuilt turn's photos-only prompt has no parts at all.
    let has_text = m.parts.is_empty()
        || m.parts
            .iter()
            .any(|p| matches!(p, Part::Text(_) | Part::Media(_)));
    if m.role == Role::User && (typed.is_some() || has_text) {
        v["text"] = typed
            .map_or_else(|| crate::store::stored_text(m), str::to_string)
            .into();
    }
    v
}

/// [`message_json`] for each of `messages`, none with a kept prompt.
pub fn messages_json(messages: &[Message]) -> Value {
    messages.iter().map(|m| message_json(m, None)).collect()
}

#[derive(Debug, Default, Clone)]
pub struct Rebuild {
    messages: Vec<Message>,
    /// The `origin` a `user_message` carried (D123), by the index of the
    /// message it rebuilt.
    origins: Vec<(usize, Value)>,
}

impl Rebuild {
    pub fn messages(&self) -> &[Message] {
        &self.messages
    }

    /// The messages as `turn.partial` gives them: [`messages_json`], and
    /// on a prompt whose `user_message` had an `origin` (a turn a message
    /// from another agent started, D123), that `origin`.
    pub fn json(&self) -> Value {
        let mut v = messages_json(&self.messages);
        for (i, o) in &self.origins {
            v[*i]["origin"] = o.clone();
        }
        v
    }

    /// The assistant message the next part goes in.
    fn assistant(&mut self) -> &mut Message {
        if self
            .messages
            .last()
            .is_none_or(|m| m.role != Role::Assistant)
        {
            self.messages.push(Message {
                role: Role::Assistant,
                parts: vec![],
            });
        }
        self.messages.last_mut().unwrap()
    }

    pub fn apply(&mut self, ev: &Value) {
        if ev.get("child").is_some_and(|c| !c.is_null()) {
            return;
        }
        let s = |k: &str| ev[k].as_str().unwrap_or("").to_string();
        match ev["type"].as_str().unwrap_or("") {
            // Photos sent without text: a message with no parts, never
            // an empty text one.
            "user_message" => {
                if ev["origin"].is_object() {
                    self.origins
                        .push((self.messages.len(), ev["origin"].clone()));
                }
                self.messages.push(match s("text") {
                    t if t.is_empty() => Message {
                        role: Role::User,
                        parts: vec![],
                    },
                    t => Message::user(t),
                });
            }
            "text" => {
                let m = self.assistant();
                match m.parts.last_mut() {
                    Some(Part::Text(t)) => t.text.push_str(&s("delta")),
                    _ => m.parts.push(Part::text(s("delta"))),
                }
            }
            "reasoning" => {
                let m = self.assistant();
                match m.parts.last_mut() {
                    Some(Part::Reasoning(r)) => r.text.push_str(&s("delta")),
                    _ => m.parts.push(Part::Reasoning(Reasoning {
                        text: s("delta"),
                        meta: None,
                    })),
                }
            }
            // A background task's report Telchar recorded (D109): the user
            // message the history keeps, its heading marking it; reports
            // recorded together share one message, as stored.
            "notice" if ev["report"].is_string() => {
                let part = Part::Text(telchar_ai::Text {
                    text: s("report"),
                    meta: None,
                    report: Some(s("message")),
                });
                match self.messages.last_mut() {
                    Some(m)
                        if m.role == Role::User
                            && !m.parts.is_empty()
                            && m.parts
                                .iter()
                                .all(|p| matches!(p, Part::Text(t) if t.report.is_some())) =>
                    {
                        m.parts.push(part)
                    }
                    _ => self.messages.push(Message {
                        role: Role::User,
                        parts: vec![part],
                    }),
                }
            }
            "tool_start" => {
                let part = Part::ToolCall {
                    id: s("id"),
                    name: s("name"),
                    input: ev["input"].clone(),
                    meta: None,
                };
                self.assistant().parts.push(part);
            }
            "tool_end" => {
                let part = Part::ToolResult {
                    id: s("id"),
                    name: s("name"),
                    content: s("output"),
                    is_error: ev["error"].as_bool().unwrap_or(false),
                    media: vec![],
                };
                // Results of one step share a user message, as stored.
                match self.messages.last_mut() {
                    Some(m)
                        if m.role == Role::User
                            && !m.parts.is_empty()
                            && m.parts.iter().all(|p| matches!(p, Part::ToolResult { .. })) =>
                    {
                        m.parts.push(part)
                    }
                    _ => self.messages.push(Message {
                        role: Role::User,
                        parts: vec![part],
                    }),
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// D109: reports recorded in a turn rebuild as the one user message the
    /// history stores, each part marked with its heading; a plain notice
    /// (or one whose report isn't text) adds nothing, and a report after
    /// the reply starts a message of its own.
    #[test]
    fn recorded_reports_rebuild_as_the_stored_message() {
        use telchar_ai::claude_agent::report::{message, Report};
        let r = |id: &str, d: &str| Report {
            task_id: id.into(),
            description: d.into(),
            kind: "local_agent".into(),
            status: "completed".into(),
            ..Default::default()
        };
        let (a, b) = (r("a1", "Review the parser"), r("a2", "Lint"));
        let mut rb = Rebuild::default();
        rb.apply(&json!({"type": "notice", "message": "plain"}));
        rb.apply(&json!({"type": "notice", "message": "x", "report": 7}));
        for x in [&a, &b] {
            rb.apply(&json!({"type": "notice", "message": x.heading(), "report": x.text()}));
        }
        rb.apply(&json!({"type": "text", "delta": "Both done."}));
        rb.apply(&json!({"type": "notice", "message": a.heading(), "report": a.text()}));
        let m = rb.messages();
        assert_eq!(m.len(), 3, "{m:?}");
        assert_eq!(m[0], message(&[a.clone(), b.clone()]));
        assert_eq!(m[1].role, Role::Assistant);
        assert_eq!(m[2], message(std::slice::from_ref(&a)));
        // In serve's format the heading rides with the text.
        let v = messages_json(m);
        let part = &v[0]["parts"][0];
        assert_eq!(part, &serde_json::to_value(&m[0].parts[0]).unwrap(), "{v}");
        assert!(part.to_string().contains("report"), "{part}");
        // A subagent's notice is its own session's.
        let mut rb = Rebuild::default();
        rb.apply(&json!({"type": "notice", "message": "h", "report": "t", "child": "ses_c"}));
        assert!(rb.messages().is_empty());
    }

    // Photos sent without text rebuild as a prompt with no parts, shown
    // with an empty `text`: never an invented or empty text part, and a
    // tool's result never joins it.
    #[test]
    fn a_photos_only_prompt_has_no_text_part() {
        let mut r = Rebuild::default();
        for ev in [
            json!({"type": "turn_start"}),
            json!({"type": "user_message", "text": "", "attachments": [{"id": "att_x"}]}),
            json!({"type": "tool_end", "id": "c1", "name": "shell", "output": "a", "error": false}),
        ] {
            r.apply(&ev);
        }
        let v = messages_json(r.messages());
        assert_eq!(v[0]["parts"], json!([]));
        assert_eq!(v[0]["text"], "");
        assert_eq!(v[1]["parts"][0]["type"], "tool_result");
        assert!(v[1].get("text").is_none(), "tool results have no text");
        // A stored photo-only message: its media, and an empty text.
        let m = Message {
            role: Role::User,
            parts: vec![Part::Media(telchar_ai::Media::base64("image/png", "AA=="))],
        };
        let v = message_json(&m, None);
        assert_eq!(v["text"], "");
        assert_eq!(v["parts"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn a_turn_in_serves_message_format() {
        let mut r = Rebuild::default();
        for ev in [
            json!({"type": "turn_start"}),
            json!({"type": "user_message", "text": "list files"}),
            json!({"type": "text", "delta": "Look"}),
            json!({"type": "text", "delta": "ing."}),
            json!({"type": "tool_start", "id": "c1", "name": "shell", "input": {"command": "ls"}}),
            json!({"type": "tool_start", "id": "c9", "name": "read", "input": {}, "child": "ses_sub"}),
            json!({"type": "tool_end", "id": "c1", "name": "shell", "output": "a\n", "error": false}),
            json!({"type": "text", "delta": "Done."}),
        ] {
            r.apply(&ev);
        }
        let v = serde_json::to_value(r.messages()).unwrap();
        assert_eq!(v[0]["role"], "user");
        assert_eq!(
            v[1]["parts"][0],
            json!({"type": "text", "data": "Looking."})
        );
        assert_eq!(v[1]["parts"][1]["data"]["id"], "c1");
        assert_eq!(
            v[1]["parts"].as_array().unwrap().len(),
            2,
            "not the subagent's"
        );
        assert_eq!(v[2]["parts"][0]["data"]["content"], "a\n");
        assert_eq!(v[3]["parts"][0]["data"], "Done.");
    }
}
