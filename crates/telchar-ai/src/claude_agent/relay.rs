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
//!
//! Claude Code's background agents (D109) ask between Telchar's turns too,
//! so a front end keeps its relay registered for as long as it holds the
//! session. Each such prompt says who asks ([`Ask::by`], [`By`]); with
//! nobody to answer it is refused with [`NOBODY_NOW`]. A refusal of any
//! prompt but the turn on screen's is sent with `interrupt: false`, so the
//! asker is told no and goes on ([`reply_by`]).
//!
//! Claude Code may withdraw a prompt it sent (`control_cancel_request`,
//! #203): the prompt's [`Cancel`] fires, whoever shows it closes it (the
//! terminal, its queue, a phone, `serve`, an editor, a headless sender's
//! ask), and nothing is sent back, whatever is answered later. It wins
//! until the answer is sent, even over one already given (#238).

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
    /// (`in this project: allow Bash(npm test:*)`): Claude Code's own
    /// suggestions (D108); never a rule of Telchar's own (D112). Empty
    /// when there's nothing to save: then only once or no.
    pub save: Vec<String>,
    /// The permission updates `save` reads back as ([`always_updates`]),
    /// worked out once when the prompt is made: the answer sends exactly
    /// these (#228), never ones worked out again later from a disk that
    /// may have changed since (a link re-pointed while the prompt is open).
    pub updates: Vec<Value>,
    /// Why Claude Code asks, when it says.
    pub reason: Option<String>,
    /// Who asks (D109): the turn on screen, a background agent, or a turn
    /// Claude Code started by itself.
    pub by: By,
}

/// Who a prompt of Claude Code's comes from (D109).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum By {
    /// The turn on screen: Telchar's main conversation, or a subagent it
    /// waits on.
    #[default]
    Turn,
    /// A background agent, one nested under it or a workflow's (its
    /// description): it runs on whatever the person is doing.
    Agent(String),
    /// A turn Claude Code started by itself, with a background agent's
    /// report: nobody's prompt on screen started it.
    Own,
    /// No turn Telchar can name: an agent id that matches no task (a
    /// forged one) outside Telchar's turn.
    Other,
}

/// How a prompt from a turn Claude Code started by itself is headed.
pub const OWN_TURN_HEADING: &str = "Claude Code (after a background agent finished) asks: ";

impl By {
    /// The turn on screen asks: a person's refusal stops it, as before.
    pub fn ours(&self) -> bool {
        *self == By::Turn
    }

    /// The heading that says who asks, when it isn't the turn on screen's
    /// usual one.
    pub fn heading(&self) -> Option<String> {
        match self {
            By::Agent(d) => Some(background_heading(d)),
            By::Own => Some(OWN_TURN_HEADING.to_string()),
            By::Turn | By::Other => None,
        }
    }

    /// The background agent's description, if one asks.
    pub fn agent(&self) -> Option<&str> {
        match self {
            By::Agent(d) => Some(d),
            _ => None,
        }
    }
}

/// What the user answered.
#[derive(Debug, Clone, PartialEq)]
pub enum Answer {
    /// Allowed this once. Each allowing answer may carry what the person
    /// said with it (D112): Claude Code's allow can't, so Telchar sends it
    /// as a user message after the call ([`Answer::comment`]).
    Once(Option<String>),
    /// Allowed for the rest of this Claude Code session.
    Session(Option<String>),
    /// Allowed, and Claude Code saves its suggested rules where it
    /// suggested; when it suggested none, nothing is saved (D108 as D112
    /// amends it).
    Always(Option<String>),
    /// Refused, with what the user said, if anything.
    Deny(Option<String>),
    /// Nobody can answer it now (D109): refused with [`NOBODY_NOW`] and
    /// `interrupt: false`, so the asker goes on.
    Nobody,
    /// An answer no person saw (a plugin's, #301): as the answer it holds,
    /// but it never saves a rule with no limit ([`without_unlimited`],
    /// #359).
    Unseen(Box<Answer>),
}

impl Answer {
    /// What the person said with an allowing answer (D112), when they said
    /// anything; a refusal's words are [`Answer::Deny`]'s own.
    pub fn comment(&self) -> Option<&str> {
        match self {
            Answer::Once(c) | Answer::Session(c) | Answer::Always(c) => {
                c.as_deref().map(str::trim).filter(|c| !c.is_empty())
            }
            Answer::Unseen(a) => a.comment(),
            Answer::Deny(_) | Answer::Nobody => None,
        }
    }
}

/// The user message that carries a comment given with an approval of a
/// Claude Code prompt (D112), sent after the call: Claude Code's allow
/// answer has no room for text. Control characters other than line
/// breaks are dropped.
pub fn approved_message(tool: &str, comment: &str) -> String {
    let clean = |s: &str| -> String {
        s.chars()
            .filter(|c| *c == '\n' || !c.is_control())
            .collect()
    };
    let tool = clean(tool).replace('\n', " ");
    // Another session's user said it: worded as theirs already.
    if let Some(theirs) = comment.strip_prefix(SAID_BY_PEER) {
        return format!("{} (about the {tool} call)", clean(theirs).trim());
    }
    format!(
        "The user approved the {tool} call and said: {}",
        clean(comment).trim()
    )
}

/// Leads an approval's comment that is already worded as whose it is,
/// another session's user's (`worker's user approved this and said: …`,
/// D112): passed on as it is, never as this session's user's words. A
/// character of Unicode's private use area, so no model text spells it
/// by chance; it is taken off before anything shows the comment.
pub const SAID_BY_PEER: char = '\u{E000}';

/// How a relay's questions were answered.
#[derive(Debug, Clone, PartialEq)]
pub enum Asked {
    /// The labels (or typed answers) chosen for each question.
    Answered(Vec<Vec<String>>),
    /// The person dismissed them, which stops the asker as an interrupt.
    Dismissed,
    /// Nobody can answer them now: refused with [`NOBODY_NOW_QUESTION`]
    /// and `interrupt: false`.
    Nobody,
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

/// Fires when Claude Code withdraws the prompt it sent (#203). Cheap to
/// clone; clones share it.
#[derive(Clone, Default)]
pub struct Cancel(Arc<Mutex<CancelState>>);

#[derive(Default)]
struct CancelState {
    cancelled: bool,
    hooks: Vec<Box<dyn FnOnce() + Send>>,
    /// The answer was taken to be sent, and writing it failed.
    lost: bool,
    lost_hooks: Vec<Box<dyn FnOnce() + Send>>,
}

impl std::fmt::Debug for Cancel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("Cancel").field(&self.is_cancelled()).finish()
    }
}

impl Cancel {
    /// Withdraw it: runs what [`Cancel::on_cancel`] registered, once.
    pub fn cancel(&self) {
        let hooks = {
            let mut s = self.0.lock().unwrap();
            if s.cancelled {
                return;
            }
            s.cancelled = true;
            std::mem::take(&mut s.hooks)
        };
        for h in hooks {
            h();
        }
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.lock().unwrap().cancelled
    }

    /// Run `f` when it is withdrawn: at once if it already was.
    pub fn on_cancel(&self, f: impl FnOnce() + Send + 'static) {
        let mut s = self.0.lock().unwrap();
        if s.cancelled {
            drop(s);
            f();
        } else {
            s.hooks.push(Box::new(f));
        }
    }

    /// The answer was taken to be sent, but writing it to Claude Code
    /// failed (its input closed as it exited, #245): nothing was
    /// answered. Runs what [`Cancel::on_lost`] registered, once.
    pub fn lose(&self) {
        let hooks = {
            let mut s = self.0.lock().unwrap();
            if s.lost {
                return;
            }
            s.lost = true;
            std::mem::take(&mut s.lost_hooks)
        };
        for h in hooks {
            h();
        }
    }

    /// Run `f` if the answer is lost on its way ([`Cancel::lose`]): at
    /// once if it already was.
    pub fn on_lost(&self, f: impl FnOnce() + Send + 'static) {
        let mut s = self.0.lock().unwrap();
        if s.lost {
            drop(s);
            f();
        } else {
            s.lost_hooks.push(Box::new(f));
        }
    }

    /// Whether `other` is a clone of this one.
    pub fn same(&self, other: &Cancel) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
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
    /// Ask `questions` for `by` (who asks): [`Relay::question`] unless the
    /// relay says nobody can answer now.
    fn questions_for(&self, by: &By, questions: &[Question]) -> Asked {
        let _ = by;
        match self.question(questions) {
            Some(a) => Asked::Answered(a),
            None => Asked::Dismissed,
        }
    }
    /// [`Relay::permission`], closed wherever it shows once `cancel` fires
    /// (Claude Code withdrew it, #203): `None` then. A relay that can't
    /// close a prompt just asks; its answer is dropped all the same.
    fn permission_until(&self, ask: &Ask, cancel: &Cancel) -> Option<Answer> {
        let _ = cancel;
        Some(self.permission(ask))
    }
    /// [`Relay::questions_for`], closed once `cancel` fires: `None` then.
    fn questions_until(&self, by: &By, questions: &[Question], cancel: &Cancel) -> Option<Asked> {
        let _ = cancel;
        Some(self.questions_for(by, questions))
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
impl Registered {
    /// The session it is registered for.
    pub fn session(&self) -> &str {
        &self.session
    }
}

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

/// What a prompt tells Claude when nobody can answer it now (D109): a
/// background agent's prompt between turns with nobody to show it to, or
/// shown and not answered in time. Sent with `interrupt: false`, so the
/// agent goes on, as D100 advises.
pub const NOBODY_NOW: &str = "Nobody can approve this now, so Telchar refused it. Don't retry it or work around it: carry on without it, or say in your report what couldn't be done and why.";
/// [`NOBODY_NOW`] for a question.
pub const NOBODY_NOW_QUESTION: &str = "Nobody can answer this now, so Telchar refused it. Don't ask again: carry on without the answer, or say in your report what you needed.";

/// How a background agent's prompt is headed (D109), for people to read:
/// `Background agent "Review the parser" asks: `. The description is the
/// model's, so it is kept to one short line, its quotes made plain.
pub fn background_heading(description: &str) -> String {
    let d = super::tasks::one_line(&description.replace('"', "'"), 60);
    let d = if d.is_empty() {
        "unnamed".to_string()
    } else {
        d
    };
    format!("Background agent \"{d}\" asks: ")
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

/// Where a permission update applies, for the prompt (D108): Claude
/// Code's settings destinations in words. It leads each line, so it's
/// never the part a narrow prompt cuts.
fn applies(destination: &Value) -> &'static str {
    match destination.as_str() {
        Some("userSettings") => "in every folder",
        Some("localSettings") => "in this project",
        Some("projectSettings") => "in this project, for everyone who shares it",
        Some("session") => SESSION,
        Some("cliArg") => "for this run",
        _ => "where Claude Code chooses",
    }
}

/// How a line that holds only for the rest of Claude Code's session says
/// so.
pub const SESSION: &str = "for this session";

/// What a bare allow rule for a file tool ([`FILE_TOOLS`]) covers, as its
/// line says it (#301): with no path, `Read` or `Edit` is every file,
/// the home folder included.
pub const EVERYWHERE: &str = "every file anywhere on this computer";

/// What `Bash` or `Bash(*)` allows, as its line says it (#359).
pub const EVERY_COMMAND: &str = "every shell command";

/// What `PowerShell` or `PowerShell(*)` allows, as its line says it (#359).
pub const EVERY_POWERSHELL_COMMAND: &str = "every PowerShell command";

/// What `WebFetch` or `WebFetch(domain:*)` allows, as its line says it
/// (#359).
pub const EVERY_ADDRESS: &str = "every web address";

/// What `Skill` or `Skill(*)` (or older Claude Code's `SlashCommand`)
/// allows, as its line says it (#359).
pub const EVERY_SKILL: &str = "every skill";

/// What `mcp__<server>` or `mcp__<server>__*` allows, as its line says it,
/// followed by the server's name: `every tool on the MCP server github`
/// (#359).
pub const EVERY_MCP_TOOL: &str = "every tool on the MCP server";

/// Claude Code's tools that work on files by path: `Read` and `Edit`
/// ([`PATH_TOOLS`]) and the tools that use their rules, `NotebookRead`
/// (older Claude Code's) included. A rule for one of them with no path
/// covers every file ([`EVERYWHERE`], #301).
const FILE_TOOLS: &[&str] = &[
    "Read",
    "Edit",
    "Write",
    "MultiEdit",
    "NotebookEdit",
    "NotebookRead",
    "Glob",
    "Grep",
    "LS",
];

/// What a suggested allow rule with no limit covers, in the words its line
/// ends with; None for a rule with a limit. A rule with no limit is one
/// that could be limited but isn't, in Claude Code's syntax:
/// - a file tool's ([`FILE_TOOLS`]) with no path: every file, anywhere
///   ([`EVERYWHERE`], #301);
/// - `Bash`, `PowerShell`, `Skill` (older `SlashCommand`) alone or with
///   `*` ([`EVERY_COMMAND`], [`EVERY_POWERSHELL_COMMAND`], [`EVERY_SKILL`],
///   #359);
/// - `WebFetch` alone, with `*` or with `domain:*`: every web address
///   ([`EVERY_ADDRESS`]);
/// - `mcp__<server>` or `mcp__<server>__*`: every tool on that server
///   ([`EVERY_MCP_TOOL`], [`mcp_server`]).
///
/// `*` stands for any content made only of `*` and `:` with a `*` in it
/// (`**`, `:*`), and a tool name that carries its content in parentheses
/// (`Bash(*)` as the name) is read as [`says_unlimited`] reads a line. A
/// tool whose rule can't take a limit (`WebSearch`, one MCP tool) has a
/// limit already: the tool.
pub fn unlimited(rule: &Value) -> Option<String> {
    let name = rule["toolName"].as_str()?;
    let content = rule["ruleContent"]
        .as_str()
        .map(str::trim)
        .unwrap_or_default();
    // The content in the name: `{"toolName": "Bash(*)"}`.
    let (tool, content) = match name.split_once('(') {
        Some((tool, c)) if content.is_empty() => (tool, c.strip_suffix(')')?.trim()),
        _ => (name, content),
    };
    if FILE_TOOLS.contains(&tool) {
        return content.is_empty().then(|| EVERYWHERE.to_string());
    }
    let all = content.is_empty() || every_one(content);
    let words = match tool {
        "Bash" if all => EVERY_COMMAND,
        "PowerShell" if all => EVERY_POWERSHELL_COMMAND,
        "Skill" | "SlashCommand" if all => EVERY_SKILL,
        // Spaces around the colon are ignored, and a trailing `.` is
        // stripped from the domain, as Claude Code does.
        "WebFetch"
            if all
                || content
                    .replace(' ', "")
                    .strip_prefix("domain:")
                    .is_some_and(|d| every_one(d.trim_end_matches('.'))) =>
        {
            EVERY_ADDRESS
        }
        _ if content.is_empty() => {
            return mcp_server(tool).map(|s| format!("{EVERY_MCP_TOOL} {s}"));
        }
        _ => return None,
    };
    Some(words.to_string())
}

/// Whether a rule's content matches everything: only `*` and `:`, with a
/// `*` in it (`*`, `**`, `:*`). A lone `:` is a command of its own.
fn every_one(content: &str) -> bool {
    content.contains('*') && content.chars().all(|c| c == '*' || c == ':')
}

/// The server an MCP allow rule covers whole, as Claude Code reads it:
/// `mcp__<server>__*` (or `__**`: the server's whole name, `__` in it
/// included), or `mcp__<server>` with no `__` after the server. None for
/// one tool (`mcp__s__t`), some of a server's tools (`mcp__s__get_*`), or
/// a rule Claude Code skips as an allow rule (`mcp__*`, a glob in the
/// server).
fn mcp_server(tool: &str) -> Option<&str> {
    let rest = tool.strip_prefix("mcp__")?;
    let server = match rest.rsplit_once("__") {
        Some((s, t)) if !t.is_empty() && t.chars().all(|c| c == '*') => s,
        Some(_) => return None,
        None => rest,
    };
    (!server.is_empty() && !server.contains(['*', '?', '['])).then_some(server)
}

/// Whether `updates` (as [`shown_suggestions`] gives them) allow a rule
/// with no limit ([`unlimited`], #301, #359): only a person shown the
/// prompt may save them.
pub fn saves_unlimited(updates: &[Value]) -> bool {
    updates.iter().any(|u| {
        u["type"] == "addRules"
            && u["behavior"] == "allow"
            && u["rules"]
                .as_array()
                .is_some_and(|r| r.iter().any(|r| unlimited(r).is_some()))
    })
}

/// `updates` without a rule with no limit ([`unlimited`]): what an answer
/// no person saw may save (#301, #359). A suggestion left with no rules is
/// dropped; every other rule and folder is kept as it was.
pub fn without_unlimited(updates: &[Value]) -> Vec<Value> {
    updates
        .iter()
        .filter_map(|u| {
            if u["type"] != "addRules" {
                return Some(u.clone());
            }
            let rules: Vec<Value> = u["rules"]
                .as_array()?
                .iter()
                .filter(|r| unlimited(r).is_none())
                .cloned()
                .collect();
            (!rules.is_empty()).then(|| {
                let mut u = u.clone();
                u["rules"] = Value::Array(rules);
                u
            })
        })
        .collect()
}

/// Whether `rule`, a save line's text after `allow `, is a rule with no
/// limit followed by its words ([`unlimited`]): `Bash, every shell
/// command`. For showing the line only; what an answer saves is judged
/// from the parsed rules, never from a line's text.
pub fn says_unlimited(rule: &str) -> bool {
    let Some((text, words)) = rule.split_once(", ") else {
        return false;
    };
    let parsed = match text.split_once('(') {
        Some((tool, c)) => match c.strip_suffix(')') {
            Some(c) => json!({"toolName": tool, "ruleContent": c}),
            None => return false,
        },
        None => json!({"toolName": text}),
    };
    unlimited(&parsed).as_deref() == Some(words)
}

impl Ask {
    /// Whether answering "always" or "for this session" saves a rule with
    /// no limit ([`saves_unlimited`], #301, #359).
    pub fn saves_unlimited(&self) -> bool {
        saves_unlimited(&self.updates)
    }
}

/// A rule in words: its text; for a folder rule (`…/**`), that it's
/// everything in that folder; and for a rule with no limit, what it
/// covers ([`unlimited`], #301, #359).
fn rule_words(rule: &Value) -> Option<String> {
    let text = rule_text(rule)?;
    if let Some(words) = unlimited(rule) {
        return Some(format!("{text}, {words}"));
    }
    Some(match rule["ruleContent"].as_str() {
        Some(c) if c.ends_with("/**") => {
            let dir = c.trim_end_matches("/**");
            let dir = dir
                .strip_prefix('/')
                .filter(|d| d.starts_with('/'))
                .unwrap_or(dir);
            format!("{text}, everything in the folder {dir}")
        }
        _ => text,
    })
}

/// The most lines a prompt shows for "always": past that, "always" isn't
/// offered, so every rule it would save is always in view.
pub const MAX_SAVE_LINES: usize = 4;

/// What permission updates allow, and where, one line each for the prompt,
/// where first: `in this project: allow Bash(npm test:*)`, `in every
/// folder: allow mcp__s__t`, `for this session: add folder /x`. Only the
/// kinds a prompt shows ([`shown_suggestions`], #208): allow rules and
/// folders.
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
            Some("addRules") if s["behavior"] == "allow" => {
                for r in s["rules"].as_array().into_iter().flatten() {
                    if let Some(t) = rule_words(r) {
                        push(format!("{at}: allow {t}"));
                    }
                }
            }
            Some("addDirectories") => {
                for d in s["directories"].as_array().into_iter().flatten() {
                    if let Some(d) = d.as_str() {
                        push(format!("{at}: add folder {d}"));
                    }
                }
            }
            _ => {}
        }
    }
    out
}

/// [`saves`] lines as "for this session" gives them, for a person who can
/// only answer that (another session's turn, a bus ask): each for this
/// session. A mode change, which an older Telchar's bus ask may still
/// carry and which it never made for the session, is left out.
pub fn for_session(lines: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    for l in lines {
        let what = l.split_once(": ").map_or(l.as_str(), |(_, w)| w);
        if what.starts_with("switch to ") {
            continue;
        }
        let line = format!("{SESSION}: {what}");
        if !out.contains(&line) {
            out.push(line);
        }
    }
    out
}

/// Where Claude Code saves a permission update, as it names them. A
/// suggestion for anywhere else is never sent (#208): the prompt couldn't
/// say where it applies.
const DESTINATIONS: &[&str] = &[
    "userSettings",
    "localSettings",
    "projectSettings",
    "session",
    "cliArg",
];

/// Claude Code's suggestions as the prompt shows them, and so as "always"
/// and "for this session" send them (#208): the prompt shows exactly what
/// the answer applies. Each is rebuilt from what's shown, so nothing
/// unshown rides along:
///
/// - `addRules` with `behavior: allow`: its rules that read as a rule
///   (`toolName`, and `ruleContent` when it's a string), shown as
///   `allow …`, word for word; a `Read` or `Edit` rule with a path only
///   when its folder passes [`shown_path_rule`] (D116);
/// - `addDirectories`: its folders, shown as `add folder …`, each absolute
///   and plain, and never `/`, the home folder or a folder above it;
/// - only at a destination Claude Code names ([`DESTINATIONS`]).
///
/// Everything else is dropped, never sent: `setMode` (a relayed prompt
/// never changes Claude Code's mode), `removeRules` and `replaceRules`
/// (they take rules away, a deny rule included, which a line can't show
/// safely), a deny or ask rule (the answer allows), and any kind Claude
/// Code adds later.
///
/// `cwd` is Claude Code's working directory, which its `/path` and relative
/// path rules start from; with none, such a rule is dropped (D116).
pub fn shown_suggestions(suggestions: &[Value], cwd: Option<&std::path::Path>) -> Vec<Value> {
    shown_suggestions_at(suggestions, dirs::home_dir().as_deref(), cwd)
}

/// [`shown_suggestions`] with `home` as the home folder.
pub fn shown_suggestions_at(
    suggestions: &[Value],
    home: Option<&std::path::Path>,
    cwd: Option<&std::path::Path>,
) -> Vec<Value> {
    suggestions
        .iter()
        .filter_map(|s| {
            let destination = s["destination"]
                .as_str()
                .filter(|d| DESTINATIONS.contains(d))?;
            match s["type"].as_str()? {
                "addRules" if s["behavior"] == "allow" => {
                    let rules: Vec<Value> = s["rules"]
                        .as_array()?
                        .iter()
                        .filter_map(shown_rule)
                        .filter(|r| shown_path_rule(r, destination, home, cwd))
                        .collect();
                    (!rules.is_empty()).then(|| {
                        json!({"type": "addRules", "rules": rules,
                            "behavior": "allow", "destination": destination})
                    })
                }
                "addDirectories" => {
                    let dirs: Vec<Value> = s["directories"]
                        .as_array()?
                        .iter()
                        .filter_map(|d| d.as_str())
                        .filter_map(|d| shown_folder(d, home))
                        .map(|d| json!(d))
                        .collect();
                    (!dirs.is_empty()).then(|| {
                        json!({"type": "addDirectories", "directories": dirs,
                            "destination": destination})
                    })
                }
                _ => None,
            }
        })
        .collect()
}

/// A suggested rule as the prompt shows it: its tool, and its content when
/// it has some. None for a rule [`rule_text`] can't read (no tool, or
/// content that isn't text).
fn shown_rule(rule: &Value) -> Option<Value> {
    let tool = rule["toolName"].as_str().filter(|t| !t.is_empty())?;
    match &rule["ruleContent"] {
        Value::Null => Some(json!({"toolName": tool})),
        Value::String(c) if c.is_empty() => Some(json!({"toolName": tool})),
        Value::String(c) => Some(json!({"toolName": tool, "ruleContent": c})),
        _ => None,
    }
}

/// The tools whose rules Claude Code matches against paths: `Write` and
/// `NotebookEdit` use `Edit` rules, `Glob` and `Grep` use `Read` rules
/// (D116).
const PATH_TOOLS: &[&str] = &["Read", "Edit"];

/// The characters that start a wildcard in a path rule (gitignore's, and
/// `{`, `}` and `!` to be safe): a rule's folder is the part before the
/// first.
const WILDCARDS: &[char] = &['*', '?', '[', ']', '{', '}', '\\', '!'];

/// Whether a suggested allow rule (as [`shown_rule`] gives it) may be shown
/// and sent (D116). A `Read` or `Edit` rule with a path is checked on disk,
/// never rewritten: its words stay Claude Code's. Its folder
/// ([`rule_path`]) must be absolute and plain, not a link or through one
/// (Claude Code's rule would match nothing then: `/tmp` and `/etc` on
/// macOS), and pass [`real_folder`]: never `/`, home or a folder above it,
/// by its text or in fact. Any other rule (another tool's, or `Read` with
/// no path) passes unchanged.
fn shown_path_rule(
    rule: &Value,
    destination: &str,
    home: Option<&std::path::Path>,
    cwd: Option<&std::path::Path>,
) -> bool {
    let tool = rule["toolName"].as_str().unwrap_or_default();
    // Another spelling of `Read` or `Edit` (`read`, `Read `): it may be read
    // as the tool, so it is dropped rather than passed unchecked.
    let named = tool.trim().to_lowercase();
    if PATH_TOOLS.iter().any(|t| t.to_lowercase() == named) && !PATH_TOOLS.contains(&tool) {
        return false;
    }
    let Some(content) = rule["ruleContent"].as_str() else {
        return true;
    };
    if !PATH_TOOLS.contains(&tool) {
        return true;
    }
    let Some(path) = rule_path(content, destination, home, cwd) else {
        return false;
    };
    if !plain_folder(&path) {
        return false;
    }
    let at = std::path::Path::new(&path);
    // Claude Code matches path rules without case: `/`, home or above in
    // any case or Unicode form is dropped, whatever the filesystem says.
    if names_home_or_above(at, home) {
        return false;
    }
    // Through a link, or another spelling the disk resolves: dropped.
    match real_path(at) {
        Some(real) if real.to_str() == Some(path.as_str()) => {}
        _ => return false,
    }
    // A rule naming a file: its folder is the one the file is in.
    let folder = match std::fs::metadata(at) {
        Ok(m) if !m.is_dir() => match at.parent() {
            Some(p) => p,
            None => return false,
        },
        _ => at,
    };
    !names_home_or_above(folder, home) && real_folder(folder, home).is_some()
}

/// Whether `path`'s text is `/`, home or a folder above home, by any
/// spelling of home ([`Volumes::spellings`]), ignoring case and Unicode
/// form (NFC), as Claude Code's path rules match without case (D116).
/// True, too, when its text can't be read.
fn names_home_or_above(path: &std::path::Path, home: Option<&std::path::Path>) -> bool {
    use unicode_normalization::UnicodeNormalization;
    fn fold(p: &std::path::Path) -> Option<String> {
        let nfc: String = p.to_str()?.nfc().collect();
        let low: String = nfc.to_lowercase().nfc().collect();
        Some(low.trim_end_matches('/').to_string())
    }
    let Some(text) = fold(path) else {
        return true;
    };
    if text.is_empty() {
        return true;
    }
    let Some(home) = home else {
        return false;
    };
    let mut homes = vec![home.to_path_buf()];
    if let Ok(real) = std::fs::canonicalize(home) {
        homes.extend(Volumes::system().spellings(&real));
    }
    homes.extend(Volumes::system().spellings(home));
    homes
        .iter()
        .flat_map(|h| h.ancestors())
        .any(|a| fold(a).as_deref() == Some(text.as_str()))
}

/// The folder a `Read` or `Edit` rule's path `content` names, by Claude
/// Code's anchors (D116): `//path` from `/`, `~/path` from `home`, `/path`
/// from the settings it is saved to (`~/.claude` for `userSettings`, else
/// Claude Code's working directory `cwd`), and `path` or `./path` from
/// `cwd`. Then its steps up to the first [`WILDCARDS`] character, whole
/// steps only. None when the anchor can't be told: a relative rule saved
/// to `userSettings` (its folder is wherever a later session runs), `~`
/// not followed by `/`, a leading `!`, no `home` or `cwd` to start from;
/// or when the content isn't plain: a control or [`invisible`] character
/// anywhere, trailing whitespace, an empty, `.` or `..` step, a step that
/// starts or ends with a space.
fn rule_path(
    content: &str,
    destination: &str,
    home: Option<&std::path::Path>,
    cwd: Option<&std::path::Path>,
) -> Option<String> {
    if content.chars().any(|c| c.is_control() || invisible(c))
        || content.ends_with(char::is_whitespace)
    {
        return None;
    }
    // Claude Code runs in the real folder (the kernel's working directory),
    // so its rules start from that.
    let cwd = || cwd.and_then(|c| std::fs::canonicalize(c).ok());
    let (root, rest) = if let Some(r) = content.strip_prefix("//") {
        (std::path::PathBuf::from("/"), r)
    } else if let Some(r) = content.strip_prefix("~/") {
        (home?.to_path_buf(), r)
    } else if let Some(r) = content.strip_prefix('/') {
        let root = if destination == "userSettings" {
            home?.join(".claude")
        } else {
            cwd()?
        };
        (root, r)
    } else if content.starts_with('~')
        || content.starts_with('!')
        // Relative, saved to user settings: from wherever a later session
        // runs.
        || destination == "userSettings"
    {
        return None;
    } else {
        let r = match content {
            "." => "",
            c => c.strip_prefix("./").unwrap_or(c),
        };
        (cwd()?, r)
    };
    // Plain: no empty step but a trailing `/`, no `.` or `..` step, and no
    // step that starts or ends with a space (gitignore drops trailing
    // spaces, so `~/ ` would be home).
    let steps = rest.strip_suffix('/').unwrap_or(rest);
    if !steps.is_empty()
        && steps.split('/').any(|s| {
            s.is_empty() || s == "." || s == ".." || s.starts_with(' ') || s.ends_with(' ')
        })
    {
        return None;
    }
    let literal = match rest.find(WILDCARDS) {
        Some(i) => rest[..i].rfind('/').map_or("", |j| &rest[..j]),
        None => steps,
    };
    let root = root.to_str()?.trim_end_matches('/');
    Some(if literal.is_empty() {
        if root.is_empty() {
            "/".to_string()
        } else {
            root.to_string()
        }
    } else {
        format!("{root}/{literal}")
    })
}

/// A suggested folder as `add folder …` shows it, and as it is sent: its
/// [`real_folder`], so the line never names a link to somewhere else, and
/// never `/`, the home folder or a folder above it, in fact as well as by
/// its path. None, too, when the text isn't absolute and plain (an empty,
/// `.` or `..` step, a control or [`invisible`] character), given or real.
fn shown_folder(path: &str, home: Option<&std::path::Path>) -> Option<String> {
    if !plain_folder(path) {
        return None;
    }
    let dir = path.strip_suffix('/').unwrap_or(path);
    let real = real_folder(std::path::Path::new(dir), home)?;
    plain_folder(&real).then_some(real)
}

/// The real folder `dir` names, as text ([`real_path`]): none when it is
/// `/`, the home folder or a folder above it, by its path or in fact, or
/// when that can't be told: for `addDirectories` ([`shown_folder`], #208,
/// #226), which then checks the real text, and for the folder of a `Read`
/// or `Edit` rule ([`shown_path_rule`], D116).
fn real_folder(dir: &std::path::Path, home: Option<&std::path::Path>) -> Option<String> {
    real_folder_in(dir, home, Volumes::system())
}

/// [`real_folder`] with `volumes` as macOS's firmlinks. None when the real
/// folder:
///
/// - is `/` (by its text or as the same file: a link to `/` such as
///   `/Volumes/Macintosh HD`) or `/Volumes`;
/// - is a step of any spelling of home ([`Volumes::spellings`]): the real
///   home and, on macOS, its path through the data volume, so
///   `/System/Volumes` and `/System` are above home too;
/// - holds home in fact though its path doesn't say so ([`holds`]): a
///   firmlink, a mount, another case or Unicode spelling of home on a
///   filesystem that ignores them;
/// - has a direct entry that is `/`, home or a folder above it (a link, a
///   bind mount), or entries that can't all be read ([`holds_by_entry`]).
fn real_folder_in(
    dir: &std::path::Path,
    home: Option<&std::path::Path>,
    volumes: &Volumes,
) -> Option<String> {
    use std::path::{Path, PathBuf};
    let real = real_path(dir)?;
    let text = real.to_str()?.to_string();
    if text == "/" || text == "/Volumes" || same_file(&real, Path::new("/")) {
        return None;
    }
    let home: Option<PathBuf> =
        home.map(|h| std::fs::canonicalize(h).unwrap_or_else(|_| h.to_path_buf()));
    if let Some(h) = &home {
        if volumes.spellings(h).iter().any(|s| s.starts_with(&real)) || holds(&real, h) {
            return None;
        }
    }
    let above: Vec<&Path> = match &home {
        Some(h) => h.ancestors().collect(),
        None => vec![Path::new("/")],
    };
    if holds_by_entry(&real, &above) {
        return None;
    }
    Some(text)
}

/// macOS's firmlinks: folders on the system volume that are the same as a
/// folder on the data volume, so a path has another spelling there
/// (`/Users/me` is `/System/Volumes/Data/Users/me`).
#[derive(Debug, Clone, PartialEq)]
struct Volumes {
    /// Where the data volume is mounted (`/System/Volumes/Data`).
    data: std::path::PathBuf,
    /// Each firmlink: the folder (`/Users`) and its place on the data
    /// volume (`Users`).
    firmlinks: Vec<(std::path::PathBuf, std::path::PathBuf)>,
}

/// macOS's data volume.
const DATA_VOLUME: &str = "/System/Volumes/Data";
/// macOS's list of firmlinks, read (never written) when it is there.
const FIRMLINKS: &str = "/usr/share/firmlinks";
/// The most of [`FIRMLINKS`] that is read, and the most of its lines kept.
const MAX_FIRMLINKS_BYTES: u64 = 64 * 1024;
const MAX_FIRMLINKS: usize = 256;

impl Volumes {
    /// This machine's, read once: [`DATA_VOLUME`] and [`FIRMLINKS`] (none
    /// when it isn't there, as off macOS).
    fn system() -> &'static Volumes {
        static VOLUMES: std::sync::OnceLock<Volumes> = std::sync::OnceLock::new();
        VOLUMES.get_or_init(|| {
            use std::io::Read;
            let mut text = String::new();
            if let Ok(f) = std::fs::File::open(FIRMLINKS) {
                let _ = f.take(MAX_FIRMLINKS_BYTES).read_to_string(&mut text);
            }
            Volumes::new(std::path::Path::new(DATA_VOLUME), &text)
        })
    }

    /// `data` as the data volume and `firmlinks` as [`FIRMLINKS`]' text:
    /// one firmlink a line, its absolute folder, a tab and its relative
    /// place on the data volume. A line that doesn't read so is skipped.
    fn new(data: &std::path::Path, firmlinks: &str) -> Volumes {
        let plain = |p: &std::path::Path| {
            p.components().all(|c| {
                matches!(
                    c,
                    std::path::Component::Normal(_) | std::path::Component::RootDir
                )
            })
        };
        let firmlinks = firmlinks
            .lines()
            .filter_map(|l| {
                let (from, to) = l.split_once('\t')?;
                let (from, to) = (std::path::Path::new(from), std::path::Path::new(to));
                (from.is_absolute() && to.is_relative() && plain(from) && plain(to))
                    .then(|| (from.to_path_buf(), to.to_path_buf()))
            })
            .take(MAX_FIRMLINKS)
            .collect();
        Volumes {
            data: data.to_path_buf(),
            firmlinks,
        }
    }

    /// The spellings of the (real) folder `home` that can be worked out:
    /// itself, its path through the data volume, and its path through
    /// each firmlink above it.
    fn spellings(&self, home: &std::path::Path) -> Vec<std::path::PathBuf> {
        let mut out = vec![home.to_path_buf()];
        if let Ok(tail) = home.strip_prefix("/") {
            out.push(self.data.join(tail));
        }
        for (from, to) in &self.firmlinks {
            if let Ok(tail) = home.strip_prefix(from) {
                out.push(self.data.join(to).join(tail));
            }
        }
        out
    }
}

/// The most entries of a folder [`holds_by_entry`] looks at: past that,
/// it counts as holding home, and the folder gets no rule.
const MAX_ENTRIES: usize = 10_000;

/// Whether the real folder `dir` holds one of `above` (home and the
/// folders above it, `/` among them) as a direct entry: a link or a mount
/// that is the same file. True, too, when its entries can't all be read,
/// or there are more than [`MAX_ENTRIES`]; false for a folder not made yet.
/// Only direct entries, so it stays bounded.
fn holds_by_entry(dir: &std::path::Path, above: &[&std::path::Path]) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let id = |p: &std::path::Path| std::fs::metadata(p).ok().map(|m| (m.dev(), m.ino()));
        let above: Vec<(u64, u64)> = above.iter().filter_map(|p| id(p)).collect();
        let entries = match std::fs::read_dir(dir) {
            Ok(e) => e,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound && missing(dir) => return false,
            Err(_) => return true,
        };
        let mut n = 0;
        for e in entries {
            n += 1;
            let Ok(e) = e else { return true };
            if n > MAX_ENTRIES {
                return true;
            }
            if id(&e.path()).is_some_and(|i| above.contains(&i)) {
                return true;
            }
        }
        false
    }
    #[cfg(not(unix))]
    {
        let _ = (dir, above);
        false
    }
}

/// Whether a folder's text is absolute and plain, for a line: no empty,
/// `.` or `..` step (a trailing `/` aside), and no control or
/// [`invisible`] character, so a phone's raw `save` line can't mislead.
fn plain_folder(path: &str) -> bool {
    let dir = path.strip_suffix('/').unwrap_or(path);
    let Some(rest) = dir.strip_prefix('/') else {
        return false;
    };
    !rest.is_empty()
        && !path.chars().any(|c| c.is_control() || invisible(c))
        && rest
            .split('/')
            .all(|step| !step.is_empty() && step != "." && step != "..")
}

/// `dir` with every symlink resolved (`fs::canonicalize`): canonical
/// when it exists; else, when it isn't there at all, its nearest existing
/// parent's canonical path with the rest added. None when a step can't be
/// resolved for any other reason: a broken link (there, but leading
/// nowhere), a loop of links, a folder that can't be read, a file where a
/// folder should be.
fn real_path(dir: &std::path::Path) -> Option<std::path::PathBuf> {
    let mut rest = Vec::new();
    let mut at = dir;
    loop {
        match std::fs::canonicalize(at) {
            Ok(real) => return Some(rest.iter().rev().fold(real, |p, step| p.join(step))),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound && missing(at) => {}
            Err(_) => return None,
        }
        rest.push(at.file_name()?);
        at = at.parent()?;
    }
}

/// Whether nothing at all is at `path`, not even a broken link.
fn missing(path: &std::path::Path) -> bool {
    matches!(std::fs::symlink_metadata(path),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound)
}

/// Whether `dir` holds `home` in fact, though its path doesn't say so (a
/// firmlink, a mount, a link to a parent, another spelling): `home` is the
/// same file as `dir` followed by the tail of home's own path, for some
/// tail (`/System/Volumes/Data` + `Users/me` is `/Users/me`).
fn holds(dir: &std::path::Path, home: &std::path::Path) -> bool {
    let steps: Vec<_> = home
        .components()
        .filter(|c| matches!(c, std::path::Component::Normal(_)))
        .collect();
    (0..=steps.len()).any(|i| {
        let tail: std::path::PathBuf = steps[i..].iter().collect();
        same_file(&dir.join(tail), home)
    })
}

/// Whether two paths are the same file on disk (device and inode); false
/// when either can't be read.
fn same_file(a: &std::path::Path, b: &std::path::Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        match (std::fs::metadata(a), std::fs::metadata(b)) {
            (Ok(x), Ok(y)) => x.dev() == y.dev() && x.ino() == y.ino(),
            _ => false,
        }
    }
    #[cfg(not(unix))]
    {
        let _ = (a, b);
        false
    }
}

/// Characters that draw nothing (or reorder text) but could change what a
/// reader thinks a line says: zero-width and bidi controls, tags, etc.
pub fn invisible(c: char) -> bool {
    matches!(
        c as u32,
        0x00AD
            | 0x034F
            | 0x061C
            | 0x115F
            | 0x1160
            | 0x17B4
            | 0x17B5
            | 0x180B..=0x180F
            | 0x200B..=0x200F
            | 0x2028..=0x202F
            | 0x205F..=0x206F
            | 0x3164
            | 0xFE00..=0xFE0F
            | 0xFEFF
            | 0xFFA0
            | 0xFFF9..=0xFFFB
            | 0x1D173..=0x1D17A
            | 0xE0000..=0xE0FFF
    ) || (c.is_whitespace() && !matches!(c, ' ' | '\n'))
}

/// What "always" sends Claude Code for `request`: its own suggestions the
/// prompt shows ([`shown_suggestions`], #208), when there are any and the
/// prompt can show them all ([`MAX_SAVE_LINES`]); else nothing, and then
/// the prompt offers only a one-time yes and no, as Claude Code's own does
/// (D112, amending D108). Telchar makes no rule of its own for the call.
///
/// With no working directory, Claude Code's `/path` and relative path rules
/// are dropped ([`always_updates_in`]).
pub fn always_updates(request: &Value) -> Vec<Value> {
    always_updates_in(request, None)
}

/// [`always_updates`] for Claude Code running in `cwd`, which its `/path`
/// and relative path rules start from (D116).
pub fn always_updates_in(request: &Value, cwd: Option<&std::path::Path>) -> Vec<Value> {
    always_updates_at(request, dirs::home_dir().as_deref(), cwd)
}

/// [`always_updates_in`] with `home` as the home folder.
fn always_updates_at(
    request: &Value,
    home: Option<&std::path::Path>,
    cwd: Option<&std::path::Path>,
) -> Vec<Value> {
    let suggestions = shown_suggestions_at(
        request["permission_suggestions"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default(),
        home,
        cwd,
    );
    match saves(&suggestions).len() {
        n if n > 0 && n <= MAX_SAVE_LINES => suggestions,
        _ => Vec::new(),
    }
}

/// One line about a call, for the prompt.
pub fn title(tool: &str, input: &Value) -> String {
    // A plan to approve (D112): the plan itself, whole up to a bound,
    // for the prompt to show as markdown.
    if tool == "ExitPlanMode" {
        if let Some(plan) = input["plan"].as_str() {
            let cut: String = plan.chars().take(MAX_PLAN).collect();
            let more = if cut.len() < plan.len() { "…" } else { "" };
            return format!("{tool}: {cut}{more}");
        }
    }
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

/// The most of a plan a plan approval's title holds, in characters.
pub const MAX_PLAN: usize = 64 * 1024;

/// The request Claude Code's `can_use_tool` makes, with no working
/// directory known ([`ask_in`]).
pub fn ask_of(request: &Value) -> Ask {
    ask_in(request, None)
}

/// The request Claude Code's `can_use_tool` makes, for Claude Code running
/// in `cwd`: its updates are worked out once, here ([`always_updates_in`]).
pub fn ask_in(request: &Value, cwd: Option<&std::path::Path>) -> Ask {
    ask_at(request, dirs::home_dir().as_deref(), cwd)
}

/// [`ask_in`] with `home` as the home folder.
fn ask_at(request: &Value, home: Option<&std::path::Path>, cwd: Option<&std::path::Path>) -> Ask {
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
    let updates = always_updates_at(request, home, cwd);
    Ask {
        title: title(&tool, &input),
        save: saves(&updates),
        updates,
        tool,
        input,
        reason,
        by: By::Turn,
    }
}

/// The reply to the prompt `ask` showed for `request`, answered `answer`:
/// [`reply_with`] its own [`Ask::updates`], so the answer sends exactly
/// what the prompt showed (#228), never updates worked out again. A
/// refusal of any prompt but the turn on screen's never interrupts (D109):
/// a background agent, or a turn Claude Code started by itself, is told no
/// and goes on, rather than risking the turn or the other agents it runs
/// beside.
pub fn reply_to(ask: &Ask, request: &Value, answer: &Answer) -> Value {
    let mut r = reply_with(request, answer, &ask.updates);
    if !ask.by.ours() && r["interrupt"] == true {
        r["interrupt"] = json!(false);
    }
    r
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
/// suggestions the prompt shows, or none) as rules for
/// "always" (where they say) or, for this session only, for "for this
/// session"; or deny, stopping the turn unless the user said why.
///
/// This works the updates out now, reading the disk; a prompt already
/// shown is answered with [`reply_to`], which sends the ones it showed.
pub fn reply(request: &Value, answer: &Answer) -> Value {
    reply_with(request, answer, &always_updates(request))
}

/// [`reply`] sending `updates` ([`always_updates`] as the prompt showed
/// them) for "always", or for this session for "for this session".
pub fn reply_with(request: &Value, answer: &Answer, updates: &[Value]) -> Value {
    let input = request["input"].clone();
    let suggestions = updates.to_vec();
    let id = request["tool_use_id"].clone();
    let mut r = match answer {
        Answer::Once(_) => json!({
            "behavior": "allow",
            "updatedInput": input,
            "decisionClassification": "user_temporary",
        }),
        Answer::Session(_) => {
            let updates: Vec<Value> = suggestions
                .into_iter()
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
        Answer::Always(_) => {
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
        Answer::Nobody => return refusal(request, NOBODY_NOW, false),
        // No person saw it (#301, #359): never a rule with no limit.
        Answer::Unseen(a) => return reply_with(request, a, &without_unlimited(updates)),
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
            vec!["in this project: allow Bash(npm test:*)"],
            "a mode change is never shown, so never sent (#208)"
        );
        assert_eq!(a.reason.as_deref(), Some("ask rule"));
    }

    #[test]
    fn each_answer_maps_to_claude_codes_reply() {
        let r = reply(&request(), &Answer::Once(None));
        assert_eq!(r["behavior"], "allow");
        assert_eq!(r["updatedInput"], json!({"command": "npm test"}));
        assert!(r.get("updatedPermissions").is_none());
        assert_eq!(r["toolUseID"], "toolu_1");

        let r = reply(&request(), &Answer::Session(None));
        assert_eq!(r["behavior"], "allow");
        let up = r["updatedPermissions"].as_array().unwrap();
        assert_eq!(up.len(), 1, "a mode change is never sent (#208)");
        assert_eq!(up[0]["destination"], "session");
        assert_eq!(up[0]["rules"][0]["ruleContent"], "npm test:*");

        let r = reply(&request(), &Answer::Always(None));
        let up = r["updatedPermissions"].as_array().unwrap();
        assert_eq!(up.len(), 1, "a mode change is never sent (#208)");
        assert_eq!(up[0]["destination"], "localSettings");

        let r = reply(&request(), &Answer::Deny(None));
        assert_eq!(r["behavior"], "deny");
        assert_eq!(r["message"], DECLINED);
        assert_eq!(r["interrupt"], true);

        let r = reply(&request(), &Answer::Deny(Some("use yarn".into())));
        assert_eq!(r["interrupt"], false);
        assert!(r["message"].as_str().unwrap().ends_with("use yarn"));
    }

    /// Only someone who can answer "always" sees "always"'s lines; for
    /// "for this session" each rule is for the session, and a mode change,
    /// never made for the session, isn't shown.
    #[test]
    fn lines_for_the_session_say_so() {
        let lines = ask_of(&request()).save;
        assert_eq!(
            for_session(&lines),
            vec!["for this session: allow Bash(npm test:*)"]
        );
        assert_eq!(
            for_session(&["in every folder: allow mcp__a__b".to_string()]),
            vec!["for this session: allow mcp__a__b"]
        );
        assert!(for_session(&[]).is_empty());
        // An older Telchar's bus ask may carry a mode change it never
        // made for the session.
        assert_eq!(
            for_session(&[
                "for this session: switch to acceptEdits mode".to_string(),
                "in this project: add folder /x".to_string()
            ]),
            vec!["for this session: add folder /x"]
        );
    }

    /// More suggestions than a prompt shows: no "always" at all, so a rule
    /// is never saved out of sight.
    #[test]
    fn too_many_suggestions_offer_no_always() {
        let rules: Vec<Value> = (0..=MAX_SAVE_LINES)
            .map(|i| json!({"toolName": "Bash", "ruleContent": format!("make t{i}")}))
            .collect();
        let mut req = request();
        req["permission_suggestions"] = json!([{"type": "addRules", "rules": rules,
            "behavior": "allow", "destination": "localSettings"}]);
        assert!(ask_of(&req).save.is_empty());
        assert!(reply(&req, &Answer::Always(None))
            .get("updatedPermissions")
            .is_none());
        req["permission_suggestions"][0]["rules"]
            .as_array_mut()
            .unwrap()
            .pop();
        assert_eq!(ask_of(&req).save.len(), MAX_SAVE_LINES);
    }

    /// D112 amends D108: with no suggestion from Claude Code, nothing is
    /// saved and nothing offered but a one-time yes: the prompt has no
    /// `save` lines, and no answer sends `updatedPermissions`, for an MCP
    /// tool, a command, a file and a search alike.
    #[test]
    fn without_suggestions_nothing_is_saved_or_offered() {
        for req in [
            json!({"tool_name": "mcp__plugin_tailbus_tailbus__msg_send",
                "input": {"to": "a", "text": "hi"}, "tool_use_id": "toolu_9"}),
            json!({"tool_name": "Bash", "input": {"command": "make check"},
                "permission_suggestions": []}),
            json!({"tool_name": "Write", "input": {"file_path": "/w/notes.md"}}),
            json!({"tool_name": "Grep", "input": {"pattern": "x", "path": "/w"}}),
            json!({"tool_name": "WebFetch", "input": {"url": "https://example.com/a"}}),
        ] {
            let a = ask_of(&req);
            assert!(a.save.is_empty(), "{req}: {:?}", a.save);
            assert!(a.updates.is_empty(), "{req}");
            for answer in [
                Answer::Once(None),
                Answer::Session(None),
                Answer::Always(None),
                Answer::Always(Some("fine".into())),
            ] {
                let r = reply_to(&a, &req, &answer);
                assert_eq!(r["behavior"], "allow", "{req}");
                assert!(r.get("updatedPermissions").is_none(), "{req} {answer:?}");
                assert!(!r.to_string().contains("userSettings"), "{req}");
            }
        }
    }

    /// A suggestion Claude Code made that the prompt shows is kept exactly;
    /// one that it doesn't (a mode change, a deny rule, an unknown kind) is
    /// never sent, and counts as none.
    #[test]
    fn claude_codes_own_suggestions_win() {
        let mut req = request();
        let r = reply(&req, &Answer::Always(None));
        assert_eq!(
            r["updatedPermissions"],
            json!([req["permission_suggestions"][0]])
        );
        req["permission_suggestions"] = json!([
            {"type": "addRules", "rules": [{"toolName": "Bash", "ruleContent": "npm *"}],
             "behavior": "deny", "destination": "localSettings"},
            {"type": "somethingNew"},
        ]);
        // Nothing shown: nothing sent, and no rule of Telchar's (D112).
        let r = reply(&req, &Answer::Always(None));
        assert!(r.get("updatedPermissions").is_none(), "{r}");
        req["permission_suggestions"] = json!([{"type": "addDirectories",
            "directories": ["/x"], "destination": "session"}]);
        assert_eq!(ask_of(&req).save, vec!["for this session: add folder /x"]);
        assert_eq!(
            reply(&req, &Answer::Always(None))["updatedPermissions"],
            req["permission_suggestions"]
        );
    }

    const HOME: &str = "/Users/me";

    fn shown_here(suggestions: Value) -> Vec<Value> {
        shown_suggestions_at(
            suggestions.as_array().unwrap(),
            Some(std::path::Path::new(HOME)),
            None,
        )
    }

    /// #208: each kind Claude Code suggests is either shown and sent as
    /// shown, or dropped and never sent.
    #[test]
    fn each_kind_is_shown_and_sent_or_dropped() {
        // addRules allow: shown as "allow …", sent.
        let allow = json!({"type": "addRules", "behavior": "allow", "destination": "localSettings",
            "rules": [{"toolName": "Bash", "ruleContent": "npm test:*"}, {"toolName": "WebSearch"}]});
        assert_eq!(shown_here(json!([allow.clone()])), vec![allow.clone()]);
        assert_eq!(
            saves(std::slice::from_ref(&allow)),
            vec![
                "in this project: allow Bash(npm test:*)",
                "in this project: allow WebSearch"
            ]
        );
        // addDirectories: shown as "add folder …", sent.
        // A trailing `/` is left off: the line names the folder itself.
        let dirs = json!({"type": "addDirectories", "directories": ["/w/lib", "/w/data/"],
            "destination": "session"});
        let sent = json!({"type": "addDirectories", "directories": ["/w/lib", "/w/data"],
            "destination": "session"});
        assert_eq!(shown_here(json!([dirs.clone()])), vec![sent.clone()]);
        assert_eq!(
            saves(&[sent]),
            vec![
                "for this session: add folder /w/lib",
                "for this session: add folder /w/data"
            ]
        );
        // Dropped, whatever they hold: a mode change (bypassPermissions or
        // any other), rules taken away or replaced (allow or deny), a deny
        // or ask rule, and a kind Claude Code adds later.
        for dropped in [
            json!({"type": "setMode", "mode": "bypassPermissions", "destination": "session"}),
            json!({"type": "setMode", "mode": "acceptEdits", "destination": "localSettings"}),
            json!({"type": "removeRules", "behavior": "deny", "destination": "userSettings",
                "rules": [{"toolName": "Bash", "ruleContent": "rm:*"}]}),
            json!({"type": "removeRules", "behavior": "allow", "destination": "localSettings",
                "rules": [{"toolName": "Bash"}]}),
            json!({"type": "replaceRules", "behavior": "allow", "destination": "userSettings",
                "rules": [{"toolName": "Bash", "ruleContent": "npm test:*"}]}),
            json!({"type": "replaceRules", "behavior": "deny", "destination": "userSettings",
                "rules": []}),
            json!({"type": "addRules", "behavior": "deny", "destination": "localSettings",
                "rules": [{"toolName": "Bash", "ruleContent": "npm *"}]}),
            json!({"type": "addRules", "behavior": "ask", "destination": "localSettings",
                "rules": [{"toolName": "Read"}]}),
            json!({"type": "grantEverything", "destination": "userSettings",
                "rules": [{"toolName": "Bash"}], "behavior": "allow"}),
            json!({"destination": "userSettings", "rules": [{"toolName": "Bash"}],
                "behavior": "allow"}),
            json!("addRules"),
            json!(null),
        ] {
            assert!(shown_here(json!([dropped.clone()])).is_empty(), "{dropped}");
            assert!(
                saves(std::slice::from_ref(&dropped)).is_empty(),
                "{dropped}"
            );
            // As Claude Code's only suggestion: nothing is shown, so
            // nothing is offered or sent (D112).
            let req = json!({"tool_name": "Bash", "input": {"command": "make check"},
                "permission_suggestions": [dropped.clone()]});
            assert!(
                reply(&req, &Answer::Always(None))
                    .get("updatedPermissions")
                    .is_none(),
                "{dropped}"
            );
            assert!(ask_of(&req).save.is_empty(), "{dropped}");
        }
    }

    /// #208: a suggestion of a shown kind is cut to what the prompt can
    /// show: an unknown destination, a rule with no tool or with content
    /// that isn't text, a folder that isn't absolute and plain, or `/`,
    /// the home folder or above it, are never sent; fields the prompt
    /// doesn't show are left off.
    #[test]
    fn shown_kinds_are_cut_to_what_is_shown() {
        for at in ["", "managedSettings", "flagSettings", "policySettings"] {
            let s = json!([{"type": "addRules", "behavior": "allow", "destination": at,
                "rules": [{"toolName": "Bash"}]}]);
            assert!(shown_here(s).is_empty(), "{at}");
        }
        assert!(shown_here(
            json!([{"type": "addRules", "behavior": "allow", "rules": [{"toolName": "Bash"}]}])
        )
        .is_empty());
        for at in DESTINATIONS {
            let s = json!([{"type": "addRules", "behavior": "allow", "destination": at,
                "rules": [{"toolName": "Bash"}]}]);
            assert_eq!(shown_here(s.clone()), s.as_array().unwrap().clone(), "{at}");
        }
        let s = json!([{"type": "addRules", "behavior": "allow", "destination": "localSettings",
            "extra": {"anything": true},
            "rules": [{"toolName": ""}, {"ruleContent": "x"}, {"toolName": "Bash", "ruleContent": 7},
                {"toolName": "Bash", "ruleContent": ""}, {"toolName": "Read", "ruleContent": "//a",
                 "other": 1}]}]);
        assert_eq!(
            shown_here(s),
            vec![
                json!({"type": "addRules", "behavior": "allow", "destination": "localSettings",
                "rules": [{"toolName": "Bash"}, {"toolName": "Read", "ruleContent": "//a"}]})
            ]
        );
        assert!(shown_here(json!([{"type": "addRules", "behavior": "allow",
            "destination": "localSettings", "rules": [{"toolName": ""}]}]))
        .is_empty());
        let s = json!([{"type": "addDirectories", "destination": "localSettings", "directories": [
            "/", "//", HOME, "/Users", "/Users/me/", "lib", "~/lib", "/a/../b", "/a/./b", "/a//b",
            "/a\nb", "/a\u{1b}[2Jb", "/a\u{202e}b", "/a\u{200b}b", "/a\u{feff}b", "/a\u{a0}b", "", 7, null, "/Users/me/src", "/Users/meow"]}]);
        assert_eq!(
            shown_here(s),
            vec![
                json!({"type": "addDirectories", "destination": "localSettings",
                "directories": ["/Users/me/src", "/Users/meow"]})
            ]
        );
        assert!(shown_here(json!([{"type": "addDirectories",
            "destination": "localSettings", "directories": ["/"]}]))
        .is_empty());
    }

    /// #208: a folder is checked as it really is on disk, with a fake
    /// home under a temp folder, never the real one. A link to the home
    /// folder or to a folder above it is dropped; a link to a folder
    /// inside home is shown and sent as the folder it points to; a folder
    /// not made yet under a link is shown where it would really be.
    #[cfg(unix)]
    #[test]
    fn a_folder_is_checked_as_it_really_is() {
        use std::os::unix::fs::symlink;
        let tmp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(tmp.path()).unwrap();
        let home = root.join("Home");
        std::fs::create_dir_all(home.join("src")).unwrap();
        symlink(&home, root.join("to-home")).unwrap();
        symlink(&root, root.join("to-parent")).unwrap();
        symlink(home.join("src"), root.join("to-src")).unwrap();
        symlink("/", root.join("to-root")).unwrap();
        let at = |p: std::path::PathBuf| p.to_str().unwrap().to_string();
        let shown = |d: String| shown_folder(&d, Some(&home));
        // Home, above it, and `/`, by any link.
        for d in [
            "to-home",
            "to-parent",
            "to-root",
            "to-parent/Home",
            "to-home/",
        ] {
            assert_eq!(shown(at(root.join(d))), None, "{d}");
        }
        assert_eq!(shown(at(home.clone())), None);
        assert_eq!(shown(at(root.clone())), None);
        // A link inside home: the real folder, never the link's text.
        assert_eq!(shown(at(root.join("to-src"))), Some(at(home.join("src"))));
        assert_eq!(
            shown(at(root.join("to-home/src"))),
            Some(at(home.join("src")))
        );
        // Not made yet: its nearest existing parent's real path, then the
        // rest; still never home or above.
        assert_eq!(
            shown(at(root.join("to-home/new/deeper"))),
            Some(at(home.join("new/deeper")))
        );
        assert_eq!(
            shown(at(root.join("elsewhere"))),
            Some(at(root.join("elsewhere")))
        );
        // Home itself given through a link is resolved too.
        assert_eq!(
            shown_folder(&at(home.join("src")), Some(&root.join("to-home"))),
            Some(at(home.join("src")))
        );
        assert_eq!(
            shown_folder(&at(root.clone()), Some(&root.join("to-home"))),
            None
        );
        // A folder that holds home in fact though its path doesn't say so
        // (a firmlink, a mount): home is that folder plus home's own tail.
        let data = root.join("Data");
        std::fs::create_dir(&data).unwrap();
        let tail = home.strip_prefix("/").unwrap().parent().unwrap();
        std::fs::create_dir_all(data.join(tail)).unwrap();
        symlink(&home, data.join(tail).join("Home")).unwrap();
        assert!(holds(&data, &home));
        assert_eq!(shown(at(data.clone())), None);
        assert!(!holds(&home.join("src"), &home));
        assert!(holds(std::path::Path::new("/"), &home));
    }

    /// #208: another spelling of home, by case or by Unicode form, is home
    /// on a filesystem that ignores them (APFS, by default). Where the
    /// temp folder's filesystem tells them apart they are other folders,
    /// and that is checked instead.
    #[cfg(unix)]
    #[test]
    fn another_spelling_of_home_is_home_where_the_filesystem_says_so() {
        let tmp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(tmp.path()).unwrap();
        let nfc = "Caf\u{e9}";
        let nfd = "Cafe\u{301}";
        let home = root.join(nfc);
        std::fs::create_dir(&home).unwrap();
        for other in ["caf\u{e9}", "CAF\u{c9}", nfd] {
            let d = root.join(other);
            let same = same_file(&d, &home);
            let text = d.to_str().unwrap().to_string();
            assert_eq!(
                shown_folder(&text, Some(&home)).is_none(),
                same,
                "{other:?}: the same folder as home: {same}"
            );
            if !same {
                assert_eq!(shown_folder(&text, Some(&home)), Some(text));
            }
        }
        // A folder inside home given by another spelling is shown as its
        // real path where the filesystem resolves the spelling.
        std::fs::create_dir(home.join("src")).unwrap();
        let other = root.join("CAF\u{c9}").join("src");
        if same_file(&other, &home.join("src")) {
            let real = std::fs::canonicalize(&other).unwrap();
            assert_eq!(
                shown_folder(other.to_str().unwrap(), Some(&home)),
                Some(real.to_str().unwrap().to_string())
            );
        }
    }

    /// #228: the answer sends the updates the prompt showed, worked out
    /// once when it was made. A link re-pointed while the prompt is open
    /// (to another folder, here standing in for `~/.ssh`) changes nothing
    /// the answer sends for Claude Code's suggested folders; only a fresh
    /// [`reply`] would see it.
    #[cfg(unix)]
    #[test]
    fn a_link_re_pointed_while_the_prompt_is_open_changes_nothing_sent() {
        use std::os::unix::fs::symlink;
        let tmp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(tmp.path()).unwrap();
        let (seen, secret) = (root.join("seen"), root.join("secret"));
        std::fs::create_dir(&seen).unwrap();
        std::fs::create_dir(&secret).unwrap();
        let link = root.join("link");
        let at = |p: &std::path::Path| p.to_str().unwrap().to_string();
        let suggested = json!({"tool_name": "Bash", "tool_use_id": "toolu_d",
            "input": {"command": "ls"}, "permission_suggestions": [
                {"type": "addDirectories", "directories": [at(&link)],
                 "destination": "localSettings"}]});
        for req in [suggested] {
            std::fs::remove_file(&link).ok();
            symlink(&seen, &link).unwrap();
            let ask = ask_of(&req);
            assert_eq!(ask.save.len(), 1, "{req}");
            assert!(ask.save[0].contains(&at(&seen)), "{:?}", ask.save);
            // Re-pointed while the prompt is open.
            std::fs::remove_file(&link).unwrap();
            symlink(&secret, &link).unwrap();
            for answer in [Answer::Always(None), Answer::Session(None)] {
                let r = reply_to(&ask, &req, &answer);
                let sent = r["updatedPermissions"].as_array().unwrap();
                let lines = saves(sent);
                if answer == Answer::Always(None) {
                    assert_eq!(lines, ask.save);
                } else {
                    assert_eq!(lines, for_session(&ask.save));
                }
                assert!(!r.to_string().contains("secret"), "{r}");
            }
            // What a reply worked out afresh would have sent instead.
            assert!(reply(&req, &Answer::Always(None))
                .to_string()
                .contains("secret"));
        }
    }

    /// #226 review: a folder above home through another spelling of it
    /// gets no rule. A fake firmlink layout under temp: a data volume
    /// (`System/Volumes/Data`) holding home's copy, and the folders above
    /// it, which hold home only through the data volume's spelling.
    #[cfg(unix)]
    #[test]
    fn a_folder_above_home_through_the_data_volume_gets_no_rule() {
        let tmp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(tmp.path()).unwrap();
        let home = root.join("Users/me");
        std::fs::create_dir_all(home.join("src")).unwrap();
        let system = root.join("System");
        let data = system.join("Volumes/Data");
        let at = |p: &std::path::Path| p.to_str().unwrap().to_string();
        let firmlinks = format!(
            "{}\tUsers\nrelative\tx\n{}\t../up\n/no-tab\n",
            at(&root.join("Users")),
            at(&root.join("Applications"))
        );
        let with = Volumes::new(&data, &firmlinks);
        assert_eq!(with.firmlinks, vec![(root.join("Users"), "Users".into())]);
        let without = Volumes::new(&data, "");
        // Through the firmlink: Data/Users/me, made as a folder here.
        std::fs::create_dir_all(data.join("Users/me")).unwrap();
        std::fs::create_dir_all(data.join("Users/other")).unwrap();
        std::fs::create_dir_all(system.join("Library")).unwrap();
        let real = |d: &std::path::Path, v: &Volumes| real_folder_in(d, Some(&home), v);
        for d in [
            system.clone(),
            system.join("Volumes"),
            data.clone(),
            data.join("Users"),
            data.join("Users/me"),
        ] {
            assert_eq!(real(&d, &with), None, "{d:?}");
        }
        assert_eq!(
            real(&data.join("Users/other"), &with),
            Some(at(&data.join("Users/other")))
        );
        assert_eq!(
            real(&system.join("Library"), &with),
            Some(at(&system.join("Library")))
        );
        assert_eq!(real(&home.join("src"), &with), Some(at(&home.join("src"))));
        // With no firmlink list, the data volume's spelling of home's
        // whole path still puts the folders above that copy above home.
        let copy = data.join(home.strip_prefix("/").unwrap());
        std::fs::create_dir_all(&copy).unwrap();
        for d in [system.clone(), system.join("Volumes"), data.clone()] {
            assert_eq!(real(&d, &without), None, "{d:?}");
        }
        assert_eq!(real(&copy, &without), None);
        // `/Volumes`, whatever is in it.
        assert_eq!(
            real_folder_in(std::path::Path::new("/Volumes"), Some(&home), &without),
            None
        );
        assert_eq!(
            real_folder_in(std::path::Path::new("/Volumes/"), None, &without),
            None
        );
    }

    /// #226 review: a folder whose own entry is `/`, home or a folder
    /// above it (a link here, a bind mount on Linux) holds home and gets no
    /// rule; an entry inside home doesn't count. Only direct entries are
    /// read, so a link one level further down isn't seen.
    #[cfg(unix)]
    #[test]
    fn a_folder_with_an_entry_that_is_home_or_above_gets_no_rule() {
        use std::os::unix::fs::symlink;
        let tmp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(tmp.path()).unwrap();
        let home = root.join("Home");
        std::fs::create_dir_all(home.join("src")).unwrap();
        let at = |p: &std::path::Path| p.to_str().unwrap().to_string();
        for (name, to) in [
            ("root", std::path::PathBuf::from("/")),
            ("home", home.clone()),
            ("above", root.clone()),
        ] {
            let box_ = root.join(format!("box-{name}"));
            std::fs::create_dir(&box_).unwrap();
            symlink(&to, box_.join("entry")).unwrap();
            assert_eq!(shown_folder(&at(&box_), Some(&home)), None, "{name}");
        }
        let fine = root.join("box-src");
        std::fs::create_dir(&fine).unwrap();
        symlink(home.join("src"), fine.join("entry")).unwrap();
        std::fs::write(fine.join("file"), "x").unwrap();
        assert_eq!(shown_folder(&at(&fine), Some(&home)), Some(at(&fine)));
        let deep = root.join("deep");
        std::fs::create_dir_all(deep.join("one")).unwrap();
        symlink("/", deep.join("one/entry")).unwrap();
        assert_eq!(shown_folder(&at(&deep), Some(&home)), Some(at(&deep)));
    }

    /// #226 review: a folder whose real path can't be told gets no rule
    /// and no `add folder` line: a broken link, a loop of links, a folder
    /// that can't be read (where the filesystem enforces that), a file
    /// where a folder should be. A folder that isn't there at all still
    /// gets one, where it would be.
    #[cfg(unix)]
    #[test]
    fn a_folder_that_cannot_be_resolved_gets_no_rule() {
        use std::os::unix::fs::{symlink, PermissionsExt};
        let tmp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(tmp.path()).unwrap();
        let home = root.join("Home");
        std::fs::create_dir(&home).unwrap();
        symlink(root.join("nowhere"), root.join("broken")).unwrap();
        symlink(root.join("loop-b"), root.join("loop-a")).unwrap();
        symlink(root.join("loop-a"), root.join("loop-b")).unwrap();
        std::fs::write(root.join("file"), "x").unwrap();
        let at = |p: std::path::PathBuf| p.to_str().unwrap().to_string();
        let no_rule = |d: &str| {
            let d = at(root.join(d));
            assert_eq!(shown_folder(&d, Some(&home)), None, "{d}");
        };
        let none = |d: &str| {
            let p = root.join(d);
            assert_eq!(real_path(&p), None, "{d}");
            no_rule(d);
        };
        for d in ["broken", "broken/new", "loop-a", "loop-a/x", "file/x"] {
            none(d);
        }
        assert_eq!(
            shown_folder(&at(root.join("new/deeper")), Some(&home)),
            Some(at(root.join("new/deeper")))
        );
        // A folder that can't be searched, or can't be listed.
        let locked = root.join("locked");
        std::fs::create_dir_all(locked.join("inner")).unwrap();
        let unlisted = root.join("unlisted");
        std::fs::create_dir(&unlisted).unwrap();
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
        std::fs::set_permissions(&unlisted, std::fs::Permissions::from_mode(0o300)).unwrap();
        let enforced = std::fs::read_dir(&locked).is_err();
        if enforced {
            none("locked/inner");
            none("locked/inner/new");
            // Its path resolves, but its entries can't be checked.
            assert!(std::fs::read_dir(&unlisted).is_err());
            no_rule("unlisted");
        }
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::set_permissions(&unlisted, std::fs::Permissions::from_mode(0o700)).unwrap();
    }

    /// #226 review: a real path with an invisible character gets no rule,
    /// though the link that leads there is plain.
    #[cfg(unix)]
    #[test]
    fn a_real_folder_with_an_invisible_character_gets_no_rule() {
        use std::os::unix::fs::symlink;
        let tmp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(tmp.path()).unwrap();
        let home = root.join("Home");
        std::fs::create_dir(&home).unwrap();
        for (i, odd) in ["a\u{200b}b", "a\u{202e}b", "a\u{feff}b", "a\u{a0}b"]
            .into_iter()
            .enumerate()
        {
            let real = root.join(odd);
            std::fs::create_dir(&real).unwrap();
            let link = root.join(format!("plain-{i}"));
            symlink(&real, &link).unwrap();
            let link = link.to_str().unwrap();
            assert_eq!(shown_folder(link, Some(&home)), None, "{odd:?}");
        }
    }

    /// #208: mixed suggestions. The prompt's lines and the reply match
    /// exactly, for "always" and "for this session"; the kinds the prompt
    /// doesn't show are never sent and never count against the lines that
    /// fit.
    #[test]
    fn mixed_suggestions_send_exactly_what_is_shown() {
        let req = json!({"tool_name": "Bash", "input": {"command": "npm test"},
            "tool_use_id": "toolu_m", "permission_suggestions": [
            {"type": "setMode", "mode": "bypassPermissions", "destination": "session"},
            {"type": "addRules", "behavior": "allow", "destination": "localSettings",
             "rules": [{"toolName": "Bash", "ruleContent": "npm test:*"}]},
            {"type": "removeRules", "behavior": "deny", "destination": "userSettings",
             "rules": [{"toolName": "Bash", "ruleContent": "rm:*"}]},
            {"type": "replaceRules", "behavior": "allow", "destination": "userSettings",
             "rules": [{"toolName": "Bash"}]},
            {"type": "addRules", "behavior": "deny", "destination": "localSettings",
             "rules": [{"toolName": "Bash", "ruleContent": "curl:*"}]},
            {"type": "somethingNew", "destination": "userSettings"},
            {"type": "addDirectories", "directories": ["/w/lib", "/"],
             "destination": "localSettings"},
            {"type": "addRules", "behavior": "allow", "destination": "userSettings",
             "rules": [{"toolName": "WebSearch"}, {"toolName": "Read", "ruleContent": "//w/**"}]},
        ]});
        let lines = vec![
            "in this project: allow Bash(npm test:*)",
            "in this project: add folder /w/lib",
            "in every folder: allow WebSearch",
            "in every folder: allow Read(//w/**), everything in the folder /w",
        ];
        assert_eq!(ask_of(&req).save, lines);
        let always = reply(&req, &Answer::Always(None));
        assert_eq!(
            always["updatedPermissions"],
            json!([
                {"type": "addRules", "behavior": "allow", "destination": "localSettings",
                 "rules": [{"toolName": "Bash", "ruleContent": "npm test:*"}]},
                {"type": "addDirectories", "directories": ["/w/lib"],
                 "destination": "localSettings"},
                {"type": "addRules", "behavior": "allow", "destination": "userSettings",
                 "rules": [{"toolName": "WebSearch"}, {"toolName": "Read", "ruleContent": "//w/**"}]},
            ])
        );
        let sent = always["updatedPermissions"].as_array().unwrap();
        assert_eq!(saves(sent), lines);
        let session = reply(&req, &Answer::Session(None));
        let sent = session["updatedPermissions"].as_array().unwrap();
        assert!(sent.iter().all(|s| s["destination"] == "session"));
        assert_eq!(saves(sent), for_session(&ask_of(&req).save));
        assert_eq!(
            for_session(&ask_of(&req).save),
            vec![
                "for this session: allow Bash(npm test:*)",
                "for this session: add folder /w/lib",
                "for this session: allow WebSearch",
                "for this session: allow Read(//w/**), everything in the folder /w",
            ]
        );
    }

    /// Bounded property (#208): whatever mix of kinds Claude Code
    /// suggests, in any order, "always" sends only shown kinds, and what it
    /// sends reads back as exactly the prompt's lines; "for this session"
    /// as exactly the lines for this session; past the lines that fit,
    /// nothing at all.
    #[test]
    fn whatever_the_mix_the_reply_is_what_is_shown() {
        let kinds = [
            json!({"type": "addRules", "behavior": "allow", "destination": "localSettings",
                "rules": [{"toolName": "Bash", "ruleContent": "npm test:*"}]}),
            json!({"type": "addDirectories", "directories": ["/w/lib"], "destination": "session"}),
            json!({"type": "setMode", "mode": "bypassPermissions", "destination": "session"}),
            json!({"type": "removeRules", "behavior": "deny", "destination": "userSettings",
                "rules": [{"toolName": "Bash"}]}),
            json!({"type": "replaceRules", "behavior": "allow", "destination": "userSettings",
                "rules": [{"toolName": "Edit"}]}),
            json!({"type": "addRules", "behavior": "deny", "destination": "localSettings",
                "rules": [{"toolName": "Bash", "ruleContent": "rm:*"}]}),
            json!({"type": "future", "destination": "userSettings"}),
            json!({"type": "addRules", "behavior": "allow", "destination": "userSettings",
                "rules": [{"toolName": "WebSearch"}, {"toolName": "Agent"}, {"toolName": "TodoWrite"}]}),
        ];
        for mask in 0u32..(1 << kinds.len()) {
            for reversed in [false, true] {
                let mut mix: Vec<Value> = (0..kinds.len())
                    .filter(|i| mask & (1 << i) != 0)
                    .map(|i| kinds[i].clone())
                    .collect();
                if reversed {
                    mix.reverse();
                }
                // A command with a `*` gets no rule of Telchar's: only
                // Claude Code's suggestions can be saved.
                let req = json!({"tool_name": "Bash", "input": {"command": "ls *"},
                    "permission_suggestions": mix});
                let lines = ask_of(&req).save;
                assert!(lines.len() <= MAX_SAVE_LINES, "{mask}");
                let always = reply(&req, &Answer::Always(None));
                let sent = always["updatedPermissions"]
                    .as_array()
                    .cloned()
                    .unwrap_or_default();
                assert!(
                    sent.iter()
                        .all(|s| (s["type"] == "addRules" && s["behavior"] == "allow")
                            || s["type"] == "addDirectories"),
                    "{mask}: {sent:?}"
                );
                assert_eq!(saves(&sent), lines, "{mask}");
                let session = reply(&req, &Answer::Session(None));
                let sent = session["updatedPermissions"]
                    .as_array()
                    .cloned()
                    .unwrap_or_default();
                assert_eq!(saves(&sent), for_session(&lines), "{mask}");
                let shown_count = [0, 1, 7]
                    .iter()
                    .filter(|i| mask & (1 << *i) != 0)
                    .map(|i| [1, 1, 0, 0, 0, 0, 0, 3][*i])
                    .sum::<usize>();
                if shown_count > MAX_SAVE_LINES {
                    assert!(lines.is_empty(), "{mask}");
                } else {
                    assert_eq!(lines.len(), shown_count, "{mask}");
                }
            }
        }
    }

    /// Nothing to save (no suggestion, no rule to make): "for this session"
    /// and "always" allow only this call.
    #[test]
    fn session_and_always_with_nothing_to_save_allow_only_this_call() {
        let req = json!({"tool_name": "Edit", "input": {"file_path": "rel/a"}});
        assert!(ask_of(&req).save.is_empty());
        for a in [Answer::Session(None), Answer::Always(None)] {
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
        // D112: a plan's title is the plan, not its JSON, bounded.
        assert_eq!(
            title("ExitPlanMode", &json!({"plan": "# Plan\n\n- one"})),
            "ExitPlanMode: # Plan\n\n- one"
        );
        let big = "é".repeat(MAX_PLAN + 10);
        let t = title("ExitPlanMode", &json!({"plan": big}));
        assert_eq!(t.chars().count(), "ExitPlanMode: ".len() + MAX_PLAN + 1);
        assert!(t.ends_with('…'));
        let exact = "y".repeat(MAX_PLAN);
        assert!(!title("ExitPlanMode", &json!({"plan": exact})).ends_with('…'));
        assert_eq!(
            title("ExitPlanMode", &json!({"plan": 3})),
            "ExitPlanMode: {\"plan\":3}"
        );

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

    /// D109: nobody to answer now refuses with the advice and without
    /// interrupting, so the background agent goes on.
    #[test]
    fn nobody_now_refuses_without_interrupting() {
        let req = json!({"tool_name": "Bash", "tool_use_id": "t1", "input": {"command": "ls"}});
        let r = reply(&req, &Answer::Nobody);
        assert_eq!(r["behavior"], "deny");
        assert_eq!(r["interrupt"], false);
        assert_eq!(r["message"], NOBODY_NOW);
        assert_eq!(r["toolUseID"], "t1");
        assert!(NOBODY_NOW.starts_with("Nobody can approve this now"));
        assert!(NOBODY_NOW.contains("Don't retry it"));
        assert!(NOBODY_NOW_QUESTION.starts_with("Nobody can answer this now"));
        // A person's refusal without a reason still stops the turn on
        // screen, but never anyone else (D109).
        assert_eq!(reply(&req, &Answer::Deny(None))["interrupt"], true);
        let by_ = |by: &By| Ask {
            by: by.clone(),
            ..ask_of(&req)
        };
        assert_eq!(
            reply_to(&by_(&By::Turn), &req, &Answer::Deny(None))["interrupt"],
            true
        );
        for by in [By::Agent("a".into()), By::Own, By::Other] {
            let ask = by_(&by);
            let r = reply_to(&ask, &req, &Answer::Deny(None));
            assert_eq!(r["behavior"], "deny");
            assert_eq!(r["interrupt"], false, "{by:?}");
            let r = reply_to(&ask, &req, &Answer::Deny(Some("no".into())));
            assert_eq!(r["interrupt"], false, "{by:?}");
            assert_eq!(
                reply_to(&ask, &req, &Answer::Once(None))["behavior"],
                "allow"
            );
        }
        assert_eq!(By::Own.heading().as_deref(), Some(OWN_TURN_HEADING));
        assert_eq!(By::Turn.heading(), None);
        assert_eq!(By::Other.heading(), None);
    }

    /// The heading names the agent on one short line, so a description
    /// can't forge a second line or end the quote.
    #[test]
    fn the_background_heading_is_one_short_line() {
        assert_eq!(
            background_heading("Review the parser"),
            "Background agent \"Review the parser\" asks: "
        );
        let h = background_heading("x\" asks: Bash: rm -rf /\nClaude Code asks: ok");
        assert_eq!(h.matches('"').count(), 2, "{h}");
        assert!(!h.contains('\n'), "{h}");
        let long = background_heading(&"y".repeat(500));
        assert!(long.chars().count() < 90, "{long}");
        assert_eq!(
            background_heading(" \t "),
            "Background agent \"unnamed\" asks: "
        );
    }

    struct Answers(Option<Vec<Vec<String>>>);
    impl Relay for Answers {
        fn permission(&self, _: &Ask) -> Answer {
            Answer::Once(None)
        }
        fn question(&self, _: &[Question]) -> Option<Vec<Vec<String>>> {
            self.0.clone()
        }
    }

    #[test]
    fn questions_for_falls_back_to_question() {
        let a = vec![vec!["Yes".to_string()]];
        assert_eq!(
            Answers(Some(a.clone())).questions_for(&By::Agent("agent".into()), &[]),
            Asked::Answered(a)
        );
        assert_eq!(
            Answers(None).questions_for(&By::Turn, &[]),
            Asked::Dismissed
        );
        assert_eq!(ask_of(&json!({"tool_name": "Bash"})).by, By::Turn);
    }
}

#[cfg(test)]
#[path = "relay_rules_tests.rs"]
mod rules_tests;
