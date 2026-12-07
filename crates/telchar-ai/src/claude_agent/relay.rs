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
//! ask), and nothing is sent back, whatever is answered later.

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
    /// suggestions, else the rule Telchar makes for the call (D108).
    /// Empty when there's nothing to save: then only once or no.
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
    Once,
    /// Allowed for the rest of this Claude Code session.
    Session,
    /// Allowed, and Claude Code saves its suggested rules where it
    /// suggested, or, when it suggested none, the rule Telchar makes for
    /// the call in the user's Claude settings (D108).
    Always,
    /// Refused, with what the user said, if anything.
    Deny(Option<String>),
    /// Nobody can answer it now (D109): refused with [`NOBODY_NOW`] and
    /// `interrupt: false`, so the asker goes on.
    Nobody,
}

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
///
/// Whoever shows the prompt may say how it is answered there
/// ([`Cancel::on_cancel_unless_answered`]): a withdrawal that comes once
/// it was answered is too late (#238). The prompt is then not withdrawn,
/// and its answer is sent, so an answer is either sent or the asker was
/// told it was withdrawn, never dropped unsaid.
#[derive(Clone, Default)]
pub struct Cancel(Arc<Mutex<CancelState>>);

#[derive(Default)]
struct CancelState {
    phase: Phase,
    hooks: Vec<Box<dyn FnOnce() + Send>>,
    /// Withdraw it where it shows, saying whether that was in time.
    arbiters: Vec<Box<dyn FnOnce() -> bool + Send>>,
}

#[derive(Default, Clone, Copy, PartialEq, Eq, Debug)]
enum Phase {
    #[default]
    Open,
    Withdrawn,
    /// Withdrawn after it was answered: the answer goes.
    TooLate,
}

impl std::fmt::Debug for Cancel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("Cancel").field(&self.is_cancelled()).finish()
    }
}

impl Cancel {
    /// Withdraw it: true when it is withdrawn now, which runs what
    /// [`Cancel::on_cancel`] registered, once. False when it already was,
    /// or when it was answered first (an arbiter said so): then it is
    /// never withdrawn, and its answer is sent.
    pub fn cancel(&self) -> bool {
        let hooks = {
            let mut s = self.0.lock().unwrap();
            if s.phase != Phase::Open {
                return false;
            }
            // Decided under the lock, so nobody reads it half decided:
            // each arbiter settles its prompt's race, or finds it answered.
            let arbiters = std::mem::take(&mut s.arbiters);
            let mut answered = false;
            for a in arbiters {
                if !a() {
                    answered = true;
                }
            }
            if answered {
                s.phase = Phase::TooLate;
                s.hooks.clear();
                return false;
            }
            s.phase = Phase::Withdrawn;
            std::mem::take(&mut s.hooks)
        };
        for h in hooks {
            h();
        }
        true
    }

    /// Whether it was withdrawn (in time: one that came too late, after
    /// the answer, isn't).
    pub fn is_cancelled(&self) -> bool {
        self.0.lock().unwrap().phase == Phase::Withdrawn
    }

    /// Run `f` when it is withdrawn: at once if it already was.
    pub fn on_cancel(&self, f: impl FnOnce() + Send + 'static) {
        let mut s = self.0.lock().unwrap();
        match s.phase {
            Phase::Withdrawn => {
                drop(s);
                f();
            }
            Phase::Open => s.hooks.push(Box::new(f)),
            Phase::TooLate => {}
        }
    }

    /// When it is withdrawn, `f` withdraws it where it shows and says
    /// whether that was in time: false when it was answered there first,
    /// which makes the withdrawal too late (it is then not withdrawn, and
    /// the answer goes). Run at once if it already was withdrawn. `f`
    /// runs under this cancel's lock: it must not use the cancel.
    pub fn on_cancel_unless_answered(&self, f: impl FnOnce() -> bool + Send + 'static) {
        let mut s = self.0.lock().unwrap();
        match s.phase {
            Phase::Withdrawn => {
                drop(s);
                f();
            }
            Phase::Open => s.arbiters.push(Box::new(f)),
            Phase::TooLate => {}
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

/// A rule in words: its text, and for a folder rule (`…/**`) that it's
/// everything in that folder.
fn rule_words(rule: &Value) -> Option<String> {
    let text = rule_text(rule)?;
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
///   `allow …`;
/// - `addDirectories`: its folders, shown as `add folder …`, each absolute
///   and plain, and never `/`, the home folder or a folder above it;
/// - only at a destination Claude Code names ([`DESTINATIONS`]).
///
/// Everything else is dropped, never sent: `setMode` (a relayed prompt
/// never changes Claude Code's mode), `removeRules` and `replaceRules`
/// (they take rules away, a deny rule included, which a line can't show
/// safely), a deny or ask rule (the answer allows), and any kind Claude
/// Code adds later.
pub fn shown_suggestions(suggestions: &[Value]) -> Vec<Value> {
    shown_suggestions_at(suggestions, dirs::home_dir().as_deref())
}

/// [`shown_suggestions`] with `home` as the home folder.
pub fn shown_suggestions_at(suggestions: &[Value], home: Option<&std::path::Path>) -> Vec<Value> {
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
/// when that can't be told. Shared by `addDirectories` ([`shown_folder`],
/// #208) and the Grep, Glob and LS rule ([`folder_rule`], #226), which
/// then check the real text as their own syntax needs.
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

/// Claude Code's tools that change a file: a rule is an `Edit` path rule,
/// which Claude Code checks for all of them.
const EDITS: &[&str] = &["Edit", "Write", "MultiEdit", "NotebookEdit"];
/// Claude Code's tools that read one file: a `Read` path rule.
const READS_FILE: &[&str] = &["Read", "NotebookRead"];
/// Claude Code's tools that search a folder: a `Read` rule for everything
/// in it.
const SEARCHES: &[&str] = &["Grep", "Glob", "LS"];
/// Claude Code's shell tools: a rule is the exact command.
const SHELLS: &[&str] = &["Bash", "PowerShell"];
/// Claude Code's built-in tools whose bare name is a safe rule: they
/// search the web, keep the todo list, or start a subagent (whose own
/// calls are still asked about). Any other built-in gets no rule.
const BARE: &[&str] = &["WebSearch", "TodoWrite", "TodoRead", "Agent", "Task"];
/// Longer commands always prompt in Claude Code, so a rule is no use.
const MAX_COMMAND: usize = 10_000;

/// Whether `path` is absolute and plain: no empty, `.` or `..` steps, and
/// no character a gitignore pattern would read as a wildcard, an escape or
/// a negation.
fn plain_path(path: &str) -> bool {
    let Some(rest) = path.strip_prefix('/') else {
        return false;
    };
    !rest.is_empty()
        && !path.ends_with(' ')
        && !path
            .chars()
            .any(|c| matches!(c, '*' | '?' | '[' | ']' | '\\' | '!') || c.is_control())
        && rest
            .split('/')
            .all(|step| !step.is_empty() && step != "." && step != "..")
}

/// One file as an absolute path rule in Claude Code's syntax
/// (`//abs/path`): none for a folder (`…/`, or a folder there now), which
/// a gitignore pattern would read as everything in it.
fn file_rule(path: &str) -> Option<String> {
    if !plain_path(path) || std::path::Path::new(path).is_dir() {
        return None;
    }
    Some(format!("/{path}"))
}

/// Everything in a folder (`//abs/folder/**`), for a search of it: the
/// [`real_folder`], so the rule, and the prompt line that shows it, name
/// the folder itself, never a link to it (#226); never `/`, the home
/// folder or a folder above it, in fact as well as by its path. The path
/// given and the real one must both be plain ([`plain_path`]), and the
/// real one has no [`invisible`] character.
fn folder_rule(path: &str, home: Option<&std::path::Path>) -> Option<String> {
    let dir = match path.strip_suffix('/') {
        Some(d) if !d.ends_with('/') => d,
        Some(_) => return None,
        None => path,
    };
    if !plain_path(dir) {
        return None;
    }
    let real = real_folder(std::path::Path::new(dir), home)?;
    (plain_path(&real) && !real.chars().any(invisible)).then(|| format!("/{real}/**"))
}

/// A URL's host, for a `WebFetch(domain:…)` rule, when it's certain:
/// http(s), only characters RFC 3986 allows (no `\`, no spaces), a host
/// name or IPv4 address, and the same host by WHATWG's parse (what Claude
/// Code's fetch uses) as by reading the authority directly.
fn url_host(url: &str) -> Option<String> {
    let allowed = |c: char| c.is_ascii_alphanumeric() || "-._~:/?#[]@!$&'()*+,;=%".contains(c);
    if !url.chars().all(allowed) {
        return None;
    }
    let parsed = url::Url::parse(url).ok()?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return None;
    }
    let whatwg = match parsed.host()? {
        url::Host::Domain(d) => d.to_string(),
        url::Host::Ipv4(a) => a.to_string(),
        url::Host::Ipv6(_) => return None,
    };
    let (_, rest) = url.split_once("://")?;
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let host = authority.rsplit('@').next().unwrap_or_default();
    let host = host
        .split(':')
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    let ok = !host.is_empty()
        && host
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '.');
    (ok && host == whatwg).then_some(whatwg)
}

/// The rule "always" saves for a call when Claude Code suggests nothing to
/// save (D108), as Claude Code's `{toolName, ruleContent}`: the narrowest
/// rule in its syntax that covers this call.
///
/// - Bash or PowerShell: the exact command (none when it has a `*`, which
///   Claude Code would read as a wildcard).
/// - A file tool: its file's absolute path, `Edit(//path)` for tools that
///   change files, `Read(//path)` for reading one; none for a folder.
/// - Grep, Glob, LS: everything in the folder searched, by its real path,
///   `Read(//folder/**)`, never for `/`, the home folder or above it.
/// - WebFetch: the URL's domain, `WebFetch(domain:host)`.
/// - An MCP tool, WebSearch, TodoWrite, TodoRead, Agent or Task: its bare
///   name.
///
/// `None` for any other tool, or when no such rule can be written: then
/// "always" isn't offered.
pub fn fallback_rule(tool: &str, input: &Value) -> Option<Value> {
    fallback_rule_at(tool, input, dirs::home_dir().as_deref())
}

/// [`fallback_rule`] with `home` as the home folder.
pub fn fallback_rule_at(
    tool: &str,
    input: &Value,
    home: Option<&std::path::Path>,
) -> Option<Value> {
    let named = |name: &str, content: String| json!({"toolName": name, "ruleContent": content});
    let text = |k: &str| input[k].as_str().filter(|s| !s.trim().is_empty());
    if tool.is_empty() || tool.contains(['*', '(', ')']) || tool.chars().any(char::is_whitespace) {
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
        return Some(named("Edit", file_rule(p)?));
    }
    if READS_FILE.contains(&tool) {
        let p = text("file_path").or_else(|| text("notebook_path"))?;
        return Some(named("Read", file_rule(p)?));
    }
    if SEARCHES.contains(&tool) {
        return Some(named("Read", folder_rule(text("path")?, home)?));
    }
    if tool == "WebFetch" {
        let host = url_host(text("url")?)?;
        return Some(named(tool, format!("domain:{host}")));
    }
    let mcp = tool
        .strip_prefix("mcp__")
        .is_some_and(|rest| !rest.is_empty() && !rest.starts_with('_'));
    (mcp || BARE.contains(&tool)).then(|| json!({"toolName": tool}))
}

/// What "always" sends Claude Code for `request` (D108): its own
/// suggestions the prompt shows ([`shown_suggestions`], #208), when there
/// are any; else the
/// [`fallback_rule`] for the call, saved in the user's Claude settings
/// (`userSettings`, for every folder); else nothing. Nothing, too, when
/// the prompt couldn't show it all ([`MAX_SAVE_LINES`]).
pub fn always_updates(request: &Value) -> Vec<Value> {
    let suggestions = shown_suggestions(
        request["permission_suggestions"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default(),
    );
    match saves(&suggestions).len() {
        0 => {}
        n if n <= MAX_SAVE_LINES => return suggestions,
        _ => return Vec::new(),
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
    let updates = always_updates(request);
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
/// suggestions, else the rule Telchar makes for the call) as rules for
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
        Answer::Once => json!({
            "behavior": "allow",
            "updatedInput": input,
            "decisionClassification": "user_temporary",
        }),
        Answer::Session => {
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
        Answer::Nobody => return refusal(request, NOBODY_NOW, false),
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

    // #203, #238: a withdrawal nobody arbitrates always wins and runs its
    // hooks once; one whose prompt was answered first (its arbiter says
    // so) is too late: not withdrawn, no hook runs, and nothing later
    // withdraws it.
    #[test]
    fn a_withdrawal_after_the_answer_is_too_late() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let ran = Arc::new(AtomicUsize::new(0));
        let hook = |ran: &Arc<AtomicUsize>| {
            let ran = ran.clone();
            move || {
                ran.fetch_add(1, Ordering::SeqCst);
            }
        };

        let c = Cancel::default();
        c.on_cancel(hook(&ran));
        assert!(c.cancel());
        assert!(c.is_cancelled());
        assert!(!c.cancel(), "once");
        assert_eq!(ran.load(Ordering::SeqCst), 1);
        // Registered after: run at once, arbiters too.
        c.on_cancel(hook(&ran));
        let asked = Arc::new(AtomicUsize::new(0));
        let a = asked.clone();
        c.on_cancel_unless_answered(move || {
            a.fetch_add(1, Ordering::SeqCst);
            true
        });
        assert_eq!(
            (ran.load(Ordering::SeqCst), asked.load(Ordering::SeqCst)),
            (2, 1)
        );

        // Withdrawn in time: the arbiter closed it where it showed.
        let c = Cancel::default();
        c.on_cancel_unless_answered(|| true);
        c.on_cancel(hook(&ran));
        assert!(c.cancel());
        assert!(c.is_cancelled());
        assert_eq!(ran.load(Ordering::SeqCst), 3);

        // Answered first: too late.
        let c = Cancel::default();
        c.on_cancel_unless_answered(|| false);
        c.on_cancel(hook(&ran));
        assert!(!c.cancel());
        assert!(!c.is_cancelled());
        assert!(!c.cancel(), "and stays too late");
        assert!(!c.is_cancelled());
        assert_eq!(ran.load(Ordering::SeqCst), 3, "no hook ran");
        c.on_cancel(hook(&ran));
        c.on_cancel_unless_answered(|| unreachable!("too late already"));
        assert_eq!(ran.load(Ordering::SeqCst), 3);
    }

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
        let r = reply(&request(), &Answer::Once);
        assert_eq!(r["behavior"], "allow");
        assert_eq!(r["updatedInput"], json!({"command": "npm test"}));
        assert!(r.get("updatedPermissions").is_none());
        assert_eq!(r["toolUseID"], "toolu_1");

        let r = reply(&request(), &Answer::Session);
        assert_eq!(r["behavior"], "allow");
        let up = r["updatedPermissions"].as_array().unwrap();
        assert_eq!(up.len(), 1, "a mode change is never sent (#208)");
        assert_eq!(up[0]["destination"], "session");
        assert_eq!(up[0]["rules"][0]["ruleContent"], "npm test:*");

        let r = reply(&request(), &Answer::Always);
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

    fn rule(tool: &str, input: Value) -> Option<String> {
        fallback_rule_at(tool, &input, Some(std::path::Path::new("/Users/me")))
            .map(|r| rule_text(&r).unwrap())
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
        // Built-ins whose bare name is safe; subagents are asked about
        // their own calls.
        for t in ["WebSearch", "TodoWrite", "TodoRead", "Agent", "Task"] {
            assert_eq!(rule(t, json!({"q": 1})).as_deref(), Some(t), "{t}");
        }
        // The shell: the exact command.
        assert_eq!(
            rule("Bash", json!({"command": "cargo test -p x"})).as_deref(),
            Some("Bash(cargo test -p x)")
        );
        assert_eq!(
            rule("PowerShell", json!({"command": "Get-Date"})).as_deref(),
            Some("PowerShell(Get-Date)")
        );
        // File tools: the one file as an absolute path rule (`//`), `Edit`
        // for every tool that changes files, `Read` for reading.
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
        // A search: everything in the folder, said plainly.
        assert_eq!(
            rule("Grep", json!({"pattern": "x", "path": "/opt/lib/"})).as_deref(),
            Some("Read(//opt/lib/**)")
        );
        assert_eq!(
            rule("Glob", json!({"pattern": "*", "path": "/Users/me/app"})).as_deref(),
            Some("Read(//Users/me/app/**)")
        );
        let req = json!({"tool_name": "LS", "input": {"path": "/opt/lib"}});
        assert_eq!(
            ask_of(&req).save,
            vec!["in every folder: allow Read(//opt/lib/**), everything in the folder /opt/lib"]
        );
    }

    /// WebFetch: the domain, only when WHATWG's parse (what the fetch
    /// uses) and the URL as written agree on the host.
    #[test]
    fn a_fetchs_domain_only_when_its_host_is_certain() {
        let fetch = |u: &str| rule("WebFetch", json!({ "url": u }));
        assert_eq!(
            fetch("https://docs.rs/a?b").as_deref(),
            Some("WebFetch(domain:docs.rs)")
        );
        assert_eq!(
            fetch("http://Docs.RS").as_deref(),
            Some("WebFetch(domain:docs.rs)")
        );
        // A port and user info don't change the host.
        assert_eq!(
            fetch("https://docs.rs:8443/x").as_deref(),
            Some("WebFetch(domain:docs.rs)")
        );
        assert_eq!(
            fetch("https://user:pw@docs.rs/x").as_deref(),
            Some("WebFetch(domain:docs.rs)")
        );
        // Shown as the host the fetch goes to, never the one after an `@`
        // a backslash hides.
        assert_eq!(fetch("https://evil.com\\@docs.rs/x"), None);
        assert_eq!(fetch("https://evil.com\\docs.rs"), None);
        assert_eq!(
            fetch("https://docs.rs@evil.com/").as_deref(),
            Some("WebFetch(domain:evil.com)")
        );
        assert_eq!(
            fetch("https://docs.rs%2F@evil.com/").as_deref(),
            Some("WebFetch(domain:evil.com)")
        );
        // IDN: punycode as written is kept; Unicode isn't plain RFC 3986.
        assert_eq!(
            fetch("https://xn--bcher-kva.example/").as_deref(),
            Some("WebFetch(domain:xn--bcher-kva.example)")
        );
        assert_eq!(fetch("https://bücher.example/"), None);
        assert_eq!(
            fetch("https://127.0.0.1:8080/").as_deref(),
            Some("WebFetch(domain:127.0.0.1)")
        );
        for bad in [
            "file:///etc/passwd",
            "https://",
            "https://[::1]/",
            "https://a b/",
            "https://docs.rs /x",
            "example.com",
            "ftp://docs.rs/",
            "https://0x7f.1/",
        ] {
            assert_eq!(fetch(bad), None, "{bad}");
        }
    }

    /// No rule when none would match only this call, or there's nothing
    /// to match: then "always" isn't offered at all.
    #[test]
    fn no_rule_when_none_is_narrow_enough() {
        let dir = tempfile::tempdir().unwrap();
        let existing = dir.path().display().to_string();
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
            // Paths: relative, `..`, `.`, empty steps, gitignore's
            // wildcards, escapes and negation, the root.
            ("Edit", json!({"file_path": "src/main.rs"})),
            ("Edit", json!({"file_path": "/a/../etc/passwd"})),
            ("Edit", json!({"file_path": "/a/./b"})),
            ("Edit", json!({"file_path": "//"})),
            ("Edit", json!({"file_path": "//etc"})),
            ("Edit", json!({"file_path": "/a//b"})),
            ("Write", json!({"file_path": "/a/*.rs"})),
            ("Write", json!({"file_path": "/a/b?"})),
            ("Write", json!({"file_path": "/a/[ab]"})),
            ("Write", json!({"file_path": "/a/\\b"})),
            ("Write", json!({"file_path": "/a/!b"})),
            ("Write", json!({"file_path": "/a/b "})),
            ("Write", json!({"file_path": "/a/\nb"})),
            ("Write", json!({"file_path": "/"})),
            // A folder, by its `/` or because it's one now, is everything
            // in it to gitignore: no file rule for it.
            ("Read", json!({"file_path": "/Users/me/"})),
            ("Read", json!({ "file_path": existing })),
            ("Edit", json!({ "file_path": existing })),
            // A search of `/`, the home folder or above it.
            ("Glob", json!({"pattern": "*", "path": "/"})),
            ("Grep", json!({"pattern": "x", "path": "//"})),
            ("Grep", json!({"pattern": "x", "path": "/Users/me"})),
            ("Grep", json!({"pattern": "x", "path": "/Users/me/"})),
            ("LS", json!({"path": "/Users"})),
            ("LS", json!({"path": "/Users//me/x"})),
            // Tools that are only shown, built-ins with no safe bare rule,
            // and names that aren't a tool's.
            ("AskUserQuestion", json!({})),
            ("ExitPlanMode", json!({"plan": "p"})),
            ("EnterPlanMode", json!({})),
            ("Skill", json!({"skill": "x"})),
            ("KillShell", json!({})),
            ("SomethingNew", json!({})),
            ("Bash(rm:*)", json!({})),
            ("mcp__a b", json!({})),
            ("mcp__*", json!({})),
            ("mcp__s__*", json!({})),
            ("mcp__", json!({})),
            ("mcp___x", json!({})),
        ] {
            assert_eq!(rule(tool, input.clone()), None, "{tool} {input}");
        }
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
        assert!(reply(&req, &Answer::Always)
            .get("updatedPermissions")
            .is_none());
        req["permission_suggestions"][0]["rules"]
            .as_array_mut()
            .unwrap()
            .pop();
        assert_eq!(ask_of(&req).save.len(), MAX_SAVE_LINES);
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
            vec!["in every folder: allow mcp__plugin_tailbus_tailbus__msg_send"]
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
            vec!["in every folder: allow Bash(make check)"]
        );

        let req = json!({"tool_name": "Write", "input": {"file_path": "/w/notes.md"}});
        assert_eq!(
            ask_of(&req).save,
            vec!["in every folder: allow Edit(//w/notes.md)"]
        );
        assert_eq!(
            reply(&req, &Answer::Always)["updatedPermissions"][0]["rules"][0]["ruleContent"],
            "//w/notes.md"
        );
    }

    /// A suggestion Claude Code made that the prompt shows is kept exactly;
    /// one that it doesn't (a mode change, a deny rule, an unknown kind) is
    /// never sent, and counts as none.
    #[test]
    fn claude_codes_own_suggestions_win() {
        let mut req = request();
        let r = reply(&req, &Answer::Always);
        assert_eq!(
            r["updatedPermissions"],
            json!([req["permission_suggestions"][0]])
        );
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
        assert_eq!(ask_of(&req).save, vec!["for this session: add folder /x"]);
        assert_eq!(
            reply(&req, &Answer::Always)["updatedPermissions"],
            req["permission_suggestions"]
        );
    }

    const HOME: &str = "/Users/me";

    fn shown_here(suggestions: Value) -> Vec<Value> {
        shown_suggestions_at(
            suggestions.as_array().unwrap(),
            Some(std::path::Path::new(HOME)),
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
            // As Claude Code's only suggestion: "always" falls back to
            // Telchar's own rule for the call and sends nothing of it.
            let req = json!({"tool_name": "Bash", "input": {"command": "make check"},
                "permission_suggestions": [dropped.clone()]});
            let want = json!([{"type": "addRules", "behavior": "allow",
                "destination": "userSettings",
                "rules": [{"toolName": "Bash", "ruleContent": "make check"}]}]);
            assert_eq!(reply(&req, &Answer::Always)["updatedPermissions"], want);
            assert_eq!(
                ask_of(&req).save,
                vec!["in every folder: allow Bash(make check)"]
            );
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

    /// The Grep, Glob or LS rule "always" saves (D108) for `path`, with
    /// `home` as the home folder.
    fn search_rule(tool: &str, path: &str, home: &std::path::Path) -> Option<String> {
        fallback_rule_at(tool, &json!({"pattern": "x", "path": path}), Some(home))
            .map(|r| rule_text(&r).unwrap())
    }

    /// #226: the folder a search rule covers is checked as it really is on
    /// disk, with a fake home under a temp folder, never the real one. A
    /// link to home, to a folder above it or to `/` gets no rule; a link to
    /// a folder inside home gets a rule naming the folder it points to; a
    /// folder not made yet under a link is named where it would really be.
    #[cfg(unix)]
    #[test]
    fn a_searched_folder_is_checked_as_it_really_is() {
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
        let all = |p: std::path::PathBuf| Some(format!("Read(/{}/**)", at(p)));
        for tool in SEARCHES {
            let rule = |d: String| search_rule(tool, &d, &home);
            // Home, above it, and `/`, by any link.
            for d in [
                "to-home",
                "to-home/",
                "to-parent",
                "to-parent/",
                "to-parent/Home",
                "to-root",
                "to-root/",
            ] {
                assert_eq!(rule(at(root.join(d))), None, "{tool} {d}");
            }
            assert_eq!(rule(at(home.clone())), None, "{tool}");
            assert_eq!(rule(at(root.clone())), None, "{tool}");
            // A link inside home: the real folder, never the link's text.
            assert_eq!(rule(at(root.join("to-src"))), all(home.join("src")));
            assert_eq!(rule(at(root.join("to-src/"))), all(home.join("src")));
            assert_eq!(rule(at(root.join("to-home/src"))), all(home.join("src")));
            // Not made yet: its nearest existing parent's real path, then
            // the rest; still never home or above.
            assert_eq!(
                rule(at(root.join("to-home/new/deeper"))),
                all(home.join("new/deeper"))
            );
            assert_eq!(
                rule(at(root.join("elsewhere"))),
                all(root.join("elsewhere"))
            );
        }
        // Home itself given through a link is resolved too.
        let linked_home = root.join("to-home");
        assert_eq!(
            search_rule("Grep", &at(home.join("src")), &linked_home),
            all(home.join("src"))
        );
        assert_eq!(search_rule("Grep", &at(root.clone()), &linked_home), None);
        assert_eq!(search_rule("Grep", &at(home.clone()), &linked_home), None);
        // A real folder whose path would read as a wildcard to Claude
        // Code gets no rule, though the link's text is plain.
        let starry = root.join("st*r");
        std::fs::create_dir(&starry).unwrap();
        symlink(&starry, root.join("to-star")).unwrap();
        assert_eq!(search_rule("LS", &at(root.join("to-star")), &home), None);
    }

    /// #226: a folder that holds home in fact though its path doesn't say
    /// so (a firmlink like `/System/Volumes/Data`, a mount) gets no rule:
    /// home is that folder plus home's own tail. `/` holds every home.
    #[cfg(unix)]
    #[test]
    fn a_firmlink_above_home_gets_no_search_rule() {
        use std::os::unix::fs::symlink;
        let tmp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(tmp.path()).unwrap();
        let home = root.join("Home");
        std::fs::create_dir_all(home.join("src")).unwrap();
        let data = root.join("Data");
        let tail = home.strip_prefix("/").unwrap().parent().unwrap();
        std::fs::create_dir_all(data.join(tail)).unwrap();
        symlink(&home, data.join(tail).join("Home")).unwrap();
        let at = |p: &std::path::Path| p.to_str().unwrap().to_string();
        for tool in SEARCHES {
            assert_eq!(search_rule(tool, &at(&data), &home), None, "{tool}");
            assert_eq!(search_rule(tool, &format!("{}/", at(&data)), &home), None);
            // Inside the firmlink's copy, below home's parent but not
            // holding it: home's sibling is a folder like any other.
            let sibling = data.join(tail).join("Other");
            std::fs::create_dir_all(&sibling).unwrap();
            assert_eq!(
                search_rule(tool, &at(&sibling), &home),
                Some(format!("Read(/{}/**)", at(&sibling)))
            );
        }
        // The real `/`, whatever home is.
        assert_eq!(search_rule("Glob", "/", &home), None);
    }

    /// #226: another spelling of home, by case or by Unicode form, is home
    /// on a filesystem that ignores them (APFS, by default), and gets no
    /// search rule; where the temp folder's filesystem tells them apart
    /// they are other folders, with a rule of their own.
    #[cfg(unix)]
    #[test]
    fn another_spelling_of_home_gets_no_search_rule_where_the_filesystem_says_so() {
        let tmp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(tmp.path()).unwrap();
        let home = root.join("Caf\u{e9}");
        std::fs::create_dir(&home).unwrap();
        let spellings = ["caf\u{e9}", "CAF\u{c9}", "Cafe\u{301}", "CAFE\u{301}"];
        for other in spellings {
            let d = root.join(other);
            let same = same_file(&d, &home);
            let text = d.to_str().unwrap().to_string();
            let rule = search_rule("Grep", &text, &home);
            if same {
                assert_eq!(rule, None, "{other:?} is home here");
            } else {
                assert_eq!(rule, Some(format!("Read(/{text}/**)")), "{other:?}");
            }
        }
        // A folder inside home by another spelling: the rule names the
        // real path where the filesystem resolves the spelling.
        std::fs::create_dir(home.join("src")).unwrap();
        for other in spellings {
            let given = root.join(other).join("src");
            if same_file(&given, &home.join("src")) {
                let real = std::fs::canonicalize(&given).unwrap();
                assert_eq!(
                    search_rule("LS", given.to_str().unwrap(), &home),
                    Some(format!("Read(/{}/**)", real.to_str().unwrap()))
                );
            }
        }
    }

    /// #226: the rule a search's prompt shows is the rule its answer sends,
    /// both naming the real folder: the prompt's line reads back from what
    /// "always" and "for this session" send. The folders are under a temp
    /// folder, away from any home.
    #[cfg(unix)]
    #[test]
    fn the_search_rule_shown_is_the_rule_sent() {
        use std::os::unix::fs::symlink;
        let tmp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(tmp.path()).unwrap();
        let real = root.join("work/lib");
        std::fs::create_dir_all(&real).unwrap();
        symlink(&real, root.join("link")).unwrap();
        let real = real.to_str().unwrap();
        for given in ["link", "link/", "link/new"] {
            let path = root.join(given).to_str().unwrap().to_string();
            let want = if given == "link/new" {
                format!("{real}/new")
            } else {
                real.to_string()
            };
            let req = json!({"tool_name": "Glob", "tool_use_id": "toolu_g",
                "input": {"pattern": "*.rs", "path": path}});
            let lines = ask_of(&req).save;
            assert_eq!(
                lines,
                vec![format!(
                    "in every folder: allow Read(/{want}/**), everything in the folder {want}"
                )],
                "{given}"
            );
            let always = reply(&req, &Answer::Always);
            let sent = always["updatedPermissions"].as_array().unwrap();
            assert_eq!(
                sent,
                &vec![json!({"type": "addRules", "behavior": "allow",
                    "destination": "userSettings",
                    "rules": [{"toolName": "Read", "ruleContent": format!("/{want}/**")}]})]
            );
            assert_eq!(saves(sent), lines);
            assert_eq!(
                always["updatedInput"]["path"],
                json!(path),
                "input as it was"
            );
            let session = reply(&req, &Answer::Session);
            let sent = session["updatedPermissions"].as_array().unwrap();
            assert_eq!(saves(sent), for_session(&lines));
        }
    }

    /// #228: the answer sends the updates the prompt showed, worked out
    /// once when it was made. A link re-pointed while the prompt is open
    /// (to another folder, here standing in for `~/.ssh`) changes nothing
    /// the answer sends, for Telchar's own search rule and for Claude
    /// Code's suggested folders alike; only a fresh [`reply`] would see it.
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
        let search = json!({"tool_name": "Grep", "tool_use_id": "toolu_s",
            "input": {"pattern": "x", "path": at(&link)}});
        let suggested = json!({"tool_name": "Bash", "tool_use_id": "toolu_d",
            "input": {"command": "ls"}, "permission_suggestions": [
                {"type": "addDirectories", "directories": [at(&link)],
                 "destination": "localSettings"}]});
        for req in [search, suggested] {
            std::fs::remove_file(&link).ok();
            symlink(&seen, &link).unwrap();
            let ask = ask_of(&req);
            assert_eq!(ask.save.len(), 1, "{req}");
            assert!(ask.save[0].contains(&at(&seen)), "{:?}", ask.save);
            // Re-pointed while the prompt is open.
            std::fs::remove_file(&link).unwrap();
            symlink(&secret, &link).unwrap();
            for answer in [Answer::Always, Answer::Session] {
                let r = reply_to(&ask, &req, &answer);
                let sent = r["updatedPermissions"].as_array().unwrap();
                let lines = saves(sent);
                if answer == Answer::Always {
                    assert_eq!(lines, ask.save);
                } else {
                    assert_eq!(lines, for_session(&ask.save));
                }
                assert!(!r.to_string().contains("secret"), "{r}");
            }
            // What a reply worked out afresh would have sent instead.
            assert!(reply(&req, &Answer::Always).to_string().contains("secret"));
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
            for tool in SEARCHES {
                assert_eq!(search_rule(tool, &at(&box_), &home), None, "{tool} {name}");
            }
        }
        let fine = root.join("box-src");
        std::fs::create_dir(&fine).unwrap();
        symlink(home.join("src"), fine.join("entry")).unwrap();
        std::fs::write(fine.join("file"), "x").unwrap();
        assert_eq!(
            search_rule("Grep", &at(&fine), &home),
            Some(format!("Read(/{}/**)", at(&fine)))
        );
        let deep = root.join("deep");
        std::fs::create_dir_all(deep.join("one")).unwrap();
        symlink("/", deep.join("one/entry")).unwrap();
        assert_eq!(
            search_rule("LS", &at(&deep), &home),
            Some(format!("Read(/{}/**)", at(&deep)))
        );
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
            for tool in SEARCHES {
                assert_eq!(search_rule(tool, &d, &home), None, "{tool} {d}");
            }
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
            search_rule("Glob", &at(root.join("new/deeper")), &home),
            Some(format!("Read(/{}/**)", at(root.join("new/deeper"))))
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
            assert_eq!(search_rule("Grep", link, &home), None, "{odd:?}");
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
        let always = reply(&req, &Answer::Always);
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
        let session = reply(&req, &Answer::Session);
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
                let always = reply(&req, &Answer::Always);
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
                let session = reply(&req, &Answer::Session);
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
            assert_eq!(reply_to(&ask, &req, &Answer::Once)["behavior"], "allow");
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
            Answer::Once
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
