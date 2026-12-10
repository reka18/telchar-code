//! Questions over tailbus (D91): an agent working on a request this
//! session sent asks this session's user ([`Received`]), shown with its
//! own permission prompt or question carousel, and the answer goes back
//! with `ask_answer`.
//!
//! The asking side, a headless Telchar asking a tailbus request's sender,
//! went when headless agents left tailbus (D101).
//!
//! [D91]: https://github.com/reka18/telchar-code/blob/main/DECISIONLOG.md#d91

use crate::permission::{Reply, Request};
use crate::question::{Choice, Prompt};
use serde_json::{json, Value};

/// An ask received from an agent serving this session's request, as this
/// session's user is shown it.
#[derive(Debug, Clone, PartialEq)]
pub enum Received {
    /// A permission: shown as a permission prompt; `offer` is what it may
    /// be answered with (`once`, `session`, `reject`).
    Permission {
        request: Request,
        offer: Vec<String>,
    },
    /// Questions: shown as a carousel.
    Questions(Vec<Prompt>),
}

/// What ask `m` asks, or `None` when it carries neither a permission nor
/// questions.
pub fn received(m: &crate::tailbus_peer::Incoming) -> Option<Received> {
    let ask = m.ask.as_ref()?;
    if let Some(p) = ask.get("permission").filter(|p| p.is_object()) {
        let s = |k: &str| p.get(k).and_then(Value::as_str).unwrap_or("").to_string();
        let action = s("action");
        let resource = if p.get("command").is_some() {
            s("command")
        } else {
            s("resource")
        };
        let offer: Vec<String> = p
            .get("offer")
            .and_then(Value::as_array)
            .map(|o| {
                o.iter()
                    .filter_map(|v| v.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_else(|| vec!["once".into(), "reject".into()]);
        let access = match s("access").as_str() {
            "read" => Some(crate::permission::Access::Read),
            "write" => Some(crate::permission::Access::Write),
            _ => None,
        };
        let title = if resource.is_empty() {
            format!("{} (asked by {}, working on your request)", action, m.from)
        } else {
            format!(
                "{action}: {resource} (asked by {}, working on your request)",
                m.from
            )
        };
        return Some(Received::Permission {
            request: Request {
                action,
                resources: if resource.is_empty() {
                    vec![]
                } else {
                    vec![resource]
                },
                // Nothing is saved here: the answer is for the asking agent.
                save: vec![],
                title,
                access,
            },
            offer,
        });
    }
    let qs = ask.get("questions")?.as_array()?;
    let prompts: Vec<Prompt> = qs
        .iter()
        .filter_map(|q| {
            Some(Prompt {
                question: q.get("question")?.as_str()?.to_string(),
                header: q
                    .get("header")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                options: q
                    .get("options")
                    .and_then(Value::as_array)
                    .map(|o| {
                        o.iter()
                            .filter_map(|c| {
                                Some(Choice {
                                    label: c.get("label")?.as_str()?.to_string(),
                                    description: c
                                        .get("description")
                                        .and_then(Value::as_str)
                                        .unwrap_or("")
                                        .to_string(),
                                })
                            })
                            .collect()
                    })
                    .unwrap_or_default(),
                multiple: q
                    .get("multiSelect")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
            })
        })
        .collect();
    (!prompts.is_empty()).then_some(Received::Questions(prompts))
}

/// The `ask_answer` arguments for a permission prompt's `reply` to ask
/// `id`, within what the ask `offer`s: "always" counts as for the session
/// (the answer is for the asking agent's session, never saved), and a
/// reply it doesn't offer falls back to once, then reject.
pub fn permission_answer(id: &str, reply: &Reply, offer: &[String]) -> Value {
    let has = |r: &str| offer.iter().any(|o| o == r);
    let r = match reply {
        Reply::Always(_) | Reply::Session(_) if has("session") => "session",
        Reply::Once(_) | Reply::Always(_) | Reply::Session(_) if has("once") => "once",
        _ => "reject",
    };
    json!({"reply_to": id, "reply": r})
}

/// The `ask_answer` arguments for a carousel's `answers` to ask `id`:
/// dismissed when there are none.
pub fn questions_answer(id: &str, answers: Option<Vec<Vec<String>>>) -> Value {
    match answers {
        Some(a) => json!({"reply_to": id, "answers": a}),
        None => json!({"reply_to": id, "dismissed": true}),
    }
}

#[cfg(test)]
#[path = "tailbus_asks_tests.rs"]
mod tests;
