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
    /// What "always" allows and where, one line each
    /// (`allow Bash(npm test:*) in this project`): Claude Code's own
    /// suggestions, else the rule Telchar makes for the call (D108).
    /// Empty when there's nothing to save: then only once or no.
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
    /// suggested, or, when it suggested none, the rule Telchar makes for
    /// the call in the user's Claude settings (D108).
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

/// A rule from Claude Code's suggestions, in its own syntax.
fn rule_text(rule: &Value) -> Option<String> {
    let tool = rule["toolName"].as_str()?;
    Some(match rule["ruleContent"].as_str() {
        Some(c) if !c.is_empty() => format!("{tool}({c})"),
        _ => tool.to_string(),
    })
}

/// Where a permission update applies, for the prompt (D108): Claude
/// Code's settings destinations in words.
fn applies(destination: &Value) -> &'static str {
    match destination.as_str() {
        Some("userSettings") => " in every folder",
        Some("localSettings") => " in this project",
        Some("projectSettings") => " in this project, for everyone who shares it",
        Some("session") => " for this session",
        Some("cliArg") => " for this run",
        _ => "",
    }
}

/// What permission updates allow, and where, for the prompt:
/// `allow Bash(npm test:*) in this project`, `allow mcp__s__t in every
/// folder`, `add folder /x for this session`, `switch to acceptEdits mode
/// for this session`.
pub fn saves(suggestions: &[Value]) -> Vec<String> {
    let mut out = Vec::new();
    let mut push = |t: String| {
        if !out.contains(&t) {
            out.push(t);
        }
    };
    for s in suggestions {
        let at = applies(&s["destination"]);
        match s["type"].as_str() {
            Some("addRules") | Some("replaceRules") if s["behavior"] == "allow" => {
                for r in s["rules"].as_array().into_iter().flatten() {
                    if let Some(t) = rule_text(r) {
                        push(format!("allow {t}{at}"));
                    }
                }
            }
            Some("addDirectories") => {
                for d in s["directories"].as_array().into_iter().flatten() {
                    if let Some(d) = d.as_str() {
                        push(format!("add folder {d}{at}"));
                    }
                }
            }
            Some("setMode") => {
                if let Some(m) = s["mode"].as_str() {
                    push(format!("switch to {m} mode{at}"));
                }
            }
            _ => {}
        }
    }
    out
}

/// Claude Code's tools that ask Telchar only to be shown (questions, plan
/// mode): "always" never saves a rule of Telchar's making for them.
const NEVER_SAVED: &[&str] = &["AskUserQuestion", "ExitPlanMode", "EnterPlanMode"];
/// Claude Code's shell tools: a rule is the exact command.
const SHELLS: &[&str] = &["Bash", "PowerShell"];
/// Claude Code's tools that change a file: a rule is an `Edit` path rule,
/// which Claude Code checks for all of them.
const EDITS: &[&str] = &["Edit", "Write", "MultiEdit", "NotebookEdit"];
/// Claude Code's tools that read one file: a `Read` path rule.
const READS_FILE: &[&str] = &["Read", "NotebookRead"];
/// Claude Code's tools that search a folder: a `Read` rule for under it.
const SEARCHES: &[&str] = &["Grep", "Glob", "LS"];
/// Longer commands always prompt in Claude Code, so a rule is no use.
const MAX_COMMAND: usize = 10_000;

/// `path` as an absolute path rule in Claude Code's syntax (`//abs/path`,
/// gitignore patterns), when it can be written so that it matches only
/// that path: absolute, with no `.`/`..` steps, and no character a
/// gitignore pattern would read as a wildcard, an escape or a negation.
fn path_rule(path: &str) -> Option<String> {
    if !path.starts_with('/') || path.len() < 2 || path.ends_with(' ') {
        return None;
    }
    if path
        .chars()
        .any(|c| matches!(c, '*' | '?' | '[' | ']' | '\\' | '!') || c.is_control())
    {
        return None;
    }
    if path.split('/').any(|step| step == "." || step == "..") {
        return None;
    }
    Some(format!("/{}", path.trim_end_matches('/')))
}

/// A URL's host, for a `WebFetch(domain:…)` rule: http(s) only, a plain
/// host name or IPv4 address.
fn url_host(url: &str) -> Option<String> {
    let (scheme, rest) = url.split_once("://")?;
    if !matches!(scheme.to_ascii_lowercase().as_str(), "http" | "https") {
        return None;
    }
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let host = authority.rsplit('@').next().unwrap_or_default();
    let host = host.split(':').next().unwrap_or_default();
    let ok = !host.is_empty()
        && host
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '.')
        && !host.starts_with('.')
        && !host.ends_with('.');
    ok.then(|| host.to_ascii_lowercase())
}

/// The rule "always" saves for a call when Claude Code suggests nothing to
/// save (D108), as Claude Code's `{toolName, ruleContent}`: the narrowest
/// rule in its syntax that covers this call.
///
/// - Bash or PowerShell: the exact command (none when it has a `*`, which
///   Claude Code would read as a wildcard).
/// - A file tool: its absolute path, `Edit(//path)` for tools that change
///   files, `Read(//path)` for reading one, `Read(//folder/**)` for a
///   search of a folder.
/// - WebFetch: the URL's domain, `WebFetch(domain:host)`.
/// - An MCP tool or any other tool: its bare name.
///
/// `None` when no such rule can be written: then "always" isn't offered.
pub fn fallback_rule(tool: &str, input: &Value) -> Option<Value> {
    let named = |name: &str, content: String| json!({"toolName": name, "ruleContent": content});
    let text = |k: &str| input[k].as_str().filter(|s| !s.trim().is_empty());
    if tool.is_empty() || NEVER_SAVED.contains(&tool) {
        return None;
    }
    if tool.contains(['(', ')']) || tool.chars().any(char::is_whitespace) {
        return None;
    }
    if SHELLS.contains(&tool) {
        let c = text("command")?;
        if c.contains('*') || c.chars().count() > MAX_COMMAND {
            return None;
        }
        return Some(named(tool, c.to_string()));
    }
    if EDITS.contains(&tool) {
        let p = text("file_path").or_else(|| text("notebook_path"))?;
        return Some(named("Edit", path_rule(p)?));
    }
    if READS_FILE.contains(&tool) {
        let p = text("file_path").or_else(|| text("notebook_path"))?;
        return Some(named("Read", path_rule(p)?));
    }
    if SEARCHES.contains(&tool) {
        let p = text("path")?;
        let dir = path_rule(p)?;
        return Some(named("Read", format!("{}/**", dir.trim_end_matches('/'))));
    }
    if tool == "WebFetch" {
        let host = url_host(text("url")?)?;
        return Some(named(tool, format!("domain:{host}")));
    }
    Some(json!({"toolName": tool}))
}

/// What "always" sends Claude Code for `request` (D108): its own
/// suggestions when they save anything, exactly as it made them; else the
/// [`fallback_rule`] for the call, saved in the user's Claude settings
/// (`userSettings`, for every folder); else nothing.
pub fn always_updates(request: &Value) -> Vec<Value> {
    let suggestions = request["permission_suggestions"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    if !saves(&suggestions).is_empty() {
        return suggestions;
    }
    let tool = request["tool_name"].as_str().unwrap_or_default();
    match fallback_rule(tool, &request["input"]) {
        Some(rule) => vec![json!({
            "type": "addRules",
            "rules": [rule],
            "behavior": "allow",
            "destination": "userSettings",
        })],
        None => Vec::new(),
    }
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
    let reason = request["decision_reason"]
        .as_str()
        .or(request["description"].as_str())
        .map(strip_ansi)
        .filter(|r| !r.is_empty());
    Ask {
        title: title(&tool, &input),
        save: saves(&always_updates(request)),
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
/// with the input as it was, adding [`always_updates`] (Claude Code's own
/// suggestions, else the rule Telchar makes for the call) as rules for
/// "always" (where they say) or, for this session only, for "for this
/// session"; or deny, stopping the turn unless the user said why.
pub fn reply(request: &Value, answer: &Answer) -> Value {
    let input = request["input"].clone();
    let suggestions = always_updates(request);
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
        assert_eq!(
            a.save,
            vec![
                "allow Bash(npm test:*) in this project",
                "switch to acceptEdits mode for this session"
            ]
        );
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

    fn rule(tool: &str, input: Value) -> Option<String> {
        fallback_rule(tool, &input).map(|r| rule_text(&r).unwrap())
    }

    /// D108: with no suggestion from Claude Code, "always" saves the
    /// narrowest rule in its syntax for the call.
    #[test]
    fn the_rule_made_for_each_kind_of_tool() {
        let tailbus = "mcp__plugin_tailbus_tailbus__msg_send";
        assert_eq!(
            rule(tailbus, json!({"to": "x", "text": "hi (there)"})).as_deref(),
            Some(tailbus),
            "an MCP tool: its bare name, whatever its input"
        );
        assert_eq!(
            rule("WebSearch", json!({"query": "q"})).as_deref(),
            Some("WebSearch")
        );
        assert_eq!(rule("Agent", json!(null)).as_deref(), Some("Agent"));
        // The shell: the exact command.
        assert_eq!(
            rule("Bash", json!({"command": "cargo test -p x"})).as_deref(),
            Some("Bash(cargo test -p x)")
        );
        assert_eq!(
            rule("PowerShell", json!({"command": "Get-Date"})).as_deref(),
            Some("PowerShell(Get-Date)")
        );
        // File tools: an absolute path rule (`//`), `Edit` for every tool
        // that changes files, `Read` for reading, a folder's contents for
        // a search.
        for t in ["Edit", "Write", "MultiEdit"] {
            assert_eq!(
                rule(t, json!({"file_path": "/Users/me/app/src/main.rs"})).as_deref(),
                Some("Edit(//Users/me/app/src/main.rs)"),
                "{t}"
            );
        }
        assert_eq!(
            rule("NotebookEdit", json!({"notebook_path": "/w/a b.ipynb"})).as_deref(),
            Some("Edit(//w/a b.ipynb)")
        );
        assert_eq!(
            rule("Read", json!({"file_path": "/etc/hosts"})).as_deref(),
            Some("Read(//etc/hosts)")
        );
        assert_eq!(
            rule("Grep", json!({"pattern": "x", "path": "/opt/lib/"})).as_deref(),
            Some("Read(//opt/lib/**)")
        );
        assert_eq!(
            rule("WebFetch", json!({"url": "https://User@Docs.RS:443/a?b"})).as_deref(),
            Some("WebFetch(domain:docs.rs)")
        );
    }

    /// No rule when none would match only this call, or there's nothing
    /// to match: then "always" isn't offered at all.
    #[test]
    fn no_rule_when_none_is_narrow_enough() {
        for (tool, input) in [
            // Empty input, or none.
            ("", json!({})),
            ("Bash", json!({})),
            ("Bash", json!({"command": "   "})),
            ("Bash", json!(null)),
            ("Edit", json!({})),
            ("Read", json!({"file_path": 3})),
            ("Grep", json!({"pattern": "x"})),
            ("WebFetch", json!({})),
            // A `*` in a command is a wildcard to Claude Code.
            ("Bash", json!({"command": "rm *.tmp"})),
            ("Bash", json!({"command": "ls:*"})),
            ("Bash", json!({"command": "x".repeat(MAX_COMMAND + 1)})),
            // Paths: relative, `..`, gitignore's wildcards, escapes and
            // negation, the root.
            ("Edit", json!({"file_path": "src/main.rs"})),
            ("Edit", json!({"file_path": "/a/../etc/passwd"})),
            ("Edit", json!({"file_path": "/a/./b"})),
            ("Write", json!({"file_path": "/a/*.rs"})),
            ("Write", json!({"file_path": "/a/b?"})),
            ("Write", json!({"file_path": "/a/[ab]"})),
            ("Write", json!({"file_path": "/a/\\b"})),
            ("Write", json!({"file_path": "/a/!b"})),
            ("Write", json!({"file_path": "/a/b "})),
            ("Write", json!({"file_path": "/a/\nb"})),
            ("Write", json!({"file_path": "/"})),
            ("Glob", json!({"pattern": "*", "path": "/"})),
            // URLs other than plain http(s) hosts.
            ("WebFetch", json!({"url": "file:///etc/passwd"})),
            ("WebFetch", json!({"url": "https://"})),
            ("WebFetch", json!({"url": "https://[::1]/"})),
            ("WebFetch", json!({"url": "https://a b/"})),
            ("WebFetch", json!({"url": "example.com"})),
            // Tools that are only shown, and names that aren't a tool's.
            ("AskUserQuestion", json!({})),
            ("ExitPlanMode", json!({"plan": "p"})),
            ("EnterPlanMode", json!({})),
            ("Bash(rm:*)", json!({})),
            ("mcp__a b", json!({})),
        ] {
            assert_eq!(rule(tool, input.clone()), None, "{tool} {input}");
        }
    }

    /// D108: without a suggestion, "always" adds the rule to the user's
    /// Claude settings and "for this session" to the session; the prompt
    /// says what and where.
    #[test]
    fn without_suggestions_always_saves_the_made_rule_in_user_settings() {
        let req = json!({"tool_name": "mcp__plugin_tailbus_tailbus__msg_send",
            "input": {"to": "a", "text": "hi"}, "tool_use_id": "toolu_9"});
        let a = ask_of(&req);
        assert_eq!(
            a.save,
            vec!["allow mcp__plugin_tailbus_tailbus__msg_send in every folder"]
        );
        let r = reply(&req, &Answer::Always);
        assert_eq!(r["behavior"], "allow");
        assert_eq!(r["decisionClassification"], "user_permanent");
        assert_eq!(r["toolUseID"], "toolu_9");
        assert_eq!(r["updatedInput"], req["input"]);
        assert_eq!(
            r["updatedPermissions"],
            json!([{"type": "addRules",
                "rules": [{"toolName": "mcp__plugin_tailbus_tailbus__msg_send"}],
                "behavior": "allow", "destination": "userSettings"}])
        );
        let r = reply(&req, &Answer::Session);
        assert_eq!(r["updatedPermissions"][0]["destination"], "session");
        assert_eq!(
            r["updatedPermissions"][0]["rules"][0]["toolName"],
            "mcp__plugin_tailbus_tailbus__msg_send"
        );
        assert!(reply(&req, &Answer::Once)
            .get("updatedPermissions")
            .is_none());

        let req = json!({"tool_name": "Bash", "input": {"command": "make check"},
            "permission_suggestions": []});
        let r = reply(&req, &Answer::Always);
        assert_eq!(
            r["updatedPermissions"][0]["rules"],
            json!([{"toolName": "Bash", "ruleContent": "make check"}])
        );
        assert_eq!(
            ask_of(&req).save,
            vec!["allow Bash(make check) in every folder"]
        );

        let req = json!({"tool_name": "Write", "input": {"file_path": "/w/notes.md"}});
        assert_eq!(
            ask_of(&req).save,
            vec!["allow Edit(//w/notes.md) in every folder"]
        );
        assert_eq!(
            reply(&req, &Answer::Always)["updatedPermissions"][0]["rules"][0]["ruleContent"],
            "//w/notes.md"
        );
    }

    /// A suggestion Claude Code made is kept exactly; one that saves
    /// nothing (a deny rule, an unknown kind) counts as none.
    #[test]
    fn claude_codes_own_suggestions_win() {
        let mut req = request();
        let r = reply(&req, &Answer::Always);
        assert_eq!(r["updatedPermissions"], req["permission_suggestions"]);
        req["permission_suggestions"] = json!([
            {"type": "addRules", "rules": [{"toolName": "Bash", "ruleContent": "npm *"}],
             "behavior": "deny", "destination": "localSettings"},
            {"type": "somethingNew"},
        ]);
        let r = reply(&req, &Answer::Always);
        assert_eq!(
            r["updatedPermissions"],
            json!([{"type": "addRules", "rules": [{"toolName": "Bash", "ruleContent": "npm test"}],
                "behavior": "allow", "destination": "userSettings"}])
        );
        req["permission_suggestions"] = json!([{"type": "addDirectories",
            "directories": ["/x"], "destination": "session"}]);
        assert_eq!(ask_of(&req).save, vec!["add folder /x for this session"]);
        assert_eq!(
            reply(&req, &Answer::Always)["updatedPermissions"],
            req["permission_suggestions"]
        );
    }

    /// Nothing to save (no suggestion, no rule to make): "for this session"
    /// and "always" allow only this call.
    #[test]
    fn session_and_always_with_nothing_to_save_allow_only_this_call() {
        let req = json!({"tool_name": "Edit", "input": {"file_path": "rel/a"}});
        assert!(ask_of(&req).save.is_empty());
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
