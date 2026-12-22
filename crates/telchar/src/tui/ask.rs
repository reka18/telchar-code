//! Permission asks drawn inline (D112), as Claude Code draws its own: the
//! ask's body at the bottom of the transcript, and the choice ("Do you
//! want to proceed?", the options, the footer) pinned above the input
//! box. This module holds what the choice offers, what each option
//! answers, and the one-line record an answer leaves in the transcript;
//! [`super::ask_view`] draws them, and [`super::app`] takes the keys.

use telchar_core::permission::{always_saves, person_only, Reply, Request, CLAUDE_CODE_ASKS};

/// How long after a key goes to the input box a new ask is held back,
/// drawn but not taking keys (D112's typing hold), in milliseconds.
pub const HOLD_MS: u64 = 1000;

/// The tip shown the first time an ask shows after the letters stopped
/// answering (D112).
pub const TIP: &str = "Tip: y/a/n are gone: Enter, numbers, Esc";

/// Which comments an ask can send (D112). A comment typed where it
/// can't be sent is never offered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Comments {
    /// On Yes and on No.
    Both,
    /// Only on No: a reason goes with a refusal, but a Yes comment has
    /// nowhere to go (a background agent's prompt between turns, whose
    /// message would start a turn of its own).
    NoOnly,
    /// None (an ask relayed from tailbus, whose answer carries no text).
    None,
}

impl Comments {
    /// Whether a comment may be typed under `pick`.
    pub fn on(self, pick: Pick) -> bool {
        !matches!(
            (self, pick),
            (_, Pick::Remember)
                | (Comments::None, _)
                | (
                    Comments::NoOnly,
                    Pick::Once | Pick::AutoMode | Pick::AcceptEdits
                )
        )
    }

    /// The comments a permission ask can send: a Claude Code prompt not
    /// from the turn on screen (a background agent's, or the turn Claude
    /// Code starts by itself) takes none on Yes.
    pub fn of(req: &Request, relayed: bool) -> Comments {
        if relayed && !req.title.starts_with(CLAUDE_CODE_ASKS) {
            Comments::NoOnly
        } else {
            Comments::Both
        }
    }
}

/// The longest comment that can be typed or pasted (4 KiB, as the phone's
/// reason): longer is cut.
pub const MAX_COMMENT: usize = 4096;

/// `text` added to comment `c`, which never passes [`MAX_COMMENT`] bytes
/// nor holds a control character.
pub fn add_to_comment(c: &mut String, text: &str) {
    // Not the mark of another user's words either.
    let peer = telchar_ai::claude_agent::relay::SAID_BY_PEER;
    for ch in text.chars().filter(|ch| !ch.is_control() && *ch != peer) {
        if c.len() + ch.len_utf8() > MAX_COMMENT {
            break;
        }
        c.push(ch);
    }
}

/// What choosing an option answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pick {
    /// Allow this once.
    Once,
    /// Allow, and don't ask again: "always" in your own turn, "for this
    /// session" in a turn another session started (D24).
    Remember,
    /// Refuse.
    No,
    /// Allow once, and switch to auto mode (a plan approval, or a shell
    /// ask's option 3, D113).
    AutoMode,
    /// Allow once, and switch to accept edits (a plan approval, or an
    /// edit ask's "allow all edits during this session", D113).
    AcceptEdits,
}

impl Pick {
    /// The permission mode the answer switches to (D113), if any.
    pub fn mode(self) -> Option<telchar_core::permission_mode::Mode> {
        use telchar_core::permission_mode::Mode;
        match self {
            Pick::AutoMode => Some(Mode::Auto),
            Pick::AcceptEdits => Some(Mode::AcceptEdits),
            Pick::Once | Pick::Remember | Pick::No => None,
        }
    }
}

/// What the tab's permission mode lets an ask offer (D113).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Offer {
    /// Auto mode is available and not on: a plan approval offers "use
    /// auto mode", and a shell ask "switch to auto mode".
    pub auto: bool,
    /// Edits are accepted already: no "allow all edits" to offer.
    pub accepting: bool,
}

/// A shell ask's "Yes, and switch to auto mode" (D112's option 3, D113).
pub const SWITCH_AUTO: &str = "Yes, and switch to auto mode";
/// A plan approval's "Yes, and use auto mode" (D113).
pub const PLAN_AUTO: &str = "Yes, and use auto mode";
/// A plan approval's "Yes, and accept edits" (D113).
pub const PLAN_EDITS: &str = "Yes, and accept edits";
/// An edit ask's option that switches to accept edits, as Claude Code's
/// file prompts word it (D112, D113).
pub const ALL_EDITS: &str = "Yes, allow all edits during this session (shift+tab)";

/// Claude Code's tools that edit files: their relayed asks offer
/// [`ALL_EDITS`].
const CLAUDE_EDIT_TOOLS: &[&str] = &["Edit", "Write", "MultiEdit", "NotebookEdit"];

/// One option of the choice: its label, the rows under it (what a
/// Claude Code prompt's "don't ask again" saves, D108), and what it
/// answers. The text is as the asker gave it: the view makes it safe to
/// show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Opt {
    pub label: String,
    pub rows: Vec<String>,
    pub pick: Pick,
}

/// Who asks and how, as the choice needs it.
#[derive(Debug, Clone, Copy)]
pub struct Shape<'a> {
    pub req: &'a Request,
    /// Claude Code asks it, relayed by Telchar (D96).
    pub relayed: bool,
    /// Another session's turn, or a headless agent's ask: "don't ask
    /// again" is "for this session", never saved (D24).
    pub peer: bool,
    /// "Always" would save no rule, but the asking site marked the
    /// request as fully decided by its text (#453,
    /// [`telchar_core::relayed::grants::offers_itself`]): option 2 is
    /// "Yes, for this session" for the identical request, saving nothing.
    pub as_written: bool,
}

impl Shape<'_> {
    /// Option 2, "don't ask again", when there is anything to remember:
    /// its label and the rows under it. `None` when nothing would be
    /// remembered (no rule matches only this call, the signing plan, or a
    /// Claude Code prompt it suggests nothing for, D112): then only Yes
    /// and No are offered.
    pub fn remember(&self) -> Option<(String, Vec<String>)> {
        telchar_core::permission::remember_option(self.req, self.relayed, self.peer).or_else(|| {
            self.itself().then(|| {
                (
                    telchar_core::permission::as_written_option(self.req),
                    Vec::new(),
                )
            })
        })
    }

    /// Whether option 2 allows the request itself, as written, for the
    /// session (#453): nothing to save, and marked so by its asker.
    fn itself(&self) -> bool {
        self.as_written
            && !self.relayed
            && self.plan().is_none()
            && telchar_core::permission::remember_option(self.req, self.relayed, self.peer)
                .is_none()
    }

    /// Whether option 2 answers "for this session" (never saving a rule):
    /// in another session's turn (D24), or for a request allowed as
    /// written (#453).
    pub fn session_only(&self) -> bool {
        self.peer || self.itself()
    }

    /// The plan, when it is Claude Code's plan approval (D112).
    pub fn plan(&self) -> Option<telchar_core::permission::Plan<'_>> {
        telchar_core::permission::plan_of(self.req, self.relayed)
    }

    /// A plan approval this session's own turn asks: not a headless
    /// agent's or another session's (`peer`), nor a Claude Code
    /// background agent's. Only approving one switches to Build (D112).
    pub fn own_plan(&self) -> bool {
        !self.peer && self.plan().is_some_and(|p| p.heading.is_none())
    }

    /// The options, in order: Yes, "don't ask again" when there is
    /// anything to remember and `remember` (it fits, D108), and No.
    #[cfg(test)]
    pub fn options(&self, remember: bool) -> Vec<Opt> {
        self.options_in(remember, Offer::default())
    }

    /// Whether this is an edit ask that may switch the session to accept
    /// edits (D113): one of Claude Code's edit tools, relayed for this
    /// session's own turn. Telchar's own edit asks don't offer it in
    /// stage 1: their asks come from `ask` rules, which accept edits
    /// leaves asking.
    pub fn edit_ask(&self) -> bool {
        self.relayed
            && !self.peer
            && CLAUDE_EDIT_TOOLS.contains(&self.req.action.as_str())
            && self.req.title.starts_with(CLAUDE_CODE_ASKS)
    }

    /// Whether this is a shell ask that may switch the session to auto
    /// mode (D112's option 3, D113): Telchar's own, for this session's own
    /// turn, and not one only a person may approve (`telchar headless
    /// sign`).
    pub fn auto_ask(&self) -> bool {
        !self.relayed
            && !self.peer
            && self.req.action == "shell"
            && !telchar_core::permission::person_only(&self.req.action, &self.req.resources)
    }

    /// [`Shape::options`] with what the tab's mode offers (D113): a plan
    /// approval's "use auto mode" (where auto mode is available) and
    /// "accept edits", and an edit ask's "allow all edits during this
    /// session", for this session's own turn only.
    pub fn options_in(&self, remember: bool, offer: Offer) -> Vec<Opt> {
        let opt = |label: &str, pick: Pick| Opt {
            label: label.into(),
            rows: Vec::new(),
            pick,
        };
        // A plan approval: Claude Code's plan options (D112, D113).
        if self.plan().is_some() {
            let mut out = Vec::new();
            if self.own_plan() {
                if offer.auto {
                    out.push(opt(PLAN_AUTO, Pick::AutoMode));
                }
                out.push(opt(PLAN_EDITS, Pick::AcceptEdits));
            }
            out.push(opt(telchar_core::permission::PLAN_YES, Pick::Once));
            out.push(opt(telchar_core::permission::PLAN_NO, Pick::No));
            return out;
        }
        let mut out = vec![Opt {
            label: "Yes".into(),
            rows: Vec::new(),
            pick: Pick::Once,
        }];
        if let Some((label, rows)) = self.remember().filter(|_| remember) {
            out.push(Opt {
                label,
                rows,
                pick: Pick::Remember,
            });
        }
        if self.edit_ask() && !offer.accepting {
            out.push(opt(ALL_EDITS, Pick::AcceptEdits));
        }
        if self.auto_ask() && offer.auto {
            out.push(opt(SWITCH_AUTO, Pick::AutoMode));
        }
        out.push(Opt {
            label: "No".into(),
            rows: Vec::new(),
            pick: Pick::No,
        });
        out
    }

    /// The ask's title: the kind of call, as Claude Code's names it
    /// (`Shell command`, `Edit file`), and for a relayed ask Claude Code's
    /// own tool (`Bash command`, `mcp__github__get_issue`).
    pub fn kind(&self) -> String {
        let req = self.req;
        if self.relayed {
            return match req.action.as_str() {
                "Bash" => "Bash command".into(),
                a => a.to_string(),
            };
        }
        if person_only(&req.action, &req.resources) {
            return "Sign agent work".into();
        }
        match req.action.as_str() {
            "shell" => "Shell command",
            "edit" => "Edit file",
            "write" => "Write file",
            "read" => "Read file",
            "webfetch" => "Fetch",
            "websearch" => "Web search",
            "external_directory" => "Outside the project",
            "subagent" | "task" => "Subagent",
            "glob" | "grep" | "list" => "Search",
            a => return a.to_string(),
        }
        .to_string()
    }

    /// What the call is, as the body shows it: the request's own text, a
    /// Claude Code prompt's without the "Claude Code asks: " every one of
    /// them starts with (a background agent's heading stays: it says who
    /// asks).
    pub fn what(&self) -> &str {
        let t = self.req.title.as_str();
        if self.relayed {
            t.strip_prefix(CLAUDE_CODE_ASKS).unwrap_or(t)
        } else {
            t
        }
    }
}

/// The answer option `pick` gives, with `comment` (D112): No with a
/// comment is feedback the model reads, Yes with one reaches it after
/// the call's result. A blank comment is none.
pub fn reply(pick: Pick, peer: bool, comment: Option<&str>) -> Reply {
    let c = comment
        .map(str::trim)
        .filter(|c| !c.is_empty())
        .map(str::to_string);
    match pick {
        Pick::Once | Pick::AutoMode | Pick::AcceptEdits => Reply::Once(c),
        Pick::Remember if peer => Reply::Session(c),
        Pick::Remember => Reply::Always(c),
        Pick::No => Reply::Reject(c),
    }
}

/// [`record`] for an answer chosen as `pick`: one that switches the mode
/// says so (D113), `✓ Plan approved: auto mode on`.
pub fn record_pick(pick: Pick, reply: &Reply, shape: &Shape<'_>, what: &str) -> String {
    let said = match reply {
        Reply::Once(Some(c)) if !c.trim().is_empty() => format!(" · \"{}\"", one_line(c, 80)),
        _ => String::new(),
    };
    let plan = shape.plan().is_some();
    match (pick, plan) {
        (Pick::AutoMode, true) => format!("✓ Plan approved: auto mode on{said}"),
        (Pick::AutoMode, false) => {
            format!("✓ Allowed · {} · auto mode on{said}", one_line(what, 80))
        }
        (Pick::AcceptEdits, true) => format!("✓ Plan approved: accept edits on{said}"),
        (Pick::AcceptEdits, false) => format!(
            "✓ Allowed · {} · accept edits on for this session{said}",
            one_line(what, 80)
        ),
        _ => record(reply, shape, what),
    }
}

/// The one-line record an answer given here leaves in the transcript
/// (D112): `✓ Allowed once · $ cargo test`, `✗ Declined · "use the
/// alias"`. `what` is the call, made safe by the caller.
pub fn record(reply: &Reply, shape: &Shape<'_>, what: &str) -> String {
    let what = one_line(what, 80);
    let said = |c: &Option<String>| {
        c.as_deref()
            .map(str::trim)
            .filter(|c| !c.is_empty())
            .map(|c| format!(" · \"{}\"", one_line(c, 80)))
            .unwrap_or_default()
    };
    if shape.plan().is_some() {
        return match reply {
            Reply::Reject(c) => format!("✗ Kept planning{}", said(c)),
            Reply::Once(c) | Reply::Session(c) | Reply::Always(c) => {
                format!("✓ Plan approved: edits are approved one by one{}", said(c))
            }
        };
    }
    match reply {
        Reply::Once(c) => format!("✓ Allowed once · {what}{}", said(c)),
        Reply::Session(c) => format!("✓ Allowed for this session · {what}{}", said(c)),
        Reply::Always(c) => {
            let saved = if shape.relayed {
                "as Claude Code suggested".to_string()
            } else {
                format!(
                    "{}: {} for this project",
                    shape.req.action,
                    always_saves(shape.req).join(", ")
                )
            };
            format!("✓ Allowed, and saved {}{}", one_line(&saved, 80), said(c))
        }
        Reply::Reject(c) => format!("✗ Declined · {what}{}", said(c)),
    }
}

/// The step limit ask's options (D120): Yes, another block of steps
/// (Enter), and No, stop and summarize. Nothing is remembered.
pub fn step_limit_opts(req: &Request) -> Vec<Opt> {
    telchar_core::permission::step_limit_options(req)
        .into_iter()
        .map(|(label, reply)| Opt {
            label,
            rows: Vec::new(),
            pick: if reply == "once" {
                Pick::Once
            } else {
                Pick::No
            },
        })
        .collect()
}

/// The one-line record an answer to the step limit ask leaves (D120):
/// `✓ Kept going: 50 more steps`, `✗ Stopped at the step limit: summarizing`.
pub fn step_limit_record(reply: &Reply, req: &Request) -> String {
    if reply.allows() {
        let more = telchar_core::permission::step_limit_yes(req);
        let more = more.strip_prefix("Yes, ").unwrap_or("more steps");
        format!("✓ Kept going: {more}")
    } else {
        "✗ Stopped at the step limit: summarizing".into()
    }
}

/// How a phone's answer to the step limit ask reads in the record (D120),
/// from [`answered`]'s words.
pub fn step_limit_answered(how: &str) -> &'static str {
    if how.starts_with("allowed") {
        "kept going"
    } else {
        "stopped at the step limit"
    }
}

/// How a phone's (or another device's) answer reads in the record:
/// `allowed once`, `declined`.
pub fn answered(reply: &Reply) -> &'static str {
    match reply {
        Reply::Once(_) => "allowed once",
        Reply::Session(_) => "allowed for this session",
        Reply::Always(_) => "allowed, and saved",
        Reply::Reject(_) => "declined",
    }
}

/// `s` on one line of at most `n` characters, "…" where it was cut.
pub fn one_line(s: &str, n: usize) -> String {
    let flat: String = s
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .collect();
    if flat.chars().count() <= n {
        flat
    } else {
        let mut t: String = flat.chars().take(n.saturating_sub(1)).collect();
        t.push('…');
        t
    }
}

#[cfg(test)]
#[path = "ask_tests.rs"]
mod tests;
