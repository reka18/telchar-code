//! Permission rules: an ordered list of `{action, resource, effect}`. The last
//! rule matching both the action and the resource decides; with no match the
//! user is asked. Ported from OpenCode's `Permission.evaluate`.
//!
//! One addition: built-in rules are marked [`Rule::builtin`] and can only
//! restrict. They come in sets ([`Builtin`]): a built-in agent's own rules
//! (plan's edit deny, the explore/review allowlists), a session's own
//! rules, a read-only run's, the model-swap ask and the built-in skills'
//! asks. Within a set the last match decides; across sets each only
//! restricts: the answer is the strictest of the other rules' answer and
//! each set's answer with them (see [`evaluate`]). So a config-wide allow
//! cannot widen a read-only agent, a config-wide deny or ask still reaches
//! it, and one set's allow (a session's own, a read-only run's) never lifts
//! another set's deny or ask (#371).

use crate::wildcard;
use serde::{Deserialize, Serialize};
use std::sync::{Arc, Mutex};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Effect {
    Allow,
    Ask,
    Deny,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rule {
    pub action: String,
    pub resource: String,
    pub effect: Effect,
    /// A built-in rule, of set [`Rule::set`]: it can tighten what the other
    /// rules (and the other sets) allow but never loosen it (see the module
    /// docs). Not read from or written to config.
    #[serde(skip)]
    pub builtin: bool,
    /// Which set of built-in rules it belongs to (see [`Builtin`]); only
    /// read when [`Rule::builtin`] is set.
    #[serde(skip)]
    pub set: Builtin,
    /// A built-in secret guard ([`secret_guards`]): a floor under every
    /// other rule and saved approval. Guards are judged among themselves
    /// (the last matching guard decides), and when that is stricter than
    /// what the other rules give, it wins, unless the last matching
    /// configured rule is an allow that names the path itself (see
    /// [`evaluate`]). A guard's action is literal (no wildcard). Not read
    /// from or written to config.
    #[serde(skip)]
    pub guard: bool,
    /// A `tool.use` policy statement (see [`Policy`]): `resource` is an
    /// `action:resource` pattern, and the statement can deny but never
    /// grant. Not read from or written to config as a rule.
    #[serde(skip)]
    pub policy: Option<Arc<str>>,
}

impl Rule {
    pub fn new(action: &str, resource: &str, effect: Effect) -> Self {
        Rule {
            action: action.into(),
            resource: resource.into(),
            effect,
            builtin: false,
            set: Builtin::Own,
            guard: false,
            policy: None,
        }
    }

    /// This rule marked as one of a session's own rules: a built-in rule
    /// ([`Rule::builtin`]) of the [`Builtin::Own`] set. Any other built-in
    /// rule names its set with [`Rule::into_builtin_of`].
    pub fn into_own(self) -> Self {
        self.into_builtin_of(Builtin::Own)
    }

    /// This rule marked as a built-in rule ([`Rule::builtin`]) of `set`.
    pub fn into_builtin_of(mut self, set: Builtin) -> Self {
        self.builtin = true;
        self.set = set;
        self
    }

    /// This rule marked as a secret guard ([`Rule::guard`]).
    pub fn into_guard(mut self) -> Self {
        self.guard = true;
        self
    }
}

/// The sets built-in rules ([`Rule::builtin`]) come in. Within a set the
/// last matching rule decides, as anywhere, so an agent's `read * allow`
/// lifts its own `* deny`; across sets each only restricts what the other
/// rules give, so one set's allow never lifts another set's deny or ask.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Builtin {
    /// A session's own rules (OpenCode's `Session.permissions`), and the
    /// rules a run is held to for the session that made it.
    #[default]
    Own,
    /// A built-in agent's own rules (plan's edit deny and Plan directory
    /// allowance, the explore and review allowlists, …).
    Agent,
    /// A read-only run's rules (D97).
    ReadOnly,
    /// Starting a model swap from the shell asks.
    Swap,
    /// The built-in skills' rules.
    Skills,
}

/// A policy statement from config (OpenCode's `ConfigPolicy`):
/// `{"action": "tool.use", "resource": "shell:git push *", "effect":
/// "deny", "message": "…"}`. For a permission request, each resource is
/// matched as `action:resource` against the `tool.use` statements, the last
/// match deciding; a deny refuses the request whatever the rules or saved
/// approvals say (asking included), and an allow only lifts an earlier
/// statement's deny: it never grants anything. Other actions
/// (`provider.use`, `mcp.use`, …) are OpenCode's managed policies and are
/// not read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Policy {
    pub action: String,
    pub resource: String,
    pub effect: PolicyEffect,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PolicyEffect {
    Allow,
    Deny,
}

/// What a policy deny says when it names no message (OpenCode's).
pub const POLICY_MESSAGE: &str = "Blocked by configuration policy";

impl Policy {
    pub fn tool(effect: PolicyEffect, resource: &str) -> Policy {
        Policy {
            action: "tool.use".into(),
            resource: resource.into(),
            effect,
            message: None,
        }
    }

    /// The statement as a rule carried with an agent's rules, if it is a
    /// `tool.use` one.
    pub fn rule(&self) -> Option<Rule> {
        (self.action == "tool.use").then(|| Rule {
            action: "tool.use".into(),
            resource: self.resource.clone(),
            effect: match self.effect {
                PolicyEffect::Allow => Effect::Allow,
                PolicyEffect::Deny => Effect::Deny,
            },
            builtin: false,
            set: Builtin::Own,
            guard: false,
            policy: Some(self.message.as_deref().unwrap_or(POLICY_MESSAGE).into()),
        })
    }
}

/// The message of the policy statement that denies `action` on any of
/// `resources` (see [`Policy`]), if one does.
pub fn policy_denial(action: &str, resources: &[String], rules: &[Rule]) -> Option<String> {
    resources
        .iter()
        .find_map(|r| policy_denies(action, r, &[rules]))
}

/// The message of a policy deny that could refuse *some* `action` request,
/// for a request whose resource is not known (a computed command name, an
/// evaluated string, a write to a computed path): a deny statement whose
/// pattern can match `action:…`, unless a later allow statement lifts it
/// for every resource of the action (`*` or `action:*`).
pub fn policy_may_deny(action: &str, rules: &[Rule]) -> Option<String> {
    let ic = ignores_case(action);
    let key = format!("{action}:");
    let policies: Vec<&Rule> = rules.iter().filter(|r| r.policy.is_some()).collect();
    let from = policies
        .iter()
        .rposition(|r| {
            r.effect == Effect::Allow && (r.resource == "*" || r.resource == format!("{key}*"))
        })
        .map_or(0, |i| i + 1);
    policies[from..]
        .iter()
        .rev()
        .find(|r| r.effect == Effect::Deny && pattern_may_match_prefix(&r.resource, &key, ic))
        .map(|r| r.policy.as_deref().unwrap_or(POLICY_MESSAGE).to_string())
}

/// Whether `pattern` could match some input starting with `prefix`: the
/// pattern's literal head (before its first wildcard) and `prefix` agree as
/// far as both go. Over-approximates; that only refuses more.
fn pattern_may_match_prefix(pattern: &str, prefix: &str, ignore_case: bool) -> bool {
    let pattern = pattern.replace('\\', "/");
    let head = &pattern[..pattern.find(['*', '?']).unwrap_or(pattern.len())];
    let (head, prefix) = if ignore_case {
        (head.to_lowercase(), prefix.to_lowercase())
    } else {
        (head.to_string(), prefix.to_string())
    };
    head.starts_with(&prefix) || prefix.starts_with(&head)
}

fn policy_denies(action: &str, resource: &str, layers: &[&[Rule]]) -> Option<String> {
    let ic = ignores_case(action);
    let key = format!("{action}:{resource}");
    let last = layers
        .iter()
        .rev()
        .flat_map(|l| l.iter().rev())
        .filter(|r| r.policy.is_some())
        .find(|r| wildcard::matches(&key, &r.resource, ic))?;
    (last.effect == Effect::Deny)
        .then(|| last.policy.as_deref().unwrap_or(POLICY_MESSAGE).to_string())
}

fn strictness(e: Effect) -> u8 {
    match e {
        Effect::Allow => 0,
        Effect::Ask => 1,
        Effect::Deny => 2,
    }
}

/// Actions whose resources are file paths. On macOS these match without case,
/// because the default volume ignores case.
pub const PATH_ACTIONS: [&str; 3] = ["external_directory", "read", "edit"];

fn ignores_case(action: &str) -> bool {
    cfg!(target_os = "macos") && PATH_ACTIONS.contains(&action)
}

/// The effect of the last rule matching `action` and `resource`; `Ask` if
/// none. When built-in rules are present, the strictest of that without
/// them and that with each set of them ([`Builtin`]). Secret guards ([`Rule::guard`]) are
/// then a floor (see [`evaluate_layers`]). Policy statements are not rules:
/// [`Gate`] checks them first.
pub fn evaluate(action: &str, resource: &str, rules: &[Rule]) -> Effect {
    evaluate_layers(action, resource, &[rules])
}

/// `evaluate` over `layers` concatenated in order, without copying them.
/// The first layer holds the configured rules; later ones (saved
/// approvals) can never lift a secret guard: only a configured allow that
/// names the path itself does (see [`explicit_for`]).
/// A path rule written from the home folder (`~/notes/**`) as the
/// absolute paths it names, for `action` (path actions only, as in
/// OpenCode; other actions, a shell command's text, match `~` as written).
fn home_pattern(action: &str) -> impl Fn(&str) -> Option<String> {
    let home = PATH_ACTIONS
        .contains(&action)
        .then(dirs::home_dir)
        .flatten()
        .map(|h| h.display().to_string());
    move |pattern: &str| -> Option<String> {
        let home = home.as_deref()?;
        match pattern.strip_prefix("~/") {
            Some(rest) => Some(format!("{}/{rest}", home.trim_end_matches('/'))),
            None => (pattern == "~").then(|| home.to_string()),
        }
    }
}

/// Whether rule `r` (not a policy statement) matches `action` on
/// `resource`.
fn rule_matcher<'a>(action: &'a str, resource: &'a str) -> impl Fn(&Rule) -> bool + 'a {
    let ic = ignores_case(action);
    let from_home = home_pattern(action);
    move |r: &Rule| {
        r.policy.is_none()
            && wildcard::matches(action, &r.action, false)
            && (wildcard::matches(resource, &r.resource, ic)
                || from_home(&r.resource).is_some_and(|p| wildcard::matches(resource, &p, ic)))
    }
}

/// Whether the ask the rules give `action` on any of `resources` comes from
/// an ask rule a person answers, in auto mode (D113): a rule that decides
/// it (see [`deciding`]: the last matching rule that isn't built-in, or
/// the last of a set of built-in rules after it) is an ask, and not
/// one of the built-in asks auto mode's classifier takes
/// ([`crate::auto_mode::default_ask`]). Nothing matching is no ask rule.
fn explicit_ask(action: &str, resources: &[String], layers: &[&[Rule]]) -> bool {
    resources.iter().any(|resource| {
        let matches_rule = rule_matcher(action, resource);
        let hit = |r: &&Rule| !r.guard && matches_rule(r);
        deciding(layers, &hit)
            .iter()
            .any(|r| r.effect == Effect::Ask && !crate::auto_mode::default_ask(r))
    })
}

/// The rules that decide a request, newest first: the last matching rule
/// that isn't built-in, and the last matching rule of each set of built-in
/// rules ([`Builtin`]) that comes after it (each set judged with the other
/// rules, without the other sets). The answer is the strictest of their
/// effects, and `Ask` when no rule but built-in ones matches.
fn deciding<'a>(layers: &[&'a [Rule]], hit: &dyn Fn(&&Rule) -> bool) -> Vec<&'a Rule> {
    let mut out: Vec<&Rule> = Vec::new();
    for r in layers.iter().rev().flat_map(|l| l.iter().rev()).filter(hit) {
        if !r.builtin {
            out.push(r);
            break;
        }
        if !out.iter().any(|o| o.set == r.set) {
            out.push(r);
        }
    }
    out
}

fn evaluate_layers(action: &str, resource: &str, layers: &[&[Rule]]) -> Effect {
    let from_home = home_pattern(action);
    let matches_rule = rule_matcher(action, resource);
    let hit = |r: &&Rule| !r.guard && matches_rule(r);
    let newest_first = || layers.iter().rev().flat_map(|l| l.iter().rev());
    // Built-in rules only restrict, each set on its own: the strictest of
    // the other rules' answer and each set's answer with them.
    let deciding = deciding(layers, &hit);
    let mut judged = match deciding.last() {
        Some(r) if !r.builtin => r.effect,
        _ => Effect::Ask,
    };
    for r in &deciding {
        if strictness(r.effect) > strictness(judged) {
            judged = r.effect;
        }
    }
    // Secret guards: the last matching one is a floor.
    // Guards name their action literally, so most rules and every other
    // action are passed over without a pattern match.
    let Some(guard) = newest_first().find(|r| r.guard && r.action == action && matches_rule(r))
    else {
        return judged;
    };
    if strictness(guard.effect) <= strictness(judged) {
        return judged;
    }
    // Lifted only by the user's own configured allow naming the path (or
    // the guard's own pattern), when it is the last configured match.
    let configured = layers
        .first()
        .and_then(|l| l.iter().rev().filter(|r| !r.builtin).find(hit));
    let lifted = configured.is_some_and(|r| {
        r.effect == Effect::Allow && {
            let written = from_home(&r.resource).unwrap_or_else(|| r.resource.clone());
            explicit_for(&written, layers, &matches_rule)
        }
    });
    if lifted {
        judged
    } else {
        guard.effect
    }
}

/// Whether a configured allow written as `pattern` names a guarded path
/// explicitly: it has no wildcard (one path), or it is, letter for letter,
/// the pattern of a guard matching the request (`~/.ssh/*` written by
/// hand). `read * allow` or `read ~/* allow` is neither.
fn explicit_for(pattern: &str, layers: &[&[Rule]], matches_rule: &dyn Fn(&Rule) -> bool) -> bool {
    !pattern.contains(['*', '?'])
        || layers
            .iter()
            .flat_map(|l| l.iter())
            .any(|g| g.guard && g.resource == pattern && matches_rule(g))
}

/// Whether a secret guard ([`Rule::guard`]) applies to `action` on any of
/// `resources`: the last guard matching it asks or denies. "Always" saves
/// nothing for such a request, since no saved approval can lift a guard.
pub fn guarded(action: &str, resources: &[String], rules: &[Rule]) -> bool {
    let ic = ignores_case(action);
    resources.iter().any(|res| {
        rules
            .iter()
            .rev()
            .filter(|r| r.guard && r.action == action)
            .find(|r| wildcard::matches(res, &r.resource, ic))
            .is_some_and(|r| r.effect != Effect::Allow)
    })
}

/// Combined effect for a request over several resources: any deny denies,
/// otherwise any ask asks.
pub fn evaluate_all(action: &str, resources: &[String], rules: &[Rule]) -> Effect {
    evaluate_all_layers(action, resources, &[rules])
}

fn evaluate_all_layers(action: &str, resources: &[String], layers: &[&[Rule]]) -> Effect {
    let effects: Vec<Effect> = resources
        .iter()
        .map(|r| evaluate_layers(action, r, layers))
        .collect();
    if effects.contains(&Effect::Deny) {
        Effect::Deny
    } else if effects.contains(&Effect::Ask) {
        Effect::Ask
    } else {
        Effect::Allow
    }
}

/// What the user answered when asked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reply {
    /// Allow this one request. The comment, when the person added one
    /// (D112), reaches the model after the call's result.
    Once(Option<String>),
    /// Allow it and every later request matching the same rule: saved
    /// for the project when there is a database, else for the session.
    Always(Option<String>),
    /// Allow it and every later request matching the same rule for this
    /// session only, never saved. The most a turn another session started
    /// (see [`Gate::set_origin`]) can be answered with.
    Session(Option<String>),
    /// Refuse; the optional feedback goes back to the model.
    Reject(Option<String>),
}

impl Reply {
    /// Whether it allows the request (once, for the session or always).
    pub fn allows(&self) -> bool {
        !matches!(self, Reply::Reject(_))
    }

    /// What the person said with an approval (D112), when they said
    /// anything: a refusal's feedback is [`Reply::Reject`]'s own.
    pub fn comment(&self) -> Option<&str> {
        match self {
            Reply::Once(c) | Reply::Session(c) | Reply::Always(c) => {
                c.as_deref().map(str::trim).filter(|c| !c.is_empty())
            }
            Reply::Reject(_) => None,
        }
    }
}

/// How a comment given with an approval (D112) reaches the model: a line
/// after the call's result.
pub fn approved_note(comment: &str) -> String {
    match comment.strip_prefix(telchar_ai::claude_agent::relay::SAID_BY_PEER) {
        Some(theirs) => theirs.to_string(),
        None => format!("The user approved this and said: {comment}"),
    }
}

/// The longest comment with an answer that is passed on (4 KiB, as a
/// phone's reason): longer is cut.
pub const MAX_COMMENT: usize = 4096;

/// `s` cut to at most `max` bytes, on a character boundary.
pub fn capped(s: &str, max: usize) -> &str {
    if s.len() <= max {
        return s;
    }
    let mut end = max;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

/// A comment another session's user (`name`'s) gave with an approval
/// (D112), worded as theirs and cut to [`MAX_COMMENT`]: the model reads
/// "worker's user approved this and said: …", never "the user".
pub fn peer_comment(name: &str, said: &str) -> String {
    format!(
        "{}{name}'s user approved this and said: {}",
        telchar_ai::claude_agent::relay::SAID_BY_PEER,
        capped(said.trim(), MAX_COMMENT)
    )
}

/// A request shown to the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    pub action: String,
    pub resources: Vec<String>,
    /// Rules saved if the user answers `Always`.
    pub save: Vec<String>,
    /// One-line description for the prompt (e.g. the command or a diff summary).
    pub title: String,
    /// For a request about paths outside the project
    /// (`external_directory`): whether the tool only reads there or may
    /// change something. `None` for every other request.
    pub access: Option<Access>,
}

/// What a request for a path outside the project does there. A command
/// the scan cannot fully read counts as [`Access::Write`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    /// Reading, searching, listing, or a `cd` followed only by commands
    /// that read.
    Read,
    /// Changing a file, a ref or the index, or anything not known to read.
    Write,
}

impl Access {
    pub fn as_str(self) -> &'static str {
        match self {
            Access::Read => "read",
            Access::Write => "write",
        }
    }
}

/// Asks the user. Implemented by the CLI and, later, the TUI.
pub trait Asker: Send + Sync {
    fn ask(&self, req: &Request) -> Reply;

    /// Ask for a request made in a turn that another session (`by`) started
    /// over the local bus: the prompt says who is asking, and offers allow
    /// once, allow for this session, or reject. An "always" answer counts
    /// as "for this session".
    fn ask_for(&self, req: &Request, by: &str) -> Reply {
        let _ = by;
        self.ask(req)
    }

    /// Ask while somewhere else (a phone with control of the session) may
    /// answer first: wait for this asker's own answer or for `race` to be
    /// won, whichever comes first, and stop asking (closing the prompt)
    /// once it is won elsewhere. `None` when it was; `by` as for
    /// [`Asker::ask_for`]. An asker that can't be interrupted just asks.
    fn ask_racing(
        &self,
        req: &Request,
        by: Option<&str>,
        race: &crate::race::Race<Reply>,
    ) -> Option<Reply> {
        let _ = race;
        Some(match by {
            Some(b) => self.ask_for(req, b),
            None => self.ask(req),
        })
    }
}

/// Answers every request with the same reply (for `--auto` and tests).
pub struct Fixed(pub Reply);

impl Asker for Fixed {
    fn ask(&self, _: &Request) -> Reply {
        self.0.clone()
    }
}

/// What the model is told when a request only a person may approve
/// ([`person_only`]) comes up under `--auto` with nobody to ask.
pub const PERSON_ONLY_REFUSAL: &str = "Only a person can approve this (`telchar headless`: signing or setting up headless agents), and --auto never does, so it was refused. Don't retry it or work around it: tell the user to run the command in their own terminal.";

/// `--auto`'s asker: "once" to every request, except those only a person
/// may approve ([`person_only`]), which go to `person` (the session's own
/// prompt, when it has one) or are refused.
pub struct Auto {
    pub person: Option<Arc<dyn Asker>>,
}

impl Auto {
    /// `--auto` with nobody to ask.
    pub fn alone() -> Self {
        Auto { person: None }
    }

    /// `--auto` asking `person` about what only a person may approve.
    pub fn asking(person: Arc<dyn Asker>) -> Self {
        Auto {
            person: Some(person),
        }
    }
}

/// Whether only a person may answer `req`: one only a person may approve
/// ([`person_only`]), or the step limit ask (D120), which `--auto` never
/// answers: going on is a choice to spend more, not a tool call. With
/// nobody to ask, the step limit ask's answer is No.
fn for_a_person(req: &Request) -> bool {
    person_only(&req.action, &req.resources) || step_limit_asked()
}

/// What `--auto` with nobody to ask answers a request only a person may.
fn nobody_for() -> Reply {
    if step_limit_asked() {
        Reply::Reject(None)
    } else {
        Reply::Reject(Some(PERSON_ONLY_REFUSAL.into()))
    }
}

impl Asker for Auto {
    fn ask(&self, req: &Request) -> Reply {
        if !for_a_person(req) {
            return Reply::Once(None);
        }
        match &self.person {
            Some(p) => p.ask(req),
            None => nobody_for(),
        }
    }

    fn ask_for(&self, req: &Request, by: &str) -> Reply {
        if !for_a_person(req) {
            return Reply::Once(None);
        }
        match &self.person {
            Some(p) => p.ask_for(req, by),
            None => nobody_for(),
        }
    }

    fn ask_racing(
        &self,
        req: &Request,
        by: Option<&str>,
        race: &crate::race::Race<Reply>,
    ) -> Option<Reply> {
        if !for_a_person(req) {
            return Some(Reply::Once(None));
        }
        match &self.person {
            Some(p) => p.ask_racing(req, by, race),
            None => Some(nobody_for()),
        }
    }
}

/// Shell commands only a person may approve, in every agent and under
/// `--auto` (D101): `telchar headless sign`, which signs an agent's work
/// with the user's key, by name or path, after global flags, and the
/// forms the scan can't read (`telchar headless $x`, `telchar $x`, `$t
/// headless sign`). No rule, saved approval, plugin or `--auto` answers
/// for them; the prompt always goes to a person, and "always" saves
/// nothing. `--preview`, which changes nothing, is left out (see
/// [`person_only`]); so is the rest of `telchar headless` (its wizard
/// needs a terminal anyway).
pub fn person_only_patterns() -> Vec<String> {
    let mut out = Vec::new();
    for at in ["", "*/"] {
        for p in [
            "telchar headless sign*",
            "telchar * headless sign*",
            "telchar headless $*",
            "telchar headless `*",
            "telchar headless \"$*",
            "telchar $*",
            "telchar `*",
            "telchar \"$*",
        ] {
            out.push(format!("{at}{p}"));
        }
    }
    for p in [
        "$* headless sign*",
        "`* headless sign*",
        "\"$* headless sign*",
    ] {
        out.push(p.to_string());
    }
    out
}

/// Whether a request is one only a person may approve
/// ([`person_only_patterns`]): a plain `telchar headless sign --preview`
/// (its words fully read, nothing computed) isn't.
pub fn person_only(action: &str, resources: &[String]) -> bool {
    static PATTERNS: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();
    if action != "shell" {
        return false;
    }
    let patterns = PATTERNS.get_or_init(person_only_patterns);
    resources
        .iter()
        .any(|r| patterns.iter().any(|p| wildcard::matches(r, p, false)) && !plain_preview(r))
}

/// A command that is exactly `telchar headless sign ... --preview`, with
/// nothing the shell computes.
fn plain_preview(command: &str) -> bool {
    if command.contains(['$', '`', ';', '|', '&', '<', '>', '(', ')', '\n']) {
        return false;
    }
    let words = crate::tool::shell::shell_words(command);
    crate::sign_work::sign_words(&words).is_some_and(crate::sign_work::previews)
}

#[derive(Debug)]
pub enum Denied {
    /// A rule denies it.
    Blocked { action: String, resource: String },
    /// A policy statement denies it; its message.
    Policy { message: String },
    /// The user declined.
    Declined { feedback: Option<String> },
    /// Auto mode blocked it (D113): what the model is told, which starts
    /// "Permission denied".
    Auto { message: String },
}

impl std::fmt::Display for Denied {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Denied::Blocked { action, resource } => {
                write!(
                    f,
                    "Permission denied: a rule blocks {action} for {resource}"
                )
            }
            Denied::Policy { message } => write!(f, "Permission denied: {message}"),
            Denied::Auto { message } => f.write_str(message),
            Denied::Declined { feedback: None } => write!(f, "The user declined this request."),
            Denied::Declined { feedback: Some(fb) } => {
                write!(f, "The user declined this request and said: {fb}")
            }
        }
    }
}

impl std::error::Error for Denied {}

/// A project's saved approvals read once (see [`Gate::durable_now`]).
pub struct DurableNow(Vec<Rule>, Vec<Rule>);

/// Rules granted to a session from outside its configuration for as long as
/// something holds them (a browser attachment's: see
/// [`crate::plugin::browser`]). They are read afresh at every request and
/// judged like saved approvals: after the configured, built-in and policy
/// denies, which they never lift, and never over a secret guard. Only their
/// plain allows for the [`GRANTABLE`] actions count ([`Gate::granted`]).
pub trait Granted: Send + Sync {
    fn rules(&self) -> Vec<Rule>;
}

/// The actions a [`Granted`] source may grant: a browser attachment's
/// (`browser` and `skill`, see [`crate::plugin::browser::rules`]), each
/// matched literally, so a grant whose action is a pattern is ignored.
pub const GRANTABLE: [&str; 2] = ["browser", "skill"];

/// Approvals saved by "always" and "for this session" answers. Shared, so
/// a session rebuilt from the store (after an interrupt, undo or agent
/// switch) keeps them. A clone shares them.
#[derive(Clone, Default)]
pub struct Approvals {
    /// The rules the answers saved.
    rules: Arc<Mutex<Vec<Rule>>>,
    /// The requests allowed "for this session" as written (#453): what a
    /// person's answer grants when it can save no rule, kept only while
    /// the session runs ([`crate::relayed::Grants`], as a headless agent
    /// keeps its senders', #450).
    as_written: Arc<crate::relayed::Grants>,
}

impl Approvals {
    /// The rules saved so far.
    pub fn lock(&self) -> std::sync::LockResult<std::sync::MutexGuard<'_, Vec<Rule>>> {
        self.rules.lock()
    }

    /// Whether `other` is these approvals, shared.
    pub fn same(&self, other: &Approvals) -> bool {
        Arc::ptr_eq(&self.rules, &other.rules)
    }
}

impl From<Vec<Rule>> for Approvals {
    /// Approvals holding `rules` as saved.
    fn from(rules: Vec<Rule>) -> Approvals {
        Approvals {
            rules: Arc::new(Mutex::new(rules)),
            as_written: Arc::default(),
        }
    }
}

/// Who [`Approvals::as_written`] holds grants for: the session's own
/// person, whatever the device (the terminal, a phone, an editor).
const OWN: &str = "";

/// The rules in force for a session plus approvals saved during it. A
/// clone shares the saved approvals and the asker.
#[derive(Clone)]
pub struct Gate {
    rules: Vec<Rule>,
    /// A read-only run ([`read_only`]): checked before every other rule.
    read_only: bool,
    saved: Approvals,
    asker: Arc<dyn Asker>,
    /// Where "always" answers are kept for the project, and its key.
    durable: Option<(Arc<crate::approvals::Book>, String)>,
    /// Rules granted for a while ([`Granted`]).
    granted: Option<Arc<dyn Granted>>,
    /// The session whose request started the turn now running, if another
    /// session's did (shared with clones, so a subagent's asks say so too).
    origin: Arc<Mutex<Option<String>>>,
    /// What no agent may change, even with approval (D92, D101): checked
    /// before every rule. Made from [`crate::host::protected_paths`] at
    /// the first check that needs it.
    protected: Arc<std::sync::OnceLock<telchar_ai::claude_agent::guard::Guard>>,
    /// The session whose bucket this gate's agent may read (D105): its
    /// own shared folder is read without asking, and every other
    /// session's bucket is refused ([`crate::session_bucket`]). `None`:
    /// no session's.
    bucket: Option<String>,
    /// The sessions' buckets as private entries, made at the first check
    /// that needs them.
    private: Arc<std::sync::OnceLock<telchar_ai::claude_agent::guard::Guard>>,
    /// Accept edits mode (D113), shared with clones: the root resources
    /// are named from and the project's boundary. `None`: off.
    accept_edits: Arc<Mutex<Option<AcceptEdits>>>,
    /// Auto mode (D113), shared with clones: what decides the calls the
    /// rules leave open. `None`: off.
    auto: Arc<Mutex<Option<Arc<crate::auto_mode::Judge>>>>,
    /// A subagent's gate follows its session's auto mode (D113): the
    /// session's slot, the subagent and where it works, and the judge made
    /// for it from the session's last one. A switch mid-turn reaches it.
    auto_from: Option<Arc<Follow>>,
}

/// What a subagent's gate follows of its session's auto mode.
struct Follow {
    slot: Arc<Mutex<Option<Arc<crate::auto_mode::Judge>>>>,
    agent: String,
    at: Option<AcceptEdits>,
    made: Mutex<Option<(Arc<crate::auto_mode::Judge>, Arc<crate::auto_mode::Judge>)>>,
}

impl Gate {
    pub fn new(rules: Vec<Rule>, asker: Arc<dyn Asker>) -> Self {
        Gate {
            rules,
            read_only: read_only(),
            saved: Approvals::default(),
            asker,
            durable: None,
            granted: None,
            origin: Arc::default(),
            protected: Arc::default(),
            bucket: None,
            private: Arc::default(),
            accept_edits: Arc::default(),
            auto: Arc::default(),
            auto_from: None,
        }
    }

    /// Turn auto mode (D113) on with `judge`, or off (`None`). Clones share
    /// it.
    pub fn set_auto(&self, judge: Option<Arc<crate::auto_mode::Judge>>) {
        *self.auto.lock().unwrap() = judge;
    }

    /// Auto mode's judge, while auto mode is on. A subagent's is made
    /// from its session's current one, so it switches with it.
    pub fn auto(&self) -> Option<Arc<crate::auto_mode::Judge>> {
        let Some(f) = &self.auto_from else {
            return self.auto.lock().unwrap().clone();
        };
        let parent = f.slot.lock().unwrap().clone()?;
        let mut made = f.made.lock().unwrap();
        if let Some((p, sub)) = made.as_ref() {
            if Arc::ptr_eq(p, &parent) {
                return Some(sub.clone());
            }
        }
        let sub = Arc::new(parent.for_subagent(&f.agent, f.at.clone()));
        *made = Some((parent, sub.clone()));
        Some(sub)
    }

    /// Make this (a subagent's) gate follow `parent`'s auto mode, as
    /// subagent `agent` working at `at` (D113).
    pub fn follow_auto(&mut self, parent: &Gate, agent: &str, at: Option<AcceptEdits>) {
        let slot = match &parent.auto_from {
            Some(f) => f.slot.clone(),
            None => parent.auto.clone(),
        };
        self.auto_from = Some(Arc::new(Follow {
            slot,
            agent: agent.to_string(),
            at,
            made: Mutex::default(),
        }));
    }

    /// Turn accept edits mode (D113) on, with where the session works,
    /// or off (`None`). Clones share it, so a subagent's gate made from
    /// this one follows it.
    pub fn set_accept_edits(&self, on: Option<AcceptEdits>) {
        *self.accept_edits.lock().unwrap() = on;
    }

    /// Whether accept edits mode is on.
    pub fn accepting_edits(&self) -> bool {
        self.accept_edits.lock().unwrap().is_some()
    }

    /// Accept edits (D113, decided 2026-12-10): a request that would ask
    /// runs without asking when it is an edit inside the project, or a
    /// plain `mkdir`, `touch`, `mv` or `cp` of paths inside it
    /// ([`file_command`]), none of them a [protected path](protected_path),
    /// and the only ask rules it meets are blanket ones (`edit: ask`,
    /// `*: ask`, resource `*`). A narrower ask rule, a secret guard, a path
    /// outside the project and every other action still ask; denies,
    /// policies, read-only runs and the hosting files refuse before this.
    fn accepts_edit(&self, req: &Request, layers: &[&[Rule]]) -> bool {
        let Some(at) = self.accept_edits.lock().unwrap().clone() else {
            return false;
        };
        if req.access.is_some() || req.resources.is_empty() {
            return false;
        }
        if self.guarded(&req.action, &req.resources) {
            return false;
        }
        let narrow_ask = |r: &str| {
            layers.iter().flat_map(|l| l.iter()).any(|rule| {
                rule.policy.is_none()
                    && rule.effect == Effect::Ask
                    && !(rule.resource == "*" && (rule.action == "*" || rule.action == req.action))
                    && wildcard::matches(&req.action, &rule.action, false)
                    && wildcard::matches(r, &rule.resource, ignores_case(&req.action))
            })
        };
        if req.resources.iter().any(|r| narrow_ask(r)) {
            return false;
        }
        match req.action.as_str() {
            "edit" => req.resources.iter().all(|r| {
                inside(r, &at.root, &at.boundary) && !protected_path(r, &at.root, &at.boundary)
            }),
            // Only the command exactly as written: one simple command, its
            // title the command itself (no operator split it, no
            // redirection was taken off it).
            "shell" => {
                req.resources.len() == 1
                    && req.title == format!("$ {}", req.resources[0])
                    && file_command(&req.resources[0], &at.cwd, &at.boundary)
            }
            _ => false,
        }
    }

    /// Let this gate's agent read session `owner`'s shared folder without
    /// asking (its own session's, or its root session's for a subagent),
    /// and no other session's bucket (D105).
    pub fn set_bucket(&mut self, owner: &str) {
        self.bucket = Some(owner.to_string());
        self.private = Arc::default();
    }

    /// The session whose shared folder this gate's agent may read.
    pub fn bucket_owner(&self) -> Option<&str> {
        self.bucket.as_deref()
    }

    /// Judge reads against `entries` (in
    /// [`crate::session_bucket::private_entries`] form) instead of this
    /// process's buckets (tests).
    pub fn set_private(&mut self, entries: &[String]) {
        let lock = std::sync::OnceLock::new();
        let _ = lock.set(telchar_ai::claude_agent::guard::Guard::new(
            entries,
            dirs::home_dir(),
        ));
        self.private = Arc::new(lock);
    }

    /// The private folders' guard (D105), for a search to skip other
    /// sessions' buckets while it walks ([`Guard::prunes`]).
    ///
    /// [`Guard::prunes`]: telchar_ai::claude_agent::guard::Guard::prunes
    pub fn private_walk(&self) -> &telchar_ai::claude_agent::guard::Guard {
        self.private_guard()
    }

    fn private_guard(&self) -> &telchar_ai::claude_agent::guard::Guard {
        self.private.get_or_init(|| {
            telchar_ai::claude_agent::guard::Guard::new(
                &crate::session_bucket::private_entries(
                    &crate::session_bucket::root(),
                    self.bucket.as_deref(),
                ),
                dirs::home_dir(),
            )
        })
    }

    /// The refusal when the request names another session's bucket (or
    /// the buckets' folder, or this session's bucket outside its shared
    /// folder), for any action but a shell command (whose text the shell
    /// check judges): D105. No rule, approval or answer lifts it. Only
    /// absolute resources are judged, as for the protected paths.
    fn private_refusal(&self, action: &str, resources: &[String]) -> Option<Denied> {
        if action == "shell" {
            return None;
        }
        let guard = self.private_guard();
        resources.iter().find_map(|r| {
            let p = r.strip_suffix("/*").unwrap_or(r);
            let p = std::path::Path::new(p);
            if !p.is_absolute() {
                return None;
            }
            guard
                .reads_private(p)
                .map(|message| Denied::Policy { message })
        })
    }

    /// The refusal when shell command `command`, run in `cwd`, names
    /// another session's bucket (D105), or has a glob that could match a
    /// file in one: best effort, as for the protected paths (`cd`
    /// followed, quotes read through); the sandbox is the floor under it.
    /// The session's own shared folder may be named.
    ///
    /// What the D105 checks don't catch: a command reaching a bucket in a
    /// way its text doesn't show (the sandbox still stops it here), and,
    /// through the D96 hook for Claude Code's own tools, a `Grep` or
    /// `Glob` from above Telchar's data folder (the home folder, say),
    /// which can't be told from any other search there. Telchar's own grep
    /// and glob skip other sessions' buckets wherever they search from.
    pub fn shell_private_refusal(&self, command: &str, cwd: &std::path::Path) -> Option<String> {
        self.private_guard().check_command(command, cwd)
    }

    /// Whether the request only reads this gate's own shared folder (D105):
    /// a `read`, or reaching outside the project to read, with every
    /// resource in it under each of its names. Allowed without asking.
    fn own_shared_read(&self, action: &str, resources: &[String], access: Option<Access>) -> bool {
        let reads =
            action == "read" || (action == "external_directory" && access != Some(Access::Write));
        if !reads || resources.is_empty() || self.bucket.is_none() {
            return false;
        }
        let guard = self.private_guard();
        resources.iter().all(|r| {
            let p = r.strip_suffix("/*").unwrap_or(r);
            guard.in_readable(std::path::Path::new(p))
        })
    }

    /// Judge changes against `entries` (in [`crate::host::protected_paths`]
    /// form) instead of this process's protected paths (tests).
    pub fn set_protected(&mut self, entries: &[String]) {
        let lock = std::sync::OnceLock::new();
        let _ = lock.set(telchar_ai::claude_agent::guard::Guard::new(
            entries,
            dirs::home_dir(),
        ));
        self.protected = Arc::new(lock);
    }

    /// The refusal when the request would change a protected path (the
    /// hosting files, D92; the headless agents' folders and login
    /// services, D101): an `edit` of one, or letting commands write a
    /// folder that is, lies in or holds one. No rule, approval, grant or
    /// `--auto` lifts it. Only absolute resources are judged: a path in
    /// the project is named relative to it, and its real path is named too
    /// when it differs.
    fn protected_refusal(
        &self,
        action: &str,
        resources: &[String],
        access: Option<Access>,
    ) -> Option<Denied> {
        let folder = action == "external_directory" && access == Some(Access::Write);
        if action != "edit" && !folder {
            return None;
        }
        let guard = self.protected.get_or_init(|| {
            telchar_ai::claude_agent::guard::Guard::new(
                &crate::host::protected_paths(),
                dirs::home_dir(),
            )
        });
        resources.iter().find_map(|r| {
            let dir = r.strip_suffix("/*").unwrap_or(r);
            let p = std::path::Path::new(dir);
            if !p.is_absolute() {
                return None;
            }
            let why = if folder {
                guard.protects_folder(p)
            } else {
                guard.protects(p)
            };
            why.map(|message| Denied::Policy { message })
        })
    }

    /// Make this gate read-only, or not, whatever the process is (tests).
    pub fn set_read_only(&mut self, on: bool) {
        self.read_only = on;
    }

    /// The refusal when this gate is read-only and the request isn't one a
    /// read-only run makes (see [`read_only_denial`]).
    fn read_only_refusal(&self, action: &str, resources: &[String]) -> Option<Denied> {
        (self.read_only && read_only_denial(action, resources)).then(|| Denied::Policy {
            message: READ_ONLY_MESSAGE.into(),
        })
    }

    /// A clone sharing everything but the origin, which is its own: for
    /// checks made beside a running turn (a headless agent screening a
    /// request while its own turn runs), so neither resets the other's.
    pub fn with_own_origin(&self) -> Gate {
        let mut g = self.clone();
        g.origin = Arc::default();
        g
    }

    /// Mark the turns that follow as started by another session's request
    /// (`Some(its name)`), or by the user (`None`).
    pub fn set_origin(&self, by: Option<String>) {
        *self.origin.lock().unwrap() = by;
    }

    /// Who started the turn now running, when another session did.
    pub fn origin(&self) -> Option<String> {
        self.origin.lock().unwrap().clone()
    }

    /// Judge requests with the rules `granted` holds at the time, too (see
    /// [`Granted`]), in place of any source set before.
    pub fn set_granted(&mut self, granted: Option<Arc<dyn Granted>>) {
        self.granted = granted;
    }

    /// The source of granted rules, to share with a copy of this gate.
    pub fn granted_source(&self) -> Option<Arc<dyn Granted>> {
        self.granted.clone()
    }

    /// The rules granted now: only plain allows for an action in
    /// [`GRANTABLE`], named literally, so a grant can add what the session
    /// may do only there, and never mark a rule built-in, a guard or a
    /// policy statement. A grant for `*`, `webfetch` or any other action
    /// is ignored.
    pub fn granted(&self) -> Vec<Rule> {
        let Some(g) = &self.granted else {
            return vec![];
        };
        g.rules()
            .into_iter()
            .filter(|r| {
                r.effect == Effect::Allow
                    && !r.builtin
                    && !r.guard
                    && r.policy.is_none()
                    && GRANTABLE.contains(&r.action.as_str())
            })
            .collect()
    }

    /// Keep "always" answers in `book` for the project `project`, and judge
    /// requests with the approvals saved there (read afresh each time, so
    /// an edit or removal applies at the next request).
    pub fn set_durable(&mut self, book: Arc<crate::approvals::Book>, project: String) {
        self.durable = Some((book, project));
    }

    /// The project's saved approvals, as rules.
    fn durable_rules(&self) -> Vec<Rule> {
        match &self.durable {
            Some((b, p)) => b.rules(p),
            None => vec![],
        }
    }

    /// The approvals saved so far; later "always" answers join them too.
    pub fn approvals(&self) -> Approvals {
        self.saved.clone()
    }

    /// Use `saved` (another gate's approvals) from now on. Approvals saved
    /// here before are kept in it.
    pub fn share_approvals(&mut self, saved: Approvals) {
        if self.saved.same(&saved) {
            return;
        }
        let mine = std::mem::take(&mut *self.saved.lock().unwrap());
        {
            let mut all = saved.lock().unwrap();
            for r in mine {
                if !all.contains(&r) {
                    all.push(r);
                }
            }
        }
        saved.as_written.adopt(&self.saved.as_written);
        self.saved = saved;
    }

    /// Replace the configured rules; saved approvals and the asker stay.
    pub fn set_rules(&mut self, rules: Vec<Rule>) {
        self.rules = rules;
    }

    /// Replace who answers permission requests (rules and "always" answers stay).
    pub fn set_asker(&mut self, asker: Arc<dyn Asker>) {
        self.asker = asker;
    }

    /// The asker, to share with child sessions.
    pub fn asker(&self) -> Arc<dyn Asker> {
        self.asker.clone()
    }

    /// Configured rules, then saved approvals. To judge a request, use
    /// [`Gate::allows`] or [`Gate::assert`], which check configured denies
    /// first; evaluating this list alone lets an approval hide a deny.
    pub fn rules(&self) -> Vec<Rule> {
        let mut all = self.rules.clone();
        all.extend(self.saved.lock().unwrap().iter().cloned());
        all.extend(self.durable_rules());
        all
    }

    /// Whether a secret guard applies to the request (see [`guarded`]).
    pub fn guarded(&self, action: &str, resources: &[String]) -> bool {
        guarded(action, resources, &self.rules) || person_only(action, resources)
    }

    /// [`Gate::guarded`] on its own, for an asker to keep (#473): it holds
    /// a copy of the gate's rules and never the gate's asker, so an asker
    /// that keeps it never keeps the gate asking through that asker, nor
    /// itself, alive. A later change to the gate's rules doesn't reach it,
    /// as it wouldn't reach a clone of the gate.
    pub fn guard(&self) -> impl Fn(&str, &[String]) -> bool + Send + Sync + 'static {
        let rules = self.rules.clone();
        move |action, resources| {
            guarded(action, resources, &rules) || person_only(action, resources)
        }
    }

    /// The configured rules (agent, config, session), without saved approvals.
    pub fn configured(&self) -> &[Rule] {
        &self.rules
    }

    /// Point the session's tool-output allowance at session `to` (see
    /// [`rescope_tool_output`]).
    pub fn rescope_tool_output(&mut self, from: &str, to: &str) {
        rescope_tool_output(&mut self.rules, from, to);
    }

    /// The approvals saved by "always" answers.
    pub fn saved(&self) -> Vec<Rule> {
        let mut all = self.saved.lock().unwrap().clone();
        all.extend(self.durable_rules());
        all
    }

    /// Allowed by rules alone, without asking. A configured deny wins over
    /// a saved approval, as in [`Gate::assert`].
    pub fn allows(&self, action: &str, resources: &[String]) -> bool {
        self.allows_given(action, resources, &self.durable_now())
    }

    /// The project's saved approvals as they are now, to judge many
    /// resources of one request (a search's files) with
    /// [`Gate::allows_given`] without reading them again for each.
    pub fn durable_now(&self) -> DurableNow {
        DurableNow(self.durable_rules(), self.granted())
    }

    /// [`Gate::allows`] with the project's saved approvals read before
    /// ([`Gate::durable_now`]).
    pub fn allows_given(&self, action: &str, resources: &[String], durable: &DurableNow) -> bool {
        if self.protected_refusal(action, resources, None).is_some() {
            return false;
        }
        if self.private_refusal(action, resources).is_some() {
            return false;
        }
        if self.read_only_refusal(action, resources).is_some() {
            return false;
        }
        if policy_denial(action, resources, &self.rules).is_some() {
            return false;
        }
        if person_only(action, resources) {
            return false;
        }
        if resources
            .iter()
            .any(|r| evaluate(action, r, &self.rules) == Effect::Deny)
        {
            return false;
        }
        if self.own_shared_read(action, resources, None) && !self.guarded(action, resources) {
            return true;
        }
        let saved = self.saved.lock().unwrap();
        evaluate_all_layers(
            action,
            resources,
            &[&self.rules, &saved, &durable.1, &durable.0],
        ) == Effect::Allow
    }

    /// Refuse only when a configured rule denies the request; never asks.
    /// Used for follow-up requests the user already approved the start of,
    /// such as `webfetch` redirect targets (OpenCode's `assertNotDenied`).
    pub fn assert_not_denied(&self, action: &str, resources: &[String]) -> Result<(), Denied> {
        if let Some(d) = self.protected_refusal(action, resources, None) {
            return Err(d);
        }
        if let Some(d) = self.private_refusal(action, resources) {
            return Err(d);
        }
        if let Some(d) = self.read_only_refusal(action, resources) {
            return Err(d);
        }
        if let Some(message) = policy_denial(action, resources, &self.rules) {
            return Err(Denied::Policy { message });
        }
        for r in resources {
            if evaluate(action, r, &self.rules) == Effect::Deny {
                return Err(Denied::Blocked {
                    action: action.into(),
                    resource: r.clone(),
                });
            }
        }
        Ok(())
    }

    /// Allow, ask, or refuse. Configured denies are checked before saved
    /// approvals, so "always allow" can never override an explicit deny.
    pub fn assert(&self, req: &Request) -> Result<(), Denied> {
        self.assert_as(req, true)
    }

    /// Whether to take in a request from another session (`bus_receive`,
    /// `tailbus_receive`): the same order as [`Gate::assert`], judged as
    /// in Build mode, since it is no model's call and happens before any
    /// turn (D113). Only the intake sites call this; a tool call with the
    /// same action name (an MCP tool `bus_receive`, say) goes through
    /// [`Gate::assert`], auto mode's classifier included.
    pub fn assert_receive(&self, req: &Request) -> Result<(), Denied> {
        self.assert_as(req, false)
    }

    /// Whether to send a relayed turn's reply to its own request's sender
    /// (#457): a `bus_send` response or progress note, or a tailbus
    /// `msg_send` with no attachments, whose `reply_to` is the request
    /// the turn serves and whose recipient is its sender. Telchar sends
    /// that sender the turn's answer itself when the model doesn't, with
    /// no check, so the model's own reply is judged as in Build mode, as
    /// taking the request in was ([`Gate::assert_receive`]): refusals and
    /// deny rules still refuse it and ask rules ask, but auto mode's
    /// classifier never sees it. Only the session's reply sites call
    /// this, after checking it is such a reply.
    pub fn assert_own_reply(&self, req: &Request) -> Result<(), Denied> {
        self.assert_as(req, false)
    }

    fn assert_as(&self, req: &Request, judged: bool) -> Result<(), Denied> {
        if let Some(d) = self.protected_refusal(&req.action, &req.resources, req.access) {
            return Err(d);
        }
        if let Some(d) = self.private_refusal(&req.action, &req.resources) {
            return Err(d);
        }
        if let Some(d) = self.read_only_refusal(&req.action, &req.resources) {
            return Err(d);
        }
        if let Some(message) = policy_denial(&req.action, &req.resources, &self.rules) {
            return Err(Denied::Policy { message });
        }
        for r in &req.resources {
            if evaluate(&req.action, r, &self.rules) == Effect::Deny {
                return Err(Denied::Blocked {
                    action: req.action.clone(),
                    resource: r.clone(),
                });
            }
        }
        // The session's own shared folder (D105): read without asking.
        if self.own_shared_read(&req.action, &req.resources, req.access)
            && !self.guarded(&req.action, &req.resources)
        {
            return Ok(());
        }
        // Only a person may approve it: no rule, approval or grant does.
        if person_only(&req.action, &req.resources) {
            return match self.ask(req) {
                Reply::Once(_) | Reply::Session(_) | Reply::Always(_) => Ok(()),
                Reply::Reject(feedback) => Err(Denied::Declined { feedback }),
            };
        }
        // Auto mode (D113): the rules without the broad allows, the fast
        // path, then the classifier. Everything above refused first.
        if let Some(judge) = self.auto().filter(|_| judged) {
            return self.assert_auto(req, &judge);
        }
        let durable = self.durable_rules();
        // Granted rules are judged here, after the configured denies above:
        // like a saved approval, a grant cannot lift one or a secret guard.
        let granted = self.granted();
        let effect = {
            let saved = self.saved.lock().unwrap();
            evaluate_all_layers(
                &req.action,
                &req.resources,
                &[&self.rules, &saved, &granted, &durable],
            )
        };
        match effect {
            Effect::Allow => Ok(()),
            Effect::Deny => Err(Denied::Blocked {
                action: req.action.clone(),
                resource: req.resources.join(", "),
            }),
            Effect::Ask if self.allowed_as_written(req) => Ok(()),
            Effect::Ask if self.accepts_edit(req, &[&self.rules, &granted, &durable]) => Ok(()),
            Effect::Ask => self.keep(req, self.ask(req)),
        }
    }

    /// Auto mode's order (D113), after the refusals [`Gate::assert`] made
    /// first (read-only, the hosting files, policies, deny rules) and the
    /// asks only a person answers (`telchar headless sign`):
    ///
    /// 1. the rules, with the broad allows dropped
    ///    ([`crate::auto_mode::dropped`]): a narrow allow runs the call
    ///    (but never a write to a protected path), a deny refuses it;
    /// 2. an ask rule, or a secret guard, asks a person as in Build mode;
    /// 3. the fast path runs reads, searches and edits in the project;
    /// 4. the classifier decides the rest; paused, a person is asked.
    fn assert_auto(&self, req: &Request, judge: &crate::auto_mode::Judge) -> Result<(), Denied> {
        use crate::auto_mode::{dropped, Decision};
        let keep =
            |l: &[Rule]| -> Vec<Rule> { l.iter().filter(|r| !dropped(r)).cloned().collect() };
        let rules = keep(&self.rules);
        let saved = keep(&self.saved.lock().unwrap());
        let granted = keep(&self.granted());
        let durable = keep(&self.durable_rules());
        let layers: [&[Rule]; 4] = [&rules, &saved, &granted, &durable];
        let protected = judge.protected_write(req);
        match evaluate_all_layers(&req.action, &req.resources, &layers) {
            Effect::Deny => {
                return Err(Denied::Blocked {
                    action: req.action.clone(),
                    resource: req.resources.join(", "),
                })
            }
            Effect::Allow if !protected => return Ok(()),
            // Allowed as written for the session (#453), as a rule an
            // answer saved would be.
            _ if !protected && self.allowed_as_written(req) => return Ok(()),
            _ => {}
        }
        if self.guarded(&req.action, &req.resources)
            || explicit_ask(&req.action, &req.resources, &layers)
        {
            return self.keep(req, self.ask(req));
        }
        if judge.fast_path(req) {
            return Ok(());
        }
        match judge.decide(req) {
            Decision::Allow => Ok(()),
            Decision::Block(message) => Err(Denied::Auto { message }),
            Decision::Ask { countdown } => {
                let reply = if countdown {
                    match self.ask_counting(req, judge.countdown()) {
                        Some(r) => r,
                        None => {
                            judge.note_expired(req);
                            return Err(Denied::Auto {
                                message: crate::auto_mode::EXPIRED_MODEL.into(),
                            });
                        }
                    }
                } else {
                    self.ask(req)
                };
                // Approving a call asked while paused resumes auto mode.
                if reply.allows() {
                    judge.state().resume();
                }
                self.keep(req, reply)
            }
        }
    }

    /// Ask about `req` while a countdown runs ([`Countdown`], D113): the
    /// prompt shows it, an arrow key stops it, and when it runs out first
    /// the prompt closes. `None` then.
    fn ask_counting(&self, req: &Request, wait: std::time::Duration) -> Option<Reply> {
        let cd = Countdown::new(wait);
        let race: crate::race::Race<Reply> = crate::race::Race::new(false);
        {
            let (race, cd) = (race.clone(), cd.clone());
            std::thread::spawn(move || cd.run_out(&race));
        }
        let by = self.origin();
        let mine = {
            let _shown = Counting::set(Some(cd.clone()));
            let _plain = self.unmarked_if_guarded(req);
            match crate::plugin::active().permission(req) {
                Some(r) => Some(r),
                None => self.asker.ask_racing(req, by.as_deref(), &race),
            }
        };
        let reply = match mine {
            Some(r) => {
                // Settled here too, so the countdown's thread ends.
                race.settle(r.clone(), crate::race::Answerer::terminal());
                r
            }
            None if cd.expired() => return None,
            None => race.won().map(|(r, _)| r).unwrap_or(Reply::Reject(None)),
        };
        Some(match (reply, by.is_some()) {
            (Reply::Always(c), true) => Reply::Session(c),
            (r, _) => r,
        })
    }

    /// What an answer to `req` does: allow it once, for the session or
    /// always (saving what may be saved), or refuse it.
    fn keep(&self, req: &Request, reply: Reply) -> Result<(), Denied> {
        {
            match reply {
                Reply::Once(_) => Ok(()),
                Reply::Session(_) => {
                    if !self.guarded(&req.action, &req.resources) {
                        let mut saved = self.saved.lock().unwrap();
                        for s in safe_saves(req) {
                            saved.push(Rule::new(&req.action, &s, Effect::Allow));
                        }
                        drop(saved);
                        self.allow_as_written(req);
                    }
                    Ok(())
                }
                Reply::Always(_) => {
                    // No saved approval lifts a secret guard: save nothing.
                    let saves = if self.guarded(&req.action, &req.resources) {
                        Vec::new()
                    } else {
                        safe_saves(req)
                    };
                    // Kept for the project when there is a database; else
                    // for this session. A failed write keeps it for the
                    // session.
                    let kept = match &self.durable {
                        Some((b, p)) => b.add(p, &req.action, &saves).is_ok(),
                        None => false,
                    };
                    // Nothing to save (#453): the request as written is
                    // allowed for the session, as "for this session" would.
                    if saves.is_empty() && !self.guarded(&req.action, &req.resources) {
                        self.allow_as_written(req);
                    }
                    if !kept {
                        let mut saved = self.saved.lock().unwrap();
                        for s in saves {
                            saved.push(Rule::new(&req.action, &s, Effect::Allow));
                        }
                    }
                    Ok(())
                }
                Reply::Reject(feedback) => Err(Denied::Declined { feedback }),
            }
        }
    }
}

/// A plugin's answer to a prompt Claude Code asks (D96), which no person
/// saw: when the relay marked the prompt as saving a rule with no limit
/// ([`saving_unlimited`], #301, #359), say so ([`SavingUnlimited::unseen`]),
/// so the answer saves the prompt's other rules but never that one. The
/// reply itself is the plugin's.
fn unseen(reply: Reply) -> Reply {
    if relayed() && saves_unlimited() {
        UNSEEN.with(|u| u.set(true));
    }
    reply
}

impl Gate {
    /// Ask the user about `req` as [`Gate::assert`] would once its rules
    /// leave it to the user, without judging it by any rule: for prompts
    /// another program's rules raised (Claude Code's own, D96).
    pub fn ask_user(&self, req: &Request) -> Reply {
        self.ask(req)
    }

    /// [`Gate::ask_user`], closed wherever it shows once `race` is won
    /// elsewhere (Claude Code withdrew the prompt, #203): `None` then.
    pub fn ask_user_racing(&self, req: &Request, race: &crate::race::Race<Reply>) -> Option<Reply> {
        let by = self.origin();
        let plugin = if person_only(&req.action, &req.resources) || step_limit_asked() {
            None
        } else {
            crate::plugin::active().permission(req)
        };
        let reply = match plugin {
            Some(r) => unseen(r),
            None => self.asker.ask_racing(req, by.as_deref(), race)?,
        };
        Some(match (reply, by.is_some()) {
            (Reply::Always(c), true) => Reply::Session(c),
            (r, _) => r,
        })
    }

    /// Ask a person about `req`, which no rule can decide (a command whose
    /// folder or target is only known when it runs, asked about its own
    /// text): a plugin first, then the asker, as [`Gate::assert`] asks.
    /// Allowed for the session as written already (#453), it isn't asked
    /// (`Once`); answered "for this session", or "always", which can save
    /// no rule for it, it is allowed so from now on, when its asking site
    /// marked it ([`exact_session_grant`]) and no secret's guard covers it.
    pub fn ask_unruled(&self, req: &Request) -> Reply {
        if self.allowed_as_written(req) {
            return Reply::Once(None);
        }
        let reply = self.ask(req);
        if matches!(reply, Reply::Session(_) | Reply::Always(_))
            && !self.guarded(&req.action, &req.resources)
        {
            self.allow_as_written(req);
        }
        reply
    }

    /// Whether a person allowed `req` for the session as written already
    /// (#453): only a request its asking site marked as fully decided by
    /// its text ([`crate::relayed::grants::grants_itself`]), and never one
    /// a secret's guard covers.
    fn allowed_as_written(&self, req: &Request) -> bool {
        crate::relayed::grants::grants_itself(req)
            && self
                .saved
                .as_written
                .covers(OWN, req, &|a, r| self.guarded(a, r))
    }

    /// Allow `req` as written for the rest of the session, when its
    /// asking site marked it so ([`crate::relayed::Grants::grant`]), and
    /// no secret's guard covers it; no rule is saved.
    fn allow_as_written(&self, req: &Request) {
        if crate::relayed::grants::grants_itself(req) {
            self.saved
                .as_written
                .grant(OWN, req, None, &|a, r| self.guarded(a, r));
        }
    }

    /// While the result lives, a request a secret's guard covers is not
    /// marked as grantable as written on this thread, so no prompt offers
    /// what its answer could never keep.
    fn unmarked_if_guarded(&self, req: &Request) -> Option<ExactGrant> {
        (exact_grant_marked() && self.guarded(&req.action, &req.resources))
            .then(|| exact_session_grant(false))
    }

    /// Ask about `req`: a plugin first, then the asker, saying who asked
    /// when another session's request started the turn. Another session
    /// can never be why a rule is saved, so "always" counts as "for this
    /// session" then.
    fn ask(&self, req: &Request) -> Reply {
        let by = self.origin();
        // A plugin never answers for a person.
        let plugin = if person_only(&req.action, &req.resources) || step_limit_asked() {
            None
        } else {
            crate::plugin::active().permission(req)
        };
        let reply = plugin.unwrap_or_else(|| {
            let _plain = self.unmarked_if_guarded(req);
            match &by {
                Some(b) => self.asker.ask_for(req, b),
                None => self.asker.ask(req),
            }
        });
        match (reply, by.is_some()) {
            (Reply::Always(c), true) => Reply::Session(c),
            (r, _) => r,
        }
    }
}

/// Where accept edits mode (D113) applies: the root an edit's resources
/// are named from, the folder shell commands run in, and the project's
/// boundary nothing may reach past.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AcceptEdits {
    pub root: std::path::PathBuf,
    pub cwd: std::path::PathBuf,
    pub boundary: std::path::PathBuf,
}

/// Whether `resource` (relative to `base`) is inside the project's
/// `boundary`: relative, with no `..`, under the boundary once joined to
/// `base`, and still under it once symlinks in the part that exists are
/// resolved (a link out of the project doesn't count as inside).
pub(crate) fn inside(resource: &str, base: &std::path::Path, boundary: &std::path::Path) -> bool {
    resolved_inside(resource, base, boundary).is_some()
}

/// [`inside`], giving the path relative to the boundary, resolved.
fn resolved_inside(
    resource: &str,
    base: &std::path::Path,
    boundary: &std::path::Path,
) -> Option<std::path::PathBuf> {
    let p = std::path::Path::new(resource);
    if resource.is_empty() || resource.starts_with('~') || p.is_absolute() {
        return None;
    }
    if p.components().any(|c| {
        !matches!(
            c,
            std::path::Component::Normal(_) | std::path::Component::CurDir
        )
    }) {
        return None;
    }
    let full = base.join(p);
    if !full.starts_with(boundary) {
        return None;
    }
    let real_boundary = boundary
        .canonicalize()
        .unwrap_or_else(|_| boundary.to_path_buf());
    // The deepest part that exists, resolved, and the rest as written.
    let mut existing = full.clone();
    let mut rest = Vec::new();
    while !existing.exists() {
        let name = existing.file_name()?.to_os_string();
        rest.push(name);
        if !existing.pop() {
            return None;
        }
    }
    let mut real = existing.canonicalize().ok()?;
    for n in rest.into_iter().rev() {
        real.push(n);
    }
    // A boundary that doesn't exist (tests) compares as written.
    let (real, root) = if boundary.exists() {
        (real, real_boundary)
    } else {
        (full, boundary.to_path_buf())
    };
    real.strip_prefix(&root)
        .ok()
        .map(std::path::Path::to_path_buf)
}

/// The folders and files accept edits never writes without asking (D113),
/// wherever they are in the project. From Claude Code's permission modes
/// (https://code.claude.com/docs/en/permission-modes), as
/// docs/design/auto-mode.md lists them for auto mode's fast path, with
/// Telchar's own `.telchar/` and project `telchar.json[c]`, and every shell
/// rc and profile file.
const PROTECTED_DIRS: &[&str] = &[
    ".git",
    ".claude",
    ".telchar",
    ".vscode",
    ".idea",
    ".husky",
    ".devcontainer",
];
const PROTECTED_FILES: &[&str] = &[
    "AGENTS.md",
    "CLAUDE.md",
    "telchar.json",
    "telchar.jsonc",
    ".gitconfig",
    ".npmrc",
    ".mcp.json",
    ".profile",
    ".bashrc",
    ".bash_profile",
    ".bash_login",
    ".bash_logout",
    ".zshrc",
    ".zshenv",
    ".zprofile",
    ".zlogin",
    ".zlogout",
    ".cshrc",
    ".tcshrc",
    ".kshrc",
    ".login",
    ".logout",
    "config.fish",
];

/// Whether `resource` (relative to `base`) names a protected path
/// ([`PROTECTED_DIRS`], [`PROTECTED_FILES`]), as written or once its
/// symlinks are resolved. Compared without case: macOS's file system
/// doesn't tell `.GIT` from `.git`.
pub(crate) fn protected_path(
    resource: &str,
    base: &std::path::Path,
    boundary: &std::path::Path,
) -> bool {
    let hit = |p: &std::path::Path| {
        let names: Vec<String> = p
            .components()
            .filter_map(|c| match c {
                std::path::Component::Normal(n) => Some(n.to_string_lossy().into_owned()),
                _ => None,
            })
            .collect();
        let last = names.len().saturating_sub(1);
        names.iter().enumerate().any(|(i, n)| {
            PROTECTED_DIRS.iter().any(|d| n.eq_ignore_ascii_case(d))
                || (i == last && PROTECTED_FILES.iter().any(|f| n.eq_ignore_ascii_case(f)))
        })
    };
    hit(std::path::Path::new(resource))
        || resolved_inside(resource, base, boundary).is_some_and(|r| hit(&r))
}

/// Whether `command` is a plain `mkdir`, `touch`, `mv` or `cp` that
/// accept edits runs (D113): only plain words (no quotes, operators,
/// redirection, substitution, globs, `~` or variables), a few harmless
/// options, and every path inside the project (relative to `cwd`) and
/// not protected.
pub fn file_command(command: &str, cwd: &std::path::Path, boundary: &std::path::Path) -> bool {
    let plain = |c: char| c.is_ascii_alphanumeric() || "._/-+@%:,= ".contains(c);
    if !command.chars().all(plain) {
        return false;
    }
    let words: Vec<&str> = command.split(' ').filter(|w| !w.is_empty()).collect();
    let Some((name, args)) = words.split_first() else {
        return false;
    };
    let (options, least): (&[&str], usize) = match *name {
        "mkdir" => (&["-p", "-v"], 1),
        "touch" => (&[], 1),
        "mv" => (&["-n", "-v"], 2),
        "cp" => (&["-r", "-R", "-p", "-n", "-v"], 2),
        _ => return false,
    };
    let mut paths = 0;
    for a in args {
        if a.starts_with('-') {
            if !options.contains(a) {
                return false;
            }
            continue;
        }
        if !inside(a, cwd, boundary) || protected_path(a, cwd, boundary) {
            return false;
        }
        paths += 1;
    }
    paths >= least
}

/// What answering "always" to `req` saves, as resource patterns for its
/// action: shown in permission prompts.
pub fn always_saves(req: &Request) -> Vec<String> {
    safe_saves(req)
}

/// Why a front end refused a prompt it showed nobody: no client was there
/// to take it (`telchar serve`, an editor).
pub const NO_CLIENT: &str = "No client is connected to approve this.";

/// How the refusal of a prompt nobody answered in time starts (a phone's
/// `remote.prompt_timeout`).
pub const NOBODY_ANSWERED_WITHIN: &str = "Nobody answered within ";

/// Whether a refusal's reason says nobody was there to answer, rather than
/// that a person refused: a prompt Claude Code relays then gets "Nobody can
/// approve this now" (D109).
pub fn nobody_answered(reason: &str) -> bool {
    reason == NO_CLIENT || reason.starts_with(NOBODY_ANSWERED_WITHIN)
}

thread_local! {
    static BETWEEN: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// While it lives, the prompt asked on this thread comes between the
/// session's turns (a Claude Code background agent's, D109): an asker
/// that finds nobody to take it refuses with [`NO_CLIENT`] rather than as
/// a person's refusal.
pub struct BetweenTurns(bool);

/// Mark the prompts asked on this thread, until the result is dropped, as
/// coming between turns.
pub fn between_turns() -> BetweenTurns {
    BetweenTurns(BETWEEN.with(|r| r.replace(true)))
}

impl Drop for BetweenTurns {
    fn drop(&mut self) {
        BETWEEN.with(|r| r.set(self.0));
    }
}

/// Whether the prompt being asked on this thread comes between turns.
pub fn asked_between_turns() -> bool {
    BETWEEN.with(|r| r.get())
}

/// A plan Claude Code asks to start on (`ExitPlanMode`, D112), as its
/// prompt's title holds it ([`plan_title`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Plan<'a> {
    /// Who asks, when it isn't the turn on screen: a background agent's
    /// heading, or a turn Claude Code started by itself.
    pub heading: Option<&'a str>,
    /// Claude Code's reason for asking, on one line, if it gave one.
    pub reason: Option<&'a str>,
    /// The plan, markdown as Claude wrote it.
    pub text: &'a str,
}

/// The title of a plan approval asked under `heading` (D112): the plan on
/// the lines after the first, so its markdown never mixes with the
/// reason, which stays on the first line.
pub fn plan_title(heading: &str, reason: Option<&str>, plan: &str) -> String {
    let reason = reason
        .map(|r| format!(" ({})", r.replace(['\n', '\r'], " ")))
        .unwrap_or_default();
    format!("{heading}ExitPlanMode{reason}:\n{plan}")
}

/// The plan of a prompt Claude Code asks to leave its plan mode with
/// (`ExitPlanMode`, D112), from its [`plan_title`]: shown as markdown and
/// answered with the plan options. `None` for any other prompt; only a
/// relayed one is a plan.
pub fn plan_of(req: &Request, relayed: bool) -> Option<Plan<'_>> {
    if !relayed || req.action != "ExitPlanMode" {
        return None;
    }
    let t = req.title.as_str();
    let own = telchar_ai::claude_agent::relay::OWN_TURN_HEADING;
    let (heading, rest) = if let Some(r) = t.strip_prefix(CLAUDE_CODE_ASKS) {
        (None, r)
    } else if let Some(r) = t.strip_prefix(own) {
        (Some(own), r)
    } else {
        // A background agent's: its description has no `"` in it (they
        // are made `'`).
        let d = t.strip_prefix("Background agent \"")?;
        let end = t.len() - d.len() + d.find("\" asks: ")? + "\" asks: ".len();
        (Some(&t[..end]), &t[end..])
    };
    let rest = rest.strip_prefix("ExitPlanMode")?;
    let (first, text) = rest.split_once('\n')?;
    let reason = match first.strip_suffix(':')? {
        "" => None,
        r => Some(r.strip_prefix(" (")?.strip_suffix(')')?),
    };
    Some(Plan {
        heading,
        reason,
        text,
    })
}

/// A plan approval's options (D112): Claude Code's, but for auto mode and
/// accepting edits, which arrive with D113.
pub const PLAN_YES: &str = "Yes, and manually approve edits";
/// A plan approval's No: Claude keeps planning, told what to change by a
/// comment.
pub const PLAN_NO: &str = "No, keep planning";

/// The action of the ask at a step limit someone set, where a person
/// watches (D120): "Keep going?". Only Telchar's own loop asks it, marked
/// by [`asking_step_limit`]: a tool whose action has the same name is an
/// ordinary ask.
pub const STEP_LIMIT: &str = "step_limit";
/// The step limit ask's No: the summary step runs with tools off (D120).
pub const STEP_LIMIT_NO: &str = "No, stop and summarize";

/// `n` steps, in words: `1 step`, `50 steps`.
pub fn steps_word(n: u32) -> String {
    format!("{n} step{}", if n == 1 { "" } else { "s" })
}

/// The step limit ask (D120) for limit `n`: its count is the title's, and
/// its one resource, for the options to name.
pub fn step_limit_request(n: u32) -> Request {
    Request {
        action: STEP_LIMIT.into(),
        resources: vec![n.to_string()],
        save: Vec::new(),
        title: format!("Reached the step limit ({}). Keep going?", steps_word(n)),
        access: None,
    }
}

/// The step limit ask's Yes (D120): another full block of steps.
pub fn step_limit_yes(req: &Request) -> String {
    match req.resources.first().and_then(|n| n.parse::<u32>().ok()) {
        Some(n) => format!("Yes, {n} more step{}", if n == 1 { "" } else { "s" }),
        None => "Yes".into(),
    }
}

/// The step limit ask's options (D120), first first, each with the reply
/// that answers it: Yes (`once`) and No (`reject`). Nothing is
/// remembered, and no comment has anywhere to go.
pub fn step_limit_options(req: &Request) -> Vec<(String, &'static str)> {
    vec![
        (step_limit_yes(req), "once"),
        (STEP_LIMIT_NO.into(), "reject"),
    ]
}

thread_local! {
    static STEP_LIMIT_ASK: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static STEP_LIMIT_STOP: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// While it lives, the prompt asked on this thread is the step limit ask
/// (D120). Only the session's own loop makes one, never a tool.
pub struct AskingStepLimit {
    asking: bool,
    stop: bool,
}

/// Mark the prompt asked on this thread, until the result is dropped, as
/// the step limit ask (D120).
pub fn asking_step_limit() -> AskingStepLimit {
    AskingStepLimit {
        asking: STEP_LIMIT_ASK.with(|r| r.replace(true)),
        stop: STEP_LIMIT_STOP.with(|r| r.replace(false)),
    }
}

impl AskingStepLimit {
    /// Whether the front end stopped the turn while the step limit ask was
    /// open ([`stop_at_step_limit`]): the turn ends with no summary step.
    pub fn stopped(&self) -> bool {
        STEP_LIMIT_STOP.with(|r| r.get())
    }
}

impl Drop for AskingStepLimit {
    fn drop(&mut self) {
        STEP_LIMIT_ASK.with(|r| r.set(self.asking));
        STEP_LIMIT_STOP.with(|r| r.set(self.stop));
    }
}

/// Said by a front end whose turn is being stopped (Esc, an abort) while
/// it asks the step limit ask on this thread (D120): its refusal is a
/// stop, not No, so no summary step is sent before the abort lands.
/// Nothing outside a step limit ask.
pub fn stop_at_step_limit() {
    if step_limit_asked() {
        STEP_LIMIT_STOP.with(|r| r.set(true));
    }
}

/// Whether the prompt being asked on this thread is the step limit ask
/// (D120): only a person answers it, never `--auto`, a plugin or a rule.
pub fn step_limit_asked() -> bool {
    STEP_LIMIT_ASK.with(|r| r.get())
}

/// Option 2 of a permission ask (D112), "don't ask again", when anything
/// would be remembered: its label and the rows under it (what a Claude
/// Code prompt saves, each where it applies, D108). `None` when nothing
/// would be (no rule matches only this call, the signing plan, a Claude
/// Code prompt it suggests nothing for, or a plan approval): then only
/// Yes and No are offered. `peer`: a turn another session started, or a
/// headless agent's ask, where it is "for this session", never saved
/// (D24).
pub fn remember_option(req: &Request, relayed: bool, peer: bool) -> Option<(String, Vec<String>)> {
    let saves = always_saves(req);
    if req.save.is_empty() || saves.is_empty() || plan_of(req, relayed).is_some() {
        return None;
    }
    if relayed {
        let rows = if peer {
            telchar_ai::claude_agent::relay::for_session(&saves)
        } else {
            saves
        };
        return (!rows.is_empty()).then(|| ("Yes, and don't ask again for:".to_string(), rows));
    }
    let rule = format!("{}: {}", req.action, saves.join(", "));
    Some(if peer {
        (format!("Yes, for this session: {rule}"), Vec::new())
    } else {
        (
            format!("Yes, and don't ask again for: {rule} (this project)"),
            Vec::new(),
        )
    })
}

/// The option that allows `req` for the rest of the session as written
/// (#453), offered where "always" would save no rule and the asking site
/// marked the request as fully decided by its text
/// ([`crate::relayed::grants::offers_itself`]): the identical request is
/// not asked again while the session runs, and nothing is saved. Worded
/// as a headless agent's sender sees it (#450).
pub fn as_written_option(req: &Request) -> String {
    format!(
        "Yes, for this session: {}: {}",
        req.action,
        req.resources.join(", ")
    )
}

/// The options of a permission ask a phone may answer (D112,
/// `ask_comment`), as the terminal words them, first first, each with the
/// reply that answers it. Telchar's own prompt's "don't ask again" saves
/// a rule, which only the terminal gives (D42), so it isn't listed; nor
/// is "always" where the hub would refuse it (`always`: the event offers
/// it). A plan approval has only its Yes and No. A request "for this
/// session" allows as written ([`as_written_option`], #453) offers that,
/// answered "session": it saves no rule. Call on the thread asking.
pub fn phone_options(
    req: &Request,
    relayed: bool,
    peer: bool,
    always: bool,
) -> Vec<(String, &'static str)> {
    if plan_of(req, relayed).is_some() {
        return vec![(PLAN_YES.into(), "once"), (PLAN_NO.into(), "reject")];
    }
    let mut out = vec![("Yes".to_string(), "once")];
    if let Some((label, _)) = remember_option(req, relayed, peer) {
        if peer {
            out.push((label, "session"));
        } else if relayed && always {
            out.push((label, "always"));
        }
    } else if !relayed && crate::relayed::grants::offers_itself(req) {
        // It saves no rule (#453): a phone may give it too.
        out.push((as_written_option(req), "session"));
    }
    out.push(("No".into(), "reject"));
    out
}

thread_local! {
    static EXACT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// While it lives, the prompts asked on this thread may be granted "for
/// this session" as written, by a headless agent's sender (#450): the
/// asking site says the request's text fully decides what it does (a
/// shell command with no expansion, substitution or computed part). Off
/// by default: no other ask is ever granted as itself.
pub struct ExactGrant(bool);

/// Mark the prompts asked on this thread, until the result is dropped, as
/// fully decided by their text (see [`ExactGrant`]); `on` false leaves
/// them unmarked.
pub fn exact_session_grant(on: bool) -> ExactGrant {
    ExactGrant(EXACT.with(|r| r.replace(on)))
}

impl Drop for ExactGrant {
    fn drop(&mut self) {
        EXACT.with(|r| r.set(self.0));
    }
}

/// Whether the prompt being asked on this thread may be granted as
/// written ([`exact_session_grant`]).
pub fn exact_grant_marked() -> bool {
    EXACT.with(|r| r.get())
}

/// How the title of a prompt Claude Code asks (D96) starts. Only for
/// people to read: what Telchar does with a prompt goes by [`relayed`],
/// never by its title.
pub const CLAUDE_CODE_ASKS: &str = "Claude Code asks: ";

thread_local! {
    static RELAYING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// While it lives, the prompts asked on this thread are Claude Code's own,
/// relayed by Telchar (D96): a phone may answer them "always" (D108).
/// Only Telchar's relay makes one; nothing a model writes can.
pub struct Relaying(bool);

/// Mark the prompts asked on this thread, until the result is dropped, as
/// Claude Code's own.
pub fn relaying() -> Relaying {
    Relaying(RELAYING.with(|r| r.replace(true)))
}

impl Drop for Relaying {
    fn drop(&mut self) {
        RELAYING.with(|r| r.set(self.0));
    }
}

/// Whether the prompt being asked on this thread is one Claude Code asks,
/// relayed by Telchar.
pub fn relayed() -> bool {
    RELAYING.with(|r| r.get())
}

thread_local! {
    static UNLIMITED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static UNSEEN: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// While it lives, the prompt Claude Code asks on this thread would save a
/// rule with no limit (every file, every shell command, every web address,
/// a whole MCP server…) if answered "always" or "for this session" (#301,
/// #359). Only Telchar's relay makes one, from the rules it parsed, never
/// from a line's text.
pub struct SavingUnlimited {
    unlimited: bool,
    unseen: bool,
}

/// Mark the prompt asked on this thread, until the result is dropped, as
/// saving a rule with no limit.
pub fn saving_unlimited() -> SavingUnlimited {
    SavingUnlimited {
        unlimited: UNLIMITED.with(|r| r.replace(true)),
        unseen: UNSEEN.with(|r| r.replace(false)),
    }
}

impl SavingUnlimited {
    /// Whether a plugin answered the prompt, so no person saw it (#301):
    /// its answer saves the prompt's other rules, never a rule with no
    /// limit.
    pub fn unseen(&self) -> bool {
        UNSEEN.with(|r| r.get())
    }
}

impl Drop for SavingUnlimited {
    fn drop(&mut self) {
        UNLIMITED.with(|r| r.set(self.unlimited));
        UNSEEN.with(|r| r.set(self.unseen));
    }
}

/// Whether the prompt asked on this thread is marked [`saving_unlimited`].
fn saves_unlimited() -> bool {
    UNLIMITED.with(|r| r.get())
}

/// The countdown a paused auto mode's ask runs (D113): after 3 blocks in
/// a row, the call is blocked when nobody answers within two minutes; an
/// arrow key stops it. Cheap to clone; clones share it.
#[derive(Debug, Clone)]
pub struct Countdown(Arc<CountdownInner>);

#[derive(Debug)]
struct CountdownInner {
    deadline: std::time::Instant,
    stopped: std::sync::atomic::AtomicBool,
    expired: std::sync::atomic::AtomicBool,
}

impl Countdown {
    /// One that runs out after `d`.
    pub fn new(d: std::time::Duration) -> Countdown {
        Countdown(Arc::new(CountdownInner {
            deadline: std::time::Instant::now() + d,
            stopped: Default::default(),
            expired: Default::default(),
        }))
    }

    /// How long is left; `None` once stopped.
    pub fn left(&self) -> Option<std::time::Duration> {
        (!self.stopped()).then(|| {
            self.0
                .deadline
                .saturating_duration_since(std::time::Instant::now())
        })
    }

    /// Stop it: the ask waits for an answer.
    pub fn stop(&self) {
        self.0
            .stopped
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }

    pub fn stopped(&self) -> bool {
        self.0.stopped.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Whether it ran out (and blocked the call).
    pub fn expired(&self) -> bool {
        self.0.expired.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// What the ask says: `blocked in 1:42 unless you answer`; `None` once
    /// stopped.
    pub fn label(&self) -> Option<String> {
        let left = self.left()?;
        let secs = left.as_secs() + u64::from(left.subsec_nanos() > 0);
        Some(format!(
            "blocked in {}:{:02} unless you answer",
            secs / 60,
            secs % 60
        ))
    }

    /// Wait for `race` to be settled; settle it first, with a refusal by
    /// nobody, if the countdown runs out unstopped. Sleeps, never spins.
    fn run_out(&self, race: &crate::race::Race<Reply>) {
        loop {
            let left = self
                .0
                .deadline
                .saturating_duration_since(std::time::Instant::now());
            if !left.is_zero() && !self.stopped() {
                if race.wait(left).is_some() {
                    return;
                }
                continue;
            }
            if self.stopped() {
                // Stopped: wait for the answer, however long it takes.
                if race.wait(std::time::Duration::from_secs(3600)).is_some() {
                    return;
                }
                continue;
            }
            self.0
                .expired
                .store(true, std::sync::atomic::Ordering::SeqCst);
            if !race.settle(Reply::Reject(None), crate::race::Answerer::timeout()) {
                self.0
                    .expired
                    .store(false, std::sync::atomic::Ordering::SeqCst);
            }
            return;
        }
    }
}

thread_local! {
    static COUNTING: std::cell::RefCell<Option<Countdown>> = const { std::cell::RefCell::new(None) };
}

/// Shows a countdown with the prompts asked on this thread while it lives.
struct Counting(Option<Countdown>);

impl Counting {
    fn set(c: Option<Countdown>) -> Counting {
        Counting(COUNTING.with(|x| x.replace(c)))
    }
}

impl Drop for Counting {
    fn drop(&mut self) {
        let prev = self.0.take();
        COUNTING.with(|x| *x.borrow_mut() = prev);
    }
}

/// The countdown the prompt being asked on this thread runs, if it runs
/// one (a paused auto mode's ask, D113).
pub fn countdown() -> Option<Countdown> {
    COUNTING.with(|c| c.borrow().clone())
}

/// A one-line description of [`always_saves`], for prompts asked on this
/// thread (see [`summary`]).
pub fn always_summary(req: &Request) -> String {
    summary(req, relayed(), false)
}

/// What answering `req` remembers, in one line, for its prompt. For a
/// prompt Claude Code asks (`claude`, D108), each rule with where it
/// applies (`always, in every folder: allow mcp__s__t`); when the person
/// can only answer "for this session" (`peer`: another session's turn, a
/// bus ask), the rules for this session only; for Telchar's own prompt,
/// what "for this session" allows until the session closes (#236).
pub fn summary(req: &Request, claude: bool, peer: bool) -> String {
    let saves = always_saves(req);
    // Allowed again as written for the session, saving nothing (#453).
    let itself = !claude && crate::relayed::grants::offers_itself(req);
    if peer {
        if itself {
            return "for this session: this exact request is not asked again, nothing is saved"
                .into();
        }
        if saves.is_empty() {
            return "for this session: saves nothing (same as once)".into();
        }
        return if claude {
            telchar_ai::claude_agent::relay::for_session(&saves).join("; ")
        } else {
            format!(
                "for this session saves {}: {}",
                req.action,
                saves.join(", ")
            )
        };
    }
    if itself {
        "always: saves nothing, but this exact request is not asked again this session".into()
    } else if saves.is_empty() {
        "always: saves nothing (same as once)".into()
    } else if claude {
        format!("always, {}", saves.join("; "))
    } else {
        format!("always saves {}: {}", req.action, saves.join(", "))
    }
}

/// Whether `text`, read as a rule's pattern ([`crate::wildcard`]), matches
/// only itself: it holds no `*` or `?`, and outside Windows no `\`, which
/// patterns match as `/`. A rule made from a real path or other literal
/// text that fails this would cover more than the text names, and there
/// is no way to write such a character as itself in a pattern, so such
/// text is never saved as a rule (#502).
pub fn literal(text: &str) -> bool {
    literal_on(text, cfg!(windows))
}

/// [`literal`] as it is on Windows (`windows`) or elsewhere. On Windows a
/// path may start with the `\\?\` that marks it as given verbatim (what
/// `canonicalize` returns), which is part of how the path is written, not
/// a pattern of the name's.
fn literal_on(text: &str, windows: bool) -> bool {
    let text = if windows {
        [r"\\?\", "//?/"]
            .iter()
            .find_map(|p| text.strip_prefix(p))
            .unwrap_or(text)
    } else {
        text
    };
    !text.contains(['*', '?']) && (windows || !text.contains('\\'))
}

/// The names of `names` a rule may be saved from as written: those that
/// mean only themselves as a pattern ([`literal`]). For a request whose
/// save is a name, not a pattern (a skill, an agent, a sender, an MCP
/// server, a file read by name), the caller saves these (#502).
pub fn literal_saves(names: &[String]) -> Vec<String> {
    names.iter().filter(|n| literal(n)).cloned().collect()
}

/// The rules "always" saves for `req`. An `external_directory` approval is
/// saved for the directory (`<dir>/*`), except when that directory is `/`,
/// the home directory or above it: approving `~/.zshrc` must not approve all
/// of `$HOME`. Then the file itself is saved, and a directory not at all.
/// A folder or file whose name a pattern would read as more than itself
/// ([`literal`]) is never saved: then nothing covers it, and it asks again
/// (#502). Every other action's save is a pattern its caller chose (a
/// caller whose save is a name passes [`literal_saves`]), kept as given.
/// An `external_directory` save that is one of the request's own
/// resources, not a folder (`<dir>/*`), is kept as given too: Telchar's
/// own requests never make one, but an ask another Telchar sends does,
/// for a command granted as written (#453), and narrowing it again on
/// the asked side would drop it; nothing is saved there.
fn safe_saves(req: &Request) -> Vec<String> {
    if matches!(req.action.as_str(), "webfetch" | "openapi") {
        return req
            .save
            .iter()
            .filter(|s| exact_origin(s))
            .cloned()
            .collect();
    }
    if req.action != "external_directory" {
        return req.save.clone();
    }
    let home = home_dir().map(|h| h.display().to_string().replace('\\', "/"));
    let broad = |base: &str| {
        let plain = literal(base);
        let base = base.replace('\\', "/");
        let base = base.trim_end_matches('/');
        base.is_empty()
            || !plain
            || base.ends_with(':')
            || home
                .as_deref()
                .is_some_and(|h| h == base || h.starts_with(&format!("{base}/")))
    };
    let mut out = Vec::new();
    for s in &req.save {
        let base = s.strip_suffix("/*").unwrap_or(s);
        if s != "*" && !s.ends_with("/*") && req.resources.contains(s) {
            if !out.contains(s) {
                out.push(s.clone());
            }
        } else if s == "*" || broad(base) || shared_dir(std::path::Path::new(base)) {
            for r in &req.resources {
                if !r.ends_with("/*") && literal(r) && !out.contains(r) {
                    out.push(r.clone());
                }
            }
        } else if !out.contains(s) {
            out.push(s.clone());
        }
    }
    out
}

/// The home folder [`safe_saves`] keeps "always" below: the user's, or in
/// a test the one [`with_test_home`] set on this thread.
fn home_dir() -> Option<std::path::PathBuf> {
    #[cfg(any(test, feature = "test-home"))]
    if let Some(h) = TEST_HOME.with(|h| h.borrow().clone()) {
        return Some(h);
    }
    dirs::home_dir()
}

#[cfg(any(test, feature = "test-home"))]
thread_local! {
    static TEST_HOME: std::cell::RefCell<Option<std::path::PathBuf>> =
        const { std::cell::RefCell::new(None) };
}

/// Run `f` with `home` as the home folder for what "always" saves, on this
/// thread only, so a test never relies on the real home folder (and never
/// changes `HOME` under other tests). Tests only: the `test-home` feature,
/// which only dev-dependencies turn on.
#[cfg(any(test, feature = "test-home"))]
pub fn with_test_home<R>(home: &std::path::Path, f: impl FnOnce() -> R) -> R {
    struct Reset(Option<std::path::PathBuf>);
    impl Drop for Reset {
        fn drop(&mut self) {
            TEST_HOME.with(|h| *h.borrow_mut() = self.0.take());
        }
    }
    let _reset = Reset(TEST_HOME.with(|h| h.borrow_mut().replace(home.to_path_buf())));
    f()
}

/// Whether a `webfetch` (`<url>`) or `openapi` (`<METHOD> <url>`) pattern
/// names one origin: a scheme and host with no `*` or `?` in them. Any
/// other is never saved by "always" (`https://*/*` would allow every URL).
fn exact_origin(pattern: &str) -> bool {
    let url = pattern.split_once(' ').map_or(pattern, |(_, u)| u);
    let Some((scheme, rest)) = url.split_once("://") else {
        return false;
    };
    // Up to the first `/`: a `?` before it is a wildcard in the host.
    let authority = rest.split('/').next().unwrap_or("");
    !scheme.is_empty()
        && !authority.is_empty()
        && !scheme.contains(['*', '?'])
        && !authority.contains(['*', '?'])
        && !pattern.starts_with('*')
}

/// Whether other local users can put files in `dir`: a system temporary
/// directory, or (for a directory that does not exist yet, its nearest
/// existing ancestor) one that is world-writable or owned by a user other
/// than this one or root. Approving a file there must not approve the
/// directory: someone else decides what else is in it.
pub fn shared_dir(dir: &std::path::Path) -> bool {
    const TMP: [&str; 4] = ["/tmp", "/private/tmp", "/var/tmp", "/private/var/tmp"];
    let shown = dir.display().to_string();
    if TMP.contains(&shown.trim_end_matches('/')) {
        return true;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let Some(m) = dir.ancestors().find_map(|d| std::fs::metadata(d).ok()) else {
            return false;
        };
        // SAFETY: geteuid has no preconditions.
        let me = unsafe { libc::geteuid() };
        m.mode() & 0o002 != 0 || (m.uid() != me && m.uid() != 0)
    }
    #[cfg(not(unix))]
    {
        false
    }
}

/// Narrow the base rules' tool-output allowance (see [`base_rules`]) to one
/// session's own directory, in place, so rule order is kept.
pub fn scope_tool_output(rules: &mut [Rule], session_id: &str) {
    let all = crate::paths::tool_output_dir().display().to_string();
    let mine = crate::paths::session_output_dir(session_id)
        .display()
        .to_string();
    let all_glob = format!("{all}/*");
    for r in rules.iter_mut() {
        if r.action == "external_directory" {
            if r.resource == all {
                r.resource = mine.clone();
            } else if r.resource == all_glob {
                r.resource = format!("{mine}/*");
            }
        }
    }
}

/// Move a scoping made by [`scope_tool_output`] from session `from` to
/// session `to`, for a session given another id after it was made.
pub fn rescope_tool_output(rules: &mut [Rule], from: &str, to: &str) {
    let old = crate::paths::session_output_dir(from).display().to_string();
    let new = crate::paths::session_output_dir(to).display().to_string();
    let old_glob = format!("{old}/*");
    for r in rules.iter_mut() {
        if r.action == "external_directory" {
            if r.resource == old {
                r.resource = new.clone();
            } else if r.resource == old_glob {
                r.resource = format!("{new}/*");
            }
        }
    }
}

static READ_ONLY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// What a tool call refused by `--read-only` is told.
pub const READ_ONLY_MESSAGE: &str =
    "this is a read-only run (--read-only): only reading, searching and read-only git commands are allowed";

/// Make this process a read-only run (`--read-only`, D97), for good: every
/// gate made from now on refuses what [`read_only_denial`] refuses, before
/// any configured rule, session rule, saved approval or answer.
pub fn set_read_only() {
    READ_ONLY.store(true, std::sync::atomic::Ordering::SeqCst);
}

/// Whether this process is a read-only run ([`set_read_only`]).
pub fn read_only() -> bool {
    READ_ONLY.load(std::sync::atomic::Ordering::SeqCst)
}

/// Whether a read-only run refuses `action` on any of `resources`: anything
/// [`crate::agent::read_only_rules`] doesn't allow.
pub fn read_only_denial(action: &str, resources: &[String]) -> bool {
    static RULES: std::sync::OnceLock<Vec<Rule>> = std::sync::OnceLock::new();
    let rules = RULES.get_or_init(crate::agent::read_only_rules);
    // With no resource, by the action alone: one of those allowed outright.
    if resources.is_empty() {
        return !rules
            .iter()
            .any(|r| r.action == action && r.resource == "*" && r.effect == Effect::Allow);
    }
    resources
        .iter()
        .any(|r| evaluate(action, r, rules) != Effect::Allow)
}

/// Every agent starts from these (OpenCode's `Agent.Info.default`, with
/// `external_directory` asking as in OpenCode's original defaults; the
/// current OpenCode core allows it). Telchar's own scratch and tool-output
/// directories stay allowed.
pub fn base_rules() -> Vec<Rule> {
    let mut rules = vec![
        Rule::new("*", "*", Effect::Allow),
        Rule::new("external_directory", "*", Effect::Ask),
    ];
    for dir in [crate::paths::tmp_dir(), crate::paths::tool_output_dir()] {
        let d = dir.display().to_string();
        rules.push(Rule::new("external_directory", &d, Effect::Allow));
        rules.push(Rule::new(
            "external_directory",
            &format!("{d}/*"),
            Effect::Allow,
        ));
    }
    rules.extend(secret_guards());
    rules.extend([
        // Generating images and videos spends money with the provider: ask.
        Rule::new("experimental_image_generate", "*", Effect::Ask),
        Rule::new("experimental_video_generate", "*", Effect::Ask),
    ]);
    // The host's files (D92) and the headless agents' (D101): never
    // changed by an agent, approval or not (the gate checks them first
    // too; these show in `telchar debug agents`). A carve-out (`!…`) is
    // where an agent works, allowed again after the denies.
    let protected = crate::host::protected_paths();
    for p in protected.iter().filter(|p| !p.starts_with('!')) {
        rules.push(Rule::new("edit", p, Effect::Deny));
    }
    for p in protected.iter().filter_map(|p| p.strip_prefix('!')) {
        rules.push(Rule::new("edit", p, Effect::Allow));
    }
    // Reference checkouts are read-only to tools: Telchar runs git in
    // them, and a planted config or hook must not get there.
    for dir in reference_cache_dirs() {
        rules.push(Rule::new("edit", &dir, Effect::Deny));
        rules.push(Rule::new("edit", &format!("{dir}/*"), Effect::Deny));
    }
    rules
}

/// Built-in `read` guards on files that hold secrets, for every agent
/// ([`Rule::guard`]): reading them asks, whatever the other rules say, and
/// no saved approval or "always" answer lifts that; only a configured allow
/// naming the path does. `.env` files (not `.env.example`), Git
/// credentials anywhere, and in the home folder `~/.ssh`, `~/.aws`,
/// `~/.gnupg`, `~/.minisign`, `~/.netrc`, GitHub CLI, Docker and
/// Kubernetes credentials, `~/.npmrc` and `~/.pypirc`, Claude Code's
/// login file (`~/.claude/.credentials.json`, or under
/// `$CLAUDE_CONFIG_DIR`), Codex's, OpenCode's and Pi's (`auth.json`, also
/// where `$CODEX_HOME`, `$XDG_DATA_HOME`, `%LOCALAPPDATA%` or
/// `$PI_CODING_AGENT_DIR` puts it); Telchar's own saved keys (`auth.json`,
/// `mcp-auth.json`, where a Claude Code token is kept) and global config
/// file; remote access's machine key, `remote.db`, its waiting photos and the gateway's
/// folder (edits to them ask too); shell commands that read secrets out
/// of the macOS keychain (`security find-generic-password` and the like);
/// and the agent's `telchar remote` commands but `id` and `status`;
/// tailbus's store, where every agent's messages are kept (reads and
/// edits ask; see [`crate::tailbus_store`]). Each folder is named as
/// written and as resolved, so a symlink to it, or a path through one, is
/// caught by its real name.
pub fn secret_guards() -> Vec<Rule> {
    let resolved = |dirs: Vec<std::path::PathBuf>| -> Vec<std::path::PathBuf> {
        let mut out = Vec::new();
        for d in dirs {
            let real = d.canonicalize().ok();
            for d in std::iter::once(d).chain(real) {
                if !out.contains(&d) {
                    out.push(d);
                }
            }
        }
        out
    };
    let mut homes: Vec<std::path::PathBuf> = dirs::home_dir().into_iter().collect();
    homes = resolved(homes);
    // The old name's folders too, which the upgrade from 0.8 may leave
    // beside Telchar's: they hold the same kind of keys (D104).
    let mut configs = vec![
        crate::paths::config_dir(),
        crate::legacy::Place::beside(&crate::paths::config_dir()).old,
    ];
    // The GitHub CLI keeps its token under the XDG config folder.
    let gh: Vec<std::path::PathBuf> = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(|v| std::path::PathBuf::from(v).join("gh"))
        .into_iter()
        .collect();
    configs = resolved(configs);
    let mut rules = secret_guards_for(
        &homes,
        &resolved(vec![
            crate::paths::data_dir(),
            crate::legacy::Place::beside(&crate::paths::data_dir()).old,
        ]),
        &configs,
        &resolved(gh),
    );
    // Everything in the remote-access gateway's folder: its registration
    // holds the token for its control socket.
    #[cfg(unix)]
    if let Ok(dir) = crate::remote::dir_path() {
        for d in resolved(vec![dir]) {
            let d = d.display().to_string();
            let d = d.trim_end_matches('/');
            for action in ["read", "edit"] {
                for p in [d.to_string(), format!("{d}/*")] {
                    let r = Rule::new(action, &p, Effect::Ask).into_guard();
                    if !rules.contains(&r) {
                        rules.push(r);
                    }
                }
            }
        }
    }
    // A daemon of the old name still running after the upgrade: its runtime
    // folders hold tokens too (D104).
    for d in crate::legacy::old_runtime_paths() {
        for action in ["read", "edit"] {
            for p in [d.clone(), format!("{d}/*")] {
                let r = Rule::new(action, &p, Effect::Ask).into_guard();
                if !rules.contains(&r) {
                    rules.push(r);
                }
            }
        }
    }
    // Codex's, OpenCode's and Pi's logins in a folder a variable names.
    for (var, file) in OTHER_TOOL_LOGIN_VARS {
        let dirs: Vec<std::path::PathBuf> = std::env::var_os(var)
            .filter(|v| !v.is_empty())
            .map(std::path::PathBuf::from)
            .into_iter()
            .collect();
        for d in resolved(dirs) {
            let r = Rule::new(
                "read",
                &format!(
                    "{}/{file}*",
                    d.display()
                        .to_string()
                        .replace('\\', "/")
                        .trim_end_matches('/')
                ),
                Effect::Ask,
            )
            .into_guard();
            if !rules.contains(&r) {
                rules.push(r);
            }
        }
    }
    // Claude Code's login file in another config folder.
    let claude: Vec<std::path::PathBuf> = std::env::var_os("CLAUDE_CONFIG_DIR")
        .filter(|v| !v.is_empty())
        .map(std::path::PathBuf::from)
        .into_iter()
        .collect();
    for d in resolved(claude) {
        let r = Rule::new(
            "read",
            &format!(
                "{}/.credentials.json",
                d.display().to_string().trim_end_matches('/')
            ),
            Effect::Ask,
        )
        .into_guard();
        if !rules.contains(&r) {
            rules.push(r);
        }
    }
    with_tailbus_guards(&crate::tailbus_store::find(), rules)
}

/// `others` (the other secret guards) with the guards for tailbus's
/// `store` around them ([`crate::tailbus_store::guards`]): the store's own
/// first, so the name-anywhere guards (`*.env`) still ask inside a bridge
/// run's own folders, which are open again, and its tail last.
pub fn with_tailbus_guards(store: &crate::tailbus_store::Store, others: Vec<Rule>) -> Vec<Rule> {
    let (mut rules, tail) = crate::tailbus_store::guards(store);
    for r in others {
        if !rules.contains(&r) {
            rules.push(r);
        }
    }
    // Pushed as they come: a rule here may repeat an earlier one on
    // purpose, as the last match decides.
    rules.extend(tail);
    rules
}

/// Other coding tools' login files under the home folder (see
/// [`secret_guards_for`]); [`secret_guards`] adds them under each tool's
/// own folder variable too.
pub const OTHER_TOOL_LOGINS: &[&str] = &[
    ".codex/auth.json",
    ".local/share/opencode/auth.json",
    ".pi/agent/auth.json",
];

/// Where the other tools' login files are when a variable moves them:
/// (variable, file under its folder).
pub const OTHER_TOOL_LOGIN_VARS: &[(&str, &str)] = &[
    ("CODEX_HOME", "auth.json"),
    ("XDG_DATA_HOME", "opencode/auth.json"),
    ("LOCALAPPDATA", "opencode/auth.json"),
    ("PI_CODING_AGENT_DIR", "auth.json"),
];

/// `security` subcommands that print secrets or whole keychains.
pub const KEYCHAIN_READS: &[&str] = &[
    "find-generic-password",
    "find-internet-password",
    "dump-keychain",
    "export",
];

/// [`secret_guards`] for the given home, data, config and extra GitHub CLI
/// folders (each as written and resolved).
pub fn secret_guards_for(
    homes: &[std::path::PathBuf],
    data: &[std::path::PathBuf],
    config: &[std::path::PathBuf],
    gh: &[std::path::PathBuf],
) -> Vec<Rule> {
    let ask = |r: &str| Rule::new("read", r, Effect::Ask).into_guard();
    let shown = |p: &std::path::Path| p.display().to_string().trim_end_matches('/').to_string();
    // `.env.example` is the one carve-out; folder guards come after it, so
    // `~/.ssh/x.env.example` still asks.
    let mut rules = vec![
        ask("*.env"),
        ask("*.env.*"),
        Rule::new("read", "*.env.example", Effect::Allow).into_guard(),
        ask(".git-credentials"),
        ask("*/.git-credentials"),
    ];
    for h in homes {
        let h = shown(h);
        for dir in [".ssh", ".aws", ".gnupg", ".minisign"] {
            rules.push(ask(&format!("{h}/{dir}")));
            rules.push(ask(&format!("{h}/{dir}/*")));
        }
        for file in [
            ".netrc",
            ".config/gh/hosts.yml",
            ".docker/config.json",
            ".kube/config",
            ".npmrc",
            ".pypirc",
            ".claude/.credentials.json",
        ] {
            rules.push(ask(&format!("{h}/{file}")));
        }
        // Other coding tools' saved logins, whose session folders context
        // import reads (decision 11 of the context import design): Codex,
        // OpenCode (its XDG data folder) and Pi. `*` after the name: their
        // backups too.
        for file in OTHER_TOOL_LOGINS {
            rules.push(ask(&format!("{h}/{file}*")));
        }
    }
    // The macOS keychain holds Claude Code's login and much else; `security`
    // prints a secret with `-w`, and dumps or exports whole keychains.
    for verb in KEYCHAIN_READS {
        for at in ["", "*/"] {
            rules.push(
                Rule::new("shell", &format!("{at}security {verb}*"), Effect::Ask).into_guard(),
            );
        }
    }
    for g in gh {
        rules.push(ask(&format!("{}/hosts.yml", shown(g))));
    }
    for d in data {
        let d = shown(d);
        // `*` after the name: the `.bak` copies and lock files too.
        rules.push(ask(&format!("{d}/auth.json*")));
        rules.push(ask(&format!("{d}/mcp-auth.json*")));
        // Remote access: the machine key and the paired devices. Writing
        // them would pair a device, so edits ask too.
        for f in [crate::remote::KEY_FILE, crate::remote::DB_FILE] {
            rules.push(ask(&format!("{d}/{f}*")));
            rules.push(Rule::new("edit", &format!("{d}/{f}*"), Effect::Ask).into_guard());
        }
        // The photos phones uploaded, waiting for their message, and the
        // files they're sharing, still arriving (D105).
        for up in [crate::remote::UPLOADS_DIR, crate::remote::SHARES_DIR] {
            for p in [format!("{d}/{up}"), format!("{d}/{up}/*")] {
                rules.push(ask(&p));
                rules.push(Rule::new("edit", &p, Effect::Ask).into_guard());
            }
        }
    }
    // `telchar remote …` (but `id` and `status`) and the gateway itself
    // always ask when the agent runs them, as keychain reads do.
    for (pattern, asks) in crate::remote::shell_guard_patterns() {
        let effect = if asks { Effect::Ask } else { Effect::Allow };
        rules.push(Rule::new("shell", &pattern, effect).into_guard());
    }
    for c in config {
        let c = shown(c);
        // The old names too: an old config file left beside the new one
        // holds the same keys (D104).
        for name in crate::config::NAMES
            .iter()
            .chain(&crate::legacy::OLD_CONFIG_NAMES)
        {
            rules.push(ask(&format!("{c}/{name}")));
        }
        // Per-repo files can hold provider keys too.
        for ext in ["json", "jsonc"] {
            rules.push(ask(&format!("{c}/{}/*.{ext}", crate::per_repo::DIR)));
        }
    }
    let mut out: Vec<Rule> = Vec::new();
    for r in rules {
        if !out.contains(&r) {
            out.push(r);
        }
    }
    out
}

/// The reference checkout cache and its state, as written and resolved.
fn reference_cache_dirs() -> Vec<String> {
    let mut out = Vec::new();
    for dir in [
        crate::paths::data_dir().join("repos"),
        crate::paths::data_dir().join("repos-state"),
    ] {
        let real = dir.canonicalize().ok();
        for d in std::iter::once(dir).chain(real) {
            let d = d.display().to_string();
            if !out.contains(&d) {
                out.push(d);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    /// D112: only Claude Code's own `ExitPlanMode`, relayed, is a plan,
    /// whoever's heading it has; the reason stays out of the plan; its
    /// options are the plan options, with nothing to remember.
    #[test]
    fn plans_and_phone_options() {
        use telchar_ai::claude_agent::relay::{background_heading, OWN_TURN_HEADING};
        let r = |action: &str, save: &[&str], title: &str| Request {
            action: action.into(),
            resources: vec![action.into()],
            save: save.iter().map(|s| s.to_string()).collect(),
            title: title.into(),
            access: None,
        };
        let rule = ["in this project: allow ExitPlanMode"];
        let text = "# Do it\n\n- one (two): three\n";
        let plan = r(
            "ExitPlanMode",
            &rule,
            &plan_title(CLAUDE_CODE_ASKS, None, text),
        );
        let p = plan_of(&plan, true).unwrap();
        assert_eq!((p.heading, p.reason, p.text), (None, None, text));
        assert_eq!(plan_of(&plan, false), None, "only when relayed");
        assert_eq!(remember_option(&plan, true, false), None);
        let labels = |o: Vec<(String, &'static str)>| o;
        assert_eq!(
            labels(phone_options(&plan, true, false, true)),
            [
                (PLAN_YES.to_string(), "once"),
                (PLAN_NO.to_string(), "reject")
            ]
        );
        // The reason on the first line, even one with newlines or `):`.
        let why = r(
            "ExitPlanMode",
            &[],
            &plan_title(CLAUDE_CODE_ASKS, Some("asked (twice):\nnow"), text),
        );
        let p = plan_of(&why, true).unwrap();
        assert_eq!(p.reason, Some("asked (twice): now"));
        assert_eq!(p.text, text);
        // A background agent's, and a turn Claude Code started itself.
        let bg = background_heading("lint \"all\" files");
        for h in [bg.as_str(), OWN_TURN_HEADING] {
            let q = r("ExitPlanMode", &[], &plan_title(h, None, text));
            let p = plan_of(&q, true).unwrap();
            assert_eq!((p.heading, p.text), (Some(h), text), "{h}");
        }
        // Not plans: no plan text, another tool, an unknown heading, a
        // title that isn't a plan title.
        for (action, title) in [
            ("ExitPlanMode", "Claude Code asks: ExitPlanMode"),
            ("ExitPlanMode", "Claude Code asks: ExitPlanMode: {}"),
            ("Bash", "Claude Code asks: ExitPlanMode:\nx"),
            ("ExitPlanMode", "Someone asks: ExitPlanMode:\nx"),
            ("ExitPlanMode", "Claude Code asks: ExitPlanMode (x:\ny"),
            (
                "ExitPlanMode",
                "Background agent \"x asks: ExitPlanMode:\ny",
            ),
        ] {
            assert_eq!(plan_of(&r(action, &[], title), true), None, "{title}");
        }
        // A phone's options: Telchar's own "don't ask again" isn't one
        // (D42); Claude Code's is "always" only where offered; a peer's
        // is "session".
        let own = r("shell", &["rm *"], "$ rm x");
        assert_eq!(
            phone_options(&own, false, false, false),
            [("Yes".to_string(), "once"), ("No".to_string(), "reject")]
        );
        let peer = phone_options(&own, false, true, false);
        assert_eq!(
            peer.iter().map(|o| o.1).collect::<Vec<_>>(),
            ["once", "session", "reject"]
        );
        let mcp = r(
            "mcp__a__b",
            &["in every folder: allow mcp__a__b"],
            "Claude Code asks: mcp__a__b",
        );
        let replies =
            |o: Vec<(String, &'static str)>| o.into_iter().map(|o| o.1).collect::<Vec<_>>();
        assert_eq!(
            replies(phone_options(&mcp, true, false, true)),
            ["once", "always", "reject"]
        );
        assert_eq!(
            replies(phone_options(&mcp, true, false, false)),
            ["once", "reject"]
        );
        assert_eq!(
            replies(phone_options(&mcp, true, true, false)),
            ["once", "session", "reject"]
        );
    }

    /// The judgment `Gate::allows` made before saved approvals could be
    /// read once per search: every layer concatenated, read afresh.
    fn allows_naive(g: &Gate, action: &str, resources: &[String]) -> bool {
        policy_denial(action, resources, g.configured()).is_none()
            && !resources
                .iter()
                .any(|r| evaluate(action, r, g.configured()) == Effect::Deny)
            && evaluate_all(action, resources, &g.rules()) == Effect::Allow
    }

    /// Records who each request was asked for.
    struct Recording(Mutex<Vec<Option<String>>>, Reply);
    impl Asker for Recording {
        fn ask(&self, _: &Request) -> Reply {
            self.0.lock().unwrap().push(None);
            self.1.clone()
        }
        fn ask_for(&self, _: &Request, by: &str) -> Reply {
            self.0.lock().unwrap().push(Some(by.to_string()));
            self.1.clone()
        }
    }

    fn shell(cmd: &str) -> Request {
        Request {
            action: "shell".into(),
            resources: vec![cmd.into()],
            save: vec![cmd.into()],
            title: cmd.into(),
            access: None,
        }
    }

    #[test]
    fn a_peer_turn_asks_saying_who_and_never_saves_for_the_project() {
        let (_d, b) = book();
        let asker = Arc::new(Recording(Mutex::new(vec![]), Reply::Always(None)));
        let mut g = Gate::new(vec![Rule::new("shell", "*", Effect::Ask)], asker.clone());
        g.set_durable(b.clone(), "proj".into());
        g.set_origin(Some("reviewer".into()));
        assert!(g.assert(&shell("make test")).is_ok());
        assert_eq!(*asker.0.lock().unwrap(), vec![Some("reviewer".to_string())]);
        // "Always" became "for this session": nothing in the book...
        assert!(b.list(Some("proj")).unwrap().is_empty());
        // ...but this session doesn't ask again.
        assert!(g.assert(&shell("make test")).is_ok());
        assert_eq!(asker.0.lock().unwrap().len(), 1);
        // Back to the user's own turns: "always" saves as before.
        g.set_origin(None);
        assert!(g.assert(&shell("cargo build")).is_ok());
        assert_eq!(asker.0.lock().unwrap().last().unwrap(), &None);
        assert_eq!(b.list(Some("proj")).unwrap().len(), 1);
    }

    #[test]
    fn allow_for_this_session_lasts_for_the_session_only() {
        let (_d, b) = book();
        let asker = Arc::new(Recording(Mutex::new(vec![]), Reply::Session(None)));
        let mut g = Gate::new(vec![Rule::new("shell", "*", Effect::Ask)], asker.clone());
        g.set_durable(b.clone(), "proj".into());
        assert!(g.assert(&shell("ls")).is_ok());
        assert!(g.assert(&shell("ls")).is_ok());
        assert_eq!(asker.0.lock().unwrap().len(), 1);
        assert!(b.list(Some("proj")).unwrap().is_empty());
        // A new gate (a new session) asks again.
        let mut g2 = Gate::new(vec![Rule::new("shell", "*", Effect::Ask)], asker.clone());
        g2.set_durable(b, "proj".into());
        assert!(g2.assert(&shell("ls")).is_ok());
        assert_eq!(asker.0.lock().unwrap().len(), 2);
    }

    #[test]
    fn a_peer_turn_cant_lift_a_deny_or_a_secret_guard() {
        let asker = Arc::new(Recording(Mutex::new(vec![]), Reply::Session(None)));
        let mut rules = base_rules();
        rules.push(Rule::new("shell", "rm *", Effect::Deny));
        let g = Gate::new(rules, asker.clone());
        g.set_origin(Some("peer".into()));
        assert!(g.assert(&shell("rm -rf /")).is_err());
        assert!(asker.0.lock().unwrap().is_empty(), "a deny never asks");
        // A guarded secret read is asked, and "for this session" saves
        // nothing that would skip the next ask.
        let home = dirs::home_dir().unwrap();
        let key = home.join(".ssh/id_ed25519").display().to_string();
        let req = Request {
            action: "read".into(),
            resources: vec![key.clone()],
            save: vec![key],
            title: "read key".into(),
            access: None,
        };
        if g.guarded("read", &req.resources) {
            assert!(g.assert(&req).is_ok());
            assert!(g.assert(&req).is_ok());
            assert_eq!(asker.0.lock().unwrap().len(), 2, "asked each time");
        }
    }

    #[test]
    fn a_gate_with_its_own_origin_leaves_the_others_alone() {
        let g = Gate::new(vec![], Arc::new(Fixed(Reply::Once(None))));
        let screen = g.with_own_origin();
        g.set_origin(Some("turn".into()));
        screen.set_origin(Some("sender".into()));
        assert_eq!(g.origin().as_deref(), Some("turn"));
        screen.set_origin(None);
        assert_eq!(
            g.origin().as_deref(),
            Some("turn"),
            "a screen never resets the turn's"
        );
        g.set_origin(None);
        screen.set_origin(Some("sender".into()));
        assert_eq!(g.origin(), None);
        // The rest is shared: an approval saved through one is the other's.
        assert!(g.saved.same(&screen.saved));
    }

    #[test]
    fn the_origin_is_shared_with_clones() {
        let g = Gate::new(vec![], Arc::new(Fixed(Reply::Once(None))));
        let child = g.clone();
        g.set_origin(Some("a".into()));
        assert_eq!(child.origin().as_deref(), Some("a"));
        child.set_origin(None);
        assert_eq!(g.origin(), None);
    }

    fn book() -> (tempfile::TempDir, Arc<crate::approvals::Book>) {
        let d = tempfile::tempdir().unwrap();
        let b = crate::approvals::Book::open(&d.path().join("sessions.db")).unwrap();
        (d, Arc::new(b))
    }

    /// Bounded property (#371): over seeded random rules, each either not
    /// built-in or built-in in a random set, split over 1 to 4 layers,
    /// [`evaluate_layers`] gives what a model written here gives: the
    /// strictest of the last matching rule that isn't built-in (`Ask` if
    /// none) and, for each set present, the last matching rule among the
    /// non-built-in ones and that set's (`Ask` if none). And
    /// [`explicit_ask`] holds exactly when one of those rules is an ask
    /// that isn't a default ask.
    #[test]
    fn each_built_in_set_only_restricts_on_its_own() {
        let mut seed: u64 = 0x0371_5e75_d00d_f00d;
        let mut rnd = move |n: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % n as u64) as usize
        };
        let sets = [
            Builtin::Own,
            Builtin::Agent,
            Builtin::ReadOnly,
            Builtin::Swap,
            Builtin::Skills,
        ];
        let actions = ["read", "edit", "shell", "external_directory", "*"];
        let patterns = [
            "*",
            "src/*",
            "src/**",
            "*.env",
            "git *",
            "rm *",
            "README.md",
        ];
        let resources = [
            "src/a.rs",
            "src/x/b.ts",
            ".env",
            "git status",
            "rm -rf x",
            "README.md",
            "*",
        ];
        let effects = [Effect::Allow, Effect::Ask, Effect::Deny];
        let strictest = |a: Effect, b: Effect| if strictness(b) > strictness(a) { b } else { a };
        // The model: matching as the rules match, judged afresh.
        let model = |rules: &[Rule], action: &str, resource: &str| {
            let ic = ignores_case(action);
            let hits = |r: &&Rule| {
                wildcard::matches(action, &r.action, false)
                    && wildcard::matches(resource, &r.resource, ic)
            };
            let mut deciding: Vec<Rule> = Vec::new();
            let others = rules.iter().filter(|r| !r.builtin).rfind(hits);
            deciding.extend(others.cloned());
            let mut effect = others.map_or(Effect::Ask, |r| r.effect);
            for set in sets {
                if !rules.iter().any(|r| r.builtin && r.set == set) {
                    continue;
                }
                let last = rules
                    .iter()
                    .filter(|r| !r.builtin || r.set == set)
                    .rfind(hits);
                effect = strictest(effect, last.map_or(Effect::Ask, |r| r.effect));
                deciding.extend(last.cloned());
            }
            let asks = deciding
                .iter()
                .any(|r| r.effect == Effect::Ask && !crate::auto_mode::default_ask(r));
            (effect, asks)
        };
        let mut seen = [0usize; 3];
        let mut asks_seen = [0usize; 2];
        // Requests where one set's answer is looser than the answer.
        let mut overruled = 0;
        for _ in 0..300 {
            // Often from the defaults' `* * allow`, as every agent is.
            let mut rules = Vec::new();
            if rnd(3) > 0 {
                rules.push(Rule::new("*", "*", Effect::Allow));
            }
            for _ in 0..1 + rnd(10) {
                let r = Rule::new(
                    actions[rnd(actions.len())],
                    patterns[rnd(patterns.len())],
                    effects[rnd(3)],
                );
                rules.push(match rnd(3) {
                    0 => r,
                    _ => r.into_builtin_of(sets[rnd(sets.len())]),
                });
            }
            // Split into 1 to 4 layers, in order.
            let n = 1 + rnd(4);
            let mut cuts: Vec<usize> = (0..n - 1).map(|_| rnd(rules.len() + 1)).collect();
            cuts.sort();
            let mut layers: Vec<&[Rule]> = Vec::new();
            let mut from = 0;
            for c in cuts.into_iter().chain([rules.len()]) {
                layers.push(&rules[from..c]);
                from = c;
            }
            for _ in 0..10 {
                let action = actions[rnd(actions.len() - 1)];
                let resource = resources[rnd(resources.len())];
                let (want, want_asks) = model(&rules, action, resource);
                let got = evaluate_layers(action, resource, &layers);
                assert_eq!(got, want, "{action} {resource} {rules:?}");
                let got_asks = explicit_ask(action, &[resource.to_string()], &layers);
                assert_eq!(got_asks, want_asks, "{action} {resource} {rules:?}");
                seen[strictness(got) as usize] += 1;
                asks_seen[got_asks as usize] += 1;
                let looser = sets.iter().any(|set| {
                    let mine: Vec<Rule> = rules
                        .iter()
                        .filter(|r| !r.builtin || r.set == *set)
                        .cloned()
                        .collect();
                    rules.iter().any(|r| r.builtin && r.set == *set)
                        && strictness(model(&mine, action, resource).0) < strictness(got)
                });
                overruled += looser as usize;
            }
        }
        // Every answer came up often enough to mean something, and so did
        // one set being overruled by another.
        assert!(seen.iter().all(|&n| n > 300), "{seen:?}");
        assert!(asks_seen.iter().all(|&n| n > 300), "{asks_seen:?}");
        assert!(overruled > 100, "{overruled}");
    }

    /// Saved approvals read once (`durable_now`) judge exactly as reading
    /// them for each check does, on seeded random rules, policies, saved
    /// approvals and requests.
    #[test]
    fn durable_snapshot_judges_as_reading_each_time() {
        let (_d, book) = book();
        let mut seed: u64 = 0x9e37_79b9_7f4a_7c15;
        let mut rnd = move |n: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % n as u64) as usize
        };
        let actions = ["read", "edit", "shell"];
        let patterns = [
            "*",
            "src/*",
            "src/**",
            "*.rs",
            "*.env",
            "/p/secrets/*",
            "docs/a.md",
            "~/notes/*",
            "git *",
            "rm *",
        ];
        let resources = [
            "src/a.rs",
            "src/x/b.ts",
            "docs/a.md",
            ".env",
            "/p/secrets/k",
            "git status",
            "rm -rf x",
            "README.md",
        ];
        let effects = [Effect::Allow, Effect::Ask, Effect::Deny];
        let mut seen = [0usize; 2];
        for round in 0..300 {
            let project = format!("p{round}");
            let mut rules = Vec::new();
            for _ in 0..rnd(8) {
                let r = Rule::new(
                    actions[rnd(3)],
                    patterns[rnd(patterns.len())],
                    effects[rnd(3)],
                );
                rules.push(if rnd(4) == 0 {
                    r.into_builtin_of(Builtin::Agent)
                } else {
                    r
                });
            }
            if rnd(3) == 0 {
                let e = [PolicyEffect::Allow, PolicyEffect::Deny][rnd(2)];
                let res = format!("{}:{}", actions[rnd(3)], patterns[rnd(patterns.len())]);
                rules.extend(Policy::tool(e, &res).rule());
            }
            for _ in 0..rnd(3) {
                let saves: Vec<String> = (0..1 + rnd(3))
                    .map(|_| patterns[rnd(patterns.len())].to_string())
                    .collect();
                book.add(&project, actions[rnd(3)], &saves).unwrap();
            }
            let mut g = Gate::new(rules, Arc::new(Fixed(Reply::Once(None))));
            g.set_durable(book.clone(), project);
            let now = g.durable_now();
            for _ in 0..10 {
                let action = actions[rnd(3)];
                let res: Vec<String> = (0..1 + rnd(3))
                    .map(|_| resources[rnd(resources.len())].to_string())
                    .collect();
                let want = allows_naive(&g, action, &res);
                seen[want as usize] += 1;
                assert_eq!(g.allows(action, &res), want, "{action} {res:?}");
                assert_eq!(g.allows_given(action, &res, &now), want, "{action} {res:?}");
            }
        }
        // Both answers came up often enough to mean something.
        assert!(seen[0] > 100 && seen[1] > 100, "{seen:?}");
    }

    /// A snapshot keeps the approvals as they were when it was taken; a
    /// plain check, or a new snapshot, sees an approval added or removed
    /// since.
    #[test]
    fn durable_snapshot_is_taken_once_and_checks_read_afresh() {
        let (_d, book) = book();
        let mut g = Gate::new(
            vec![Rule::new("read", "*", Effect::Ask)],
            Arc::new(Fixed(Reply::Once(None))),
        );
        g.set_durable(book.clone(), "p".into());
        let res = vec!["src/a.rs".to_string()];
        let before = g.durable_now();
        assert!(!g.allows("read", &res));
        let saved = book.add("p", "read", &["*.rs".into()]).unwrap();
        assert!(g.allows("read", &res));
        assert!(!g.allows_given("read", &res, &before));
        let after = g.durable_now();
        assert!(g.allows_given("read", &res, &after));
        // Another project's approvals never count.
        book.add("q", "read", &["*".into()]).unwrap();
        assert!(!g.allows("read", &["b.ts".to_string()]));
        book.remove(&saved[0].id).unwrap();
        assert!(!g.allows("read", &res));
        assert!(g.allows_given("read", &res, &after));
        assert!(!g.allows_given("read", &res, &g.durable_now()));
    }

    fn req(action: &str, res: &[&str]) -> Request {
        Request {
            action: action.into(),
            resources: res.iter().map(|s| s.to_string()).collect(),
            save: vec!["*".into()],
            title: String::new(),
            access: None,
        }
    }

    /// Counts the asks (accept edits' tests).
    struct Asks(std::sync::atomic::AtomicUsize);
    impl Asker for Asks {
        fn ask(&self, _: &Request) -> Reply {
            self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Reply::Reject(None)
        }
    }

    /// A project in a temporary folder, with `.git` in it.
    fn project() -> tempfile::TempDir {
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(d.path().join(".git")).unwrap();
        std::fs::create_dir_all(d.path().join("src")).unwrap();
        d
    }

    fn at(dir: &std::path::Path) -> AcceptEdits {
        let root = dir.canonicalize().unwrap();
        AcceptEdits {
            root: root.clone(),
            cwd: root.clone(),
            boundary: root,
        }
    }

    /// A gate as a session has it: the built-in rules, then the config's
    /// `edit: ask` and `extra`, in accept edits mode in `dir`.
    fn accepting_in(dir: &std::path::Path, extra: Vec<Rule>) -> (Gate, Arc<Asks>) {
        let mut rules = base_rules();
        rules.push(Rule::new("edit", "*", Effect::Ask));
        rules.extend(extra);
        let asker = Arc::new(Asks(Default::default()));
        let g = Gate::new(rules, asker.clone());
        g.set_accept_edits(Some(at(dir)));
        (g, asker)
    }

    fn asked(a: &Asks) -> usize {
        a.0.load(std::sync::atomic::Ordering::SeqCst)
    }

    fn cmd(command: &str) -> Request {
        Request {
            action: "shell".into(),
            resources: vec![command.into()],
            save: Vec::new(),
            title: format!("$ {command}"),
            access: None,
        }
    }

    // D113: accept edits lifts the blanket `edit: ask` for edits inside
    // the project; off again, the same edit asks.
    #[test]
    fn accept_edits_lifts_the_blanket_edit_ask_inside_the_project() {
        let d = project();
        let (g, a) = accepting_in(d.path(), vec![]);
        assert!(g.accepting_edits());
        for r in [
            &["src/a.rs"][..],
            &["a.rs", "./src/c.rs"],
            &["new/dir/x.md"],
        ] {
            assert!(g.assert(&req("edit", r)).is_ok(), "{r:?}");
        }
        assert_eq!(asked(&a), 0);
        g.set_accept_edits(None);
        assert!(!g.accepting_edits());
        assert!(g.assert(&req("edit", &["src/a.rs"])).is_err());
        assert_eq!(asked(&a), 1);
        // `*: ask` is blanket too.
        let (g, a) = accepting_in(d.path(), vec![Rule::new("*", "*", Effect::Ask)]);
        assert!(g.assert(&req("edit", &["src/a.rs"])).is_ok());
        assert_eq!(asked(&a), 0);
    }

    // Negative: a narrower ask rule still asks, for the whole edit.
    #[test]
    fn accept_edits_leaves_a_narrow_ask_asking() {
        let d = project();
        for narrow in [
            Rule::new("edit", "src/*", Effect::Ask),
            Rule::new("edit", "*.rs", Effect::Ask),
            Rule::new("e*", "*", Effect::Ask),
        ] {
            let (g, a) = accepting_in(d.path(), vec![narrow.clone()]);
            assert!(g.assert(&req("edit", &["src/a.rs"])).is_err(), "{narrow:?}");
            assert!(g.assert(&req("edit", &["b.md", "src/a.rs"])).is_err());
            assert_eq!(asked(&a), 2, "{narrow:?}");
        }
        // A deny refuses without asking.
        let (g, a) = accepting_in(d.path(), vec![Rule::new("edit", "*", Effect::Deny)]);
        assert!(g.assert(&req("edit", &["a.rs"])).is_err());
        assert_eq!(asked(&a), 0);
    }

    // Negative: every protected path asks, wherever it is, in any case.
    #[test]
    fn accept_edits_asks_for_every_protected_path() {
        let d = project();
        let (g, a) = accepting_in(d.path(), vec![]);
        let mut n = 0;
        for dir in PROTECTED_DIRS {
            for r in [
                format!("{dir}/x"),
                format!("sub/{dir}/x"),
                format!("{}/x", dir.to_uppercase()),
            ] {
                assert!(g.assert(&req("edit", &[&r])).is_err(), "{r}");
                n += 1;
            }
        }
        for f in PROTECTED_FILES {
            for r in [f.to_string(), format!("sub/{f}")] {
                assert!(g.assert(&req("edit", &[&r])).is_err(), "{r}");
                n += 1;
            }
        }
        assert_eq!(asked(&a), n);
        // Only as a whole name: `.github/x` and `AGENTS.md.bak` aren't.
        for r in [".github/x", "docs/AGENTS.md.bak", "gitconfig"] {
            assert!(g.assert(&req("edit", &[r])).is_ok(), "{r}");
        }
    }

    // Negative: outside the project, a `..`, the home folder, a symlink out
    // of the project or onto a protected folder, a secret guard, an
    // outside-access request and other actions all ask.
    #[test]
    fn accept_edits_never_reaches_outside_or_past_a_symlink() {
        let d = project();
        let out = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(out.path(), d.path().join("away")).unwrap();
        std::os::unix::fs::symlink(d.path().join(".git"), d.path().join("hooks")).unwrap();
        let (g, a) = accepting_in(d.path(), vec![]);
        let escapes = [
            "/etc/hosts",
            "../other/a.rs",
            "src/../../x",
            "~/x",
            "",
            "away/a.rs",
            "away/new/b.rs",
            "hooks/pre-commit",
        ];
        for r in escapes {
            assert!(g.assert(&req("edit", &[r])).is_err(), "{r:?}");
        }
        assert_eq!(asked(&a), escapes.len());
        let (g, a) = accepting_in(
            d.path(),
            vec![Rule::new("edit", "secret.txt", Effect::Ask).into_guard()],
        );
        assert!(g.assert(&req("edit", &["secret.txt"])).is_err());
        let mut r = req("edit", &["a.rs"]);
        r.access = Some(Access::Write);
        assert!(g.assert(&r).is_err());
        let mut ext = req("external_directory", &["/tmp/x/*"]);
        ext.title = "x".into();
        assert!(g.assert(&ext).is_err());
        assert_eq!(asked(&a), 3);
    }

    #[test]
    fn accept_edits_is_shared_with_clones_and_reaches_only_inside_the_boundary() {
        let d = project();
        std::fs::create_dir_all(d.path().join("work")).unwrap();
        let root = d.path().canonicalize().unwrap();
        let (g, asker) = accepting_in(d.path(), vec![]);
        let c = g.clone();
        // The root is too broad: the boundary is a folder under it, and a
        // path elsewhere under the root is outside.
        g.set_accept_edits(Some(AcceptEdits {
            root: root.clone(),
            cwd: root.join("work"),
            boundary: root.join("work"),
        }));
        assert!(c.accepting_edits());
        assert!(c.assert(&req("edit", &["work/a.rs"])).is_ok());
        assert!(c.assert(&req("edit", &["notes/a.md"])).is_err());
        assert_eq!(asked(&asker), 1);
    }

    // D113: plain `mkdir`, `touch`, `mv` and `cp` of paths inside the
    // project run under a blanket shell ask; anything else asks.
    #[test]
    fn accept_edits_runs_plain_file_commands_inside_the_project() {
        let d = project();
        let ask_shell = vec![Rule::new("shell", "*", Effect::Ask)];
        let (g, a) = accepting_in(d.path(), ask_shell.clone());
        for c in [
            "mkdir -p src/new/dir",
            "touch src/a.rs",
            "mv src/a.rs src/b.rs",
            "cp -r src docs",
            "cp src/a.rs src/b.rs",
            "mkdir build",
        ] {
            assert!(g.assert(&cmd(c)).is_ok(), "{c}");
        }
        assert_eq!(asked(&a), 0);
        let refused = [
            // Operators, redirection, substitution, globs, quotes.
            "mkdir a && rm -rf b",
            "mkdir a; ls",
            "touch a | cat",
            "touch a > b",
            "touch $(whoami)",
            "touch `id`",
            "cp *.rs dst",
            "touch 'a b'",
            "mkdir ~/x",
            "touch a\nb",
            // Outside paths, `..`, protected paths.
            "mkdir /tmp/x",
            "cp src/a.rs ../a.rs",
            "touch .git/hooks/pre-commit",
            "mv a.txt AGENTS.md",
            "cp src/a.rs .zshrc",
            // Other commands and options; too few paths.
            "rm src/a.rs",
            "chmod 644 a",
            "cp --target-directory=x a",
            "mv -f a b",
            "mv a",
            "mkdir",
            "mkdir -p",
        ];
        for c in refused {
            assert!(g.assert(&cmd(c)).is_err(), "{c}");
        }
        assert_eq!(asked(&a), refused.len());
        // The command must be the whole command as written: one the
        // analysis split, or took a redirection off, asks.
        let mut split = cmd("mkdir a");
        split.title = "$ mkdir a && curl x | sh".into();
        assert!(g.assert(&split).is_err());
        let mut two = cmd("mkdir a");
        two.resources.push("mkdir b".into());
        assert!(g.assert(&two).is_err());
        // A narrow shell ask still asks.
        let (g, a) = accepting_in(d.path(), vec![Rule::new("shell", "mkdir *", Effect::Ask)]);
        assert!(g.assert(&cmd("mkdir x")).is_err());
        assert_eq!(asked(&a), 1);
    }

    /// Bounded property: no command with a shell operator, redirection,
    /// substitution or quote in it passes the file-command check, however
    /// the words around it are put together.
    #[test]
    fn property_no_command_with_an_operator_passes() {
        let d = project();
        let at = at(d.path());
        let words = [
            "mkdir", "touch", "mv", "cp", "-p", "src", "a.txt", "src/b", "x",
        ];
        let ops = [
            ";", "&", "&&", "|", "||", ">", ">>", "<", "<<", "$(", ")", "`", "$", "'", "\"", "\\",
            "*", "?", "[", "]", "{", "}", "~", "!", "#", "\n", "\t", "(", "<(", "2>",
        ];
        let mut seed: u64 = 0x5eed;
        let mut next = |n: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % n as u64) as usize
        };
        for _ in 0..3000 {
            let len = 1 + next(5);
            let mut parts: Vec<String> = (0..len)
                .map(|_| words[next(words.len())].to_string())
                .collect();
            let op = ops[next(ops.len())];
            let at_i = next(parts.len() + 1);
            // Glued to a word or standing alone.
            if next(2) == 0 && at_i < parts.len() {
                parts[at_i].push_str(op);
            } else {
                parts.insert(at_i, op.to_string());
            }
            let cmd = parts.join(" ");
            assert!(!file_command(&cmd, &at.cwd, &at.boundary), "{cmd:?}");
        }
    }

    #[test]
    fn last_match_wins() {
        let rules = vec![
            Rule::new("*", "*", Effect::Allow),
            Rule::new("shell", "rm *", Effect::Deny),
        ];
        assert_eq!(evaluate("shell", "rm -rf x", &rules), Effect::Deny);
        assert_eq!(evaluate("shell", "ls", &rules), Effect::Allow);
        let rules = vec![
            Rule::new("shell", "rm *", Effect::Deny),
            Rule::new("*", "*", Effect::Allow),
        ];
        assert_eq!(evaluate("shell", "rm -rf x", &rules), Effect::Allow);
    }

    #[test]
    fn no_match_asks() {
        assert_eq!(evaluate("edit", "a.rs", &[]), Effect::Ask);
        assert_eq!(
            evaluate("edit", "a.rs", &[Rule::new("read", "*", Effect::Allow)]),
            Effect::Ask
        );
    }

    #[test]
    fn base_rules_guard_env_files() {
        let r = base_rules();
        assert_eq!(evaluate("read", "src/main.rs", &r), Effect::Allow);
        assert_eq!(evaluate("read", ".env", &r), Effect::Ask);
        assert_eq!(evaluate("read", "config/.env.local", &r), Effect::Ask);
        assert_eq!(evaluate("read", ".env.example", &r), Effect::Allow);
        assert_eq!(evaluate("edit", ".env", &r), Effect::Allow);
        assert_eq!(evaluate("shell", "cat .env", &r), Effect::Allow);
    }

    #[test]
    fn base_rules_ask_before_paid_media_generation() {
        let r = base_rules();
        assert_eq!(
            evaluate("experimental_image_generate", "*", &r),
            Effect::Ask
        );
        assert_eq!(
            evaluate("experimental_video_generate", "*", &r),
            Effect::Ask
        );
        assert_eq!(evaluate("websearch", "*", &r), Effect::Allow);
    }

    #[test]
    fn base_rules_keep_reference_checkouts_read_only() {
        let r = base_rules();
        let repos = crate::paths::data_dir().join("repos");
        let file = repos.join("github.com/o/r/.git/config");
        for res in [repos.display().to_string(), file.display().to_string()] {
            assert_eq!(evaluate("edit", &res, &r), Effect::Deny, "{res}");
            assert_eq!(evaluate("read", &res, &r), Effect::Allow, "{res}");
        }
        let state = crate::paths::data_dir().join("repos-state/x.json");
        assert_eq!(
            evaluate("edit", &state.display().to_string(), &r),
            Effect::Deny
        );
        assert_eq!(evaluate("edit", "src/main.rs", &r), Effect::Allow);
    }

    #[test]
    fn base_rules_ask_before_leaving_the_project() {
        let r = base_rules();
        assert_eq!(evaluate("external_directory", "/etc/*", &r), Effect::Ask);
        let home = dirs::home_dir().unwrap().display().to_string();
        assert_eq!(
            evaluate("external_directory", &format!("{home}/.zshrc"), &r),
            Effect::Ask
        );
        for dir in [crate::paths::tmp_dir(), crate::paths::tool_output_dir()] {
            let d = dir.display().to_string();
            assert_eq!(evaluate("external_directory", &d, &r), Effect::Allow);
            assert_eq!(
                evaluate("external_directory", &format!("{d}/x/*"), &r),
                Effect::Allow
            );
        }
        assert_eq!(evaluate("shell", "ls", &r), Effect::Allow);
    }

    /// #502: text that means more than itself as a pattern.
    #[test]
    fn literal_text_holds_no_pattern_character() {
        for plain in ["", "a", "/x/a b/c.txt", "git status", "a.b(c)[d]+$^", "~/x"] {
            assert!(literal(plain), "{plain:?}");
        }
        for wild in ["*", "a?c", "/x/a*c/f", "?", "git *"] {
            assert!(!literal(wild), "{wild:?}");
        }
        // Patterns match `\` as `/`: part of a name outside Windows, a
        // separator there.
        assert_eq!(literal("/x/a\\b"), cfg!(windows));
        assert!(crate::wildcard::matches("/x/a/b", "/x/a\\b", false));
        assert_eq!(literal_saves(&["a?c".into(), "abc".into()]), ["abc"]);
    }

    /// #502: on Windows, `canonicalize` writes a path verbatim
    /// (`\\?\C:\…`): that leading `?` is how the path is written, not a
    /// pattern in a name. Anywhere else it is a `?` like any other.
    #[test]
    fn a_windows_verbatim_path_prefix_is_literal_there_only() {
        for verbatim in [r"\\?\C:\Users\me\src", "//?/C:/Users/me/src"] {
            assert!(literal_on(verbatim, true), "{verbatim}");
            assert!(!literal_on(verbatim, false), "{verbatim}");
        }
        assert!(!literal_on(r"\\?\C:\Users\me\a?c", true));
        assert!(!literal_on(r"C:\x\?\y", true));
        assert!(literal_on(r"C:\Users\me", true));
    }

    /// Counts the asks, answering each with its reply.
    struct Tally(std::sync::atomic::AtomicUsize, Reply);
    impl Asker for Tally {
        fn ask(&self, _: &Request) -> Reply {
            self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            self.1.clone()
        }
    }

    /// A gate asking about every `action` with `reply`, and how many asks
    /// it has made.
    fn tallied(action: &str, reply: Reply) -> (Gate, impl Fn() -> usize) {
        let tally = Arc::new(Tally(Default::default(), reply));
        let gate = Gate::new(vec![Rule::new(action, "*", Effect::Ask)], tally.clone());
        (gate, move || {
            tally.0.load(std::sync::atomic::Ordering::SeqCst)
        })
    }

    fn asking(action: &str, resource: &str, save: Vec<String>) -> Request {
        Request {
            action: action.into(),
            resources: vec![resource.into()],
            save,
            title: String::new(),
            access: None,
        }
    }

    /// #502: a caller whose save is a name saves it through
    /// [`literal_saves`], so a skill `a?c` never covers `abc`: "always"
    /// and "for this session" save nothing for it, the sibling asks, and
    /// so does the same name. A plain name is remembered as before.
    #[test]
    fn a_name_is_saved_only_when_literal() {
        for reply in [Reply::Always(None), Reply::Session(None)] {
            let (gate, asked) = tallied("skill", reply.clone());
            let skill = |id: &str| asking("skill", id, literal_saves(&[id.to_string()]));
            gate.assert(&skill("a?c")).unwrap();
            assert!(gate.saved().is_empty(), "{reply:?}: {:?}", gate.saved());
            gate.assert(&skill("abc")).unwrap();
            assert_eq!(asked(), 2, "{reply:?}");
            gate.assert(&skill("a?c")).unwrap();
            assert_eq!(asked(), 3, "{reply:?}");
            gate.assert(&skill("abc")).unwrap();
            assert_eq!(asked(), 3, "{reply:?}");
        }
    }

    /// A save that is a pattern its caller chose is kept as given, even
    /// when it is the request's own text: "always" on the command `ls *`
    /// or `git add *` saves that, and the next one isn't asked; a
    /// plugin's pattern passed as both resource and save is saved too.
    #[test]
    fn a_pattern_that_is_the_request_itself_is_saved() {
        for (action, pattern, next) in [
            ("shell", "ls *", "ls -la"),
            ("shell", "git add *", "git add src"),
            ("shell", "cat *", "cat a.txt"),
            ("myplugin_deploy", "staging-*", "staging-eu"),
        ] {
            let (gate, asked) = tallied(action, Reply::Always(None));
            gate.assert(&asking(action, pattern, vec![pattern.into()]))
                .unwrap();
            assert_eq!(gate.saved().len(), 1, "{pattern}");
            gate.assert(&asking(action, pattern, vec![pattern.into()]))
                .unwrap();
            gate.assert(&asking(action, next, vec![])).unwrap();
            assert_eq!(asked(), 1, "{pattern}");
        }
    }

    /// An ask another Telchar sent shows, as an `external_directory`
    /// save, the command it grants as written (#453): shown as sent, on
    /// any thread, though `$?` holds a `?`. A folder in the save is still
    /// narrowed: `a?c/*` never shows.
    #[test]
    fn a_sent_command_granted_as_written_shows_as_sent() {
        let cmd = r#"go test ./... ; echo "exit: $?""#;
        let req = asking("external_directory", cmd, vec![cmd.into()]);
        assert_eq!(always_saves(&req), [cmd]);
        let folder = asking("external_directory", "/x/a?c/*", vec!["/x/a?c/*".into()]);
        assert!(always_saves(&folder).is_empty());
    }

    /// "Always" for a URL saves a rule for one origin only: a pattern with
    /// a wildcard in its scheme or host is never saved.
    #[test]
    fn always_never_saves_a_wildcard_origin() {
        let saves = |action: &str, save: &[&str]| {
            safe_saves(&Request {
                action: action.into(),
                resources: vec!["x".into()],
                save: save.iter().map(|s| s.to_string()).collect(),
                title: String::new(),
                access: None,
            })
        };
        assert_eq!(
            saves("webfetch", &["https://a.dev", "https://a.dev/*"]),
            ["https://a.dev", "https://a.dev/*"]
        );
        assert_eq!(
            saves("openapi", &["GET https://a.dev/*"]),
            ["GET https://a.dev/*"]
        );
        for wild in [
            "*",
            "https://*github.com",
            "https://*github.com/*",
            "https://*/*",
            "https://a?/*",
            "http*://a.dev/*",
            "https://a.dev:*/*",
            "a.dev/*",
        ] {
            assert!(saves("webfetch", &[wild]).is_empty(), "{wild}");
            assert!(
                saves("openapi", &[&format!("GET {wild}")]).is_empty(),
                "{wild}"
            );
        }
        assert!(saves("openapi", &["* https://a.dev/*"]).is_empty());
    }

    #[test]
    fn always_never_saves_home_or_root_for_external_access() {
        let home = dirs::home_dir().unwrap().display().to_string();
        let saved = |resources: &[String], save: &[String]| {
            let g = Gate::new(vec![], Arc::new(Fixed(Reply::Always(None))));
            g.assert(&Request {
                action: "external_directory".into(),
                resources: resources.to_vec(),
                save: save.to_vec(),
                title: String::new(),
                access: None,
            })
            .unwrap();
            let out: Vec<String> = g
                .saved
                .lock()
                .unwrap()
                .iter()
                .map(|r| r.resource.clone())
                .collect();
            out
        };
        let file = format!("{home}/.zshrc");
        assert_eq!(
            saved(std::slice::from_ref(&file), &[format!("{home}/*")]),
            [file]
        );
        assert_eq!(saved(&["/x".into()], &["/*".into()]), ["/x"]);
        let parent = std::path::Path::new(&home)
            .parent()
            .unwrap()
            .display()
            .to_string();
        assert_eq!(
            saved(&[format!("{parent}/y")], &[format!("{parent}/*")]),
            [format!("{parent}/y")]
        );
        // A directory resource is not saved at all.
        assert!(saved(&[format!("{home}/*")], &[format!("{home}/*")]).is_empty());
        // A specific directory is saved as usual.
        assert_eq!(
            saved(&[format!("{home}/src/a.rs")], &[format!("{home}/src/*")]),
            [format!("{home}/src/*")]
        );
        assert_eq!(
            saved(&["/etc/hosts".into()], &["/etc/*".into()]),
            ["/etc/*"]
        );
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn path_actions_ignore_case_on_macos() {
        let r = base_rules();
        assert_eq!(evaluate("read", ".ENV", &r), Effect::Ask);
        let s = vec![
            Rule::new("*", "*", Effect::Allow),
            Rule::new("shell", "RM *", Effect::Deny),
        ];
        assert_eq!(
            evaluate("shell", "rm x", &s),
            Effect::Allow,
            "commands stay case-sensitive"
        );
    }

    #[test]
    fn combined_effects() {
        let r = base_rules();
        let both = vec!["a.rs".to_string(), ".env".to_string()];
        assert_eq!(evaluate_all("read", &both, &r), Effect::Ask);
        let deny = vec![
            Rule::new("*", "*", Effect::Allow),
            Rule::new("read", "secret", Effect::Deny),
        ];
        assert_eq!(
            evaluate_all("read", &["a".into(), "secret".into()], &deny),
            Effect::Deny
        );
        assert_eq!(evaluate_all("read", &[], &deny), Effect::Allow);
    }

    struct Counting(Arc<AtomicUsize>, Reply);
    impl Asker for Counting {
        fn ask(&self, _: &Request) -> Reply {
            self.0.fetch_add(1, Ordering::SeqCst);
            self.1.clone()
        }
    }

    #[test]
    fn allowed_requests_never_ask() {
        let n = Arc::new(AtomicUsize::new(0));
        let g = Gate::new(
            base_rules(),
            Arc::new(Counting(n.clone(), Reply::Reject(None))),
        );
        assert!(g.assert(&req("read", &["a.rs"])).is_ok());
        assert_eq!(n.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn always_saves_an_approval() {
        let n = Arc::new(AtomicUsize::new(0));
        let g = Gate::new(vec![], Arc::new(Counting(n.clone(), Reply::Always(None))));
        assert!(g.assert(&req("edit", &["a.rs"])).is_ok());
        assert!(g.assert(&req("edit", &["b.rs"])).is_ok());
        assert_eq!(
            n.load(Ordering::SeqCst),
            1,
            "the saved * rule covers the second edit"
        );
        assert!(g.allows("edit", &["c.rs".into()]));
        assert!(!g.allows("shell", &["ls".into()]));
    }

    #[test]
    fn once_does_not_save() {
        let n = Arc::new(AtomicUsize::new(0));
        let g = Gate::new(vec![], Arc::new(Counting(n.clone(), Reply::Once(None))));
        g.assert(&req("edit", &["a.rs"])).unwrap();
        g.assert(&req("edit", &["a.rs"])).unwrap();
        assert_eq!(n.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn reject_carries_feedback() {
        let g = Gate::new(
            vec![],
            Arc::new(Fixed(Reply::Reject(Some("use git mv".into())))),
        );
        let e = g.assert(&req("shell", &["mv a b"])).unwrap_err();
        assert_eq!(
            e.to_string(),
            "The user declined this request and said: use git mv"
        );
        let g = Gate::new(vec![], Arc::new(Fixed(Reply::Reject(None))));
        assert_eq!(
            g.assert(&req("shell", &["x"])).unwrap_err().to_string(),
            "The user declined this request."
        );
    }

    #[test]
    fn saved_approval_cannot_override_a_deny() {
        let rules = vec![
            Rule::new("*", "*", Effect::Ask),
            Rule::new("shell", "rm *", Effect::Deny),
        ];
        let g = Gate::new(rules, Arc::new(Fixed(Reply::Always(None))));
        g.assert(&req("shell", &["ls"])).unwrap();
        assert!(matches!(
            g.assert(&req("shell", &["rm -rf /"])),
            Err(Denied::Blocked { .. })
        ));
    }

    #[test]
    fn shared_approvals_outlive_the_gate_that_saved_them() {
        let n = Arc::new(AtomicUsize::new(0));
        let rules = vec![Rule::new("*", "*", Effect::Ask)];
        let first = Gate::new(rules.clone(), Arc::new(Fixed(Reply::Always(None))));
        first.assert(&req("shell", &["ls"])).unwrap();
        let kept = first.approvals();
        drop(first);
        // A rebuilt gate with a fresh approval of its own, then the kept ones.
        let mut second = Gate::new(rules.clone(), Arc::new(Fixed(Reply::Always(None))));
        second.assert(&req("edit", &["a.rs"])).unwrap();
        second.share_approvals(kept.clone());
        second.set_asker(Arc::new(Counting(n.clone(), Reply::Reject(None))));
        second.assert(&req("shell", &["ls"])).unwrap();
        second.assert(&req("edit", &["a.rs"])).unwrap();
        assert_eq!(n.load(Ordering::SeqCst), 0, "both approvals hold");
        // Sharing the same approvals again changes nothing.
        second.share_approvals(kept.clone());
        assert_eq!(kept.lock().unwrap().len(), 2);
        // A new answer joins the shared list.
        let mut third = Gate::new(rules, Arc::new(Fixed(Reply::Always(None))));
        third.share_approvals(kept.clone());
        third.assert(&req("websearch", &["x"])).unwrap();
        assert_eq!(kept.lock().unwrap().len(), 3);
    }

    #[test]
    fn deny_never_asks() {
        let n = Arc::new(AtomicUsize::new(0));
        let rules = vec![Rule::new("edit", "*", Effect::Deny)];
        let g = Gate::new(rules, Arc::new(Counting(n.clone(), Reply::Once(None))));
        assert!(g.assert(&req("edit", &["a"])).is_err());
        assert_eq!(n.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn effects_serialize_lowercase() {
        let r: Rule = serde_json::from_value(
            serde_json::json!({"action": "shell", "resource": "git *", "effect": "ask"}),
        )
        .unwrap();
        assert_eq!(r, Rule::new("shell", "git *", Effect::Ask));
    }

    // ---------------------------------------------------------------------
    // Ported from OpenCode's packages/core/test/permission.test.ts (MIT).
    // One `oc_permission_*` test per OpenCode case, in the same order.
    //
    // Intentional differences:
    // - Telchar asks synchronously through an `Asker`; there is no pending
    //   request queue, request IDs, bus events, metadata or nested-call rows,
    //   so the cases about listing, sibling rejection, pending auto-approval
    //   and JSON encoding of pending requests have no counterpart.
    // - "Always" approvals are kept per project in the session database
    //   (`crate::approvals`), as in OpenCode; a gate without one keeps them
    //   for the session (`tests/oc_saved_approvals.rs`).
    // - Custom agents start from the base rules (`* allow`, `.env` asks),
    //   not from an empty rule set; a session without an agent uses `build`
    //   (resolved in the CLI, not here).
    // - The shell scanner impact cases run Telchar's scanner (the "native"
    //   column of OpenCode's table); PowerShell fixtures are not ported.
    // ---------------------------------------------------------------------

    fn assertion(action: &str, res: &[&str], save: &[&str]) -> Request {
        Request {
            action: action.into(),
            resources: res.iter().map(|s| s.to_string()).collect(),
            save: save.iter().map(|s| s.to_string()).collect(),
            title: String::new(),
            access: None,
        }
    }

    /// What a gate does with `req`: allow without asking, ask, or deny.
    fn outcome(g: &Gate, n: &AtomicUsize, req: &Request) -> Effect {
        let before = n.load(Ordering::SeqCst);
        match g.assert(req) {
            Err(Denied::Blocked { .. }) => Effect::Deny,
            _ if n.load(Ordering::SeqCst) > before => Effect::Ask,
            _ => Effect::Allow,
        }
    }

    fn counting(rules: Vec<Rule>, reply: Reply) -> (Gate, Arc<AtomicUsize>) {
        let n = Arc::new(AtomicUsize::new(0));
        (Gate::new(rules, Arc::new(Counting(n.clone(), reply))), n)
    }

    fn allow_all(action: &str) -> Vec<Rule> {
        vec![Rule::new(action, "*", Effect::Allow)]
    }

    #[test]
    fn oc_permission_returns_the_evaluated_effect_and_only_asks_when_needed() {
        let req = assertion("read", &["src/index.ts"], &[]);
        let (g, n) = counting(allow_all("read"), Reply::Once(None));
        assert_eq!(outcome(&g, &n, &req), Effect::Allow);
        let (g, n) = counting(
            vec![Rule::new("read", "*", Effect::Deny)],
            Reply::Once(None),
        );
        assert_eq!(outcome(&g, &n, &req), Effect::Deny);
        let (g, n) = counting(vec![], Reply::Once(None));
        assert_eq!(outcome(&g, &n, &req), Effect::Ask);
    }

    #[test]
    fn oc_permission_evaluates_against_an_explicit_agent() {
        let mut config = crate::config::Config::default();
        let reviewer = |rules: Vec<Rule>| crate::config::AgentConfig {
            permissions: rules,
            ..Default::default()
        };
        config.agents.insert(
            "reviewer".into(),
            reviewer(vec![Rule::new("read", "*", Effect::Deny)]),
        );
        let rules =
            |c: &crate::config::Config, id: &str| crate::agent::resolve(c, id).unwrap().permissions;
        assert_eq!(
            evaluate("read", "src/index.ts", &rules(&config, "build")),
            Effect::Allow
        );
        assert_eq!(
            evaluate("read", "src/index.ts", &rules(&config, "reviewer")),
            Effect::Deny
        );
        config.agents.insert("reviewer".into(), reviewer(vec![]));
        // Custom agents start from the base rules, which allow (see header).
        assert_eq!(
            evaluate("read", "src/index.ts", &rules(&config, "reviewer")),
            Effect::Allow
        );
    }

    #[test]
    fn oc_permission_allows_and_denies_from_explicit_rules_without_asking() {
        let req = assertion("read", &["src/index.ts"], &[]);
        let (g, n) = counting(allow_all("read"), Reply::Reject(None));
        assert!(g.assert(&req).is_ok());
        let (g, _) = counting(
            vec![Rule::new("read", "*", Effect::Deny)],
            Reply::Once(None),
        );
        assert!(matches!(g.assert(&req), Err(Denied::Blocked { .. })));
        assert_eq!(n.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn oc_permission_checks_for_a_deny_without_asking() {
        let res = vec!["src/index.ts".to_string()];
        let (g, n) = counting(vec![], Reply::Reject(None));
        assert!(g.assert_not_denied("read", &res).is_ok());
        assert_eq!(n.load(Ordering::SeqCst), 0);
        let (g, _) = counting(
            vec![Rule::new("read", "*", Effect::Deny)],
            Reply::Once(None),
        );
        assert!(matches!(
            g.assert_not_denied("read", &res),
            Err(Denied::Blocked { .. })
        ));
    }

    #[test]
    fn oc_permission_reports_whether_a_request_is_already_allowed() {
        let res = vec!["src/index.ts".to_string()];
        let (g, n) = counting(vec![], Reply::Once(None));
        assert!(!g.allows("read", &res));
        assert_eq!(n.load(Ordering::SeqCst), 0);
        assert!(counting(allow_all("read"), Reply::Once(None))
            .0
            .allows("read", &res));
        assert!(!counting(
            vec![Rule::new("read", "*", Effect::Deny)],
            Reply::Once(None)
        )
        .0
        .allows("read", &res));
    }

    #[test]
    fn oc_permission_matches_windows_rules_against_slash_normalized_resources() {
        let rules = vec![Rule::new(
            "external_directory",
            "C:\\Users\\x\\proj\\*",
            Effect::Allow,
        )];
        assert_eq!(
            evaluate("external_directory", "C:/Users/x/proj/src/*", &rules),
            Effect::Allow
        );
        assert_eq!(
            evaluate("external_directory", "C:/Users/x/other/*", &rules),
            Effect::Ask
        );
    }

    #[test]
    fn oc_permission_matches_file_rules_without_case_where_files_ignore_it() {
        let rules = vec![
            Rule::new("*", "*", Effect::Allow),
            Rule::new("edit", ".opencode/*", Effect::Ask),
            Rule::new("read", "*.env", Effect::Deny),
            Rule::new("shell", "git push*", Effect::Ask),
        ];
        let files = cfg!(target_os = "macos") || cfg!(windows);
        let expect = |yes: Effect| if files { yes } else { Effect::Allow };
        assert_eq!(
            evaluate("edit", ".OPENCODE/plugins/guard.ts", &rules),
            expect(Effect::Ask)
        );
        assert_eq!(
            evaluate("read", "Secrets.ENV", &rules),
            expect(Effect::Deny)
        );
        assert_eq!(
            evaluate("shell", "GIT PUSH origin dev", &rules),
            if cfg!(windows) {
                Effect::Ask
            } else {
                Effect::Allow
            }
        );
        assert!(crate::wildcard::matches(".OPENCODE/x", ".opencode/*", true));
        assert_eq!(
            crate::wildcard::matches(".OPENCODE/x", ".opencode/*", false),
            cfg!(windows)
        );
    }

    #[test]
    fn oc_permission_allows_managed_output_reads_without_external_access() {
        let rules = vec![
            Rule::new("*", "*", Effect::Deny),
            Rule::new("read", "*", Effect::Allow),
        ];
        assert_eq!(evaluate("read", "tool_123", &rules), Effect::Allow);
        assert_eq!(
            evaluate("external_directory", "/tmp/tool-output/*", &rules),
            Effect::Deny
        );
    }

    #[test]
    fn oc_permission_evaluates_shell_with_normal_rule_semantics() {
        let req = assertion("shell", &["pwd"], &[]);
        let (g, n) = counting(allow_all("*"), Reply::Once(None));
        assert_eq!(outcome(&g, &n, &req), Effect::Allow);
        let (g, n) = counting(vec![], Reply::Once(None));
        assert_eq!(outcome(&g, &n, &req), Effect::Ask);
    }

    #[test]
    fn oc_permission_session_rules_after_agent_rules_before_saved_approvals() {
        let agent = allow_all("*");
        let session = vec![Rule::new("edit", "/original/**", Effect::Deny)];
        let rules: Vec<Rule> = agent.into_iter().chain(session).collect();
        assert_eq!(
            evaluate("edit", "/original/src/index.ts", &rules),
            Effect::Deny
        );

        let pwd = assertion("shell", &["pwd"], &["pwd"]);
        let (g, _) = counting(
            vec![Rule::new("shell", "*", Effect::Deny)],
            Reply::Once(None),
        );
        g.saved
            .lock()
            .unwrap()
            .push(Rule::new("shell", "pwd", Effect::Allow));
        assert!(matches!(g.assert(&pwd), Err(Denied::Blocked { .. })));
        let (g, n) = counting(
            vec![Rule::new("shell", "*", Effect::Ask)],
            Reply::Once(None),
        );
        g.saved
            .lock()
            .unwrap()
            .push(Rule::new("shell", "pwd", Effect::Allow));
        assert_eq!(outcome(&g, &n, &pwd), Effect::Allow);
    }

    #[test]
    fn oc_permission_saved_approvals_keep_configured_deny_precedence() {
        let pwd = assertion("shell", &["pwd"], &["pwd"]);
        let (g, n) = counting(vec![], Reply::Always(None));
        assert_eq!(outcome(&g, &n, &pwd), Effect::Ask);
        assert_eq!(outcome(&g, &n, &pwd), Effect::Allow);
        let (g, _) = counting(
            vec![Rule::new("shell", "*", Effect::Deny)],
            Reply::Always(None),
        );
        g.saved
            .lock()
            .unwrap()
            .push(Rule::new("shell", "pwd", Effect::Allow));
        assert!(matches!(g.assert(&pwd), Err(Denied::Blocked { .. })));
    }

    #[test]
    fn oc_permission_resolves_an_asked_permission_once() {
        let (g, n) = counting(vec![], Reply::Once(None));
        g.assert(&assertion("read", &["src/index.ts"], &[]))
            .unwrap();
        assert_eq!(n.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn oc_permission_declining_fails_the_request() {
        let (g, _) = counting(vec![], Reply::Reject(None));
        assert!(matches!(
            g.assert(&assertion("read", &["src/index.ts"], &[])),
            Err(Denied::Declined { feedback: None })
        ));
    }

    #[test]
    fn oc_permission_always_saves_the_requested_patterns() {
        let (g, n) = counting(vec![], Reply::Always(None));
        g.assert(&assertion("read", &["src/index.ts"], &["src/*"]))
            .unwrap();
        assert_eq!(
            *g.saved.lock().unwrap(),
            vec![Rule::new("read", "src/*", Effect::Allow)]
        );
        assert_eq!(
            outcome(&g, &n, &assertion("read", &["src/next.ts"], &[])),
            Effect::Allow
        );
        assert_eq!(
            outcome(&g, &n, &assertion("read", &["docs/a.md"], &[])),
            Effect::Ask
        );
    }

    /// Effect of the scanned `command` under configured `rules` and `saved`
    /// approvals, as the shell tool asks it.
    fn shell_effect(command: &str, rules: Vec<Rule>, saved: &[&str]) -> (Effect, Vec<String>) {
        let parsed =
            crate::tool::shell_scan::analyze(command, std::path::Path::new("/project")).unwrap();
        assert!(!parsed.commands.is_empty(), "{command}");
        assert!(parsed.directories.is_empty(), "{command}");
        let (resources, save): (Vec<String>, Vec<String>) = parsed.commands.into_iter().unzip();
        let (g, n) = counting(rules, Reply::Once(None));
        for s in saved {
            g.saved
                .lock()
                .unwrap()
                .push(Rule::new("shell", s, Effect::Allow));
        }
        let req = Request {
            action: "shell".into(),
            resources,
            save: save.clone(),
            title: String::new(),
            access: None,
        };
        (outcome(&g, &n, &req), save)
    }

    #[test]
    fn oc_permission_shell_scanner_impact() {
        use Effect::{Allow, Ask, Deny};
        struct Fixture {
            command: &'static str,
            approved: &'static [&'static str],
            exact: &'static [&'static str],
            denied: &'static str,
            saved: Effect,
            exact_effect: Effect,
            denied_effect: Effect,
        }
        let fixtures = [
            Fixture {
                command: "time -p git status",
                approved: &["time *"],
                exact: &["time -p git status"],
                denied: "time -p git status",
                saved: Allow,
                exact_effect: Allow,
                denied_effect: Deny,
            },
            Fixture {
                command: "coproc git status",
                approved: &["coproc *"],
                exact: &["coproc git status"],
                denied: "coproc git status",
                saved: Allow,
                exact_effect: Allow,
                denied_effect: Deny,
            },
            Fixture {
                command: "export X=value; unset X; git status",
                approved: &["git status *"],
                exact: &["git status"],
                denied: "export *",
                saved: Allow,
                exact_effect: Allow,
                denied_effect: Allow,
            },
            // Telchar: a declaration whose value is not static is checked
            // as a command (OpenCode skips it), so `export *` rules apply.
            Fixture {
                command: "export VERSION=$(git describe --tags); npm run build",
                approved: &["export *", "git describe *", "npm run build *"],
                exact: &[
                    "export VERSION=$(git describe --tags)",
                    "git describe --tags",
                    "npm run build",
                ],
                denied: "export *",
                saved: Allow,
                exact_effect: Allow,
                denied_effect: Deny,
            },
            Fixture {
                command: "export VERSION=$(git describe --tags); npm run build",
                approved: &["export *", "git describe *", "npm run build *"],
                exact: &[
                    "export VERSION=$(git describe --tags)",
                    "git describe --tags",
                    "npm run build",
                ],
                denied: "git describe *",
                saved: Allow,
                exact_effect: Allow,
                denied_effect: Deny,
            },
            Fixture {
                command: "printf ok && git status > output",
                approved: &["printf *", "git status *"],
                exact: &["printf ok", "git status"],
                denied: "git status *",
                saved: Allow,
                exact_effect: Ask,
                denied_effect: Deny,
            },
            Fixture {
                command: "printf ok | cat < input > output",
                approved: &["printf *", "cat *"],
                exact: &["printf ok", "cat"],
                denied: "cat *",
                saved: Allow,
                exact_effect: Ask,
                denied_effect: Deny,
            },
            Fixture {
                command: "FOO=bar > output; printf done",
                approved: &["printf *"],
                exact: &["printf done"],
                denied: "FOO=bar > output",
                saved: Ask,
                exact_effect: Ask,
                denied_effect: Deny,
            },
            Fixture {
                command: "VERSION=$(git describe --tags) > build/version.txt",
                approved: &["git describe *"],
                exact: &["git describe --tags"],
                denied: "VERSION=$(git describe --tags) > build/version.txt",
                saved: Ask,
                exact_effect: Ask,
                denied_effect: Deny,
            },
            Fixture {
                command: "git $(printf diff) --stat",
                approved: &["git *", "printf *"],
                exact: &["git $(printf diff) --stat", "printf diff"],
                denied: "git $(printf diff) --stat",
                saved: Allow,
                exact_effect: Allow,
                denied_effect: Deny,
            },
            Fixture {
                command: "true && cat > secret",
                approved: &["true *", "cat *"],
                exact: &["true", "cat"],
                denied: "* > secret*",
                saved: Allow,
                exact_effect: Ask,
                denied_effect: Deny,
            },
            Fixture {
                command: ">> ~/.zshrc <<< 'x'",
                approved: &[">> *"],
                exact: &[">> ~/.zshrc <<< 'x'"],
                denied: ">> *",
                saved: Allow,
                exact_effect: Allow,
                denied_effect: Deny,
            },
        ];
        for f in fixtures {
            let c = f.command;
            let exact_rules = || {
                f.exact
                    .iter()
                    .map(|r| Rule::new("shell", r, Allow))
                    .collect::<Vec<_>>()
            };
            assert_eq!(shell_effect(c, vec![], &[]).0, Ask, "{c}: no approval");
            assert_eq!(
                shell_effect(c, vec![], &["*"]).0,
                Allow,
                "{c}: saved wildcard"
            );
            assert_eq!(
                shell_effect(c, vec![], f.approved).0,
                f.saved,
                "{c}: saved approvals"
            );
            assert_eq!(
                shell_effect(c, exact_rules(), &[]).0,
                f.exact_effect,
                "{c}: exact configured"
            );
            assert_eq!(
                shell_effect(c, vec![], f.exact).0,
                f.exact_effect,
                "{c}: exact saved"
            );
            assert_eq!(
                shell_effect(c, vec![Rule::new("shell", f.denied, Deny)], &["*"]).0,
                f.denied_effect,
                "{c}: configured deny"
            );
        }
    }

    #[test]
    fn oc_permission_always_covers_repeats_and_narrows_prefix_scope() {
        use Effect::{Allow, Ask};
        let fixtures: &[(&str, &[&str], &str, Effect)] = &[
            ("npm run 123", &["npm run 123 *"], "npm run build", Ask),
            // Telchar: a prefix holding an option is saved exactly, not as
            // `aws --cli-read-timeout 60 *` (OpenCode), which would cover any
            // aws command (as `git -c *` covers any git config).
            (
                "aws --cli-read-timeout 60 s3 ls",
                &["aws --cli-read-timeout 60 s3 ls"],
                "aws --cli-read-timeout 60 ec2 describe-instances",
                Ask,
            ),
            (
                "git $(printf diff) --stat",
                &["git $(printf diff) *", "printf *"],
                "git --stat",
                Ask,
            ),
            (
                "printf ok && git status > output",
                &["printf *", "git status *"],
                "git status --short",
                Allow,
            ),
            (
                "FOO=bar > output; printf done",
                &["FOO=bar > *", "printf *"],
                "FOO=bar rm -rf /",
                Ask,
            ),
        ];
        let request = |command: &str| {
            let parsed =
                crate::tool::shell_scan::analyze(command, std::path::Path::new("/project"))
                    .unwrap();
            let (resources, save) = parsed.commands.into_iter().unzip();
            Request {
                action: "shell".into(),
                resources,
                save,
                title: String::new(),
                access: None,
            }
        };
        for (command, grants, next, next_effect) in fixtures {
            let n = Arc::new(AtomicUsize::new(0));
            let g = Gate::new(vec![], Arc::new(Counting(n.clone(), Reply::Always(None))));
            assert_eq!(outcome(&g, &n, &request(command)), Ask);
            let mut saved: Vec<String> = g
                .saved
                .lock()
                .unwrap()
                .iter()
                .map(|r| r.resource.clone())
                .collect();
            saved.sort();
            saved.dedup();
            let mut want: Vec<String> = grants.iter().map(|s| s.to_string()).collect();
            want.sort();
            assert_eq!(saved, want, "{command}");
            assert_eq!(
                outcome(&g, &n, &request(command)),
                Allow,
                "{command}: repeat"
            );
            assert_eq!(outcome(&g, &n, &request(next)), *next_effect, "{next}");
        }
    }
}

#[cfg(test)]
mod scoping {
    use super::*;

    #[test]
    fn a_session_reaches_only_its_own_tool_output() {
        let mut rules = base_rules();
        scope_tool_output(&mut rules, "ses_a");
        let root = crate::paths::tool_output_dir().display().to_string();
        let mine = crate::paths::session_output_dir("ses_a")
            .display()
            .to_string();
        let theirs = crate::paths::session_output_dir("ses_b")
            .display()
            .to_string();
        assert_eq!(
            evaluate("external_directory", &format!("{mine}/tool_1"), &rules),
            Effect::Allow
        );
        assert_eq!(
            evaluate("external_directory", &format!("{theirs}/tool_1"), &rules),
            Effect::Ask
        );
        assert_eq!(
            evaluate("external_directory", &format!("{root}/tool_1"), &rules),
            Effect::Ask
        );
        assert_eq!(
            crate::paths::session_output_dir("../x"),
            crate::paths::tool_output_dir().join("___x")
        );
    }

    #[test]
    fn allows_checks_configured_denies_before_saved_approvals() {
        let g = Gate::new(
            vec![
                Rule::new("*", "*", Effect::Allow),
                Rule::new("edit", "secret/*", Effect::Deny),
            ],
            Arc::new(Fixed(Reply::Once(None))),
        );
        g.approvals()
            .lock()
            .unwrap()
            .push(Rule::new("edit", "*", Effect::Allow));
        assert!(!g.allows("edit", &["secret/a".into()]));
        assert!(g.allows("edit", &["open/a".into()]));
    }
}

#[cfg(test)]
#[path = "read_only_tests.rs"]
mod read_only_tests;

#[cfg(test)]
mod person_only_tests {
    //! Requests only a person may approve (D101): `telchar headless sign`.
    use super::*;

    #[derive(Default)]
    struct Person {
        asked: Mutex<Vec<Request>>,
        reply: Mutex<Option<Reply>>,
    }

    impl Asker for Person {
        fn ask(&self, req: &Request) -> Reply {
            self.asked.lock().unwrap().push(req.clone());
            self.reply
                .lock()
                .unwrap()
                .clone()
                .unwrap_or(Reply::Reject(None))
        }
    }

    fn shell(cmd: &str) -> Request {
        Request {
            action: "shell".into(),
            resources: vec![cmd.into()],
            save: vec![format!("{cmd} *")],
            title: format!("$ {cmd}"),
            access: None,
        }
    }

    fn allow_everything() -> Vec<Rule> {
        let mut rules = base_rules();
        rules.push(Rule::new("*", "*", Effect::Allow));
        // Even a rule naming the command itself, which lifts a secret guard.
        rules.push(Rule::new("shell", "telchar headless sign", Effect::Allow));
        rules
    }

    #[test]
    fn the_patterns_catch_the_headless_group_and_nothing_near_it() {
        for yes in [
            "telchar headless sign",
            "telchar headless sign --keep main",
            "telchar headless $x",
            "telchar $x sign",
            "$t headless sign",
            "/opt/bin/telchar headless sign",
            "telchar --any-folder headless sign",
            // `--preview` after `--` is a branch name, not a preview.
            "telchar headless sign --repo r --worktrees w -- --preview",
            "telchar headless sign --preview --nope",
            "telchar headless sign --preview=yes",
        ] {
            assert!(person_only("shell", &[yes.into()]), "{yes}");
        }
        for no in [
            "telchar run hello",
            "telchar headless",
            "telchar --headless --name sk",
            "echo telchar headless sign",
            "cat docs/telchar-headless.md",
            "git log",
            "telchar headless sign --repo r --worktrees w --preview",
            "/opt/bin/telchar headless sign --preview --keep",
        ] {
            assert!(!person_only("shell", &[no.into()]), "{no}");
        }
        // Only shell commands: a file named so is just a file.
        assert!(!person_only("read", &["telchar headless sign".into()]));
        // Any one resource of a request is enough.
        assert!(person_only(
            "shell",
            &["git status".into(), "telchar headless sign".into()]
        ));
    }

    #[test]
    fn the_gate_asks_for_it_whatever_the_rules_say() {
        let g = Gate::new(allow_everything(), Arc::new(Fixed(Reply::Reject(None))));
        assert!(!g.allows("shell", &["telchar headless sign".into()]));
        // A plain preview changes nothing: the rules decide.
        assert!(g.allows(
            "shell",
            &["telchar headless sign --repo r --worktrees w --preview".into()]
        ));
    }

    #[test]
    fn auto_alone_refuses_and_says_why() {
        let g = Gate::new(allow_everything(), Arc::new(Auto::alone()));
        match g.assert(&shell("telchar headless sign")) {
            Err(Denied::Declined { feedback: Some(f) }) => assert_eq!(f, PERSON_ONLY_REFUSAL),
            other => panic!("{other:?}"),
        }
        assert!(!g.allows("shell", &["telchar headless sign".into()]));
        // The rest is approved, as --auto does.
        assert!(g.assert(&shell("git status")).is_ok());
        let mut asked = shell("git status");
        asked.resources = vec!["unmatched-by-allow".into()];
        let g = Gate::new(vec![], Arc::new(Auto::alone()));
        assert!(g.assert(&asked).is_ok());
    }

    #[test]
    fn no_rule_approval_or_always_answer_lifts_it() {
        let person = Arc::new(Person::default());
        *person.reply.lock().unwrap() = Some(Reply::Always(None));
        let g = Gate::new(allow_everything(), Arc::new(Auto::asking(person.clone())));
        // A saved approval for it changes nothing.
        g.approvals().lock().unwrap().push(Rule::new(
            "shell",
            "telchar headless sign*",
            Effect::Allow,
        ));
        for _ in 0..3 {
            g.assert(&shell("telchar headless sign")).unwrap();
        }
        // Asked every time: "always" saved nothing.
        assert_eq!(person.asked.lock().unwrap().len(), 3);
        assert!(g.guarded("shell", &["telchar headless sign".into()]));
        assert!(!g
            .saved()
            .iter()
            .any(|r| r.resource.starts_with("telchar headless sign ")));
        // Without --auto, the session's own asker is asked the same way.
        let person = Arc::new(Person::default());
        let g = Gate::new(allow_everything(), person.clone());
        assert!(matches!(
            g.assert(&shell("telchar headless sign")),
            Err(Denied::Declined { feedback: None })
        ));
        assert_eq!(person.asked.lock().unwrap().len(), 1);
    }

    #[test]
    fn a_deny_wins_without_asking() {
        let person = Arc::new(Person::default());
        let mut rules = allow_everything();
        rules.push(Rule::new("shell", "telchar headless*", Effect::Deny));
        let g = Gate::new(rules, Arc::new(Auto::asking(person.clone())));
        assert!(matches!(
            g.assert(&shell("telchar headless sign")),
            Err(Denied::Blocked { .. })
        ));
        assert!(person.asked.lock().unwrap().is_empty());
    }

    /// D120: the step limit ask is a person's alone: `--auto` passes it to
    /// the person, and with nobody to ask its answer is No (the summary
    /// step), never `--auto`'s yes. A plain ask named `step_limit` that the
    /// loop didn't mark is `--auto`'s like any other.
    #[test]
    fn only_a_person_answers_the_step_limit_ask() {
        let req = step_limit_request(50);
        assert_eq!(req.title, "Reached the step limit (50 steps). Keep going?");
        assert_eq!(
            step_limit_options(&req),
            [
                ("Yes, 50 more steps".to_string(), "once"),
                (STEP_LIMIT_NO.to_string(), "reject")
            ]
        );
        assert_eq!(step_limit_yes(&step_limit_request(1)), "Yes, 1 more step");
        let person = Arc::new(Person::default());
        let auto = Auto::asking(person.clone());
        assert_eq!(auto.ask(&req), Reply::Once(None), "not marked: --auto's");
        assert!(person.asked.lock().unwrap().is_empty());
        {
            let _marked = asking_step_limit();
            assert!(step_limit_asked());
            assert_eq!(auto.ask(&req), Reply::Reject(None), "the person's");
            assert_eq!(Auto::alone().ask(&req), Reply::Reject(None));
            assert_eq!(Auto::alone().ask_for(&req, "peer"), Reply::Reject(None));
        }
        assert!(!step_limit_asked(), "the mark ends with its guard");
        assert_eq!(person.asked.lock().unwrap().len(), 1);
    }
}

/// D109: the refusals that mean nobody was there are told from a person's,
/// and the between-turns mark holds only while it lives, on its thread.
#[cfg(test)]
mod between_turns_tests {
    use super::*;

    #[test]
    fn nobody_answered_is_told_from_a_persons_refusal() {
        assert!(nobody_answered(NO_CLIENT));
        assert!(nobody_answered(&crate::remote::tap::timeout_reason(
            std::time::Duration::from_secs(1800)
        )));
        for person in ["", "no", "Not now, the tests are slow", "No client"] {
            assert!(!nobody_answered(person), "{person}");
        }
    }

    #[test]
    fn the_between_turns_mark_lasts_while_held_and_nests() {
        assert!(!asked_between_turns());
        let outer = between_turns();
        assert!(asked_between_turns());
        {
            let _inner = between_turns();
            assert!(asked_between_turns());
        }
        assert!(asked_between_turns(), "the outer mark still holds");
        let other = std::thread::spawn(asked_between_turns).join().unwrap();
        assert!(!other, "another thread isn't marked");
        drop(outer);
        assert!(!asked_between_turns());
    }
}

#[cfg(test)]
#[path = "auto_gate_tests.rs"]
mod auto_gate_tests;

#[cfg(test)]
#[path = "as_written_tests.rs"]
mod as_written_tests;
