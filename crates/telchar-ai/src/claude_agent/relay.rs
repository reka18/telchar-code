//! Claude Code's prompts, shown by Telchar (D96).
//!
//! With its own tools, Claude Code decides what runs by the user's Claude
//! settings, and where it would ask the user it asks Telchar instead
//! (`can_use_tool` on the control protocol). Telchar's session registers a
//! [`Relay`] for as long as a turn runs; the provider hands it each
//! permission request and each `AskUserQuestion`, and answers Claude Code
//! with what came back. The session shows them as its own prompts: the
//! permission dialog and question carousel in the terminal, on a phone, or
//! headless as an ask to the request's sender.

use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

/// A permission request from Claude Code.
#[derive(Debug, Clone, PartialEq)]
pub struct Ask {
    /// Claude Code's tool (`Bash`, `Edit`, `mcp__server__tool`, …).
    pub tool: String,
    pub input: Value,
    /// One line about the call, for the prompt.
    pub title: String,
    /// The rules Claude Code suggests saving, in its rule syntax
    /// (`Bash(npm test:*)`): what "always" and "for this session" allow.
    pub save: Vec<String>,
    /// Why Claude Code asks, when it says.
    pub reason: Option<String>,
}

/// What the user answered.
#[derive(Debug, Clone, PartialEq)]
pub enum Answer {
    Once,
    /// Allowed for the rest of this Claude Code session.
    Session,
    /// Allowed, and Claude Code saves its suggested rules where it
    /// suggested (the user's Claude settings).
    Always,
    /// Refused, with what the user said, if anything.
    Deny(Option<String>),
}

/// One of `AskUserQuestion`'s questions.
#[derive(Debug, Clone, PartialEq)]
pub struct Question {
    pub question: String,
    pub header: String,
    /// Each option's label and description.
    pub options: Vec<(String, String)>,
    pub multiple: bool,
}

/// Shows Claude Code's prompts to the user. Both calls block until
/// answered.
pub trait Relay: Send + Sync {
    fn permission(&self, ask: &Ask) -> Answer;
    /// The labels (or typed answers) chosen for each question; `None`
    /// when dismissed.
    fn question(&self, questions: &[Question]) -> Option<Vec<Vec<String>>>;
    /// Whether anyone can be asked questions here. A relay that can't
    /// has its questions refused as unanswerable, never as dismissed by
    /// the user (which stops Claude's turn as the user's interrupt).
    fn asks_questions(&self) -> bool {
        true
    }
}

type Relays = Mutex<HashMap<String, Arc<dyn Relay>>>;

fn relays() -> &'static Relays {
    static RELAYS: std::sync::OnceLock<Relays> = std::sync::OnceLock::new();
    RELAYS.get_or_init(Relays::default)
}

/// Keeps a relay registered; unregisters it when dropped.
pub struct Registered {
    session: String,
    relay: Arc<dyn Relay>,
}

impl Drop for Registered {
    fn drop(&mut self) {
        let mut all = relays().lock().unwrap();
        if all
            .get(&self.session)
            .is_some_and(|r| Arc::ptr_eq(r, &self.relay))
        {
            all.remove(&self.session);
        }
    }
}

/// Show `session`'s Claude Code prompts through `relay` until the result
/// is dropped.
pub fn register(session: &str, relay: Arc<dyn Relay>) -> Registered {
    relays()
        .lock()
        .unwrap()
        .insert(session.to_string(), relay.clone());
    Registered {
        session: session.to_string(),
        relay,
    }
}

/// The relay registered for `session`.
pub fn get(session: &str) -> Option<Arc<dyn Relay>> {
    relays().lock().unwrap().get(session).cloned()
}

/// What a prompt says when nobody can answer it.
pub const NOBODY: &str =
    "Nobody is available to answer this permission request, so Telchar refused it.";
/// What a refused prompt tells Claude.
pub const DECLINED: &str = "The user declined this request.";
/// What a dismissed question tells Claude.
pub const DISMISSED: &str = "The user dismissed the question.";
/// What a question tells Claude when nobody can answer it.
pub const NOBODY_QUESTIONS: &str =
    "Nobody is available to answer questions in this session, so Telchar refused it. Go on without asking, or say what you need in your reply.";
/// What a prompt tells Claude when Telchar failed to show it.
pub const UNSHOWN: &str =
    "Telchar could not show this permission request to the user, so it refused it.";
/// What a question tells Claude when Telchar failed to show it.
pub const UNSHOWN_QUESTION: &str =
    "Telchar could not show this question to the user, so it refused it.";

/// A rule from Claude Code's suggestions, in its own syntax.
fn rule_text(rule: &Value) -> Option<String> {
    let tool = rule["toolName"].as_str()?;
    Some(match rule["ruleContent"].as_str() {
        Some(c) if !c.is_empty() => format!("{tool}({c})"),
        _ => tool.to_string(),
    })
}

/// The rules Claude Code's suggestions would allow, for the prompt.
pub fn saves(suggestions: &[Value]) -> Vec<String> {
    let mut out = Vec::new();
    for s in suggestions {
        match s["type"].as_str() {
            Some("addRules") | Some("replaceRules") if s["behavior"] == "allow" => {
                for r in s["rules"].as_array().into_iter().flatten() {
                    if let Some(t) = rule_text(r) {
                        if !out.contains(&t) {
                            out.push(t);
                        }
                    }
                }
            }
            Some("addDirectories") => {
                for d in s["directories"].as_array().into_iter().flatten() {
                    if let Some(d) = d.as_str() {
                        out.push(format!("folder {d}"));
                    }
                }
            }
            Some("setMode") => {
                if let Some(m) = s["mode"].as_str() {
                    out.push(format!("mode {m}"));
                }
            }
            _ => {}
        }
    }
    out
}

/// One line about a call, for the prompt.
pub fn title(tool: &str, input: &Value) -> String {
    let pick = [
        "command",
        "file_path",
        "notebook_path",
        "url",
        "pattern",
        "path",
    ]
    .iter()
    .find_map(|k| input[*k].as_str());
    let text = match pick {
        Some(t) => format!("{tool}: {t}"),
        None => {
            let compact = input.to_string();
            if compact == "{}" || compact == "null" {
                tool.to_string()
            } else {
                format!("{tool}: {compact}")
            }
        }
    };
    if text.chars().count() > 2000 {
        let cut: String = text.chars().take(2000).collect();
        format!("{cut}…")
    } else {
        text
    }
}

/// The request Claude Code's `can_use_tool` makes.
pub fn ask_of(request: &Value) -> Ask {
    let tool = request["tool_name"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    let input = request["input"].clone();
    let suggestions = request["permission_suggestions"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let reason = request["decision_reason"]
        .as_str()
        .or(request["description"].as_str())
        .map(strip_ansi)
        .filter(|r| !r.is_empty());
    Ask {
        title: title(&tool, &input),
        save: saves(&suggestions),
        tool,
        input,
        reason,
    }
}

/// `s` without terminal escapes (Claude Code's reasons may carry them).
fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            if chars.peek() == Some(&'[') {
                chars.next();
                for d in chars.by_ref() {
                    if d.is_ascii_alphabetic() {
                        break;
                    }
                }
            }
            continue;
        }
        if c.is_control() && c != '\n' && c != '\t' {
            continue;
        }
        out.push(c);
    }
    out
}

/// Claude Code's answer to a permission request answered `answer`: allow
/// with the input as it was, adding Claude Code's own suggestions as rules
/// for "always" (where it suggested saving them) or, for this session
/// only, for "for this session"; or deny, stopping the turn unless the
/// user said why.
pub fn reply(request: &Value, answer: &Answer) -> Value {
    let input = request["input"].clone();
    let suggestions = request["permission_suggestions"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let id = request["tool_use_id"].clone();
    let mut r = match answer {
        Answer::Once => json!({
            "behavior": "allow",
            "updatedInput": input,
            "decisionClassification": "user_temporary",
        }),
        Answer::Session => {
            let updates: Vec<Value> = suggestions
                .into_iter()
                .filter(|s| s["type"] != "setMode")
                .map(|mut s| {
                    s["destination"] = json!("session");
                    s
                })
                .collect();
            let mut r = json!({
                "behavior": "allow",
                "updatedInput": input,
                "decisionClassification": "user_permanent",
            });
            if !updates.is_empty() {
                r["updatedPermissions"] = Value::Array(updates);
            }
            r
        }
        Answer::Always => {
            let mut r = json!({
                "behavior": "allow",
                "updatedInput": input,
                "decisionClassification": "user_permanent",
            });
            if !suggestions.is_empty() {
                r["updatedPermissions"] = Value::Array(suggestions);
            }
            r
        }
        Answer::Deny(feedback) => {
            let said = feedback.as_deref().map(str::trim).filter(|f| !f.is_empty());
            json!({
                "behavior": "deny",
                "message": match said {
                    Some(f) => format!("{DECLINED} The user said: {f}"),
                    None => DECLINED.to_string(),
                },
                "interrupt": said.is_none(),
                "decisionClassification": "user_reject",
            })
        }
    };
    if id.is_string() {
        r["toolUseID"] = id;
    }
    r
}

/// The questions an `AskUserQuestion` call asks.
pub fn questions(input: &Value) -> Result<Vec<Question>, String> {
    let list = input["questions"]
        .as_array()
        .filter(|q| !q.is_empty())
        .ok_or("AskUserQuestion asked no questions")?;
    let mut out = Vec::new();
    for q in list {
        let question = q["question"]
            .as_str()
            .filter(|t| !t.trim().is_empty())
            .ok_or("An AskUserQuestion question has no text")?;
        let options = q["options"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|o| {
                let label = o["label"].as_str()?;
                Some((
                    label.to_string(),
                    o["description"].as_str().unwrap_or_default().to_string(),
                ))
            })
            .collect();
        out.push(Question {
            question: question.to_string(),
            header: q["header"].as_str().unwrap_or_default().to_string(),
            options,
            multiple: q["multiSelect"].as_bool().unwrap_or(false),
        });
    }
    Ok(out)
}

/// Claude Code's answer to an `AskUserQuestion` call: its input with
/// `answers`, each question's text to its chosen labels (several joined
/// with `, `).
pub fn answered(request: &Value, questions: &[Question], answers: &[Vec<String>]) -> Value {
    let mut map = Map::new();
    for (q, a) in questions.iter().zip(answers) {
        map.insert(q.question.clone(), Value::String(a.join(", ")));
    }
    let mut input = request["input"].clone();
    if !input.is_object() {
        input = json!({});
    }
    input["answers"] = Value::Object(map);
    let mut r = json!({"behavior": "allow", "updatedInput": input});
    if request["tool_use_id"].is_string() {
        r["toolUseID"] = request["tool_use_id"].clone();
    }
    r
}

/// A refusal of a `can_use_tool` request.
pub fn refusal(request: &Value, message: &str, interrupt: bool) -> Value {
    let mut r = json!({"behavior": "deny", "message": message, "interrupt": interrupt});
    if request["tool_use_id"].is_string() {
        r["toolUseID"] = request["tool_use_id"].clone();
    }
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request() -> Value {
        json!({
            "subtype": "can_use_tool",
            "tool_name": "Bash",
            "input": {"command": "npm test"},
            "tool_use_id": "toolu_1",
            "decision_reason": "\u{1b}[1mask\u{1b}[0m rule",
            "permission_suggestions": [
                {"type": "addRules", "rules": [{"toolName": "Bash", "ruleContent": "npm test:*"}],
                 "behavior": "allow", "destination": "localSettings"},
                {"type": "setMode", "mode": "acceptEdits", "destination": "session"},
            ],
        })
    }

    #[test]
    fn a_request_becomes_a_prompt_with_what_always_saves() {
        let a = ask_of(&request());
        assert_eq!(a.tool, "Bash");
        assert_eq!(a.title, "Bash: npm test");
        assert_eq!(a.save, vec!["Bash(npm test:*)", "mode acceptEdits"]);
        assert_eq!(a.reason.as_deref(), Some("ask rule"));
    }

    #[test]
    fn each_answer_maps_to_claude_codes_reply() {
        let r = reply(&request(), &Answer::Once);
        assert_eq!(r["behavior"], "allow");
        assert_eq!(r["updatedInput"], json!({"command": "npm test"}));
        assert!(r.get("updatedPermissions").is_none());
        assert_eq!(r["toolUseID"], "toolu_1");

        let r = reply(&request(), &Answer::Session);
        assert_eq!(r["behavior"], "allow");
        let up = r["updatedPermissions"].as_array().unwrap();
        assert_eq!(up.len(), 1, "a mode change is never made for the session");
        assert_eq!(up[0]["destination"], "session");
        assert_eq!(up[0]["rules"][0]["ruleContent"], "npm test:*");

        let r = reply(&request(), &Answer::Always);
        let up = r["updatedPermissions"].as_array().unwrap();
        assert_eq!(up.len(), 2);
        assert_eq!(up[0]["destination"], "localSettings");

        let r = reply(&request(), &Answer::Deny(None));
        assert_eq!(r["behavior"], "deny");
        assert_eq!(r["message"], DECLINED);
        assert_eq!(r["interrupt"], true);

        let r = reply(&request(), &Answer::Deny(Some("use yarn".into())));
        assert_eq!(r["interrupt"], false);
        assert!(r["message"].as_str().unwrap().ends_with("use yarn"));
    }

    #[test]
    fn session_and_always_without_suggestions_allow_only_this_call() {
        let req = json!({"tool_name": "Edit", "input": {"file_path": "/a"}});
        for a in [Answer::Session, Answer::Always] {
            let r = reply(&req, &a);
            assert_eq!(r["behavior"], "allow");
            assert!(r.get("updatedPermissions").is_none());
            assert!(r.get("toolUseID").is_none());
        }
    }

    #[test]
    fn questions_are_read_and_answered_by_question_text() {
        let req = json!({"tool_name": "AskUserQuestion", "input": {"questions": [
            {"question": "Which?", "header": "Pick", "multiSelect": false,
             "options": [{"label": "A", "description": "first"}, {"label": "B", "description": ""}]},
            {"question": "Also?", "header": "More", "multiSelect": true,
             "options": [{"label": "X"}, {"label": "Y"}]},
        ]}, "tool_use_id": "t"});
        let qs = questions(&req["input"]).unwrap();
        assert_eq!(qs.len(), 2);
        assert_eq!(qs[0].options[0], ("A".into(), "first".into()));
        assert!(qs[1].multiple);
        let r = answered(&req, &qs, &[vec!["B".into()], vec!["X".into(), "Y".into()]]);
        assert_eq!(r["behavior"], "allow");
        assert_eq!(r["updatedInput"]["answers"]["Which?"], "B");
        assert_eq!(r["updatedInput"]["answers"]["Also?"], "X, Y");
        assert_eq!(r["updatedInput"]["questions"], req["input"]["questions"]);
    }

    #[test]
    fn malformed_questions_are_refused() {
        assert!(questions(&json!({})).is_err());
        assert!(questions(&json!({"questions": []})).is_err());
        assert!(questions(&json!({"questions": [{"question": " "}]})).is_err());
        assert!(questions(&json!({"questions": "x"})).is_err());
    }

    #[test]
    fn titles_are_bounded_and_registrations_are_scoped() {
        let long = "x".repeat(10_000);
        assert!(title("Bash", &json!({"command": long})).chars().count() <= 2001);
        assert_eq!(title("ExitPlanMode", &json!({})), "ExitPlanMode");

        struct Never;
        impl Relay for Never {
            fn permission(&self, _: &Ask) -> Answer {
                Answer::Deny(None)
            }
            fn question(&self, _: &[Question]) -> Option<Vec<Vec<String>>> {
                None
            }
        }
        let id = format!("relay-test-{}", super::super::uuid());
        assert!(get(&id).is_none());
        let first = register(&id, Arc::new(Never));
        assert!(get(&id).is_some());
        // A newer registration replaces it; dropping the older one leaves
        // the newer in place.
        let second = register(&id, Arc::new(Never));
        drop(first);
        assert!(get(&id).is_some());
        drop(second);
        assert!(get(&id).is_none());
    }
}
