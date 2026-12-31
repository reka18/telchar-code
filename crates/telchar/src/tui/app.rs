//! UI state and input handling. No terminal I/O here: keys and session
//! events go in, state changes and `Action`s for the runner come out.

use super::bridge::{Answers, Ev};
use super::complete::{self, Kind, Popup};
use super::diff::Diff;
use super::editor::Editor;
use super::keymap::{self, scope, Keymap, Stroke};
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use std::sync::Arc;
use std::time::Instant;
use telchar_ai::Usage;
use telchar_core::config::Cost;
use telchar_core::permission::{Reply, Request};
use telchar_core::tool::todo::Todo;
use tokio::sync::oneshot;

// Tool rows are most of a transcript, so boxing them would not save room.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq)]
pub enum Entry {
    User(String),
    Assistant(String),
    Reasoning(String),
    Tool(Tool),
    Notice(String),
    Error(String),
    Todos(Vec<Todo>),
    /// An image (or other file) the model generated: its label.
    Media(String),
    /// The row after a turn: its agent, model, duration and throughput.
    Footer(Footer),
    /// Instruction files a read brought in, given to the model in a
    /// message of their own (OpenCode's instruction loads).
    Instructions(Vec<std::path::PathBuf>),
    /// The summary of the upgrade from 0.8, drawn in sections (D104).
    Rename(telchar_core::legacy::Summary),
    /// An item of the session's bucket, where it was made (D106): its
    /// card.
    Artifact(Box<telchar_core::artifact::Record>),
}

/// A turn's footer, as OpenCode's: `Build · model · 12.3s · 45.2 tok/s`.
#[derive(Debug, Clone, PartialEq)]
pub struct Footer {
    pub agent: String,
    pub model: String,
    pub duration_ms: u64,
    /// Output tokens a second, when shown (`tui.session.tps`) and known.
    pub tps: Option<f64>,
    pub interrupted: bool,
    /// Its steps' tokens, with `tui.debug.turn_tokens`.
    pub tokens: Vec<super::usage::Step>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Tool {
    pub id: String,
    pub name: String,
    pub detail: String,
    /// The first line of the result and whether it failed; `None` while running.
    pub result: Option<(String, bool)>,
    /// The whole result.
    pub output: String,
    pub diff: Option<Diff>,
    /// Shown while the model streams the call; it has not started yet.
    pub forming: bool,
    /// What a running command printed so far (its latest [`LIVE_KEEP`]
    /// bytes), shown as a tail until the result replaces it.
    pub live: String,
    /// Labels of the images and files the call returned.
    pub media: Vec<String>,
    /// The subagent a `subagent` call runs, once it started.
    pub sub: Option<Box<Sub>>,
    /// The tool calls an `execute` call's program made, as its progress
    /// reported them (counted in low verbosity's activity summary).
    pub calls: Vec<super::group::Call>,
    /// The background agent a Claude Code `Agent` call started, as its
    /// task events last showed it (D109): the card says it runs in the
    /// background, and how it ended.
    pub bg: Option<BgCard>,
}

/// A background agent, as the card of the call that started it shows it
/// (D109).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct BgCard {
    pub description: String,
    pub running: bool,
    /// How it ended: `completed`, `failed`, `stopped`, `killed`.
    pub status: Option<String>,
    pub summary: Option<String>,
    /// Why Telchar stopped it, when it did.
    pub why: Option<String>,
    pub tokens: u64,
    /// When it started and (once seen ended) ended, in ms since the epoch.
    pub started: u64,
    pub ended: Option<u64>,
}

/// Most bytes of a running command's output kept for its row.
pub const LIVE_KEEP: usize = 64 * 1024;
/// Most of a subagent's latest tool calls kept for its row.
pub const SUB_TOOLS_KEEP: usize = 50;
/// Most bytes of a subagent's latest text kept for its row.
pub const SUB_TEXT_KEEP: usize = 8 * 1024;

/// How a subagent run stands.
#[derive(Debug, Clone, PartialEq, Default)]
pub enum SubStatus {
    #[default]
    Running,
    Completed,
    Interrupted,
    Failed(String),
}

/// A subagent's activity, shown in the row of the call that runs it (as
/// OpenCode's task rows sum up their child session).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Sub {
    pub session: String,
    /// The agent it runs, such as `explore`.
    pub agent: String,
    /// The call's description, the child session's title.
    pub title: String,
    pub status: SubStatus,
    /// Its latest tool calls (and its subagents'), at most [`SUB_TOOLS_KEEP`].
    pub tools: std::collections::VecDeque<Tool>,
    /// Every tool call it made.
    pub calls: usize,
    /// The text it wrote last (its latest [`SUB_TEXT_KEEP`] bytes).
    pub text: String,
    /// A tool call came after `text`: the next text starts over.
    text_done: bool,
}

impl Sub {
    fn push_text(&mut self, delta: &str) {
        if std::mem::take(&mut self.text_done) {
            self.text.clear();
        }
        self.text.push_str(delta);
        if self.text.len() > SUB_TEXT_KEEP {
            let mut cut = self.text.len() - SUB_TEXT_KEEP;
            while !self.text.is_char_boundary(cut) {
                cut += 1;
            }
            self.text.drain(..cut);
        }
    }

    /// The running call `id` among its latest ones.
    fn running(&mut self, id: &str) -> Option<&mut Tool> {
        self.tools
            .iter_mut()
            .rev()
            .find(|t| t.result.is_none() && t.id == id)
    }
}

impl Tool {
    /// Add what the running call printed, keeping the latest
    /// [`LIVE_KEEP`] bytes from a line start where there is one.
    fn print(&mut self, delta: &str) {
        self.live.push_str(delta);
        if self.live.len() <= LIVE_KEEP {
            return;
        }
        let mut cut = self.live.len() - LIVE_KEEP;
        while !self.live.is_char_boundary(cut) {
            cut += 1;
        }
        if let Some(nl) = self.live[cut..].find('\n') {
            cut += nl + 1;
        }
        self.live.drain(..cut);
    }
}

/// How a returned or generated file is listed: `[image: a.png] image/png, 2 KB`.
pub fn media_label(m: &telchar_ai::Media) -> String {
    let bytes = m.inline_len() / 4 * 3;
    let size = match bytes {
        0 => String::new(),
        b if b < 1024 => format!(", {b} B"),
        b if b < 1024 * 1024 => format!(", {} KB", (b + 512) / 1024),
        b => format!(", {:.1} MB", b as f64 / (1024.0 * 1024.0)),
    };
    format!("{} {}{size}", telchar_core::media::label(m), m.mime)
}

impl Tool {
    /// The tool's own name, without a subagent prefix ("explore › read").
    pub fn base(&self) -> &str {
        self.name.rsplit(" › ").next().unwrap_or(&self.name)
    }
}

/// What a picker chooses.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Pick {
    Session,
    /// A message to fork the session before ("" forks all of it).
    Fork,
    Model,
    /// The provider picker (`/provider`).
    Provider,
    /// The effort picker (`/effort`).
    Effort,
    Agent,
    Theme,
    /// The diff viewer's source chooser.
    DiffSource,
    /// The diff viewer's base branch picker.
    DiffBase,
    /// The command palette (`command.palette.show`, ctrl+p).
    Command,
    /// `/context-import`: the store, then its session, then the mode.
    ContextStore,
    ContextSession,
    ContextMode,
    /// A summary's estimated cost, confirmed before it is sent.
    ContextConfirm,
    /// `/web-search`: which search the model uses.
    WebSearch,
    /// `/shared save`: whether to replace the file in the way.
    SharedOverwrite,
    /// `/artifacts`: the item to open (D106).
    Artifact,
    /// `/artifacts save`: whether to replace the file in the way.
    ArtifactOverwrite,
    /// An oMLX cluster's head, when this Mac's files don't say (D122).
    ClusterHead,
    /// An oMLX cluster question: send the key to a new address, or start
    /// Telchar's ssh tunnel (D122).
    ClusterConfirm,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PickItem {
    pub id: String,
    pub label: String,
    pub detail: String,
    /// Marks the current choice.
    pub current: bool,
}

pub struct Picker {
    pub kind: Pick,
    pub title: String,
    pub items: Vec<PickItem>,
    pub filter: String,
    /// Indexes into `items` matching the filter, best first.
    pub shown: Vec<usize>,
    /// Position in `shown`.
    pub sel: usize,
    /// Typing filters the list (the diff source chooser has no filter).
    pub filterable: bool,
    /// Shown instead of the list while it is empty (a list still loading).
    pub empty: Option<String>,
    /// A note under the list.
    pub footer: Option<String>,
}

impl Picker {
    pub fn new(kind: Pick, title: &str, items: Vec<PickItem>) -> Self {
        let mut p = Picker {
            kind,
            title: title.into(),
            items,
            filter: String::new(),
            shown: vec![],
            sel: 0,
            filterable: true,
            empty: None,
            footer: None,
        };
        p.refilter();
        p.sel = p
            .shown
            .iter()
            .position(|&i| p.items[i].current)
            .unwrap_or(0);
        p
    }

    fn refilter(&mut self) {
        let keys: Vec<String> = self
            .items
            .iter()
            .map(|i| format!("{} {}", i.label, i.detail))
            .collect();
        self.shown = complete::filter(&keys, &self.filter, |k| k.as_str(), false, usize::MAX);
        self.sel = 0;
    }

    /// Filter the list by `filter`.
    pub fn set_filter(&mut self, filter: &str) {
        self.filter = filter.to_string();
        self.refilter();
    }

    /// Move the selection to item `id`, when it is shown.
    pub fn select(&mut self, id: &str) {
        if let Some(at) = self.shown.iter().position(|&i| self.items[i].id == id) {
            self.sel = at;
        }
    }

    pub fn selected(&self) -> Option<&PickItem> {
        self.shown.get(self.sel).map(|&i| &self.items[i])
    }

    /// Replace the list (a refreshed one), keeping the filter and, when it
    /// is still listed, the selected item.
    pub fn replace_items(&mut self, items: Vec<PickItem>) {
        let selected = self.selected().map(|i| i.id.clone());
        self.items = items;
        self.refilter();
        if let Some(pos) =
            selected.and_then(|id| self.shown.iter().position(|&i| self.items[i].id == id))
        {
            self.sel = pos;
        }
    }
}

/// How long keys are ignored after a prompt appears or is replaced (S10).
pub const PROMPT_GUARD: std::time::Duration = std::time::Duration::from_millis(300);
/// Overrides [`PROMPT_GUARD`], in milliseconds (end-to-end tests).
pub const PROMPT_GUARD_VAR: &str = "TELCHAR_PROMPT_GUARD_MS";
/// Overrides the typing hold (D112), in milliseconds (end-to-end tests).
pub const ASK_HOLD_VAR: &str = "TELCHAR_ASK_HOLD_MS";
/// The file in the data folder that says the one-time tip about the
/// letters (D112) was shown.
pub const TIP_FILE: &str = "tip-inline-asks";

/// The tip's file in data folder `data`, for a person upgrading: one
/// whose earlier Telchar kept a prompt history there, so y/a/n answered
/// for them. A new install never had the letters: its tip is noted as
/// shown at once, so it never shows, then or after.
pub fn tip_file(data: &std::path::Path) -> Option<std::path::PathBuf> {
    let file = data.join(TIP_FILE);
    if file.exists() {
        return None;
    }
    if !data.join(super::history::FILE).exists() {
        let _ = std::fs::create_dir_all(data);
        let _ = std::fs::write(&file, "new install\n");
        return None;
    }
    Some(file)
}

pub enum Modal {
    /// A permission ask, drawn inline (D112): its body at the bottom of
    /// the transcript, its choice above the input box.
    Permission {
        req: Request,
        reply: Option<oneshot::Sender<Reply>>,
        /// The highlighted option: Yes at first, as in Claude Code. Kept
        /// as what it answers, not its place, so a resize that hides
        /// option 2 never turns a highlighted No into something else.
        cursor: super::ask::Pick,
        /// Which comments it can send (D112).
        comments: super::ask::Comments,
        /// The comment field under the highlighted option, while open
        /// (Tab), and what's typed in it.
        comment: Option<String>,
        /// The edit being asked about, when known.
        diff: Option<Diff>,
        /// Who asks, as the dialog words it, when it names anyone: the
        /// session that started the turn and the subagent asking, such as
        /// `requested by worker · asked by the explore subagent · Find the
        /// adder` (#236).
        from: Option<String>,
        /// The session whose bus request started this turn, when another
        /// session's did: the dialog says so and offers "allow for this
        /// session" in place of "always".
        by: Option<String>,
        /// Claude Code asks it, relayed by Telchar (D96): the dialog says
        /// what its answer saves and where (D108).
        relayed: bool,
        /// Whether the choice, as last drawn, showed every rule "don't
        /// ask again" would save: when it couldn't, that option isn't
        /// offered (D108).
        fits: std::cell::Cell<bool>,
        /// The asker's id for it, when it may withdraw it (#203).
        tag: Option<u64>,
        /// The countdown a paused auto mode's ask runs (D113): the call
        /// is blocked when it runs out; an arrow key stops it.
        countdown: Option<telchar_core::permission::Countdown>,
        /// The step limit ask (D120): "Keep going?", its Yes another block
        /// of steps, its No the summary step; Esc stops the turn.
        step_limit: bool,
        /// "Always" would save no rule, but the request may be allowed
        /// for the session as written (#453): option 2 is "Yes, for this
        /// session" for the identical request.
        as_written: bool,
    },
    /// A question form (the question tool's, or an MCP server's).
    Question {
        form: Box<super::form::Form>,
        reply: Option<FormReply>,
        /// The asker's id for it, when it may withdraw it (#203).
        tag: Option<u64>,
    },
    Picker(Picker),
    /// The subagent and shell panel.
    Panel(super::panel::Panel),
    /// The MCP servers.
    Mcp(super::mcp_view::McpView),
    /// The sign-in picker (`/login`).
    Login(Box<super::login_view::LoginView>),
    /// A background command's output.
    ShellOutput(Box<super::panel::ShellView>),
    /// The help, scrolled this many rows.
    Help(usize),
    /// The diff viewer's shortcuts, scrolled this many rows.
    DiffHelp(usize),
    /// A model swap's progress.
    Swap(super::swap::SwapView),
    /// The export dialog.
    Export(Box<super::export_view::ExportView>),
    /// Which port a local server is on.
    Port(Box<super::port_view::PortView>),
    /// An item of the session's bucket (D106).
    Artifact(Box<super::artifacts::ArtifactView>),
}

/// Where a question form's answer goes.
pub enum FormReply {
    /// The question tool's prompts (this many), answered by label.
    Questions(usize, oneshot::Sender<Answers>),
    /// A whole form; `None` when dismissed.
    Form(oneshot::Sender<Option<telchar_core::form::Answer>>),
}

impl FormReply {
    /// Send the answer (`None`: dismissed). False when nobody waits for
    /// it any more (the turn ended).
    pub fn send(self, answer: Option<telchar_core::form::Answer>) -> bool {
        match self {
            FormReply::Questions(n, tx) => tx
                .send(answer.map(|a| super::form::question_answers(n, &a)))
                .is_ok(),
            FormReply::Form(tx) => tx.send(answer).is_ok(),
        }
    }
}

/// What the runner should do after a key.
#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    Submit(String),
    Slash {
        name: String,
        args: String,
    },
    Interrupt,
    /// Move the running turn's foreground commands to the background.
    Background,
    Quit,
    /// A first press of a quit key (D109): show what a second one does.
    QuitArmed,
    Picked(Pick, String),
    /// Switch to the next (+1) or previous (-1) primary agent.
    CycleAgent(i32),
    /// Switch to the next permission mode (D113): Build, Plan, Auto.
    CycleMode,
    /// A picker's selection moved (the theme picker previews it).
    Preview(Pick, String),
    /// A picker closed without a choice.
    Cancelled(Pick),
    /// Add the model to the favourites, or take it off (ctrl+f in the
    /// model picker).
    Favorite(String),
    /// Start the MCP server's OAuth login.
    McpSignIn(String),
    /// What the sign-in picker asked for: a login, a sign-out, a page to
    /// open, a pasted redirect or a cancel.
    Login(super::login_view::Outcome),
    /// Open a new session with this prompt to send.
    Investigate(String),
    /// Stop the background command (the shell panel's kill).
    KillShell(String),
    /// Stop Claude Code's background agent `id` after asking (the
    /// subagent panel's ctrl+d, D109).
    StopAgent {
        id: String,
        description: String,
    },
    /// Open the URL in the browser (a form's external link).
    OpenUrl(String),
    /// Open a session or a folder from the open menu (the UI restarts
    /// there when it is not its folder).
    Open(super::browser::Target),
    /// Move the session to the folder and open it there.
    MoveSession {
        session: String,
        dir: std::path::PathBuf,
    },
    /// A command the runner carries out: `theme.switch_mode`,
    /// `theme.mode.lock`, `terminal.suspend`.
    Run(&'static str),
    /// Make the export the dialog asked for (copy or save it).
    Export(super::export_view::Outcome),
    /// The port dialog's answer.
    Port(super::port_view::Outcome),
    /// Open this item of the session's bucket in the browser (an HTML, SVG
    /// or Mermaid item, D106): its copy is made now.
    OpenArtifact(String),
}

#[derive(Default)]
pub struct Header {
    pub agent: String,
    /// The agent the cycle key (tab) switches to, by name: `Plan` from
    /// `Build`. `None` when there's only one to choose.
    pub next_agent: Option<String>,
    pub model: String,
    pub session: String,
    pub title: Option<String>,
    /// The model's context window, when known.
    pub context_limit: Option<u64>,
    /// The model's price, when configured.
    pub cost: Option<Cost>,
}

#[derive(Default)]
pub struct App {
    /// How long keys are ignored after a prompt appears or is replaced
    /// (S10): a key meant for one prompt never answers the next.
    pub prompt_guard: std::time::Duration,
    /// Keys are ignored until then.
    guard_until: Option<std::time::Instant>,
    pub entries: Vec<Entry>,
    /// A model step's text or reasoning is streaming (#293): notices
    /// pushed meanwhile go after its entry, which keeps growing, so they
    /// never split it. Cleared when the step ends or the transcript is
    /// replaced.
    streaming: bool,
    pub input: Editor,
    pub history: Vec<String>,
    /// The files each history entry attached, by index.
    pub history_files: Vec<Vec<super::attach::Pending>>,
    /// Prompts submitted since the runner last kept them in the history file.
    pub history_new: Vec<serde_json::Value>,
    hist: Option<usize>,
    /// What was typed before stepping into the history, restored when
    /// stepping back past the newest entry.
    draft: String,
    /// Lines scrolled up from the bottom of the transcript.
    pub scroll: usize,
    pub busy: bool,
    /// When the current turn became busy, for animating the forge
    /// indicator. Set from `busy` before each frame (see the event loop);
    /// `None` when idle, so a test that sets `busy` directly renders the
    /// first frame.
    pub busy_since: Option<Instant>,
    /// What the provider is busy with apart from the answer while the turn
    /// runs (Claude Code compacting its context, D119): the busy title says
    /// it instead of a forge verb. Cleared when the turn ends.
    pub provider_status: Option<String>,
    /// A request waiting for the provider (D130): the busy line says so
    /// while it waits. Cleared when anything comes or the turn ends.
    pub waiting: Option<String>,
    pub header: Header,
    /// The tab's permission mode (D113).
    pub modes: super::mode::Modes,
    /// Switches the mode of the tab's session while a turn runs on it
    /// (D113), taken when the session was installed.
    pub mode_switch: Option<telchar_core::session::ModeSwitch>,
    pub usage: Usage,
    /// The session's spending: billed costs, and tokens to price.
    pub spend: telchar_core::stats::Spend,
    /// Tokens the last model call used (prompt plus reply): the context in use.
    pub context: u64,
    /// The open dialog and what waits behind it (#204). Its insides are
    /// private to [`slot`], so nothing can replace an open permission
    /// request or question, which its asker would see refused.
    slot: slot::Slot,
    pub show_reasoning: bool,
    /// Show tool output and diffs in full rather than collapsed, and
    /// every group open.
    pub expand_tools: bool,
    /// Tool groups opened or closed one at a time, by key; the others
    /// follow `expand_tools`.
    pub groups_open: std::collections::HashMap<String, bool>,
    /// The transcript cursor (`session.tool.select`): the selected tool
    /// group's key while it is active.
    pub tool_cursor: Option<String>,
    /// `tui.animations: false`: glyphs stay on their first frame.
    pub still: bool,
    /// What each finished frame is adapted to: GNU screen, 256 colors
    /// (D83).
    pub output: super::mux::Output,
    /// How much tool activity the transcript shows.
    pub verbosity: super::group::Verbosity,
    /// Whether adjacent reads and searches are one row.
    pub grouping: super::group::Grouping,
    pub quit: bool,
    /// The quit keys' double press (D109): the clock it's timed on, when
    /// the first press came, the key pressed, and the message it shows.
    pub clock: super::quit::Clock,
    pub quit_gate: super::quit::Gate,
    pub quit_key: String,
    pub quit_hint: Option<String>,
    /// Slash commands offered by autocomplete.
    pub commands: Vec<complete::Item>,
    /// Project files offered for `@` mentions.
    pub files: Vec<String>,
    /// Subagents and skills offered for `@` mentions, before the files.
    pub mentions: Vec<complete::Item>,
    pub popup: Option<Popup>,
    /// The input text when the popup was dismissed with Esc (it stays closed
    /// until the text changes).
    dismissed: Option<String>,
    /// The keys of a binding typed so far (the leader key, say), and when
    /// the last one came.
    pending: Vec<Stroke>,
    pending_at: Option<Instant>,
    /// The key bindings.
    pub keymap: Arc<Keymap>,
    /// Show reasoning as its Markdown source rather than rendered.
    pub reasoning_source: bool,
    /// Pasted image and PDF paths, attached on submit while their
    /// placeholder is still in the prompt.
    pub attachments: Vec<super::attach::Pending>,
    /// Where pasted relative paths resolve.
    pub cwd: std::path::PathBuf,
    /// The session's background commands still running.
    pub background: usize,
    /// Claude Code's background agents running in the session (D109),
    /// oldest first.
    pub agents: Vec<telchar_ai::claude_agent::tasks::Task>,
    /// The time of the frame drawn, in ms since the epoch: the panel's
    /// elapsed times (0 in tests, which set it).
    pub clock_ms: u64,
    /// How many entries the transcript had when the cards last took the
    /// task table, so a rebuilt transcript takes it again.
    cards_at: usize,
    /// The subagents running now, outermost first.
    children: Vec<Child>,
    /// The call running the outermost of them, whose row shows them.
    sub_call: Option<String>,
    /// The diff viewer, while open.
    pub diff: Option<super::diff_view::Viewer>,
    /// What the diff viewer remembers until the UI exits.
    pub diff_memory: super::diff_view::Memory,
    /// The diff viewer's layout choices (`tui.diffs` and the remembered ones).
    pub diff_prefs: super::diff_view::Prefs,
    /// `tui.diffs.source`.
    pub diff_source: Option<super::diff_source::Source>,
    /// The layout choices changed: the runner remembers them.
    pub diff_prefs_changed: bool,
    /// The session tab strip, while tabs are on (set before each frame).
    pub tabs: Option<super::tabs::Strip>,
    /// The titles of sessions the transcript mentions, by ID (`None` for
    /// one that is archived or not in the store), which its links show.
    pub session_labels: std::collections::HashMap<String, Option<String>>,
    /// Permission requests and questions shown so far (each one's number,
    /// for the notifications).
    pub asks: u64,
    /// How the last turn ended, until the notifications have seen it.
    pub ended: Option<TurnEnd>,
    /// Subagents that started or ended, until the notifications have seen
    /// them.
    pub child_log: Vec<ChildMark>,
    /// The transcript's width and height as last drawn.
    pub view_size: std::cell::Cell<(u16, u16)>,
    /// Where the parts the wheel scrolls were drawn last.
    pub areas: std::cell::Cell<super::mouse::Areas>,
    /// The transcript selection (D95), and where the transcript was drawn
    /// last, for placing it.
    pub select: Option<super::select::Sel>,
    pub select_geom: std::cell::Cell<super::select::Geom>,
    /// Set when the selection is in a band outside the transcript (the
    /// tab strip, the header, the status line): it's by screen cell,
    /// within that band.
    pub select_band: Option<ratatui::layout::Rect>,
    /// The left button went down outside everything a drag selects (the
    /// prompt, a dialog) and hasn't come up: its drag selects nothing.
    pub press_elsewhere: bool,
    /// Set when a selection ends: the next draw puts its text in
    /// `select_text`, to copy.
    pub select_copy: std::cell::Cell<bool>,
    pub select_text: std::cell::RefCell<Option<String>>,
    /// The last click: when, where, and how many in a row.
    pub clicks: Option<(std::time::Instant, u16, u16, u32)>,
    /// Blank rows below the transcript, so a message jumped to near the
    /// end can be at the top.
    pub nav_slack: usize,
    /// The entry last jumped to.
    pub nav: Option<usize>,
    /// The running turn's steps, timed as they come in.
    pub recorder: Option<super::turn::Recorder>,
    /// `tui.session.tps`: show the turn's throughput.
    pub tps: bool,
    /// The last turn's duration (ms) and throughput.
    pub last_turn: Option<(u64, Option<f64>)>,
    /// Text to copy to the terminal's clipboard (`OSC 52`) before the
    /// next frame.
    pub clipboard: Option<String>,
    /// This UI runs a background session (D92), in the host's tmux: its
    /// footer says how to detach.
    pub background_session: bool,
    /// `tui.debug.turn_tokens`: a usage row after each turn.
    pub turn_tokens: bool,
    /// The session's steps so far, for the turn usage rows.
    pub usage_log: super::usage::Log,
    /// The asker's id for the prompt being shown or held now, while its
    /// tagged event is applied ([`Ev::Tagged`]).
    tag: Option<u64>,
    /// The countdown of the prompt being shown now, while its event is
    /// applied ([`Ev::Counting`], D113).
    counting: Option<telchar_core::permission::Countdown>,
    /// The prompt being shown now may be allowed for the session as
    /// written, while its event is applied ([`Ev::AsWritten`], #453).
    as_written: bool,
    /// Paste chips (`[Pasted ~4 lines]`) and what each stands for, sent
    /// in their place while the chip is whole in the prompt.
    pub pasted: Vec<(String, String)>,
    /// `tui.prompt.paste: "full"`: pastes go in whole, not as chips.
    pub paste_full: bool,
    /// The session's background commands, for the shell panel (kept
    /// current by the runner while the panel is open).
    pub shells: Vec<super::panel::Shell>,
    /// The subagent panel lists the inactive subagents (ctrl+a), kept
    /// until the UI exits as OpenCode keeps its filter.
    pub panel_inactive: bool,
    /// The toasts.
    pub toasts: super::toast::Toasts,
    /// The session's parent, for a subagent's session.
    pub parent: Option<String>,
    /// Prompts put aside (`prompt.stash`).
    pub stash: super::stash::Stash,
    /// How often and lately each file was mentioned with `@`.
    pub frecency: super::stash::Frecency,
    /// The session's goal (`/goal`), shown in the status line.
    pub goal: Option<telchar_core::plugin::goal::Status>,
    /// Who sent the message the running turn answers, over any transport
    /// (the local bus, tailbus): named on each permission prompt in it.
    pub relayed_from: Option<String>,
    /// This session's name on the local bus, while it's on it.
    pub bus_name: Option<String>,
    /// Bus messages waiting for a turn.
    pub bus_waiting: usize,
    /// The open menu or the worktrees dialog, while open. A permission or
    /// question that comes meanwhile is drawn over it and takes the keys.
    pub browser: Option<Box<super::browser::Browser>>,
    /// The sessions the open menu last listed, shown at once next time.
    pub browser_known: Vec<super::browser::SessionRow>,
    /// When a key last went to the input box, by [`App::clock`] (ms): an
    /// ask that comes within [`App::ask_hold`] of it is held back (D112).
    typed_at: Option<u64>,
    /// How long an ask is held back after a key went to the input box
    /// (D112): a second, none in unit tests (the hold has its own).
    pub ask_hold: std::time::Duration,
    /// The open ask is held back: drawn, but keys go to the input box
    /// until a pause in typing.
    held: bool,
    /// Where it's noted that the one-time tip about the letters was shown
    /// (D112); `None`: no tip (unit tests, unless they set it).
    pub ask_tip: Option<std::path::PathBuf>,
    /// The tip shows under the open ask.
    pub tip_showing: bool,
    /// Where each option of the open ask was drawn, for a click (D22).
    pub ask_hits: std::cell::RefCell<Vec<(ratatui::layout::Rect, super::ask::Pick)>>,
    /// The agent to switch to once no turn runs: Build, after a plan is
    /// approved (D112). The runner applies it.
    pub agent_next: Option<String>,
    /// The permission mode an answer here switches to (D113): set once
    /// the answer stands, after `agent_next` when a plan was approved.
    pub mode_next: Option<super::mode::Mode>,
    /// The mode an edit ask's answer switches to, until the answer is
    /// known to stand ([`Ev::AnswerStood`]); then `mode_next`.
    pub mode_pending: Option<super::mode::Mode>,
    /// The last answer given here was to a plan approval of this
    /// session's own turn: if it turns out unsent, `agent_next` goes.
    plan_answered: bool,
    /// The last answer given here switches the mode (`mode_next`): if it
    /// turns out unsent, the switch goes too.
    mode_answered: bool,
}

/// How a turn ended.
#[derive(Debug, Clone, PartialEq)]
pub enum TurnEnd {
    Done,
    Failed(String),
    Interrupted,
}

/// A subagent starting (with its title) or ending (with its status).
#[derive(Debug, Clone, PartialEq)]
pub enum ChildMark {
    Started { id: String, title: String },
    Ended { id: String, end: TurnEnd },
}

/// A running subagent, as the UI tracks it.
#[derive(Debug, Clone, PartialEq)]
struct Child {
    id: String,
    agent: String,
    title: String,
}

/// What the prompt captures and its label (OpenCode's `PromptTraits`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct PromptTraits {
    pub capture: Option<Vec<&'static str>>,
    pub suspend: Option<bool>,
    pub status: Option<&'static str>,
}

pub fn prompt_traits(shell: bool, autocomplete: bool) -> PromptTraits {
    if shell {
        return PromptTraits {
            status: Some("SHELL"),
            ..Default::default()
        };
    }
    PromptTraits {
        capture: Some(if autocomplete {
            vec!["escape", "navigate", "submit", "tab"]
        } else {
            vec!["tab"]
        }),
        ..Default::default()
    }
}

/// Whether the palette lists command `id`: the prompt's commands, less
/// its editing, scrolling and numbered-tab keys.
fn palette_command(id: &str) -> bool {
    !(id.starts_with("input.")
        || id.starts_with("prompt.autocomplete.")
        || id.starts_with("prompt.history.")
        || id.starts_with("session.tab.select.")
        || id.starts_with("session.page.")
        || id.starts_with("session.half.page.")
        || id.starts_with("session.line.")
        || matches!(
            id,
            "prompt.clear" | "session.interrupt" | "command.palette.show"
        ))
}

/// The slash commands the help lists.
const HELP_COMMANDS: &str = "/new            start a new session
/sessions       pick a session to continue
/open           open a recent session or project (→ its worktrees); /projects too
/worktrees      open, make or remove a worktree, or move the session to one
/fork           fork the session (all of it, or before a prompt you pick)
/context-import bring in another session's conversation (Claude Code, Telchar)
/undo, /redo    undo or redo the latest turn's file changes
/agent [id]     switch agent (build, plan, …)
/model [p/m]    switch model (p/m#variant picks a variant)
/variant [name] cycle the model's variants (reasoning effort), or pick one
/effort [level] pick the model's reasoning effort, where its provider offers it
/web-search [s] pick the model's web search (provider, auto, exa, …, off)
/themes [name]  pick a theme (/theme too); /themes dark|light|system sets the mode
/compact        summarize older history now
/clear          clear the screen (the session is kept)
/thinking       show or hide reasoning
/verbosity [l]  cycle the transcript's verbosity, or set low, medium or high
/diff           open or close the diff viewer and review panel (? there: its keys)
/editor         edit the prompt in $VISUAL or $EDITOR
/mouse [on|off] turn the mouse off or on for this run
/help           this help
/exit           quit
/calibrate      survey the codebase and choose review dimensions
/review [what]  review changes (uncommitted, a commit, a..b, a branch, #pr)
/<command>      run a custom or built-in command (/init, …)";

/// The commands the help lists, in order, with Telchar's wording where
/// OpenCode's description does not fit.
const HELP_KEYS: &[(&str, &str)] = &[
    ("input.submit", "send"),
    ("input.newline", "new line"),
    (
        "input.move.up",
        "move up a line, then step through earlier messages",
    ),
    (
        "input.move.down",
        "move down a line, then step through later messages",
    ),
    ("input.word.backward", "move a word left"),
    ("input.word.forward", "move a word right"),
    ("input.line.home", "start of the line"),
    ("input.line.end", "end of the line"),
    ("input.delete.word.backward", "delete the previous word"),
    ("input.delete.word.forward", "delete the next word"),
    ("input.delete.to.line.end", "delete to the end of the line"),
    (
        "input.delete.to.line.start",
        "delete to the start of the line",
    ),
    ("input.delete.line", "delete the line"),
    (
        "prompt.clear",
        "clear the prompt (interrupts a running turn)",
    ),
    (
        "session.interrupt",
        "interrupt the running turn (clears the prompt when idle)",
    ),
    ("app.exit", "quit (on an empty prompt)"),
    ("agent.cycle", "next primary agent"),
    ("agent.cycle.reverse", "previous primary agent"),
    (
        "permission.mode.cycle",
        "next permission mode: build, plan, auto",
    ),
    ("agent.list", "pick an agent"),
    ("model.list", "pick a model"),
    ("variant.cycle", "next model variant"),
    ("model.cycle_recent", "next recently used model"),
    ("model.cycle_recent_reverse", "previous recently used model"),
    ("session.list", "pick a session"),
    ("open.menu", "open a recent session or project"),
    ("session.move", "the project's worktrees"),
    ("session.new", "new session"),
    ("session.tab.next", "next session tab"),
    ("session.tab.previous", "previous session tab"),
    (
        "session.tab.next_unread",
        "next tab that is unread or waiting for you",
    ),
    ("session.tab.close", "close the session tab"),
    ("session.tab.reopen", "reopen the last closed tab"),
    ("session.tab.move.left", "move the tab left"),
    ("session.tab.move.right", "move the tab right"),
    ("session.compact", "compact the session"),
    ("session.undo", "undo the latest turn's file changes"),
    ("session.redo", "redo them"),
    (
        "session.background",
        "move running commands to the background",
    ),
    (
        "session.toggle.tool_output",
        "expand or collapse tool output and groups",
    ),
    ("session.tool.select", "select the latest tool group"),
    (
        "session.tool.previous",
        "with a tool group selected: the one before",
    ),
    (
        "session.tool.next",
        "with a tool group selected: the one after",
    ),
    ("session.tool.open", "with a tool group selected: open it"),
    ("session.tool.close", "with a tool group selected: close it"),
    (
        "session.tool.exit",
        "with a tool group selected: back to the input",
    ),
    (
        "session.toggle.exploration_grouping",
        "group reads and searches, or show each",
    ),
    (
        "session.verbosity.cycle",
        "cycle the transcript's verbosity",
    ),
    ("session.toggle.thinking", "show or hide reasoning"),
    ("theme.switch", "pick a theme"),
    ("theme.switch_mode", "switch between light and dark"),
    ("theme.mode.lock", "pin or follow the terminal's mode"),
    ("session.page.up", "scroll up a page"),
    ("session.page.down", "scroll down a page"),
    ("session.half.page.up", "scroll up half a page"),
    ("session.half.page.down", "scroll down half a page"),
    ("session.line.up", "scroll up a line"),
    ("session.line.down", "scroll down a line"),
    ("session.first", "scroll to the top"),
    ("session.last", "follow the bottom again"),
    ("terminal.suspend", ""),
    ("prompt.editor", "edit the prompt in $VISUAL or $EDITOR"),
    ("tui.mouse.toggle", "turn the mouse off or on"),
    ("help.show", "this help"),
    ("diff.open", "open or close the diff viewer"),
    ("pane.focus.right", "focus the docked diff viewer"),
];

/// The help: every bound command with its keys, then the slash commands.
pub fn help_text(k: &Keymap) -> String {
    let mut out = String::from("Keys (rebind them in tui.keybinds)\n");
    for (id, desc) in HELP_KEYS {
        let keys = k.list(id);
        if keys.is_empty() {
            continue;
        }
        let desc = match *desc {
            "" => keymap::def(id).map(|d| d.desc).unwrap_or_default(),
            d => d,
        };
        out.push_str(&format!("{:<30} {desc}\n", keys.join(", ")));
    }
    out.push_str(&format!(
        "{:<30} complete commands and files (also {}, {})\n",
        "/ and @",
        k.hint("prompt.autocomplete.complete"),
        k.hint("prompt.autocomplete.select")
    ));
    out.push('\n');
    out.push_str(HELP_COMMANDS);
    out
}

/// Built-in slash commands for autocomplete: (name, description).
pub const BUILTIN_COMMANDS: &[(&str, &str)] = &[
    ("new", "start a new session"),
    ("sessions", "pick a session to continue"),
    ("open", "open a recent session or project, or a worktree"),
    (
        "worktrees",
        "open, make, remove or move the session to a worktree",
    ),
    ("fork", "fork the session, all of it or before a prompt"),
    (
        "context-import",
        "bring in another session's conversation, from Claude Code or Telchar",
    ),
    ("undo", "undo the latest turn's file changes"),
    ("redo", "redo the latest undone turn"),
    ("agent", "switch agent"),
    ("provider", "switch provider, signing in if needed"),
    ("model", "switch model within the provider"),
    (
        "variant",
        "cycle or pick the model variant (reasoning effort)",
    ),
    (
        "effort",
        "pick the reasoning effort, where the provider offers it",
    ),
    (
        "web-search",
        "pick the model's web search: provider, auto, exa, duckduckgo, …, off",
    ),
    ("compact", "summarize older history now"),
    (
        "artifacts",
        "this session's artifacts and when they go; open one, or save ID [PATH] into the project",
    ),
    (
        "shared",
        "files shared from the phone, and when they go; save NAME [PATH] copies one out",
    ),
    (
        "bus",
        "this session on the local bus: name, share, pause, other sessions",
    ),
    (
        "mobile",
        "show this session on your phone (a QR code to pair the first); pair, devices, revoke",
    ),
    (
        "login",
        "sign in to a provider: browser, API key or Claude Code login",
    ),
    (
        "export",
        "export the session as Markdown or JSON: copy or save it",
    ),
    ("clear", "clear the screen"),
    ("thinking", "show or hide reasoning"),
    (
        "verbosity",
        "cycle the transcript's verbosity, or set low, medium or high",
    ),
    ("help", "keys and commands"),
    ("diff", "open or close the diff viewer and review panel"),
    ("editor", "edit the prompt in $VISUAL or $EDITOR"),
    (
        "mouse",
        "turn the mouse off or on (drag selects and copies while it's on)",
    ),
    ("themes", "pick a theme, or set the light or dark mode"),
    ("upgrade", "upgrade Telchar and come back to this session"),
    (
        "exit",
        "quit (asks first if a turn or background command would stop)",
    ),
];

/// Pasted text without terminal escape sequences (CSI, OSC and other
/// `ESC`-introduced ones), which could restyle or move the screen. Other
/// control characters are kept.
pub fn strip_escapes(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\x1b' {
            out.push(c);
            continue;
        }
        match chars.next() {
            // CSI: parameters and intermediates up to a final byte.
            Some('[') => {
                for c in chars.by_ref() {
                    if ('\x40'..='\x7e').contains(&c) {
                        break;
                    }
                }
            }
            // OSC, DCS, SOS, PM, APC: up to BEL or ESC \.
            Some(']' | 'P' | 'X' | '^' | '_') => {
                while let Some(c) = chars.next() {
                    if c == '\x07' {
                        break;
                    }
                    if c == '\x1b' && chars.peek() == Some(&'\\') {
                        chars.next();
                        break;
                    }
                }
            }
            // A two-character sequence (or a lone ESC at the end).
            _ => {}
        }
    }
    out
}

fn first_line(s: &str) -> String {
    s.lines()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("")
        .to_string()
}

/// Whether prompt `m`'s asker stopped waiting for it (answered elsewhere,
/// or its turn ended).
/// The asker's id for prompt `m`, when it has one.
fn tag_of(m: &Modal) -> Option<u64> {
    match m {
        Modal::Permission { tag, .. } | Modal::Question { tag, .. } => *tag,
        _ => None,
    }
}

#[path = "app_slot.rs"]
mod slot;

/// Whether `m` is a prompt someone waits on: a permission request or a
/// question.
fn is_prompt(m: &Modal) -> bool {
    matches!(m, Modal::Permission { .. } | Modal::Question { .. })
}

fn abandoned(m: &Modal) -> bool {
    match m {
        Modal::Permission { reply: Some(r), .. } => r.is_closed(),
        Modal::Question {
            reply: Some(FormReply::Questions(_, r)),
            ..
        } => r.is_closed(),
        Modal::Question {
            reply: Some(FormReply::Form(r)),
            ..
        } => r.is_closed(),
        _ => false,
    }
}

/// Refuse prompt `m` (a dismissal, for a question); any other dialog
/// just closes.
fn refuse(m: Modal) {
    match m {
        Modal::Permission { reply: Some(r), .. } => {
            let _ = r.send(Reply::Reject(None));
        }
        Modal::Question { reply: Some(r), .. } => {
            r.send(None);
        }
        _ => {}
    }
}

impl App {
    pub fn new() -> Self {
        let mut a = App::default();
        a.set_commands(&[]);
        // Tests send keys at once; the guard and the hold have their own.
        let ms = |var: &str, default: std::time::Duration| {
            if cfg!(test) {
                std::time::Duration::ZERO
            } else {
                std::env::var(var)
                    .ok()
                    .and_then(|v| v.parse::<u64>().ok())
                    .map_or(default, std::time::Duration::from_millis)
            }
        };
        a.prompt_guard = ms(PROMPT_GUARD_VAR, PROMPT_GUARD);
        a.ask_hold = ms(
            ASK_HOLD_VAR,
            std::time::Duration::from_millis(super::ask::HOLD_MS),
        );
        // The letters' one-time tip (D112), noted beside the prompt
        // history; never in unit tests, which set it themselves.
        if !cfg!(test) {
            a.ask_tip = tip_file(&telchar_core::paths::data_dir());
        }
        a
    }

    /// A prompt appeared or was replaced: keys wait out the guard (S10).
    /// Show permission prompt `req`, said to be asked by `by` when
    /// another session started the turn or a headless agent asks.
    fn permission(
        &mut self,
        req: Request,
        reply: tokio::sync::oneshot::Sender<Reply>,
        by: Option<String>,
        relayed: bool,
    ) {
        let comments = super::ask::Comments::of(&req, relayed);
        self.permission_with(req, reply, by, relayed, comments);
    }

    /// Show the step limit ask (D120): Yes or No, no comment, and Esc
    /// stops the turn.
    fn step_limit_ask(&mut self, req: Request, reply: tokio::sync::oneshot::Sender<Reply>) {
        self.asks += 1;
        let countdown = self.counting.take();
        self.prompt(Modal::Permission {
            req,
            reply: Some(reply),
            cursor: super::ask::Pick::Once,
            comments: super::ask::Comments::None,
            comment: None,
            diff: None,
            from: None,
            by: None,
            relayed: false,
            fits: std::cell::Cell::new(true),
            tag: self.tag,
            countdown,
            step_limit: true,
            as_written: false,
        });
    }

    /// [`App::permission`], taking `comments` (D112).
    fn permission_with(
        &mut self,
        req: Request,
        reply: tokio::sync::oneshot::Sender<Reply>,
        by: Option<String>,
        relayed: bool,
        comments: super::ask::Comments,
    ) {
        self.asks += 1;
        // Prompts come in order with the events, so the asker is
        // the innermost running subagent, when one runs.
        let from = self.children.last().map(|c| {
            let agent = if c.agent.is_empty() {
                "subagent".to_string()
            } else {
                format!("{} subagent", c.agent)
            };
            format!("asked by the {agent} · {}", c.title)
        });
        // The asking tool is the latest one still running.
        let diff = if req.action != "edit" {
            None
        } else if let Some(sub) = self.sub() {
            sub.tools
                .iter()
                .rev()
                .find(|t| t.result.is_none())
                .and_then(|t| t.diff.clone())
        } else {
            self.entries
                .iter()
                .rev()
                .find_map(|e| match e {
                    Entry::Tool(t) if t.result.is_none() && !t.forming => Some(t.diff.clone()),
                    _ => None,
                })
                .flatten()
        };
        let from = match (&by, from) {
            (Some(b), Some(f)) => Some(format!("requested by {b} · {f}")),
            (Some(b), None) => Some(format!("requested by {b}")),
            (None, f) => f,
        };
        let countdown = self.counting.take();
        let as_written = std::mem::take(&mut self.as_written);
        self.prompt(Modal::Permission {
            req,
            reply: Some(reply),
            cursor: super::ask::Pick::Once,
            comments,
            comment: None,
            diff,
            from,
            by,
            relayed,
            // Until drawn, a Claude Code prompt offers nothing its choice
            // hasn't shown (D108).
            fits: std::cell::Cell::new(!relayed),
            tag: self.tag,
            countdown,
            step_limit: false,
            as_written,
        });
    }

    /// Whether the open dialog is a prompt someone waits on: a permission
    /// request or a question.
    fn prompting(&self) -> bool {
        self.slot.prompting()
    }

    /// The open dialog, if any.
    pub fn modal(&self) -> Option<&Modal> {
        self.slot.get()
    }

    /// The open dialog, to change in place.
    pub fn modal_mut(&mut self) -> Option<&mut Modal> {
        self.slot.get_mut()
    }

    /// What waits behind the open dialog, first first.
    pub fn held(&self) -> &[Modal] {
        self.slot.held()
    }

    /// Show prompt `m`, or queue it behind the prompt already open or
    /// held, in the order they came. A prompt is never replaced: its asker
    /// would see it dropped, which reads as the user's refusal (and, to
    /// Claude Code, as an interrupt that stops the subagent asking).
    /// Claude Code asks several at once: a background subagent beside the
    /// main turn, or parallel calls.
    fn prompt(&mut self, m: Modal) {
        if self.slot.prompt(m) {
            self.guard();
        }
    }

    /// Open dialog `m` over whatever is open, keeping an open prompt to
    /// show again (first) once `m` closes.
    fn cover(&mut self, m: Modal) {
        self.slot.cover(m);
    }

    /// Open dialog `m`, a person's doing (a command, a key, a choice):
    /// over whatever is open, an open prompt kept to show again once `m`
    /// closes (#204). Prompts go through [`App::prompt`] instead.
    pub fn open(&mut self, m: Modal) {
        self.cover(m);
    }

    /// Open dialog `m` that something in the background finished (a read,
    /// a server's answer): queued behind a prompt that shows, to show once
    /// the prompts are answered, since covering a prompt someone reads
    /// would take the keys meant for it (#204). With no prompt showing it
    /// shows at once, in place of the open dialog (the loading picker it
    /// replaces), and prompts held behind that stay held.
    pub fn open_after_prompts(&mut self, m: Modal) {
        if self.slot.open_after_prompts(m) {
            self.guard();
        }
    }

    /// Close the open dialog, unless it is a prompt: a prompt is answered,
    /// refused or withdrawn, never just closed (#204). Whatever is held
    /// shows next.
    pub fn close_dialog(&mut self) {
        self.slot.close_unless_prompt();
        self.unhold();
    }

    /// Tests only: put `m` in the dialog slot as it is, to set up a
    /// screen. Code opens dialogs with [`App::open`] and the like.
    #[cfg(test)]
    pub fn set_modal(&mut self, m: Option<Modal>) {
        self.slot.set(m);
    }

    /// A prompt appeared or was replaced: keys wait out the guard (S10),
    /// or, for an ask that comes while you type, the hold first (D112):
    /// it takes keys only after a pause, and the guard starts then.
    fn guard(&mut self) {
        let ask = matches!(
            self.slot.get(),
            Some(Modal::Permission { .. } | Modal::Question { .. })
        );
        // Held only when the ask is in front: under a menu or the diff
        // viewer, keys go there, not to the input box.
        if ask && self.typing() && self.ask_in_front() {
            self.held = true;
            self.guard_until = None;
            return;
        }
        self.held = false;
        if ask {
            self.show_tip();
        }
        self.guard_until = Some(std::time::Instant::now() + self.prompt_guard);
    }

    /// Whether the open ask is what takes keys: no menu over the session
    /// and no focused diff viewer.
    fn ask_in_front(&self) -> bool {
        matches!(
            self.slot.get(),
            Some(Modal::Permission { .. } | Modal::Question { .. })
        ) && self.browser.is_none()
            && !self.diff_focused()
    }

    /// Whether a key went to the input box within the hold (D112).
    fn typing(&self) -> bool {
        let hold = self.ask_hold.as_millis() as u64;
        hold > 0
            && self
                .typed_at
                .is_some_and(|t| self.clock.now() < t.saturating_add(hold))
    }

    /// Whether the open ask is held back while you type (D112): drawn,
    /// but keys go to the input box.
    pub fn ask_held(&self) -> bool {
        self.held && self.typing() && self.ask_in_front()
    }

    /// How long until the open ask's countdown (D113) shows another
    /// second, for the event loop to redraw it then; `None` without one
    /// running.
    pub fn countdown_left(&self) -> Option<std::time::Duration> {
        let Some(Modal::Permission {
            countdown: Some(c), ..
        }) = self.slot.get()
        else {
            return None;
        };
        let left = c.left()?;
        let into = left.subsec_millis() as u64;
        Some(std::time::Duration::from_millis(if into == 0 {
            1000
        } else {
            into
        }))
    }

    /// How long until the held ask takes keys, for the event loop to
    /// redraw it then.
    pub fn hold_left(&self) -> Option<std::time::Duration> {
        // Past the pause it waits for nothing: [`App::settle_hold`] lets
        // it take keys, and no tick is asked for (no busy redraws).
        if !self.ask_held() {
            return None;
        }
        let end = self
            .typed_at?
            .saturating_add(self.ask_hold.as_millis() as u64);
        Some(std::time::Duration::from_millis(
            end.saturating_sub(self.clock.now()).max(1),
        ))
    }

    /// Called by the event loop before each frame: a held ask whose pause
    /// has passed takes keys now, so the frame shows it and the loop
    /// stops ticking for it.
    pub fn settle_hold(&mut self) {
        if self.held && !self.ask_held() {
            self.release_hold();
        }
    }

    /// The held ask takes keys now that typing paused: the guard runs
    /// from the moment the pause began, so a key long after it counts.
    fn release_hold(&mut self) {
        self.held = false;
        let end = self
            .typed_at
            .unwrap_or_default()
            .saturating_add(self.ask_hold.as_millis() as u64);
        let since = std::time::Duration::from_millis(self.clock.now().saturating_sub(end));
        self.guard_until = self
            .prompt_guard
            .checked_sub(since)
            .map(|left| std::time::Instant::now() + left);
        self.show_tip();
    }

    /// The first time an ask takes keys after the letters stopped
    /// answering (D112), the tip shows under it, once ever: noted in
    /// [`App::ask_tip`]'s file.
    fn show_tip(&mut self) {
        // Only a permission ask shows it: the letters answered those.
        if !matches!(self.slot.get(), Some(Modal::Permission { .. })) {
            return;
        }
        let Some(file) = &self.ask_tip else { return };
        // Whoever bound the letters again doesn't need telling.
        let bound = [
            "permission.allow.once",
            "permission.allow.always",
            "permission.reject",
        ]
        .iter()
        .any(|id| !self.keymap.list(id).is_empty());
        if bound || file.exists() {
            return;
        }
        if let Some(d) = file.parent() {
            let _ = std::fs::create_dir_all(d);
        }
        let _ = std::fs::write(file, "shown\n");
        self.tip_showing = true;
    }

    /// A key went to the input box (D112: an ask arriving within the hold
    /// is held back).
    fn typed(&mut self) {
        self.typed_at = Some(self.clock.now());
    }

    /// A prompt open here was answered elsewhere first (a phone, or
    /// nobody in time): it goes, and so do held ones nobody waits for.
    /// A permission ask's record says how it was answered there and what
    /// it was (D112): `📱 Answered on Phone: allowed once · $ make`.
    pub fn prompt_closed(&mut self, by: &str, answer: Option<&str>) {
        self.slot.retain_held(|m| !abandoned(m));
        let mut step_limit = false;
        let (what, plan) = match self.slot.get() {
            Some(Modal::Permission {
                req,
                relayed,
                by: b,
                step_limit: s,
                as_written,
                ..
            }) => {
                step_limit = *s;
                let shape = super::ask::Shape {
                    req,
                    relayed: *relayed,
                    peer: b.is_some(),
                    as_written: *as_written,
                };
                (
                    Some(super::view::display_safe(shape.what())),
                    shape.own_plan(),
                )
            }
            _ => (None, false),
        };
        if self.slot.drop_open_if(abandoned) {
            // A plan a phone approved goes on in Build too (D112).
            if plan && answer.is_some_and(|a| a.starts_with("allowed")) {
                self.agent_next = Some("build".into());
            }
            self.tip_showing = false;
            self.unhold();
            self.guard();
            self.notice(match (by.is_empty(), answer, what) {
                (true, _, _) => "Nobody answered in time: refused.".to_string(),
                // The step limit ask (D120): went on, or stopped.
                (false, Some(how), Some(_)) if step_limit => format!(
                    "📱 Answered on {}: {}",
                    super::view::display_safe(by),
                    super::ask::step_limit_answered(how)
                ),
                (false, Some(how), Some(_)) if plan => format!(
                    "📱 Answered on {}: plan {how}",
                    super::view::display_safe(by)
                ),
                (false, Some(how), Some(what)) => format!(
                    "📱 Answered on {}: {how} · {}",
                    super::view::display_safe(by),
                    super::ask::one_line(&what, 80)
                ),
                (false, _, _) => format!("📱 Answered on {by}"),
            });
        }
    }

    /// Prompt `id` was withdrawn by whoever asked (Claude Code cancelled
    /// its request, #203): it goes, open or held, and only it: another
    /// closed at the same time (a phone's answer) keeps its own notice.
    /// Only one on screen says so.
    pub fn prompt_withdrawn(&mut self, id: u64, by: &str) {
        let it = |m: &Modal| tag_of(m) == Some(id);
        self.slot.retain_held(|m| !it(m));
        if self.slot.drop_open_if(it) {
            self.unhold();
            self.guard();
            self.notice(format!("{by} withdrew the prompt: nothing was answered."));
        }
    }

    /// A prompt answered here (or elsewhere) was withdrawn by whoever
    /// asked before the answer was sent (#238): it's gone already, so
    /// only the notice says the answer went nowhere.
    pub fn answer_withdrawn(&mut self, by: &str) {
        self.unsent();
        self.notice(telchar_core::race::Answerer::withdrawn(by).unsent_notice());
    }

    /// The answer given here never reached whoever asked (`by`): it had
    /// stopped, and the answer couldn't be written to it (#245).
    pub fn answer_lost(&mut self, by: &str) {
        self.unsent();
        self.notice(telchar_core::race::Answerer::lost(by).unsent_notice());
    }

    /// The answer given here last wasn't sent (withdrawn, or beaten by a
    /// phone's): a plan it approved doesn't switch to Build (D112).
    fn unsent(&mut self) {
        if std::mem::take(&mut self.plan_answered) {
            self.agent_next = None;
        }
        if std::mem::take(&mut self.mode_answered) {
            self.mode_next = None;
            self.mode_pending = None;
        }
    }

    /// Set the autocomplete commands: the built-ins plus `extra`.
    pub fn set_commands(&mut self, extra: &[(String, String)]) {
        let mut cmds: Vec<complete::Item> = BUILTIN_COMMANDS
            .iter()
            .map(|(n, d)| complete::Item {
                label: n.to_string(),
                detail: d.to_string(),
            })
            .collect();
        for (n, d) in extra {
            if !cmds.iter().any(|c| &c.label == n) {
                cmds.push(complete::Item {
                    label: n.clone(),
                    detail: d.clone(),
                });
            }
        }
        self.commands = cmds;
    }

    /// Set the `@` names: the subagents (id, description) and the skills
    /// (id, description), as OpenCode lists them, skills first. Their
    /// text comes from configuration and skill files, so it is shown
    /// without control characters.
    pub fn set_mentions(&mut self, agents: &[(String, String)], skills: &[(String, String)]) {
        let item = |(id, desc): &(String, String), kind: &str| complete::Item {
            label: super::browser::clean(id),
            detail: match super::browser::clean(desc).trim() {
                "" => kind.to_string(),
                d => format!("{kind} · {d}"),
            },
        };
        self.mentions = skills
            .iter()
            .map(|s| item(s, "skill"))
            .chain(agents.iter().map(|a| item(a, "agent")))
            .collect();
    }

    /// Hand what all session tabs share (key bindings, completions, the
    /// prompt history, display settings, the diff viewer's memory) to
    /// `to`, the tab about to be shown. Done in pairs, so the shared state
    /// comes back with the shown tab.
    pub fn hand_over(&mut self, to: &mut App) {
        to.keymap = self.keymap.clone();
        std::mem::swap(&mut self.commands, &mut to.commands);
        std::mem::swap(&mut self.mentions, &mut to.mentions);
        std::mem::swap(&mut self.files, &mut to.files);
        std::mem::swap(&mut self.history, &mut to.history);
        std::mem::swap(&mut self.history_files, &mut to.history_files);
        std::mem::swap(&mut self.stash, &mut to.stash);
        std::mem::swap(&mut self.frecency, &mut to.frecency);
        std::mem::swap(&mut self.diff_memory, &mut to.diff_memory);
        std::mem::swap(&mut self.tabs, &mut to.tabs);
        std::mem::swap(&mut self.session_labels, &mut to.session_labels);
        to.show_reasoning = self.show_reasoning;
        to.expand_tools = self.expand_tools;
        to.still = self.still;
        to.output = self.output;
        to.verbosity = self.verbosity;
        to.grouping = self.grouping;
        to.tps = self.tps;
        to.paste_full = self.paste_full;
        to.panel_inactive = self.panel_inactive;
        to.turn_tokens = self.turn_tokens;
        to.reasoning_source = self.reasoning_source;
        to.diff_prefs = self.diff_prefs;
        to.diff_source = self.diff_source;
        to.cwd = self.cwd.clone();
    }

    /// An item of the session's bucket changed (D106). A new item or a
    /// new version is a card here, after the call that made it, and an
    /// earlier card of it goes: one card an item, where it was made last,
    /// as a transcript rebuilt from history shows it. A removed item's
    /// card stays, marked gone.
    pub fn artifact(&mut self, change: telchar_core::artifact::Change) {
        use telchar_core::artifact::Change;
        match change {
            Change::Created(r) | Change::Updated(r) => {
                self.entries
                    .retain(|e| !matches!(e, Entry::Artifact(x) if x.id == r.id));
                self.entries.push(Entry::Artifact(Box::new(r)));
            }
            Change::Removed(mut r) => {
                r.gone = true;
                for e in &mut self.entries {
                    if let Entry::Artifact(x) = e {
                        if x.id == r.id {
                            **x = r.clone();
                        }
                    }
                }
            }
        }
    }

    pub fn notice(&mut self, s: impl Into<String>) {
        self.entries.push(Entry::Notice(s.into()));
    }

    /// The entry the next text or reasoning delta may extend: the last
    /// one, or, while a step streams, the last one before the notices
    /// that came in the middle of it (#293). A notice comes from another
    /// thread than the stream, so it may land in a reply; drawn after the
    /// reply, it doesn't cut the reply in two.
    fn streaming_entry(&mut self) -> Option<&mut Entry> {
        let at = if self.streaming {
            self.entries
                .iter()
                .rposition(|e| !matches!(e, Entry::Notice(_)))?
        } else {
            self.entries.len().checked_sub(1)?
        };
        self.entries.get_mut(at)
    }

    /// Replace the transcript (a session loaded or cleared).
    /// Groups opened by hand stay so (their keys are call ids, the same
    /// when the session is read again), and the transcript cursor stays on
    /// its group while it is still there.
    pub fn set_entries(&mut self, entries: Vec<Entry>) {
        self.entries = entries;
        self.streaming = false;
        if let Some(k) = &self.tool_cursor {
            if !super::view::tool_groups(self).iter().any(|g| &g.key == k) {
                self.tool_cursor = None;
            }
        }
    }

    /// The glyphs' step on the forge's clock: one every
    /// [`FORGE_FRAME`](super::view::FORGE_FRAME) of the turn, or the first
    /// always with `tui.animations: false`. A tool group is live only
    /// while a turn runs, when the event loop ticks at that rate.
    pub fn frame(&self) -> u64 {
        if self.still {
            return 0;
        }
        let e = self.busy_since.map(|t| t.elapsed()).unwrap_or_default();
        (e.as_millis() / super::view::FORGE_FRAME.as_millis()) as u64
    }

    /// Whether the event loop ticks for the animations: while a turn runs
    /// (the input's ember, and every live tool group's glyph).
    pub fn animating(&self) -> bool {
        self.busy
    }

    /// Whether the tool group `key` is open.
    pub fn group_open(&self, key: &str) -> bool {
        self.groups_open
            .get(key)
            .copied()
            .unwrap_or(self.expand_tools)
    }

    /// Open or close every tool group, and all tool output (Ctrl+O).
    fn toggle_all_tools(&mut self) {
        self.expand_tools = !self.expand_tools;
        self.groups_open.clear();
    }

    /// Scroll so the selected tool group's line (and as much of it as fits
    /// when open) is in view.
    pub(super) fn follow_cursor(&mut self) {
        let Some(key) = self.tool_cursor.clone() else {
            return;
        };
        let (w, h) = self.view_size.get();
        let h = h as usize;
        if w == 0 || h == 0 {
            return;
        }
        let (rows, total) = super::view::group_rows(self, w);
        let Some(&(_, y, height)) = rows.iter().find(|r| r.0 == key) else {
            return;
        };
        self.end_navigation();
        let scroll = self.scroll.min(total.saturating_sub(h));
        let top = total.saturating_sub(h + scroll);
        let bottom = total - scroll;
        let end = y + height.clamp(1, h);
        self.scroll = if y < top {
            total.saturating_sub(h + y)
        } else if end > bottom {
            total - end
        } else {
            scroll
        };
    }

    /// Move the transcript cursor `by` groups, stopping at the ends.
    fn move_cursor(&mut self, by: i64) {
        let groups = super::view::tool_groups(self);
        let Some(at) = groups
            .iter()
            .position(|g| Some(&g.key) == self.tool_cursor.as_ref())
        else {
            self.tool_cursor = None;
            return;
        };
        let to = (at as i64 + by).clamp(0, groups.len() as i64 - 1) as usize;
        self.tool_cursor = Some(groups[to].key.clone());
        self.follow_cursor();
    }

    /// A key while the transcript cursor is active: its own keys, or `None`
    /// once it has left the cursor for the key to do what it does.
    fn cursor_key(&mut self, k: &KeyEvent) -> Option<Option<Action>> {
        let stroke = keymap::stroke(k)?;
        let ids = self
            .keymap
            .lookup(scope::TRANSCRIPT, std::slice::from_ref(&stroke))
            .exact;
        let key = self.tool_cursor.clone()?;
        if let Some(id) = ids.first() {
            match *id {
                "session.tool.previous" => self.move_cursor(-1),
                "session.tool.next" => self.move_cursor(1),
                "session.tool.open" | "session.tool.close" => {
                    self.groups_open.insert(key, *id == "session.tool.open");
                    self.follow_cursor();
                }
                "session.tool.exit" => self.tool_cursor = None,
                "session.toggle.tool_output" => {
                    self.toggle_all_tools();
                    self.follow_cursor();
                }
                other => return self.run(other, false),
            }
            return Some(None);
        }
        self.tool_cursor = None;
        None
    }

    pub fn error(&mut self, s: impl Into<String>) {
        self.entries.push(Entry::Error(s.into()));
    }

    /// The title a mention of session `id` shows: none for this session
    /// or one the store does not have (or has archived).
    pub fn session_label(&self, id: &str) -> Option<String> {
        if id == self.header.session {
            return None;
        }
        let title = self.session_labels.get(id)?.as_deref()?;
        Some(super::view::display_safe(title))
    }

    /// Mentioned sessions whose titles are not looked up yet.
    pub fn unknown_mentions(&self) -> Vec<String> {
        let mut out = Vec::new();
        for e in &self.entries {
            let Entry::Assistant(t) = e else { continue };
            if !t.contains("ses_") {
                continue;
            }
            for m in super::mention::session_mentions(t) {
                if !self.session_labels.contains_key(m.id) && !out.iter().any(|o| o == m.id) {
                    out.push(m.id.to_string());
                }
            }
        }
        out
    }

    /// A turn starts now.
    pub fn start_turn(&mut self) {
        self.busy = true;
        self.recorder = Some(super::turn::Recorder::start());
        self.last_turn = None;
    }

    /// The turn ended: its footer (when a model step ran).
    pub fn end_turn(&mut self, interrupted: bool) {
        self.streaming = false;
        self.provider_status = None;
        self.waiting = None;
        let Some(r) = self.recorder.take() else {
            return;
        };
        if !r.stepped() {
            return;
        }
        let (ms, tps) = r.finish();
        let tps = tps.filter(|_| self.tps);
        self.last_turn = Some((ms, tps));
        let model = super::usage::Model::parse(&self.header.model);
        let mut tokens = self.usage_log.turn(&r.usage, &model);
        if !self.turn_tokens {
            tokens.clear();
        }
        self.entries.push(Entry::Footer(Footer {
            tokens,
            agent: self.header.agent.clone(),
            model: self.header.model.clone(),
            duration_ms: ms,
            tps,
            interrupted,
        }));
    }

    /// The subagents running now (the outermost ones' count).
    pub fn running_children(&self) -> usize {
        usize::from(!self.children.is_empty())
    }

    /// A subagent of this tab's session still runs.
    pub fn running_child(&self) -> bool {
        !self.children.is_empty()
    }

    /// The share of the context window in use, as a percentage.
    pub fn context_percent(&self) -> Option<u64> {
        let limit = self.header.context_limit.filter(|l| *l > 0)?;
        (self.context > 0).then(|| (self.context * 100).div_ceil(limit).min(100))
    }

    /// The session's cost so far in dollars, when the model is priced.
    pub fn cost(&self) -> Option<f64> {
        self.spend.cost(self.header.cost.as_ref())
    }

    /// The running call `id`, the latest one by that id.
    fn running(&mut self, id: &str) -> Option<&mut Tool> {
        self.entries.iter_mut().rev().find_map(|e| match e {
            Entry::Tool(t) if t.result.is_none() && !t.forming && t.id == id => Some(t),
            _ => None,
        })
    }

    /// The activity of the running outermost subagent, in its call's row.
    fn sub(&mut self) -> Option<&mut Sub> {
        let id = self.sub_call.clone()?;
        self.running(&id)?.sub.as_deref_mut()
    }

    /// A subagent's event, when one runs and its row is shown: `None`
    /// once handled.
    fn child_event(&mut self, ev: Ev) -> Option<Ev> {
        if self.children.is_empty() {
            return Some(ev);
        }
        let Some(sub) = self.sub() else {
            return Some(ev);
        };
        match ev {
            Ev::ToolStart {
                id,
                name,
                detail,
                diff,
            } => {
                // "explore › read" is the subagent's own "read".
                let name = match name.split_once(" › ") {
                    Some((_, rest)) => rest.to_string(),
                    None => name,
                };
                sub.tools.push_back(Tool {
                    id,
                    name,
                    detail,
                    diff,
                    ..Default::default()
                });
                if sub.tools.len() > SUB_TOOLS_KEEP {
                    sub.tools.pop_front();
                }
                sub.calls += 1;
                sub.text_done = true;
            }
            Ev::ToolEnd {
                id, output, error, ..
            } => {
                if let Some(t) = sub.running(&id) {
                    // Only the summary is kept: the parent's row stays small.
                    t.result = Some((first_line(&output), error));
                    t.diff = None;
                }
            }
            Ev::ChildText(d) => sub.push_text(&d),
            // A subagent's command output and media stay in its session.
            Ev::ToolOutput { .. } | Ev::ToolMedia { .. } | Ev::ToolCalls { .. } => {}
            other => return Some(other),
        }
        None
    }

    /// Apply a session event.
    pub fn on_event(&mut self, ev: Ev) {
        let Some(ev) = self.child_event(ev) else {
            return;
        };
        if let Some(r) = &mut self.recorder {
            match &ev {
                Ev::Text(_) | Ev::Reasoning(_) | Ev::ToolInput { .. } => r.token(),
                Ev::ToolEnd { .. } => r.tool_ended(),
                Ev::StepEnd(u) if self.children.is_empty() => {
                    r.step_ended(u.output.saturating_sub(u.reasoning), u.reasoning);
                    r.usage.push((*u, false));
                }
                _ => {}
            }
        }
        match ev {
            Ev::Diff(r) => self.diff_answer(*r),
            Ev::Browse(r) => {
                self.browse_answer(*r);
            }
            Ev::Text(d) => {
                match self.streaming_entry() {
                    Some(Entry::Assistant(t)) => t.push_str(&d),
                    _ => self.entries.push(Entry::Assistant(d)),
                }
                self.streaming = true;
            }
            Ev::Reasoning(d) => {
                match self.streaming_entry() {
                    Some(Entry::Reasoning(t)) => t.push_str(&d),
                    _ => self.entries.push(Entry::Reasoning(d)),
                }
                self.streaming = true;
            }
            Ev::ToolInput { id, name } => self.entries.push(Entry::Tool(Tool {
                id,
                name,
                forming: true,
                ..Default::default()
            })),
            Ev::ToolInputEnd { id, call } => {
                let at = self
                    .entries
                    .iter()
                    .rposition(|e| matches!(e, Entry::Tool(t) if t.forming && t.id == id));
                match (at, call) {
                    (Some(i), Some(call)) => {
                        if let Entry::Tool(t) = &mut self.entries[i] {
                            t.id = call;
                        }
                    }
                    (Some(i), None) => {
                        self.entries.remove(i);
                    }
                    (None, _) => {}
                }
            }
            Ev::ToolStart {
                id,
                name,
                detail,
                diff,
            } => {
                // The row shown while the call streamed becomes the call.
                let formed = self.entries.iter_mut().find_map(|e| match e {
                    Entry::Tool(t) if t.forming && t.id == id => Some(t),
                    _ => None,
                });
                match formed {
                    Some(t) => {
                        t.forming = false;
                        t.name = name;
                        t.detail = detail;
                        t.diff = diff;
                    }
                    None => self.entries.push(Entry::Tool(Tool {
                        id,
                        name,
                        detail,
                        diff,
                        ..Default::default()
                    })),
                }
            }
            Ev::ToolEnd {
                id,
                name,
                output,
                error,
            } => {
                if let Some(Entry::Tool(t)) = self.entries.iter_mut().rev().find(|e| {
                    matches!(e, Entry::Tool(t) if t.result.is_none() && !t.forming
                        && (t.id == id || (id.is_empty() && t.name == name)))
                }) {
                    t.result = Some((first_line(&output), error));
                    t.live = String::new();
                    if error {
                        // A failed edit changed nothing.
                        t.diff = None;
                    }
                    t.output = output;
                }
            }
            Ev::ToolOutput { id, delta } => {
                if let Some(t) = self.running(&id) {
                    t.print(&delta);
                }
            }
            Ev::ToolMedia { id, labels } => {
                if let Some(t) = self.running(&id) {
                    t.media.extend(labels);
                }
            }
            Ev::ToolCalls { id, calls } => {
                if let Some(t) = self.running(&id) {
                    t.calls = calls;
                }
            }
            Ev::Media(label) => self.entries.push(Entry::Media(label)),
            Ev::Artifact(change) => self.artifact(*change),
            Ev::Instructions(paths) => self.entries.push(Entry::Instructions(paths)),
            Ev::ChildStart { id, title, agent } => {
                if self.children.is_empty() {
                    let call = self.entries.iter_mut().rev().find_map(|e| match e {
                        Entry::Tool(t)
                            if t.result.is_none()
                                && !t.forming
                                && t.sub.is_none()
                                && t.base() == "subagent" =>
                        {
                            Some(t)
                        }
                        _ => None,
                    });
                    if let Some(t) = call {
                        t.sub = Some(Box::new(Sub {
                            session: id.clone(),
                            agent: agent.clone(),
                            title: title.clone(),
                            ..Default::default()
                        }));
                        self.sub_call = Some(t.id.clone());
                    }
                }
                self.child_log.push(ChildMark::Started {
                    id: id.clone(),
                    title: title.clone(),
                });
                self.children.push(Child { id, agent, title });
            }
            Ev::ChildEnd { id, status, error } => {
                self.child_log.push(ChildMark::Ended {
                    id: id.clone(),
                    end: match status.as_str() {
                        "completed" => TurnEnd::Done,
                        "interrupted" => TurnEnd::Interrupted,
                        _ => TurnEnd::Failed(error.clone().unwrap_or_else(|| "failed".into())),
                    },
                });
                if let Some(at) = self.children.iter().rposition(|c| c.id == id) {
                    self.children.truncate(at);
                }
                if self.children.is_empty() {
                    if let Some(sub) = self.sub() {
                        sub.status = match status.as_str() {
                            "completed" => SubStatus::Completed,
                            "interrupted" => SubStatus::Interrupted,
                            _ => SubStatus::Failed(error.unwrap_or_default()),
                        };
                    }
                    self.sub_call = None;
                }
            }
            // Text of a subagent whose row is not shown.
            Ev::ChildText(_) => {}
            Ev::Todos(t) => {
                self.entries.retain(|e| !matches!(e, Entry::Todos(_)));
                self.entries.push(Entry::Todos(t));
            }
            Ev::Notice(n) => self.notice(n),
            Ev::StreamNotice(n) => {
                self.streaming = false;
                self.notice(n)
            }
            Ev::Status(s) => self.provider_status = s,
            // Never ends the entry being streamed.
            Ev::Waiting(s) => self.waiting = s,
            Ev::ContextSize(tokens) => self.context = tokens,
            Ev::Compacted(b, a) => {
                self.streaming = false;
                self.usage_log.compacted();
                self.context = a;
                self.notice(format!("compacted context: ~{b} → ~{a} tokens"))
            }
            Ev::StepEnd(u) => {
                self.streaming = false;
                telchar_core::stats::add(&mut self.usage, &u);
                self.spend.add(&u);
                self.context = u.input + u.cache_read + u.cache_write + u.output;
            }
            Ev::Permission(req, reply) => {
                let by = self.relayed_from.clone();
                self.permission(req, reply, by, false);
            }
            Ev::Uncommented(req, reply) => {
                self.permission_with(req, reply, None, false, super::ask::Comments::None)
            }
            Ev::StepLimit(req, reply) => self.step_limit_ask(req, reply),
            Ev::PermissionBy(req, by, reply) => self.permission(req, reply, Some(by), false),
            Ev::Relayed(req, by, reply) => {
                let by = by.or_else(|| self.relayed_from.clone());
                self.permission(req, reply, by, true);
            }
            Ev::PromptClosed { by, answer } => self.prompt_closed(&by, answer),
            Ev::PromptWithdrawn { id, by } => self.prompt_withdrawn(id, &by),
            Ev::AnswerWithdrawn { by } => self.answer_withdrawn(&by),
            Ev::AnswerLost { by } => self.answer_lost(&by),
            Ev::SwitchStayed => self.modes.after_plan = None,
            Ev::AnswerStood => {
                if let Some(m) = self.mode_pending.take() {
                    self.mode_next = Some(m);
                }
            }
            Ev::AnswerBeaten { by } => {
                self.unsent();
                self.notice(if by.is_empty() {
                    "Nobody answered in time: refused.".to_string()
                } else {
                    format!("📱 Answered on {by}")
                })
            }
            Ev::Tagged(id, ev) => {
                self.tag = Some(id);
                self.on_event(*ev);
                self.tag = None;
            }
            Ev::Counting(countdown, ev) => {
                self.counting = Some(countdown);
                self.on_event(*ev);
                self.counting = None;
            }
            Ev::AsWritten(ev) => {
                self.as_written = true;
                self.on_event(*ev);
                self.as_written = false;
            }
            Ev::Question(prompts, reply) => {
                let form = super::form::Form::questions(&prompts);
                self.ask_form(form, FormReply::Questions(prompts.len(), reply));
            }
            Ev::McpSignedIn { server, result } => {
                if let Some(Modal::Mcp(v)) = self.slot.get_mut() {
                    v.signed_in(&server, result.is_ok());
                }
                let t = match result {
                    Ok(()) => super::toast::Toast::new(
                        super::toast::Variant::Success,
                        format!("Signed in to {server}: connected"),
                    ),
                    Err(e) => super::toast::Toast::new(
                        super::toast::Variant::Error,
                        format!("Sign-in to {server} failed: {e}"),
                    ),
                };
                self.toast(t);
            }
            Ev::Form(info, reply) => {
                let form = super::form::Form::new(&info);
                self.ask_form(form, FormReply::Form(reply));
            }
            Ev::Key(_)
            | Ev::Paste(_)
            | Ev::Wheel { .. }
            | Ev::Resize
            | Ev::Focus(_)
            | Ev::Hangup
            | Ev::Leave(_)
            | Ev::StopAgent { .. }
            | Ev::Restart(_)
            | Ev::ModeAsked { .. }
            | Ev::ModeSet { .. }
            | Ev::CloseTab(_)
            | Ev::LeaveSession { .. }
            | Ev::Select { .. }
            | Ev::UpgradeChecked(..)
            | Ev::Files(_)
            | Ev::LocalModels
            | Ev::Connected(_)
            | Ev::ClusterRoute(_)
            | Ev::Swap(_)
            | Ev::Done { .. }
            | Ev::Stopped
            | Ev::TailbusCalledOff(_)
            | Ev::BusCalledOff(_)
            | Ev::BusMoved { .. }
            | Ev::Background
            | Ev::Login(..)
            | Ev::Tab(..)
            | Ev::Remote(_)
            | Ev::Bus(_)
            | Ev::Tailbus(_)
            | Ev::TailbusRefused(_)
            | Ev::RelayedRoom
            | Ev::RelayedNext
            | Ev::TabTornDown(_)
            | Ev::BusStatus(_)
            | Ev::Context(_) => {}
        }
    }

    /// The turn is over: calls shown while they streamed that never ran
    /// (the turn stopped first) go, and a subagent it stopped is
    /// interrupted.
    pub fn drop_forming(&mut self) {
        self.entries
            .retain(|e| !matches!(e, Entry::Tool(t) if t.forming));
        if let Some(sub) = self.sub() {
            sub.status = SubStatus::Interrupted;
        }
        self.children.clear();
        self.sub_call = None;
    }

    /// Show a question form, or hold it while another prompt, a picker or
    /// the help is open (it shows when that closes).
    fn ask_form(&mut self, form: super::form::Form, reply: FormReply) {
        self.asks += 1;
        self.prompt(Modal::Question {
            form: Box::new(form),
            reply: Some(reply),
            tag: self.tag,
        });
    }

    /// The form went (answered or dismissed): the next held one shows.
    fn close_form(&mut self) {
        self.slot.close();
        // The last answer given here is no plan's now.
        self.plan_answered = false;
        self.mode_answered = false;
        self.unhold();
    }

    /// Show the next held prompt once nothing else is open, skipping any
    /// nobody waits for any more.
    pub fn unhold(&mut self) {
        if self.slot.unhold() {
            self.guard();
        }
    }

    /// Whether a prompt is open, or one is held behind a dialog or
    /// another prompt.
    pub fn asking(&self) -> bool {
        self.slot.asking()
    }

    /// Whether a permission request waits behind the open dialog.
    pub fn permission_held(&self) -> bool {
        self.held()
            .iter()
            .any(|m| matches!(m, Modal::Permission { .. }))
    }

    /// Dismiss the open form (its asker sees a dismissal).
    fn dismiss_form(&mut self) {
        if let Some(Modal::Question { reply: Some(r), .. }) = self.slot.take() {
            r.send(None);
        }
        self.close_form();
    }

    /// Cancel an open prompt and every held one, as the turn stops (the
    /// session sees a rejection or dismissal). A dialog queued behind
    /// them stays, and shows now (#204).
    pub fn cancel_modal(&mut self) {
        for m in self.slot.take_held_prompts() {
            refuse(m);
        }
        self.cancel_open();
        self.unhold();
    }

    /// Cancel the open dialog only: a prompt in it is refused or
    /// dismissed, and held prompts stay to show next.
    fn cancel_open(&mut self) {
        if let Some(m) = self.slot.take() {
            refuse(m);
        }
    }

    /// Hand over a paste made while a server the user chose was asked
    /// (#204): to the key entry or port dialog its answer opened, also
    /// while that waits behind a prompt; else where a paste goes, but
    /// never into a prompt's feedback, which it wasn't meant for.
    pub fn paste_held(&mut self, s: &str) {
        if !self.prompting() {
            return self.on_paste(s);
        }
        match self.slot.queued_mut() {
            Some(Modal::Login(v)) => v.paste(&strip_escapes(s)),
            Some(Modal::Port(v)) => v.paste(&strip_escapes(s)),
            _ => self.paste_composer(s),
        }
    }

    pub fn on_paste(&mut self, s: &str) {
        if self.slot.get().is_none() {
            if let Some(b) = self.browser.as_mut() {
                b.paste(s);
                return;
            }
        }
        if self.diff_focused() && !matches!(self.slot.get(), Some(Modal::Picker(_))) {
            return;
        }
        // Questions held while you type, or in their first moments (the
        // guard): the paste was meant for the input box, as with a
        // permission ask (D112).
        let early = self.ask_held()
            || self
                .guard_until
                .is_some_and(|t| std::time::Instant::now() < t);
        if early && matches!(self.slot.get(), Some(Modal::Question { .. })) {
            self.typed();
            return self.paste_composer(s);
        }
        match self.slot.get_mut() {
            // Into the ask's comment while it's open (its first line, as
            // the feedback took it); else the input box keeps it, so
            // nothing pasted is lost or answers anything (D112).
            Some(Modal::Permission {
                comment: Some(c), ..
            }) => super::ask::add_to_comment(c, s.lines().next().unwrap_or("")),
            Some(Modal::Permission { .. }) => {
                self.typed();
                self.paste_composer(s)
            }
            Some(Modal::Question { form, reply, .. }) => {
                if let super::form::Outcome::Reply(a) = form.paste(s) {
                    if let Some(r) = reply.take() {
                        r.send(Some(a));
                    }
                    self.close_form();
                }
            }
            Some(Modal::Picker(p)) => {
                p.filter.push_str(s.lines().next().unwrap_or(""));
                p.refilter();
            }
            // A key or redirect pasted into the sign-in picker.
            Some(Modal::Login(v)) => v.paste(&strip_escapes(s)),
            Some(Modal::Port(v)) => v.paste(&strip_escapes(s)),
            Some(
                Modal::Help(_)
                | Modal::DiffHelp(_)
                | Modal::Panel(_)
                | Modal::ShellOutput(_)
                | Modal::Swap(_)
                | Modal::Artifact(_)
                | Modal::Mcp(_),
            ) => {}
            // A paste types into the file name being asked for.
            Some(Modal::Export(v)) => {
                if let super::export_view::Stage::Path(typed) = &mut v.stage {
                    let line = s.lines().next().unwrap_or("");
                    typed.extend(line.chars().filter(|c| !c.is_control()));
                }
            }
            None => self.paste_composer(s),
        }
    }

    /// Paste `s` into the composer.
    fn paste_composer(&mut self, s: &str) {
        // A paste replaces the selected text.
        self.input.delete_selection();
        if let Some(files) = super::attach::pasted_files(s, &self.cwd) {
            for path in files {
                let label = super::attach::label(&self.attachments, &path);
                self.input.insert_str(&format!("{label} "));
                if !self.attachments.iter().any(|a| a.path == path) {
                    self.attachments
                        .push(super::attach::Pending { label, path });
                }
            }
        } else {
            self.paste_text(s);
        }
        self.edited();
    }

    /// The project file list arrived (it is listed in the background).
    pub fn set_files(&mut self, files: Vec<String>) {
        self.files = files;
        if self.popup.is_some() {
            self.refresh_popup();
        }
    }

    /// Recompute the autocomplete popup after the input changed.
    fn edited(&mut self) {
        self.hist = None;
        self.refresh_popup();
    }

    fn refresh_popup(&mut self) {
        if self.dismissed.as_deref() == Some(self.input.text()) {
            self.popup = None;
            return;
        }
        self.dismissed = None;
        // Shell mode completes the command's directory arguments.
        if let Some((start, query)) =
            super::dirs::shell_argument(self.input.text(), self.input.cursor())
        {
            let home = std::env::var_os("HOME").map(std::path::PathBuf::from);
            let home = home.unwrap_or_else(|| self.cwd.clone());
            let items: Vec<complete::Item> = super::dirs::complete(query, &self.cwd, &home)
                .into_iter()
                .take(complete::MAX_ITEMS)
                .map(|(value, abs)| complete::Item {
                    detail: super::dirs::recent_value(&abs, &home),
                    label: value,
                })
                .collect();
            let only_typed = items.len() == 1 && items[0].label == query;
            self.popup = (!items.is_empty() && !only_typed).then_some(Popup {
                kind: Kind::Dir,
                start,
                items,
                sel: 0,
                named: 0,
            });
            return;
        }
        self.popup = complete::popup(
            self.input.text(),
            self.input.cursor(),
            &self.commands,
            &self.mentions,
            &self.files,
        );
        // Before anything is typed, the files mentioned most and lately
        // come first, as OpenCode's frecency orders them.
        if let Some(p) = self.popup.as_mut() {
            let typed = &self.input.text()[p.start..self.input.cursor()];
            if p.kind == Kind::File && typed == "@" {
                let files = &mut p.items[p.named..];
                let mut labels: Vec<String> = files.iter().map(|i| i.label.clone()).collect();
                super::stash::rank(&mut labels, &self.cwd, &self.frecency.data);
                for (item, label) in files.iter_mut().zip(labels) {
                    item.label = label;
                }
            }
        }
    }

    /// Accept the highlighted completion. `run` submits a slash command.
    fn accept(&mut self, run: bool) -> Option<Action> {
        let p = self.popup.take()?;
        let item = p.items.get(p.sel)?.clone();
        match p.kind {
            Kind::Slash => {
                if run {
                    // The command already typed in full (the cursor may be
                    // inside it, before its arguments): run what's typed,
                    // arguments and all.
                    let typed = self
                        .input
                        .text()
                        .get(p.start + 1..self.input.cursor())
                        .unwrap_or("");
                    if typed != item.label {
                        self.input.set(format!("/{}", item.label));
                    }
                    return self.submit();
                }
                self.input
                    .replace_before_cursor(p.start, &format!("/{} ", item.label));
            }
            Kind::Dir => {
                self.input.replace_before_cursor(p.start, &item.label);
            }
            // A subagent or skill: its name, and a space.
            Kind::File if p.sel < p.named => {
                self.input
                    .replace_before_cursor(p.start, &format!("@{} ", item.label));
            }
            Kind::File => {
                let abs = self.cwd.join(item.label.trim_end_matches('/'));
                self.frecency.touch(&abs.display().to_string());
                // A directory stays open for drilling down.
                let sep = if item.label.ends_with('/') { "" } else { " " };
                self.input
                    .replace_before_cursor(p.start, &format!("@{}{sep}", item.label));
            }
        }
        self.edited();
        None
    }

    fn slash(name: &str) -> Option<Option<Action>> {
        Some(Some(Action::Slash {
            name: name.into(),
            args: String::new(),
        }))
    }

    #[cfg(test)]
    pub(super) fn palette_run_for_tests(&mut self, id: &str) -> Option<Action> {
        self.palette_run(id)
    }

    #[cfg(test)]
    pub(super) fn end_navigation_for_tests(&mut self) {
        self.end_navigation();
        self.scroll = 0;
    }

    /// The command palette: the UI's commands (with their keys) and the
    /// slash commands, filtered as typed.
    pub fn open_palette(&mut self) {
        let mut items = Vec::new();
        for id in keymap::scope::PROMPT {
            if !palette_command(id) || (*id == "session.copy.id" && self.header.session.is_empty())
            {
                continue;
            }
            let Some(def) = keymap::def(id) else { continue };
            let keys = self.keymap.hint(id);
            items.push(PickItem {
                id: id.to_string(),
                label: def.desc.to_string(),
                detail: if keys.is_empty() {
                    id.to_string()
                } else {
                    format!("{keys} · {id}")
                },
                current: false,
            });
        }
        for c in &self.commands {
            items.push(PickItem {
                id: format!("/{}", c.label),
                label: format!("/{}", c.label),
                detail: c.detail.clone(),
                current: false,
            });
        }
        self.popup = None;
        self.cover(Modal::Picker(Picker::new(Pick::Command, "Commands", items)));
    }

    /// Run what the palette chose.
    fn palette_run(&mut self, id: &str) -> Option<Action> {
        if let Some(name) = id.strip_prefix('/') {
            return Some(Action::Slash {
                name: name.to_string(),
                args: String::new(),
            });
        }
        let id = keymap::static_id(id)?;
        self.run(id, true).flatten()
    }

    /// Forget a message jump and the room added for it.
    fn end_navigation(&mut self) {
        self.nav = None;
        self.nav_slack = 0;
    }

    /// Jump to the next or previous message (prompt, with `user_only`).
    pub(super) fn jump(&mut self, forward: bool, user_only: bool) -> Option<Option<Action>> {
        let (w, h) = self.view_size.get();
        let h = h as usize;
        let (marks, content) = super::view::message_marks(self, w);
        let height = content + self.nav_slack;
        let scroll_top = height.saturating_sub(h + self.scroll);
        let Some(t) =
            super::navigation::find_boundary(&marks, forward, scroll_top, self.nav, user_only)
        else {
            return Some(None);
        };
        self.nav = Some(t.entry);
        self.nav_slack = super::navigation::slack(t.top, h, height, self.nav_slack);
        self.scroll = (content + self.nav_slack).saturating_sub(h + t.top);
        Some(None)
    }

    /// A wheel notch (`up`, or down) at `(col, row)`: three rows of
    /// whatever is under the pointer (docs/design/mouse.md, "The wheel").
    /// It never answers a dialog or picks anything: a picker's selection
    /// moves (which only previews a theme), text scrolls. What the runner
    /// should do: only a theme preview.
    /// A left-button press, drag or release at `(col, row)` (D95).
    pub fn select_event(
        &mut self,
        kind: super::select::Press,
        col: u16,
        row: u16,
        now: std::time::Instant,
    ) {
        use super::select::{band_geom, pos_at, Mode, Press, Sel};
        let areas = self.areas.get();
        let in_transcript = areas
            .transcript
            .is_some_and(|r| r.contains(ratatui::layout::Position::new(col, row)));
        // Where a selection starting here would be: the transcript, or a
        // band of rows outside it.
        let band = (!in_transcript).then(|| areas.band(col, row)).flatten();
        // Dialogs, menus and the diff viewer keep their own clicks; an ask
        // drawn inline (D112) leaves the transcript free to select.
        let inline = matches!(
            self.slot.get(),
            Some(Modal::Permission { .. } | Modal::Question { .. })
        );
        let free = (self.slot.get().is_none() || inline) && self.diff.is_none();
        // A click on one of the ask's options answers with it (D22), once
        // it takes keys: not while held back or within the guard.
        if kind == Press::Down && inline {
            let hit = self
                .ask_hits
                .borrow()
                .iter()
                .find(|(r, _)| r.contains(ratatui::layout::Position::new(col, row)))
                .map(|(_, i)| *i);
            if let Some(i) = hit {
                self.settle_hold();
                let guarded = self.guard_until.is_some_and(|t| now < t);
                if !self.ask_held() && !guarded {
                    self.answer_ask(Some(i));
                }
                self.select = None;
                self.select_band = None;
                self.clicks = None;
                self.press_elsewhere = true;
                return;
            }
        }
        let transcript = self.select_geom.get();
        let geom = |band: Option<ratatui::layout::Rect>| match band {
            Some(b) => band_geom(b),
            None => transcript,
        };
        // A band selection is by screen cell: once its band moved (a
        // resize, the tab strip shown or hidden), it's dropped.
        if let Some(b) = self.select_band {
            if !areas.is_band(b) {
                self.select = None;
                self.select_band = None;
            }
        }
        // A drag with no press before it (the terminal kept the click
        // that focused its window) starts a selection where it is; not
        // one whose press landed elsewhere (the prompt, a dialog).
        let pressless = kind == Press::Drag
            && !self.press_elsewhere
            && !self.select.as_ref().is_some_and(|s| s.dragging)
            && free
            && (in_transcript || band.is_some());
        let kind = if pressless { Press::Down } else { kind };
        match kind {
            Press::Down => {
                if !free || !(in_transcript || band.is_some()) {
                    self.select = None;
                    self.select_band = None;
                    self.clicks = None;
                    self.press_elsewhere = true;
                    return;
                }
                self.press_elsewhere = false;
                // A press-less drag is no click: it counts toward no
                // double or triple click.
                let n = match self.clicks {
                    _ if pressless => 1,
                    Some((t, c, r, n))
                        if c == col
                            && r == row
                            && now.duration_since(t) < super::select::CLICK_GAP =>
                    {
                        n + 1
                    }
                    _ => 1,
                };
                self.clicks = (!pressless).then_some((now, col, row, n));
                self.select_band = band;
                self.select =
                    pos_at(&geom(band), col, row).map(|p| Sel::new(p, Mode::of_clicks(n)));
            }
            Press::Drag => {
                let band = self.select_band;
                let Some(s) = self.select.as_mut().filter(|s| s.dragging) else {
                    return;
                };
                if let Some(b) = band {
                    // Within its band, clamped to it.
                    if let Some(p) = pos_at(&band_geom(b), col, row) {
                        s.head = p;
                    }
                    return;
                }
                let Some(t) = areas.transcript else { return };
                // Past the top or bottom: scroll a row, and the selection
                // follows.
                if row < t.y {
                    self.scroll = (self.scroll + 1).min(areas.transcript_max);
                } else if row >= t.y + t.height {
                    self.scroll = self.scroll.saturating_sub(1);
                }
                if let Some(p) = pos_at(&geom(None), col, row) {
                    s.head = p;
                }
            }
            Press::Up => {
                self.press_elsewhere = false;
                let Some(s) = self.select.as_mut() else {
                    return;
                };
                s.dragging = false;
                if s.mode == Mode::Char && s.anchor == s.head {
                    // A plain click: it clears.
                    self.select = None;
                    self.select_band = None;
                } else {
                    self.select_copy.set(true);
                }
            }
        }
    }

    /// The terminal was resized: a selection in a band of screen rows
    /// would now be on other cells, so it's dropped.
    pub fn resized(&mut self) {
        if self.select_band.take().is_some() {
            self.select = None;
        }
    }

    pub fn wheel(&mut self, col: u16, row: u16, up: bool) -> Option<Action> {
        use super::mouse::{over, step, Over, NOTCH};
        let areas = self.areas.get();
        let target = match over(&areas, col, row) {
            // A prompt that fits its box has nothing to scroll: the
            // transcript above it does.
            Over::Prompt if !self.prompt_overflows(&areas) => Over::Transcript,
            t => t,
        };
        match target {
            Over::Nothing => None,
            Over::Transcript => {
                self.scroll = step(
                    self.scroll.min(areas.transcript_max),
                    !up,
                    areas.transcript_max,
                );
                None
            }
            Over::Prompt => {
                // The prompt's view follows its cursor: move it a row at a
                // time, never on into the history.
                for _ in 0..NOTCH {
                    if !(if up {
                        self.input.up()
                    } else {
                        self.input.down()
                    }) {
                        break;
                    }
                }
                None
            }
            Over::Diff => {
                if let Some(v) = self.diff.as_mut() {
                    for _ in 0..NOTCH {
                        v.command(if up { "diff.up" } else { "diff.down" });
                    }
                }
                None
            }
            Over::Dialog => self.wheel_dialog(up, areas.dialog_max),
        }
    }

    /// The wheel over the open dialog.
    fn wheel_dialog(&mut self, up: bool, max: Option<usize>) -> Option<Action> {
        match self.slot.get_mut()? {
            Modal::Help(scroll) | Modal::DiffHelp(scroll) => {
                let max = max.unwrap_or(usize::MAX);
                *scroll = super::mouse::step((*scroll).min(max), up, max);
                None
            }
            Modal::ShellOutput(v) => {
                let n = super::mouse::NOTCH as isize;
                v.scroll(if up { -n } else { n });
                None
            }
            Modal::Picker(p) => {
                let before = p.selected().map(|i| i.id.clone());
                let last = p.shown.len().saturating_sub(1);
                p.sel = super::mouse::step(p.sel.min(last), up, last);
                self.preview(before)
            }
            // Question forms, the panel, the MCP list, the sign-in picker,
            // the export and swap dialogs: the wheel does nothing (yet).
            _ => None,
        }
    }

    /// Whether the prompt's text is taller than its box (it has rows out
    /// of view to scroll to).
    fn prompt_overflows(&self, areas: &super::mouse::Areas) -> bool {
        let Some(r) = areas.prompt else {
            return false;
        };
        let inner = r.width.saturating_sub(2).max(1) as usize;
        super::editor::rows(self.input.text(), inner).len() > r.height.saturating_sub(2) as usize
    }

    /// Scroll the transcript by `rows` (up when positive).
    fn scroll_by(&mut self, rows: i64) -> Option<Option<Action>> {
        self.scroll = if rows >= 0 {
            self.scroll.saturating_add(rows as usize)
        } else {
            self.scroll.saturating_sub(rows.unsigned_abs() as usize)
        };
        Some(None)
    }

    /// Run a prompt command: `None` when it does not apply now, so the
    /// next command bound to the key is tried (Ctrl+C clears a prompt with
    /// text and quits on an empty one; Up moves within the text, then
    /// through the history).
    fn run(&mut self, id: &str, via_leader: bool) -> Option<Option<Action>> {
        let empty = self.input.is_empty();
        match id {
            "prompt.autocomplete.prev" | "prompt.autocomplete.next" => {
                let p = self.popup.as_mut()?;
                let n = p.items.len();
                p.sel = if id.ends_with("prev") {
                    (p.sel + n - 1) % n
                } else {
                    (p.sel + 1) % n
                };
                return Some(None);
            }
            "prompt.autocomplete.complete" => {
                self.popup.as_ref()?;
                return Some(self.accept(false));
            }
            "prompt.autocomplete.select" => {
                let run = self.popup.as_ref()?.kind == Kind::Slash;
                return Some(self.accept(run));
            }
            "prompt.autocomplete.hide" => {
                self.popup.as_ref()?;
                self.popup = None;
                self.dismissed = Some(self.input.text().to_string());
                return Some(None);
            }
            "prompt.clear" if self.busy => return Some(Some(Action::Interrupt)),
            "prompt.clear" if !empty => self.input.clear(),
            "session.interrupt" if self.busy => return Some(Some(Action::Interrupt)),
            "session.interrupt" if !empty => self.input.clear(),
            "session.interrupt" => return Some(None),
            "session.background" if self.busy || via_leader => {
                return Some(Some(Action::Background))
            }
            // The leader's quit and the palette's ask as `/exit` does.
            "app.exit" if via_leader => {
                return Some(Some(Action::Slash {
                    name: "exit".into(),
                    args: String::new(),
                }))
            }
            // Twice within a second quits at once (D109); once only says so.
            "app.exit" if empty => {
                if self.quit_gate.press(self.clock.now()) {
                    self.quit = true;
                    self.quit_hint = None;
                    return Some(Some(Action::Quit));
                }
                return Some(Some(Action::QuitArmed));
            }
            "terminal.suspend" => return Some(Some(Action::Run("terminal.suspend"))),
            "mcp.list" => return Some(Some(Action::Run("mcp.list"))),
            "terminal.title.toggle" => return Some(Some(Action::Run("terminal.title.toggle"))),
            "tui.mouse.toggle" => return Some(Some(Action::Run("tui.mouse.toggle"))),
            "prompt.editor" => return Some(Some(Action::Run("prompt.editor"))),
            "model.cycle_recent" => return Some(Some(Action::Run("model.cycle_recent"))),
            "model.cycle_recent_reverse" => {
                return Some(Some(Action::Run("model.cycle_recent_reverse")))
            }
            "model.cycle_favorite" => return Some(Some(Action::Run("model.cycle_favorite"))),
            "model.cycle_favorite_reverse" => {
                return Some(Some(Action::Run("model.cycle_favorite_reverse")))
            }
            // Tab commands while tabs are on, as OpenCode enables them.
            id if id.starts_with("session.tab.") => {
                self.tabs.as_ref()?;
                return Some(Some(Action::Run(super::keymap::static_id(id)?)));
            }
            "agent.cycle" => return Some(Some(Action::CycleAgent(1))),
            "agent.cycle.reverse" => return Some(Some(Action::CycleAgent(-1))),
            "permission.mode.cycle" => return Some(Some(Action::CycleMode)),
            "agent.list" => return Self::slash("agent"),
            "model.list" => return Self::slash("model"),
            "variant.cycle" => return Self::slash("variant"),
            "session.list" => return Self::slash("sessions"),
            "open.menu" => return Self::slash("open"),
            "session.move" => return Self::slash("worktrees"),
            "session.new" => return Self::slash("new"),
            "session.compact" => return Self::slash("compact"),
            "session.export" => return Self::slash("export"),
            "session.undo" => return Self::slash("undo"),
            "session.redo" => return Self::slash("redo"),
            "help.show" => return Self::slash("help"),
            "command.palette.show" => {
                self.open_palette();
                return Some(None);
            }
            "session.copy.id" if !self.header.session.is_empty() => {
                self.clipboard = Some(self.header.session.clone());
                self.toast(super::toast::Toast::new(
                    super::toast::Variant::Success,
                    "Session ID copied to clipboard!",
                ));
                return Some(None);
            }
            "diff.open" => return Self::slash("diff"),
            "pane.focus.right" => {
                let v = self.diff.as_mut()?;
                if !v.now().docked {
                    return None;
                }
                v.focused = true;
                return Some(None);
            }
            "theme.switch" => return Self::slash("themes"),
            "theme.switch_mode" => return Some(Some(Action::Run("theme.switch_mode"))),
            "theme.mode.lock" => return Some(Some(Action::Run("theme.mode.lock"))),
            "session.toggle.thinking" => {
                self.show_reasoning = !self.show_reasoning;
                return Some(None);
            }
            "session.toggle.tool_output" => {
                self.toggle_all_tools();
                return Some(None);
            }
            "session.tool.select" => {
                let last = super::view::tool_groups(self).pop()?;
                self.popup = None;
                self.tool_cursor = Some(last.key);
                self.follow_cursor();
                return Some(None);
            }
            "session.toggle.exploration_grouping" => {
                self.grouping = self.grouping.toggled();
                return Some(None);
            }
            "session.verbosity.cycle" => {
                self.verbosity = self.verbosity.next();
                return Some(None);
            }
            "session.page.up" => return self.scroll_by(10),
            "session.page.down" => return self.scroll_by(-10),
            "session.half.page.up" => return self.scroll_by(5),
            "session.half.page.down" => return self.scroll_by(-5),
            "session.line.up" => return self.scroll_by(1),
            "session.line.down" => return self.scroll_by(-1),
            "session.first" => {
                self.end_navigation();
                self.scroll = usize::MAX / 2;
                return Some(None);
            }
            "session.last" => {
                self.end_navigation();
                self.scroll = 0;
                return Some(None);
            }
            "session.message.next" => return self.jump(true, false),
            "session.message.previous" => return self.jump(false, false),
            "session.message.user.next" => return self.jump(true, true),
            "session.message.user.previous" => return self.jump(false, true),
            "session.messages_last_user" => {
                self.nav = None;
                self.scroll = 0;
                self.nav_slack = 0;
                return self.jump(false, true);
            }
            "input.submit" => return Some(self.submit()),
            "input.newline" => self.input.insert('\n'),
            "input.move.left" => self.input.left(),
            "input.move.right" => self.input.right(),
            "input.move.up" | "input.move.down" => {
                let moved = if id.ends_with("up") {
                    self.input.up()
                } else {
                    self.input.down()
                };
                if !moved {
                    return None;
                }
                self.popup = None;
                return Some(None);
            }
            // At the newest entry, down goes on to the next binding (the
            // subagent panel), as OpenCode's history rejects it.
            "prompt.history.next" if self.hist.is_none() => return None,
            "prompt.history.previous" | "prompt.history.next" => {
                self.history_step(if id.ends_with("previous") { -1 } else { 1 });
                self.popup = None;
                return Some(None);
            }
            "input.line.home" | "input.visual.line.home" => self.input.home(),
            "input.line.end" | "input.visual.line.end" => self.input.end(),
            "input.buffer.home" => self.input.buffer_home(),
            "input.buffer.end" => self.input.buffer_end(),
            "input.word.forward" => self.input.word_right(),
            "input.word.backward" => self.input.word_left(),
            "input.backspace" => self.input.backspace(),
            "input.delete" if !empty => self.input.delete(),
            "input.delete.word.backward" => self.input.delete_word_back(),
            "input.delete.word.forward" => self.input.delete_word_forward(),
            "input.delete.to.line.end" => self.input.kill_to_end(),
            "input.delete.to.line.start" => self.input.kill_to_start(),
            "input.delete.line" => self.input.delete_line(),
            "input.undo" => {
                self.input.undo();
            }
            "input.select.left" => self.input.select(Editor::left),
            "input.select.right" => self.input.select(Editor::right),
            "input.select.up" => self.input.select(|e| {
                e.up();
            }),
            "input.select.down" => self.input.select(|e| {
                e.down();
            }),
            "input.select.line.home" | "input.select.visual.line.home" => {
                self.input.select(Editor::home)
            }
            "input.select.line.end" | "input.select.visual.line.end" => {
                self.input.select(Editor::end)
            }
            "input.select.buffer.home" => self.input.select(Editor::buffer_home),
            "input.select.buffer.end" => self.input.select(Editor::buffer_end),
            "input.select.word.forward" => self.input.select(Editor::word_right),
            "input.select.word.backward" => self.input.select(Editor::word_left),
            "input.select.all" if !empty => {
                self.input.buffer_end();
                self.input.select(Editor::buffer_home);
            }
            "input.redo" => {
                self.input.redo();
            }
            // Down opens the panel only when it has something to show;
            // the palette's command always does.
            "session.child.first"
                if !via_leader
                    && self.background == 0
                    && self.agents.is_empty()
                    && self.subagents().is_empty() =>
            {
                return None
            }
            "session.child.first" => {
                self.popup = None;
                self.toggle_panel(None);
                return Some(None);
            }
            "prompt.stash" if !empty => {
                let text = self.input.text().to_string();
                self.stash.push(&text);
                self.input.set("");
                self.pasted.clear();
            }
            "prompt.stash.pop" => {
                if let Some(t) = self.stash.pop() {
                    self.input.replace_all(t);
                }
            }
            "app.toggle.paste_summary" => {
                self.paste_full = !self.paste_full;
                self.notice(if self.paste_full {
                    "Paste summary off: pastes go in whole"
                } else {
                    "Paste summary on: long pastes become a chip"
                });
            }
            _ => return None,
        }
        Some(None)
    }

    pub fn on_key(&mut self, k: KeyEvent) -> Option<Action> {
        let a = self.key(k);
        self.unhold();
        a
    }

    fn key(&mut self, k: KeyEvent) -> Option<Action> {
        self.quit_key = super::quit::key_name(&k);
        let a = self.key_inner(k);
        // Anything but a quit press between two starts the count over.
        if a != Some(Action::QuitArmed) && !self.quit {
            self.quit_gate.disarm();
            self.quit_hint = None;
        }
        a
    }

    fn key_inner(&mut self, k: KeyEvent) -> Option<Action> {
        // Esc clears a transcript selection first (D95); any other key
        // clears it and goes on.
        if self.select.take().is_some() && k.code == KeyCode::Esc {
            return None;
        }
        // An ask that came while you typed is held back (D112): keys go
        // on to the input box until a pause, Enter included, which sends
        // what's typed rather than answering it.
        let held = self.ask_held();
        if self.held && !held {
            self.release_hold();
        }
        // Pressed as a prompt appeared or was replaced: meant for what
        // was there before, so it answers nothing (S10).
        if !held
            && self
                .guard_until
                .is_some_and(|t| std::time::Instant::now() < t)
        {
            return None;
        }
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        // A focused diff viewer keeps its keys even with a permission or
        // question waiting beside it (Enter must not answer it).
        let diff = self.diff_focused();
        let asking = matches!(
            self.slot.get(),
            Some(Modal::Permission { .. } | Modal::Question { .. })
        );
        if self.slot.get().is_some() && !(diff && asking) && !held {
            return self.modal_key(k, ctrl);
        }
        if let Some(b) = self.browser.as_mut() {
            let km = self.keymap.clone();
            let out = if ctrl && k.code == KeyCode::Char('c') {
                b.interrupt()
            } else {
                b.key(&k, &km)
            };
            return self.browsed(out);
        }
        if diff {
            return self.diff_key(k);
        }
        // From here the key is the input box's.
        self.typed();
        if self.tool_cursor.is_some() && self.pending.is_empty() {
            if let Some(out) = self.cursor_key(&k) {
                return out;
            }
        }
        let stroke = keymap::stroke(&k)?;
        if self
            .pending_at
            .is_some_and(|at| at.elapsed() > self.keymap.timeout)
        {
            self.pending.clear();
        }
        self.pending_at = None;
        if self.pending.is_empty() && self.input.selection().is_some() {
            if let Some(out) = self.selection_key(&k, &stroke) {
                return out;
            }
        }
        let mut seq = std::mem::take(&mut self.pending);
        let continued = !seq.is_empty();
        seq.push(stroke);
        let ids: Vec<&'static str> = if self.popup.is_some() {
            scope::AUTOCOMPLETE
                .iter()
                .chain(scope::PROMPT)
                .copied()
                .collect()
        } else {
            scope::PROMPT.to_vec()
        };
        let found = self.keymap.lookup(&ids, &seq);
        if found.exact.is_empty() && found.prefix {
            self.pending = seq;
            self.pending_at = Some(Instant::now());
            return None;
        }
        let via_leader = continued && self.keymap.after_leader(&seq);
        let browsing = self.hist.map(|_| self.input.text().to_string());
        let before = self.input.text().to_string();
        for id in found.exact {
            if let Some(action) = self.run(id, via_leader) {
                let edit = id.starts_with("input.")
                    && !matches!(id, "input.submit" | "input.move.up" | "input.move.down");
                let other = !id.starts_with("prompt.history.")
                    && !id.starts_with("prompt.autocomplete.")
                    && id != "input.submit"
                    && self.input.text() != before;
                if edit || other {
                    self.after_edit(browsing);
                }
                return action;
            }
        }
        if continued {
            // A sequence that went nowhere: after the leader the key is
            // dropped; otherwise the last key counts on its own.
            if self.keymap.after_leader(&seq) {
                return None;
            }
            return self.key(k);
        }
        // Unbound keys type their character.
        match k.code {
            KeyCode::Char(c)
                if !k.modifiers.intersects(
                    KeyModifiers::CONTROL | KeyModifiers::ALT | KeyModifiers::SUPER,
                ) =>
            {
                self.input.insert(c);
                self.after_edit(browsing);
            }
            _ => {}
        }
        None
    }

    /// A key while text in the prompt is selected, as OpenCode's
    /// `handleSelectionKey`: Ctrl+C (or Super+C) copies it to the
    /// clipboard through the terminal (`OSC 52`) and keeps it selected,
    /// Escape drops it, typing or a paste replaces it, Backspace and Delete
    /// delete it, and any other key drops it before doing what it does.
    /// `None` lets the key go on.
    fn selection_key(&mut self, k: &KeyEvent, stroke: &Stroke) -> Option<Option<Action>> {
        let ids = self
            .keymap
            .lookup(scope::PROMPT, std::slice::from_ref(stroke))
            .exact;
        if ids.iter().any(|id| id.starts_with("input.select.")) {
            return None;
        }
        let copy = k.code == KeyCode::Char('c')
            && (k.modifiers == KeyModifiers::CONTROL || k.modifiers == KeyModifiers::SUPER);
        if copy {
            self.clipboard = self.input.selected().map(str::to_string);
            self.toast(super::toast::Toast::new(
                super::toast::Variant::Success,
                "Copied to clipboard",
            ));
            return Some(None);
        }
        if k.code == KeyCode::Esc {
            self.input.deselect();
            return Some(None);
        }
        if ids
            .iter()
            .any(|id| matches!(*id, "input.backspace" | "input.delete"))
        {
            self.input.delete_selection();
            self.edited();
            return Some(None);
        }
        let typed = matches!(k.code, KeyCode::Char(_))
            && !k
                .modifiers
                .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT | KeyModifiers::SUPER);
        if typed {
            self.input.delete_selection();
        } else {
            self.input.deselect();
        }
        None
    }

    /// The input changed (or only its cursor moved): moving keeps the place
    /// in the history, editing leaves it.
    fn after_edit(&mut self, browsing: Option<String>) {
        if browsing.as_deref() == Some(self.input.text()) {
            self.refresh_popup();
        } else {
            self.edited();
        }
    }

    /// Whether the leader (or another binding's first keys) is waiting for
    /// the next key, and which.
    pub fn pending(&self) -> &[Stroke] {
        &self.pending
    }

    fn history_step(&mut self, dir: i32) {
        if self.history.is_empty() {
            return;
        }
        let next = match (self.hist, dir) {
            (None, -1) => {
                self.draft = self.input.text().to_string();
                Some(self.history.len() - 1)
            }
            (None, _) => return,
            (Some(i), -1) => Some(i.saturating_sub(1)),
            (Some(i), _) if i + 1 < self.history.len() => Some(i + 1),
            (Some(_), _) => None,
        };
        self.hist = next;
        match next {
            Some(i) => {
                self.input.set(self.history[i].clone());
                // Its files come back with it, as OpenCode restores them.
                if let Some(files) = self.history_files.get(i).filter(|f| !f.is_empty()) {
                    for f in files {
                        if !self.attachments.iter().any(|a| a.label == f.label) {
                            self.attachments.push(f.clone());
                        }
                    }
                }
            }
            None => self.input.set(std::mem::take(&mut self.draft)),
        }
    }

    fn submit(&mut self) -> Option<Action> {
        let text = self.input.text().trim().to_string();
        self.popup = None;
        if text.is_empty() {
            return None;
        }
        let files: Vec<super::attach::Pending> = self
            .attachments
            .iter()
            .filter(|a| text.contains(&a.label))
            .cloned()
            .collect();
        let entry = super::history::entry(&text, &files);
        let last = self.history.len().checked_sub(1);
        let repeat = last.is_some_and(|i| {
            self.history[i] == text
                && self
                    .history_files
                    .get(i)
                    .map_or(files.is_empty(), |f| *f == files)
        });
        if !repeat {
            self.history.push(text.clone());
            self.history_files
                .resize(self.history.len() - 1, Vec::new());
            self.history_files.push(files);
            self.history_new.push(entry);
        }
        self.hist = None;
        self.input.set("");
        self.scroll = 0;
        self.end_navigation();
        // `exit` and `upgrade` alone are the UI's commands (D93).
        if let Some(name) = super::leave::reserved(&text) {
            return Some(Action::Slash {
                name: name.into(),
                args: String::new(),
            });
        }
        if text == ":q" || text == ":Q" {
            // OpenCode's `isExitCommand` takes Vim's `:q` too.
            return Some(Action::Slash {
                name: "quit".into(),
                args: String::new(),
            });
        }
        if let Some((name, args)) = telchar_core::command::parse_invocation(&text) {
            return Some(Action::Slash { name, args });
        }
        if self.busy {
            self.notice("A turn is still running. Press Esc to interrupt it first.");
            self.input.set(text);
            return None;
        }
        let sent = self.expand_pasted(&text);
        self.pasted.clear();
        Some(Action::Submit(sent))
    }

    /// Bring a prompt back (one a fork was made before) after what is
    /// typed, a blank line between, as OpenCode's `appendPrompt`; the
    /// cursor goes to the end, and it can be undone.
    pub fn restore_prompt(&mut self, text: &str) {
        let now = self.input.text();
        let joined = if now.is_empty() {
            text.to_string()
        } else {
            format!("{now}\n\n{text}")
        };
        self.input.replace_all(joined);
        self.edited();
    }

    /// A `!command` could not run: say so in a toast and bring the
    /// prompt back to fix, as OpenCode restores the composer.
    pub fn shell_failed(&mut self, command: &str, error: &str) {
        let mut t = super::toast::Toast::new(super::toast::Variant::Error, error);
        t.title = Some("Failed to run shell command".into());
        self.toast(t);
        if self.input.is_empty() {
            self.input.set(format!("!{command}"));
        }
    }

    /// What the prompt captures from the keymap and how it is labelled,
    /// as OpenCode's prompt traits: in shell mode (a `!command`) nothing
    /// and `SHELL`; otherwise Tab, and the list's keys while it shows.
    pub fn prompt_traits(&self) -> PromptTraits {
        prompt_traits(self.input.text().starts_with('!'), self.popup.is_some())
    }

    /// Show a toast (or queue it behind the one shown).
    pub fn toast(&mut self, t: super::toast::Toast) {
        self.toasts.show(t, Instant::now());
    }

    /// A toast about `session`: as it is for the shown session's family
    /// (itself, its parent and its subagents); for another session it is
    /// titled with that session's title, as OpenCode's plugin toasts are.
    pub fn toast_for(&mut self, session: &str, title: Option<String>, mut t: super::toast::Toast) {
        let family = session == self.header.session
            || self.parent.as_deref() == Some(session)
            || self.subagents().iter().any(|s| s.id == session);
        if !family {
            if let Some(title) = title {
                t.title = Some(match t.title.take() {
                    Some(what) => format!("{title} · {what}"),
                    None => title,
                });
            }
        }
        self.toast(t);
    }

    /// Bring the cards of Claude Code's `Agent` calls up to date with what
    /// its task table says of the background agents they started (D109),
    /// at `now` (ms since the epoch). A card keeps what it last showed
    /// once its process is gone.
    pub fn apply_tasks(&mut self, tasks: &[telchar_ai::claude_agent::tasks::Task], now: u64) {
        use telchar_ai::claude_agent::tasks::HOLDING_KINDS;
        self.cards_at = self.entries.len();
        for e in &mut self.entries {
            let Entry::Tool(t) = e else { continue };
            let Some(task) = tasks.iter().find(|k| {
                k.tool_use_id.as_deref() == Some(t.id.as_str())
                    && k.background
                    && k.parent.is_none()
                    && HOLDING_KINDS.contains(&k.kind.as_str())
            }) else {
                continue;
            };
            // When it really ended (kept across a rebuild of the
            // transcript); the time it was first seen ended only for a row
            // that doesn't say.
            let ended = match &t.bg {
                _ if task.running => None,
                _ if task.ended.is_some() => task.ended,
                Some(BgCard {
                    ended: Some(at), ..
                }) => Some(*at),
                _ => Some(now),
            };
            t.bg = Some(BgCard {
                description: task.description.clone(),
                running: task.running,
                status: task.status.clone(),
                summary: task.summary.clone(),
                why: task.why.clone(),
                tokens: task.tokens,
                started: task.started,
                ended,
            });
        }
    }

    /// The quit message, while its first press still counts (D109).
    pub fn quit_hint_shown(&self) -> Option<&str> {
        self.quit_gate
            .armed_at(self.clock.now())
            .then_some(self.quit_hint.as_deref())
            .flatten()
    }

    /// How long until the quit message goes, while it shows.
    pub fn quit_hint_left(&self) -> Option<std::time::Duration> {
        self.quit_hint.as_ref()?;
        self.quit_gate
            .left(self.clock.now())
            .map(std::time::Duration::from_millis)
    }

    /// Keep the panel's selection on its row when the lists under it
    /// changed (D109): the row highlighted is the one keys act on.
    pub fn resync_panel(&mut self) {
        let subs = self.subagents();
        let Some(Modal::Panel(p)) = self.slot.get_mut() else {
            return;
        };
        if p.tab != super::panel::Tab::Subagents {
            return;
        }
        let rows = super::panel::subagent_rows(&subs, p.active);
        let ids = super::panel::row_ids(super::panel::bg_rows(&self.agents, p.active), &rows);
        match p.sel_id.as_ref().map(|id| ids.iter().position(|x| x == id)) {
            Some(Some(i)) => p.sel = i,
            // It went: the highlight stays in bounds, but the row chosen
            // is still the one that went, so the next key acting on a row
            // does nothing rather than act on the one now there.
            Some(None) => p.sel = p.sel.min(ids.len().saturating_sub(1)),
            None => {
                super::panel::resync(&mut p.sel, &mut p.sel_id, &ids);
            }
        }
    }

    /// Whether the transcript changed since the cards last took the task
    /// table (a call was added, or the transcript rebuilt).
    pub fn cards_stale(&self) -> bool {
        self.entries.len() != self.cards_at
    }

    /// The session's subagents, from its transcript: those the session
    /// ran and, under each, the ones it ran.
    pub fn subagents(&self) -> Vec<super::panel::Subagent> {
        fn add(t: &Tool, parent: Option<&str>, out: &mut Vec<super::panel::Subagent>) {
            let Some(s) = &t.sub else { return };
            if out.iter().any(|o| o.id == s.session) {
                return;
            }
            out.push(super::panel::Subagent {
                id: s.session.clone(),
                parent: parent.map(str::to_string),
                agent: s.agent.clone(),
                title: s.title.clone(),
                running: s.status == SubStatus::Running && t.result.is_none(),
            });
            for n in &s.tools {
                add(n, Some(&s.session), out);
            }
        }
        let mut out = Vec::new();
        for e in &self.entries {
            if let Entry::Tool(t) = e {
                add(t, None, &mut out);
            }
        }
        out
    }

    /// Open the subagent and shell panel, or close it (OpenCode's
    /// `session.child.first`).
    pub fn toggle_panel(&mut self, tab: Option<super::panel::Tab>) {
        if matches!(self.slot.get(), Some(Modal::Panel(_))) && tab.is_none() {
            self.slot.close();
            return;
        }
        if self.slot.get().is_none() || matches!(self.slot.get(), Some(Modal::Panel(_))) {
            self.cover(Modal::Panel(super::panel::Panel {
                tab: tab.unwrap_or_default(),
                active: !self.panel_inactive,
                ..Default::default()
            }));
        }
    }

    fn panel_key(&mut self, k: &KeyEvent) -> Option<Action> {
        use super::panel::{subagent_rows, ShellView, Tab};
        let st = keymap::stroke(k);
        let km = self.keymap.clone();
        let hit = |id: &'static str| {
            st.as_ref()
                .is_some_and(|s| !km.lookup(&[id], std::slice::from_ref(s)).exact.is_empty())
        };
        let subs = self.subagents();
        let agents = self.agents.clone();
        let Some(Modal::Panel(p)) = self.slot.get_mut() else {
            return None;
        };
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        // A background agent's progress (D109): its stop, or back.
        if let Some(id) = p.detail.clone() {
            let Some(t) = agents.iter().find(|t| t.id == id) else {
                // It ended: back to the list.
                p.detail = None;
                return None;
            };
            if hit("composer.subagent.interrupt") {
                return Some(Action::StopAgent {
                    id: t.id.clone(),
                    description: t.description.clone(),
                });
            }
            if k.code == KeyCode::Esc || k.code == KeyCode::Left {
                p.detail = None;
            }
            return None;
        }
        match p.tab {
            Tab::Subagents => {
                let rows = subagent_rows(&subs, p.active);
                let bg = super::panel::bg_rows(&agents, p.active);
                let ids = super::panel::row_ids(bg, &rows);
                let total = ids.len();
                // The lists refresh under the selection: act on the row
                // chosen, found again by identity, or on none (D109).
                let still = super::panel::resync(&mut p.sel, &mut p.sel_id, &ids);
                if hit("composer.subagent.up") {
                    if p.sel == 0 {
                        self.slot.close();
                    } else {
                        p.sel -= 1;
                        p.sel_id = ids.get(p.sel).cloned();
                    }
                    return None;
                }
                if hit("composer.subagent.down") {
                    if total > 0 {
                        p.sel = (p.sel + 1) % total;
                        p.sel_id = ids.get(p.sel).cloned();
                    }
                    return None;
                }
                if ctrl && k.code == KeyCode::Char('a') {
                    p.active = !p.active;
                    p.sel = 0;
                    p.sel_id = None;
                    self.panel_inactive = !p.active;
                    return None;
                }
                let acts = hit("composer.subagent.select") || hit("composer.subagent.interrupt");
                if acts {
                    if !still {
                        // The chosen row went: nothing acts on another.
                        return None;
                    }
                    let select = hit("composer.subagent.select");
                    let chosen = p.sel_id.clone().unwrap_or_default();
                    // Claude Code's background agents come first (D109).
                    if let Some(task) = chosen.strip_prefix("bg:") {
                        let t = bg.iter().find(|t| t.id == task)?;
                        if select {
                            p.detail = Some(t.id.clone());
                            return None;
                        }
                        // Its own stop: the turn goes on.
                        return Some(Action::StopAgent {
                            id: t.id.clone(),
                            description: t.description.clone(),
                        });
                    }
                    let session = chosen.strip_prefix("sub:")?;
                    let (s, _) = rows.iter().find(|(s, _)| s.id == session)?;
                    if select {
                        let id = s.id.clone();
                        self.slot.close();
                        return Some(Action::Picked(Pick::Session, id));
                    }
                    // A subagent runs inside the turn: stopping it stops
                    // the turn.
                    return (s.running && self.busy).then_some(Action::Interrupt);
                }
            }
            Tab::Shell => {
                let n = self.shells.len();
                if hit("composer.shell.up") {
                    if p.sel == 0 {
                        self.slot.close();
                    } else {
                        p.sel -= 1;
                    }
                    return None;
                }
                if hit("composer.shell.down") {
                    if n > 0 {
                        p.sel = (p.sel + 1) % n;
                    }
                    return None;
                }
                if hit("composer.shell.select") {
                    let shell = self.shells.get(p.sel)?.clone();
                    let back = Some(p.clone());
                    let mut v = ShellView::new(&shell, back);
                    v.refresh();
                    self.cover(Modal::ShellOutput(Box::new(v)));
                    return None;
                }
                if hit("composer.shell.kill") {
                    return self
                        .shells
                        .get(p.sel)
                        .map(|s| Action::KillShell(s.id.clone()));
                }
            }
        }
        match k.code {
            KeyCode::Left | KeyCode::Right => {
                p.tab = match p.tab {
                    Tab::Subagents => Tab::Shell,
                    Tab::Shell => Tab::Subagents,
                };
                p.sel = 0;
                p.sel_id = None;
            }
            KeyCode::Esc => self.slot.close(),
            _ => {}
        }
        None
    }

    /// `text` with each paste chip still whole in it replaced by what was
    /// pasted (the first chip with a label by the first paste with it).
    pub fn expand_pasted(&self, text: &str) -> String {
        let mut out = text.to_string();
        let mut from = 0;
        for (label, pasted) in &self.pasted {
            if let Some(i) = out[from..].find(label.as_str()) {
                let at = from + i;
                out.replace_range(at..at + label.len(), pasted);
                from = at + pasted.len();
            }
        }
        out
    }

    /// Paste `text` into the prompt: a long paste (three lines or more,
    /// or over 150 characters) becomes a `[Pasted ~N lines]` chip, as
    /// OpenCode's paste summary, unless `tui.prompt.paste` is `full`.
    /// Pasting the same text again right after its chip expands it.
    fn paste_text(&mut self, raw: &str) {
        let text = strip_escapes(raw).replace("\r\n", "\n").replace('\r', "\n");
        let content = text.trim();
        let lines = content.matches('\n').count() + 1;
        if self.paste_full || (lines < 3 && content.chars().count() <= 150) {
            self.input.insert_str(&text);
            return;
        }
        let before = &self.input.text()[..self.input.cursor()];
        let again = self.pasted.iter().rev().find(|(label, p)| {
            p == content
                && (before.ends_with(label.as_str()) || before.ends_with(&format!("{label} ")))
        });
        if let Some((label, p)) = again.cloned() {
            let at = self.input.cursor();
            if before.ends_with(label.as_str()) {
                self.input.replace_before_cursor(at - label.len(), &p);
            } else {
                self.input
                    .replace_before_cursor(at - label.len() - 1, &format!("{p} "));
            }
            return;
        }
        let label = format!("[Pasted ~{lines} lines]");
        self.input.insert_str(&format!("{label} "));
        self.pasted.push((label, content.to_string()));
    }

    /// Answer the open ask with option `index` (the highlighted one when
    /// `None`), with the comment typed for it: the reply goes to whoever
    /// asked, the ask closes, and a one-line record stays in the
    /// transcript (D112).
    fn answer_ask(&mut self, chosen: Option<super::ask::Pick>) -> Option<Action> {
        use super::ask::Pick;
        let Some(Modal::Permission {
            req,
            reply,
            cursor,
            comment,
            comments,
            by,
            relayed,
            fits,
            step_limit,
            as_written,
            ..
        }) = self.slot.get_mut()
        else {
            return None;
        };
        let step_limit = *step_limit;
        let shape = super::ask::Shape {
            req,
            relayed: *relayed,
            peer: by.is_some(),
            as_written: *as_written,
        };
        let opts = if step_limit {
            super::ask::step_limit_opts(req)
        } else {
            shape.options_in(fits.get(), self.modes.offer())
        };
        let shown = |p: Pick| opts.iter().any(|o| o.pick == p);
        let pick = chosen.unwrap_or(*cursor);
        // Option 2 gone since (a resize): it's Yes once, never more.
        let pick = if shown(pick) { pick } else { Pick::Once };
        // A comment belongs to the option it was typed under, and only to
        // one that can send it.
        let said = comment
            .take()
            .filter(|_| pick == *cursor && comments.on(pick));
        let answer = super::ask::reply(pick, shape.session_only(), said.as_deref());
        let what = super::view::display_safe(shape.what());
        let record = if step_limit {
            super::ask::step_limit_record(&answer, req)
        } else {
            super::ask::record_pick(pick, &answer, &shape, &what)
        };
        // The mode the answer switches to (D113), set by Telchar's own
        // switch once the answer stands.
        // A plan's mode goes with its agent switch at the turn's end; an
        // edit ask's waits only until the answer is known to stand.
        match pick.mode() {
            Some(m) if shape.plan().is_some() => self.mode_next = Some(m),
            Some(m) => self.mode_pending = Some(m),
            None => {}
        }
        self.mode_answered = pick.mode().is_some();
        // A plan this session's own turn asked approved: the work goes on
        // in Build, where edits are approved one by one (D112). Only once
        // the answer stands: a phone's that came first, or Claude Code
        // withdrawing the prompt, takes it back (`plan_answered`).
        let own = shape.own_plan();
        if own && answer.allows() {
            self.agent_next = Some("build".into());
        }
        self.plan_answered = own;
        if let Some(r) = reply.take() {
            let _ = r.send(answer);
        }
        self.slot.close();
        self.tip_showing = false;
        self.notice(record);
        // The next waiting ask shows, whatever answered this one (a key,
        // a click).
        self.unhold();
        None
    }

    fn modal_key(&mut self, k: KeyEvent, ctrl: bool) -> Option<Action> {
        if ctrl && k.code == KeyCode::Char('c') {
            // Ctrl+C clears a picker's filter before it closes the picker.
            if let Some(Modal::Picker(p)) = self.slot.get_mut() {
                if !p.filter.is_empty() {
                    p.filter.clear();
                    p.refilter();
                    return self.preview(None);
                }
                let kind = p.kind;
                self.slot.close();
                return Some(Action::Cancelled(kind));
            }
            // A form clears its answer editor first.
            if let Some(Modal::Question { form, .. }) = self.slot.get_mut() {
                let km = self.keymap.clone();
                if form.key(&k, &km) != super::form::Outcome::Cancel {
                    return None;
                }
                self.dismiss_form();
                return self.busy.then_some(Action::Interrupt);
            }
            let was_prompt = self.prompting();
            self.cancel_open();
            return if self.busy && was_prompt {
                Some(Action::Interrupt)
            } else {
                None
            };
        }
        let st = keymap::stroke(&k);
        let km = self.keymap.clone();
        let hits = |ids: &[&'static str]| -> Vec<&'static str> {
            st.as_ref()
                .map(|s| km.lookup(ids, std::slice::from_ref(s)).exact)
                .unwrap_or_default()
        };
        let typed = match k.code {
            KeyCode::Char(c) if !ctrl && !k.modifiers.contains(KeyModifiers::ALT) => Some(c),
            _ => None,
        };
        match self.slot.get_mut().unwrap() {
            Modal::Permission {
                req,
                cursor,
                comment,
                comments,
                by,
                relayed,
                fits,
                countdown,
                step_limit,
                as_written,
                ..
            } => {
                use super::ask::Pick;
                // An arrow key stops a paused auto mode's countdown (D113):
                // the ask waits for the answer.
                if matches!(
                    k.code,
                    KeyCode::Up | KeyCode::Down | KeyCode::Left | KeyCode::Right
                ) {
                    if let Some(c) = countdown {
                        c.stop();
                    }
                }
                let shape = super::ask::Shape {
                    req,
                    relayed: *relayed,
                    peer: by.is_some(),
                    as_written: *as_written,
                };
                let opts = if *step_limit {
                    super::ask::step_limit_opts(req)
                } else {
                    shape.options_in(fits.get(), self.modes.offer())
                };
                let last = opts.len() - 1;
                let picks: Vec<Pick> = opts.iter().map(|o| o.pick).collect();
                // Where the highlight is: option 2 gone since (a resize)
                // puts it on Yes, never on something else.
                let at = picks.iter().position(|p| p == cursor).unwrap_or(0);
                *cursor = picks[at];
                // Typing a comment (Tab): keys type, Enter sends the
                // highlighted answer with it, Tab or Esc closes it.
                if let Some(text) = comment {
                    let amend = hits(scope::PERMISSION).contains(&"permission.amend");
                    match k.code {
                        KeyCode::Enter => return self.answer_ask(None),
                        KeyCode::Esc => *comment = None,
                        _ if amend => *comment = None,
                        KeyCode::Backspace => {
                            text.pop();
                        }
                        _ => {
                            if let Some(c) = typed {
                                super::ask::add_to_comment(text, c.encode_utf8(&mut [0; 4]));
                            }
                        }
                    }
                    return None;
                }
                let has = |pick: Pick| picks.contains(&pick);
                match hits(scope::PERMISSION).first().copied() {
                    // The letters answer only where someone bound them
                    // again (D112).
                    Some("permission.allow.once") => return self.answer_ask(Some(Pick::Once)),
                    Some("permission.allow.always") => {
                        return match has(Pick::Remember) {
                            true => self.answer_ask(Some(Pick::Remember)),
                            false => None,
                        };
                    }
                    Some("permission.reject") => return self.answer_ask(Some(Pick::No)),
                    // An edit ask's "allow all edits during this session"
                    // (D113): Shift+Tab, as Claude Code's file prompts.
                    Some("permission.edits_session") => {
                        return match shape.edit_ask() && has(Pick::AcceptEdits) {
                            true => self.answer_ask(Some(Pick::AcceptEdits)),
                            false => None,
                        };
                    }
                    // A comment, where the highlighted option can send one.
                    Some("permission.amend") => {
                        if comments.on(*cursor) {
                            *comment = Some(String::new());
                        }
                        return None;
                    }
                    _ => {}
                }
                match k.code {
                    KeyCode::Up => *cursor = picks[at.saturating_sub(1)],
                    KeyCode::Down => *cursor = picks[(at + 1).min(last)],
                    KeyCode::Enter => return self.answer_ask(None),
                    // The step limit ask (D120): Esc stops the turn, as an
                    // abort does, with no summary step.
                    KeyCode::Esc if *step_limit => return Some(Action::Interrupt),
                    KeyCode::Esc => return self.answer_ask(Some(Pick::No)),
                    // A number picks; one past the last moves to No. Not
                    // with Ctrl or Alt, as typing goes.
                    KeyCode::Char(c @ '1'..='9') if typed.is_some() => {
                        let n = c as usize - '1' as usize;
                        if n <= last {
                            return self.answer_ask(Some(picks[n]));
                        }
                        *cursor = Pick::No;
                    }
                    // The transcript, the ask's body with it, still scrolls.
                    _ => {
                        let scroll = hits(scope::TRANSCRIPT).into_iter().find(|id| {
                            matches!(
                                *id,
                                "session.page.up"
                                    | "session.page.down"
                                    | "session.half.page.up"
                                    | "session.half.page.down"
                                    | "session.line.up"
                                    | "session.line.down"
                                    | "session.first"
                                    | "session.last"
                            )
                        });
                        if let Some(id) = scroll {
                            return self.run(id, false).flatten();
                        }
                        // Anything else, a letter included, does nothing:
                        // a word typed at the wrong moment answers nothing.
                    }
                }
            }
            Modal::Question { form, reply, .. } => {
                use super::form::Outcome;
                match form.key(&k, &km) {
                    Outcome::Nothing => {}
                    Outcome::Reply(a) => {
                        if let Some(r) = reply.take() {
                            r.send(Some(a));
                        }
                        self.close_form();
                    }
                    Outcome::Cancel => self.dismiss_form(),
                    Outcome::Copy(url) => {
                        self.clipboard = Some(url);
                        self.toast(super::toast::Toast::new(
                            super::toast::Variant::Info,
                            "Copied URL to clipboard",
                        ));
                    }
                    Outcome::Open(url) => return Some(Action::OpenUrl(url)),
                }
            }
            Modal::Picker(p) => {
                let before = p.selected().map(|i| i.id.clone());
                let last = p.shown.len().saturating_sub(1);
                match hits(scope::PICKER).first().copied() {
                    Some("model.dialog.favorite") if p.kind == Pick::Model => {
                        return p.selected().map(|i| Action::Favorite(i.id.clone()));
                    }
                    Some("model.dialog.favorite") => {}
                    Some("dialog.select.prev") => p.sel = p.sel.saturating_sub(1),
                    Some("dialog.select.next") => p.sel = (p.sel + 1).min(last),
                    Some("dialog.select.page_up") => p.sel = p.sel.saturating_sub(10),
                    Some("dialog.select.page_down") => p.sel = (p.sel + 10).min(last),
                    Some("dialog.select.home") => p.sel = 0,
                    Some("dialog.select.end") => p.sel = last,
                    Some(_) if p.kind == Pick::Command => {
                        let id = p.selected().map(|i| i.id.clone())?;
                        self.slot.close();
                        return self.palette_run(&id);
                    }
                    Some(_) => {
                        let picked = p.selected().map(|i| (p.kind, i.id.clone()));
                        if picked.is_some() {
                            self.slot.close();
                        }
                        return picked.map(|(k, id)| Action::Picked(k, id));
                    }
                    None => match k.code {
                        KeyCode::Esc => {
                            let kind = p.kind;
                            self.slot.close();
                            return Some(Action::Cancelled(kind));
                        }
                        KeyCode::Backspace if p.filterable => {
                            p.filter.pop();
                            p.refilter();
                        }
                        _ => {
                            if let Some(c) = typed.filter(|_| p.filterable) {
                                p.filter.push(c);
                                p.refilter();
                            }
                        }
                    },
                }
                return self.preview(before);
            }
            Modal::Panel(_) => return self.panel_key(&k),
            Modal::Port(v) => {
                use super::port_view::Outcome;
                match v.key(&k) {
                    Outcome::Nothing => {}
                    Outcome::Close => self.slot.close(),
                    out => return Some(Action::Port(out)),
                }
            }
            Modal::Export(v) => {
                use super::export_view::Outcome;
                match v.key(&k) {
                    Outcome::Nothing => {}
                    Outcome::Close => self.slot.close(),
                    Outcome::CopyPath(path) => self.clipboard = Some(path.display().to_string()),
                    out => return Some(Action::Export(out)),
                }
            }
            Modal::Mcp(v) => {
                use super::mcp_view::Outcome;
                match v.key(&k, &km) {
                    Outcome::Nothing => {}
                    Outcome::Close => self.slot.close(),
                    Outcome::SignIn(name) => return Some(Action::McpSignIn(name)),
                    Outcome::Investigate(prompt) => {
                        self.slot.close();
                        return Some(Action::Investigate(prompt));
                    }
                }
            }
            Modal::Login(v) => {
                use super::login_view::Outcome;
                match v.key(&k, &km) {
                    Outcome::Nothing => {}
                    Outcome::Close => self.slot.close(),
                    out => return Some(Action::Login(out)),
                }
            }
            Modal::ShellOutput(v) => {
                match (hits(&["dialog.select.page_up"]).is_empty(), k.code, typed) {
                    (_, KeyCode::Up, _) => v.scroll(-1),
                    (_, KeyCode::Down, _) => v.scroll(1),
                    (_, KeyCode::PageUp, _) => {
                        v.scroll(-(v.shape.get().1.max(1) as isize));
                    }
                    (_, KeyCode::PageDown, _) => v.scroll(v.shape.get().1.max(1) as isize),
                    (_, KeyCode::Home, _) => v.top = Some(0),
                    (_, KeyCode::End, _) => v.top = None,
                    (_, _, Some('c')) => {
                        v.copied = Some("command");
                        self.clipboard = Some(v.command.clone());
                    }
                    (_, _, Some('o')) if !v.text.is_empty() => {
                        v.copied = Some("output");
                        self.clipboard = Some(v.text.clone());
                    }
                    (_, KeyCode::Esc, _) => {
                        let back = v.back.take();
                        self.slot.close();
                        if let Some(b) = back {
                            self.cover(Modal::Panel(b));
                        }
                    }
                    _ => {}
                }
            }
            // An item of the session's bucket (D106): scrolled with the
            // arrows and pages, `o` opens HTML, SVG and Mermaid from a file.
            Modal::Artifact(v) => match (k.code, typed) {
                (KeyCode::Up, _) => v.scroll(-1),
                (KeyCode::Down, _) => v.scroll(1),
                (KeyCode::PageUp, _) => v.scroll(-(v.shape.get().1.max(1) as isize)),
                (KeyCode::PageDown, _) | (_, Some(' ')) => {
                    v.scroll(v.shape.get().1.max(1) as isize)
                }
                (KeyCode::Home, _) => v.top = 0,
                (KeyCode::End, _) => v.end(),
                (_, Some('o')) if v.openable => {
                    v.status = Some("Opening it in the browser…".into());
                    return Some(Action::OpenArtifact(v.record.id.clone()));
                }
                (KeyCode::Esc | KeyCode::Enter, _) | (_, Some('q')) => self.slot.close(),
                _ => {}
            },
            // The swap goes on when its view closes.
            Modal::Swap(_) => {
                if matches!(k.code, KeyCode::Esc | KeyCode::Enter) {
                    self.slot.close();
                }
            }
            Modal::Help(scroll) | Modal::DiffHelp(scroll) => match k.code {
                KeyCode::Up => *scroll = scroll.saturating_sub(1),
                KeyCode::Down => *scroll += 1,
                KeyCode::PageUp => *scroll = scroll.saturating_sub(10),
                KeyCode::PageDown => *scroll += 10,
                _ => self.slot.close(),
            },
        }
        None
    }

    /// What the open menu's key or answer asks for.
    fn browsed(&mut self, out: super::browser::Outcome) -> Option<Action> {
        use super::browser::Outcome;
        match out {
            Outcome::Nothing => None,
            Outcome::Close => {
                self.close_browser();
                None
            }
            Outcome::Open(t) => {
                self.close_browser();
                Some(Action::Open(t))
            }
            Outcome::Move { session, dir } => {
                self.close_browser();
                Some(Action::MoveSession { session, dir })
            }
            Outcome::Failed(title, message) => {
                let mut t = super::toast::Toast::new(super::toast::Variant::Error, message);
                t.title = Some(title);
                self.toast(t);
                None
            }
        }
    }

    /// Close the open menu, keeping its list for the next time.
    fn close_browser(&mut self) {
        if let Some(b) = self.browser.take() {
            self.browser_known = b.known();
        }
    }

    /// An answer for the open menu (dropped when it closed).
    pub fn browse_answer(&mut self, r: super::browser::Response) -> Option<Action> {
        let b = self.browser.as_mut()?;
        let out = b.answer(r);
        self.browsed(out)
    }

    /// What the open menu needs loaded.
    pub fn take_browse_requests(&mut self) -> Vec<super::browser::Request> {
        self.browser
            .as_mut()
            .map(|b| b.take_requests())
            .unwrap_or_default()
    }

    /// The theme picker previews the theme it is on, when that changed.
    fn preview(&self, before: Option<String>) -> Option<Action> {
        let Some(Modal::Picker(p)) = self.slot.get() else {
            return None;
        };
        let now = p.selected().map(|i| i.id.clone());
        (p.kind == Pick::Theme && now != before)
            .then(|| now.map(|id| Action::Preview(Pick::Theme, id)))
            .flatten()
    }
}

/// The diff viewer's side of the app: opening and closing it, its keys,
/// its pickers and the answers to its loads.
impl App {
    /// Whether keys go to the diff viewer: it is open full screen, or
    /// docked and focused.
    pub fn diff_focused(&self) -> bool {
        self.diff
            .as_ref()
            .is_some_and(|v| v.focused || !v.now().docked)
    }

    /// `/diff`: open the viewer on `dir`'s changes (focused), or close it
    /// when it is open.
    pub fn toggle_diff(&mut self, dir: std::path::PathBuf) {
        if self.diff.take().is_some() {
            return;
        }
        let branch = super::diff_source::current_branch(&dir);
        let source = self
            .diff_memory
            .source
            .or(self.diff_source)
            .unwrap_or(super::diff_source::Source::Branch);
        let mut v = super::diff_view::Viewer::new(dir, branch.as_deref(), source, self.diff_prefs);
        v.reload(&self.diff_memory);
        self.diff = Some(v);
    }

    /// The loads the viewer asked for, for the runner to start.
    pub fn take_diff_requests(&mut self) -> Vec<super::diff_view::Request> {
        self.diff
            .as_mut()
            .map(|v| std::mem::take(&mut v.requests))
            .unwrap_or_default()
    }

    /// A load finished.
    pub fn diff_answer(&mut self, r: super::diff_view::Response) {
        let Some(v) = self.diff.as_mut() else { return };
        let Some(branches) = v.answer(r) else { return };
        let Some(Modal::Picker(p)) = self.slot.get_mut() else {
            return;
        };
        if p.kind != Pick::DiffBase {
            return;
        }
        let current = v
            .source_base(&self.diff_memory)
            .map(|b| short_ref(&b.reference).to_string());
        match branches {
            Ok(list) => {
                p.empty = Some("No branches found".into());
                p.items = list
                    .into_iter()
                    .map(|b| PickItem {
                        current: current.as_deref() == Some(b.as_str()),
                        label: b.clone(),
                        detail: String::new(),
                        id: b,
                    })
                    .collect();
                p.refilter();
                p.sel = p
                    .shown
                    .iter()
                    .position(|&i| p.items[i].current)
                    .unwrap_or(0);
            }
            Err(_) => {
                p.empty = Some("Could not load branches. Reopen the picker to try again.".into());
            }
        }
    }

    /// The session finished a turn: the last-turn source shows the new one.
    pub fn diff_turn_done(&mut self) {
        if let Some(v) = self.diff.as_mut() {
            if v.source == super::diff_source::Source::Turn {
                v.reload(&self.diff_memory);
            }
        }
    }

    /// The source chooser: the sources, then the base.
    fn open_diff_source(&mut self) {
        let Some(v) = self.diff.as_ref() else { return };
        let mut items: Vec<PickItem> = super::diff_source::Source::ALL
            .iter()
            .map(|s| PickItem {
                id: s.key().into(),
                label: format!("{:<11}", s.label()),
                detail: s.description().into(),
                current: *s == v.source,
            })
            .collect();
        items.push(PickItem {
            id: "base".into(),
            label: format!("{:<11}", "Base"),
            detail: v
                .source_base(&self.diff_memory)
                .map_or("Choose…".into(), |b| b.name),
            current: false,
        });
        let mut p = Picker::new(Pick::DiffSource, "Diff source", items);
        p.filterable = false;
        // Over a waiting prompt, which shows again once the picker closes.
        self.cover(Modal::Picker(p));
    }

    /// A choice in one of the viewer's pickers.
    pub fn diff_picked(&mut self, kind: Pick, id: &str) {
        let Some(v) = self.diff.as_mut() else { return };
        match kind {
            Pick::DiffSource if id == "base" => {
                v.load_branches();
                let mut p = Picker::new(Pick::DiffBase, "Base branch", vec![]);
                p.empty = Some("Loading branches…".into());
                p.footer = Some("Remembered until the TUI exits".into());
                self.cover(Modal::Picker(p));
            }
            Pick::DiffSource => {
                if let Some(s) = super::diff_source::Source::parse(id) {
                    v.switch_source(s, &mut self.diff_memory);
                }
            }
            Pick::DiffBase => v.choose_base(id, &mut self.diff_memory),
            _ => {}
        }
    }

    /// A key for the diff viewer: its commands (`diff.*`), the pane focus
    /// keys, and `app.exit`, which closes it. Other keys do nothing.
    fn diff_key(&mut self, k: KeyEvent) -> Option<Action> {
        let stroke = keymap::stroke(&k)?;
        if self
            .pending_at
            .is_some_and(|at| at.elapsed() > self.keymap.timeout)
        {
            self.pending.clear();
        }
        self.pending_at = None;
        let mut seq = std::mem::take(&mut self.pending);
        let continued = !seq.is_empty();
        seq.push(stroke);
        let found = self.keymap.lookup(scope::DIFF, &seq);
        if found.exact.is_empty() && found.prefix {
            self.pending = seq;
            self.pending_at = Some(Instant::now());
            return None;
        }
        let Some(id) = found.exact.first().copied() else {
            if continued && !self.keymap.after_leader(&seq) {
                return self.diff_key(k);
            }
            return None;
        };
        let v = self.diff.as_mut()?;
        let (out, prefs) = v.command(id);
        if prefs {
            self.diff_prefs = v.prefs();
            self.diff_prefs_changed = true;
        }
        match out {
            super::diff_view::Outcome::Close => self.diff = None,
            super::diff_view::Outcome::Source => self.open_diff_source(),
            super::diff_view::Outcome::Help => self.cover(Modal::DiffHelp(0)),
            super::diff_view::Outcome::FocusPrompt | super::diff_view::Outcome::None => {}
        }
        None
    }
}

/// A branch ref as the base picker lists it.
pub fn short_ref(r: &str) -> &str {
    r.strip_prefix("refs/heads/")
        .or_else(|| r.strip_prefix("refs/remotes/"))
        .unwrap_or(r)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::crossterm::event::{KeyEventKind, KeyEventState};

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent {
            code,
            modifiers: KeyModifiers::NONE,
            kind: KeyEventKind::Press,
            state: KeyEventState::NONE,
        }
    }
    fn with(code: KeyCode, modifiers: KeyModifiers) -> KeyEvent {
        KeyEvent {
            modifiers,
            ..key(code)
        }
    }
    fn ctrl(c: char) -> KeyEvent {
        with(KeyCode::Char(c), KeyModifiers::CONTROL)
    }
    fn typ(app: &mut App, s: &str) {
        for c in s.chars() {
            app.on_key(key(KeyCode::Char(c)));
        }
    }

    // session.export (<leader>x) opens the export dialog through /export;
    // with it open, keys drive the dialog only, and Copy asks the runner.
    #[test]
    fn the_export_binding_opens_the_dialog_and_its_keys_stay_in_it() {
        let mut a = App::new();
        assert_eq!(
            a.run("session.export", true),
            Some(Some(Action::Slash {
                name: "export".into(),
                args: String::new()
            }))
        );
        assert_eq!(super::super::builtin("export", ""), Some("export"));
        assert_eq!(super::super::builtin("EXPORT", ""), Some("export"));
        assert_eq!(super::super::builtin("export", "x"), None);
        assert!(BUILTIN_COMMANDS.iter().any(|(n, _)| *n == "export"));
        a.set_modal(Some(Modal::Export(Box::new(
            super::super::export_view::ExportView::new("ses_1", std::path::Path::new("/w"), false),
        ))));
        typ(&mut a, "abc");
        assert!(
            a.input.is_empty(),
            "typing goes to the dialog, not the prompt"
        );
        for _ in 0..4 {
            a.on_key(key(KeyCode::Tab));
        }
        let Some(Action::Export(super::super::export_view::Outcome::Copy(o))) =
            a.on_key(key(KeyCode::Enter))
        else {
            panic!("copy asks the runner")
        };
        assert!(!o.json && !o.thinking && o.tools);
        // A paste into the file name drops control characters and lines
        // after the first.
        if let Some(Modal::Export(v)) = a.modal_mut() {
            v.stage = super::super::export_view::Stage::Path(String::new());
        }
        a.on_paste("na\u{1b}me.md\nsecond line");
        let Some(Modal::Export(v)) = a.modal().as_ref() else {
            panic!()
        };
        assert_eq!(
            v.stage,
            super::super::export_view::Stage::Path("name.md".into())
        );
        a.on_key(key(KeyCode::Esc));
        a.on_key(key(KeyCode::Esc));
        assert!(a.modal().is_none());
    }

    #[test]
    fn typing_and_submitting() {
        let mut a = App::new();
        typ(&mut a, "hello");
        assert_eq!(
            a.on_key(key(KeyCode::Enter)),
            Some(Action::Submit("hello".into()))
        );
        assert!(a.input.is_empty());
        assert_eq!(
            a.on_key(key(KeyCode::Enter)),
            None,
            "empty input does nothing"
        );
    }

    #[test]
    fn newlines_and_editing() {
        let mut a = App::new();
        typ(&mut a, "ab");
        a.on_key(ctrl('j'));
        typ(&mut a, "c");
        a.on_key(key(KeyCode::Backspace));
        assert_eq!(a.input.text(), "ab\n");
        // Ctrl+U deletes to the start of the line (OpenCode's
        // `input.delete.to.line.start`), then the line break before it.
        a.on_key(ctrl('u'));
        assert_eq!(a.input.text(), "ab");
        a.on_key(ctrl('u'));
        assert!(a.input.is_empty());
    }

    #[test]
    fn editing_in_the_middle() {
        let mut a = App::new();
        typ(&mut a, "fix the bug");
        a.on_key(with(KeyCode::Left, KeyModifiers::ALT));
        a.on_key(with(KeyCode::Left, KeyModifiers::CONTROL));
        typ(&mut a, "nasty ");
        assert_eq!(a.input.text(), "fix nasty the bug");
        a.on_key(ctrl('a'));
        a.on_key(key(KeyCode::Delete));
        typ(&mut a, "F");
        a.on_key(ctrl('e'));
        a.on_key(ctrl('w'));
        assert_eq!(a.input.text(), "Fix nasty the ");
        a.on_key(ctrl('a'));
        a.on_key(with(KeyCode::Enter, KeyModifiers::SHIFT));
        assert_eq!(a.input.text(), "\nFix nasty the ");
    }

    #[test]
    fn up_moves_within_text_before_history() {
        let mut a = App::new();
        typ(&mut a, "old");
        a.on_key(key(KeyCode::Enter));
        typ(&mut a, "line1");
        a.on_key(ctrl('j'));
        typ(&mut a, "l2");
        a.on_key(key(KeyCode::Up));
        assert_eq!(a.input.cursor(), 2, "moved up within the text");
        assert_eq!(a.input.text(), "line1\nl2");
        a.on_key(key(KeyCode::Up));
        assert_eq!(a.input.text(), "old", "then history");
    }

    #[test]
    fn slash_commands() {
        let mut a = App::new();
        typ(&mut a, "/review HEAD~1");
        assert_eq!(
            a.on_key(key(KeyCode::Enter)),
            Some(Action::Slash {
                name: "review".into(),
                args: "HEAD~1".into()
            })
        );
    }

    #[test]
    fn leader_b_moves_running_commands_to_the_background() {
        let mut a = App::new();
        a.busy = true;
        a.on_key(ctrl('x'));
        assert_eq!(a.on_key(key(KeyCode::Char('b'))), Some(Action::Background));
        assert!(a.pending().is_empty());
    }

    #[test]
    fn slash_autocomplete() {
        let mut a = App::new();
        a.set_commands(&[("review".into(), "review changes".into())]);
        typ(&mut a, "/ses");
        let p = a.popup.as_ref().expect("popup opens");
        assert_eq!(p.items[0].label, "sessions");
        assert_eq!(
            a.on_key(key(KeyCode::Enter)),
            Some(Action::Slash {
                name: "sessions".into(),
                args: String::new()
            }),
            "Enter runs the highlighted command"
        );
        typ(&mut a, "/revi");
        a.on_key(key(KeyCode::Tab));
        assert_eq!(a.input.text(), "/review ", "Tab completes for arguments");
        assert!(a.popup.is_none());
        a.on_key(ctrl('u'));
        typ(&mut a, "/zzzz");
        assert!(a.popup.is_none(), "no match, no popup");
    }

    #[test]
    fn an_exact_command_stays_offered_until_enter_or_esc() {
        let mut a = App::new();
        typ(&mut a, "/provider");
        let p = a.popup.as_ref().expect("still shown");
        assert_eq!(p.items[p.sel].label, "provider");
        assert_eq!(
            a.on_key(key(KeyCode::Enter)),
            Some(Action::Slash {
                name: "provider".into(),
                args: String::new()
            }),
            "Enter runs it"
        );
        assert!(a.popup.is_none());
        // Esc closes it and leaves the text; it stays closed for that text.
        typ(&mut a, "/provider");
        assert!(a.popup.is_some());
        a.on_key(key(KeyCode::Esc));
        assert!(a.popup.is_none());
        assert_eq!(a.input.text(), "/provider");
        // Enter then runs what's typed, as without a popup.
        assert_eq!(
            a.on_key(key(KeyCode::Enter)),
            Some(Action::Slash {
                name: "provider".into(),
                args: String::new()
            })
        );
        // Tab on it completes for arguments.
        typ(&mut a, "/provider");
        a.on_key(key(KeyCode::Tab));
        assert_eq!(a.input.text(), "/provider ");
        assert!(a.popup.is_none(), "a space: arguments, no popup");
        // A command that is also the start of others: it first, selected,
        // and Enter runs it rather than a longer one.
        a.on_key(ctrl('u'));
        a.set_commands(&[("provider-extra".into(), "a longer one".into())]);
        typ(&mut a, "/provider");
        let p = a.popup.as_ref().unwrap();
        assert_eq!(p.sel, 0);
        assert_eq!(p.items[0].label, "provider");
        assert!(p.items.iter().any(|i| i.label == "provider-extra"));
        assert_eq!(
            a.on_key(key(KeyCode::Enter)),
            Some(Action::Slash {
                name: "provider".into(),
                args: String::new()
            })
        );
        // Regression (review): arguments after the cursor were dropped
        // when Enter ran the exact match the popup offered.
        a.on_key(ctrl('u'));
        typ(&mut a, "/provider abc");
        for _ in 0..4 {
            a.on_key(key(KeyCode::Left));
        }
        assert!(a.popup.is_some(), "the exact match is offered");
        assert_eq!(
            a.on_key(key(KeyCode::Enter)),
            Some(Action::Slash {
                name: "provider".into(),
                args: "abc".into()
            })
        );
        // A partly typed command with arguments still completes to the
        // chosen one, as before.
        typ(&mut a, "/provid abc");
        for _ in 0..4 {
            a.on_key(key(KeyCode::Left));
        }
        assert_eq!(
            a.on_key(key(KeyCode::Enter)),
            Some(Action::Slash {
                name: "provider".into(),
                args: String::new()
            })
        );
    }

    #[test]
    fn popup_navigation_and_dismissal() {
        let mut a = App::new();
        typ(&mut a, "/");
        let n = a.popup.as_ref().unwrap().items.len();
        assert!(n > 3);
        a.on_key(key(KeyCode::Down));
        a.on_key(key(KeyCode::Down));
        assert_eq!(a.popup.as_ref().unwrap().sel, 2);
        a.on_key(key(KeyCode::Up));
        a.on_key(key(KeyCode::Up));
        a.on_key(key(KeyCode::Up));
        assert_eq!(a.popup.as_ref().unwrap().sel, n - 1, "wraps around");
        a.on_key(key(KeyCode::Esc));
        assert!(a.popup.is_none());
        assert_eq!(a.input.text(), "/", "Esc only closes the popup");
        typ(&mut a, "n");
        assert!(a.popup.is_some(), "typing reopens it");
    }

    #[test]
    fn file_mentions_complete() {
        let mut a = App::new();
        a.files = vec!["src/".into(), "src/main.rs".into(), "README.md".into()];
        typ(&mut a, "look at @mai");
        assert_eq!(a.popup.as_ref().unwrap().items[0].label, "src/main.rs");
        a.on_key(key(KeyCode::Enter));
        assert_eq!(a.input.text(), "look at @src/main.rs ");
        typ(&mut a, "and @sr");
        a.on_key(key(KeyCode::Tab));
        assert_eq!(
            a.input.text(),
            "look at @src/main.rs and @src/",
            "directories stay open"
        );
        assert!(a.popup.is_some());
    }

    #[test]
    fn tab_cycles_agents_and_leader_keys() {
        let mut a = App::new();
        assert_eq!(a.on_key(key(KeyCode::Tab)), Some(Action::CycleAgent(1)));
        // Shift+Tab cycles the permission modes now (D113).
        assert_eq!(a.on_key(key(KeyCode::BackTab)), Some(Action::CycleMode));
        assert_eq!(a.on_key(ctrl('x')), None);
        assert_eq!(
            a.on_key(key(KeyCode::Char('m'))),
            Some(Action::Slash {
                name: "model".into(),
                args: String::new()
            })
        );
        typ(&mut a, "m");
        assert_eq!(a.input.text(), "m", "the leader is used once");
    }

    #[test]
    fn history() {
        let mut a = App::new();
        for m in ["one", "two"] {
            typ(&mut a, m);
            a.on_key(key(KeyCode::Enter));
        }
        a.on_key(key(KeyCode::Up));
        assert_eq!(a.input.text(), "two");
        a.on_key(key(KeyCode::Up));
        assert_eq!(a.input.text(), "one");
        a.on_key(key(KeyCode::Down));
        assert_eq!(a.input.text(), "two");
        a.on_key(key(KeyCode::Down));
        assert_eq!(a.input.text(), "");
    }

    #[test]
    fn busy_keys() {
        let mut a = App::new();
        a.busy = true;
        assert_eq!(a.on_key(key(KeyCode::Esc)), Some(Action::Interrupt));
        assert_eq!(a.on_key(ctrl('c')), Some(Action::Interrupt));
        typ(&mut a, "more");
        assert_eq!(
            a.on_key(key(KeyCode::Enter)),
            None,
            "no new turn while one runs"
        );
        assert_eq!(a.input.text(), "more", "the text is kept");
    }

    #[test]
    fn quitting() {
        let mut a = App::new();
        typ(&mut a, "x");
        assert_eq!(a.on_key(ctrl('c')), None, "first Ctrl+C clears the input");
        // On the empty prompt it takes two presses (D109).
        assert_eq!(a.on_key(ctrl('c')), Some(Action::QuitArmed));
        assert!(!a.quit);
        assert_eq!(a.on_key(ctrl('c')), Some(Action::Quit));
        assert!(a.quit);
    }

    fn start(id: &str, name: &str, detail: &str) -> Ev {
        Ev::ToolStart {
            id: id.into(),
            name: name.into(),
            detail: detail.into(),
            diff: None,
        }
    }

    #[test]
    fn a_tool_call_shows_while_it_streams() {
        let mut a = App::new();
        let input = |id: &str| Ev::ToolInput {
            id: id.into(),
            name: "glob".into(),
        };
        let end = |id: &str, call: Option<&str>| Ev::ToolInputEnd {
            id: id.into(),
            call: call.map(Into::into),
        };
        let rows = |a: &App| -> Vec<(String, bool, bool)> {
            a.entries
                .iter()
                .filter_map(|e| match e {
                    Entry::Tool(t) => Some((t.id.clone(), t.forming, t.result.is_some())),
                    _ => None,
                })
                .collect()
        };
        a.on_event(input("call_a"));
        assert_eq!(rows(&a), [("call_a".into(), true, false)]);
        // The call the input formed carries a signature after its id.
        a.on_event(end("call_a", Some("call_a~SIG")));
        a.on_event(input("call_b"));
        a.on_event(end("call_b", None));
        a.on_event(input("call_c"));
        a.on_event(end("call_c", Some("call_c")));
        assert_eq!(
            rows(&a),
            [
                ("call_a~SIG".into(), true, false),
                ("call_c".into(), true, false)
            ],
            "a dropped call's row goes"
        );
        // The row becomes the running call, then its result.
        a.on_event(start("call_a~SIG", "glob", "*.rs"));
        a.on_event(Ev::ToolEnd {
            id: "call_a~SIG".into(),
            name: "glob".into(),
            output: "a.rs".into(),
            error: false,
        });
        let Some(Entry::Tool(t)) = a.entries.first() else {
            panic!("{:?}", a.entries)
        };
        assert_eq!((t.detail.as_str(), t.forming), ("*.rs", false));
        assert_eq!(rows(&a)[0], ("call_a~SIG".into(), false, true));
        // A formed call the turn never ran goes when the turn ends.
        a.drop_forming();
        assert_eq!(rows(&a), [("call_a~SIG".into(), false, true)]);
    }

    #[test]
    fn streaming_events_build_the_transcript() {
        let mut a = App::new();
        a.on_event(Ev::Text("Hel".into()));
        a.on_event(Ev::Text("lo".into()));
        a.on_event(start("c1", "read", "a.rs"));
        a.on_event(Ev::ToolEnd {
            id: "c1".into(),
            name: "read".into(),
            output: "\nRead file a.rs, lines 1-3\n1: x".into(),
            error: false,
        });
        a.on_event(Ev::Text("Done".into()));
        assert_eq!(
            a.entries,
            vec![
                Entry::Assistant("Hello".into()),
                Entry::Tool(Tool {
                    id: "c1".into(),
                    name: "read".into(),
                    detail: "a.rs".into(),
                    result: Some(("Read file a.rs, lines 1-3".into(), false)),
                    output: "\nRead file a.rs, lines 1-3\n1: x".into(),
                    ..Default::default()
                }),
                Entry::Assistant("Done".into()),
            ]
        );
    }

    #[test]
    fn a_notice_mid_reply_goes_after_the_whole_reply() {
        // #293: a notice comes from another thread than the stream; the
        // reply stays one entry and the notice is drawn after it.
        let mut a = App::new();
        a.on_event(Ev::Reasoning("Th".into()));
        a.notice("one");
        a.on_event(Ev::Reasoning("ink".into()));
        a.on_event(Ev::Text("COPPER-OTT".into()));
        a.notice("two");
        a.on_event(Ev::Notice("three".into()));
        a.on_event(Ev::Text("ER".into()));
        assert_eq!(
            a.entries,
            vec![
                Entry::Reasoning("Think".into()),
                Entry::Notice("one".into()),
                Entry::Assistant("COPPER-OTTER".into()),
                Entry::Notice("two".into()),
                Entry::Notice("three".into()),
            ]
        );
    }

    /// The transcript as short strings: `A:` replies, `R:` reasoning,
    /// `N:` notices, `T:` calls, `U:` prompts.
    fn shape(a: &App) -> Vec<String> {
        a.entries
            .iter()
            .map(|e| match e {
                Entry::Assistant(t) => format!("A:{t}"),
                Entry::Reasoning(t) => format!("R:{t}"),
                Entry::Notice(t) => format!("N:{t}"),
                Entry::Tool(t) => format!("T:{}", t.id),
                Entry::User(t) => format!("U:{t}"),
                e => format!("{e:?}"),
            })
            .collect()
    }

    #[test]
    fn a_notice_still_parts_replies_a_call_or_a_step_parts() {
        let mut a = App::new();
        a.on_event(Ev::Text("a".into()));
        a.on_event(start("c1", "read", "a.rs"));
        a.notice("n1");
        a.on_event(Ev::Text("b".into()));
        a.on_event(Ev::StepEnd(Default::default()));
        a.notice("n2");
        a.on_event(Ev::Text("c".into()));
        // A turn that ended mid-step (interrupted) leaves no reply open.
        a.end_turn(true);
        a.notice("n3");
        a.on_event(Ev::Text("d".into()));
        a.notice("n4");
        a.set_entries(a.entries.clone());
        a.on_event(Ev::Text("e".into()));
        a.on_event(Ev::StepEnd(Default::default()));
        a.end_turn(false);
        a.entries.push(Entry::User("next".into()));
        a.on_event(Ev::Text("f".into()));
        assert_eq!(
            shape(&a),
            [
                "A:a", "T:c1", "N:n1", "A:b", "N:n2", "A:c", "N:n3", "A:d", "N:n4", "A:e",
                "U:next", "A:f"
            ]
        );
    }

    #[test]
    fn a_retry_starts_the_reply_over_below_its_notice() {
        // #293: a stream cut off mid-reply is retried with no step end
        // between; the session's own notices end the reply that streamed.
        use telchar_core::session::Sink;
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let mut sink = super::super::bridge::ChanSink::new(tx, std::path::PathBuf::new());
        sink.reasoning("Thi");
        sink.text("Here is the ans");
        sink.retry(1, "cut off", std::time::Duration::from_millis(1500));
        sink.reasoning("Think");
        sink.text("Here is the answer");
        sink.notice("search dropped");
        sink.text("Again");
        drop(sink);
        let mut a = App::new();
        while let Ok(ev) = rx.try_recv() {
            a.on_event(ev);
        }
        a.on_event(Ev::Compacted(10, 5));
        a.on_event(Ev::Text("After".into()));
        assert_eq!(
            shape(&a),
            [
                "R:Thi",
                "A:Here is the ans",
                "N:retry 1 in 1.5s: cut off",
                "R:Think",
                "A:Here is the answer",
                "N:search dropped",
                "A:Again",
                "N:compacted context: ~10 → ~5 tokens",
                "A:After",
            ]
        );
    }

    #[test]
    fn todos_replace_the_previous_list() {
        let mut a = App::new();
        a.on_event(Ev::Todos(vec![]));
        a.on_event(Ev::Text("x".into()));
        a.on_event(Ev::Todos(vec![]));
        assert_eq!(
            a.entries
                .iter()
                .filter(|e| matches!(e, Entry::Todos(_)))
                .count(),
            1
        );
    }

    fn req() -> Request {
        Request {
            action: "shell".into(),
            resources: vec!["rm x".into()],
            save: vec!["rm *".into()],
            title: "$ rm x".into(),
            access: None,
        }
    }

    // S10: a key pressed as a prompt appears answers nothing; once the
    // guard is over it answers that prompt.
    #[test]
    fn a_key_pressed_as_a_prompt_appears_answers_nothing() {
        let mut a = App::new();
        a.prompt_guard = std::time::Duration::from_secs(30);
        let (tx, mut rx) = oneshot::channel();
        a.on_event(Ev::Permission(req(), tx));
        assert!(a.on_key(key(KeyCode::Enter)).is_none());
        assert!(
            matches!(a.modal(), Some(Modal::Permission { .. })),
            "still open"
        );
        assert!(rx.try_recv().is_err(), "not answered");
        a.guard_until = None;
        a.on_key(key(KeyCode::Enter));
        assert_eq!(rx.try_recv().unwrap(), Reply::Once(None));
    }

    /// D108: a Claude Code prompt answers option 2 only once its ask
    /// showed every rule; before that, or when they didn't fit, `2` is No.
    #[test]
    fn always_on_a_claude_code_prompt_waits_for_its_rules_to_be_shown() {
        let request = || Request {
            action: "mcp__a__b".into(),
            resources: vec!["mcp__a__b".into()],
            save: vec!["in this project: allow mcp__a__b".into()],
            title: "Claude Code asks: mcp__a__b".into(),
            access: None,
        };
        let set_fits = |a: &App, v: bool| {
            if let Some(Modal::Permission { fits, .. }) = a.modal() {
                fits.set(v);
            }
        };
        // Not drawn yet: nothing shown, so 2 is No.
        let mut a = App::new();
        let (tx, mut rx) = oneshot::channel();
        a.on_event(Ev::Relayed(request(), None, tx));
        a.guard_until = None;
        a.on_key(key(KeyCode::Char('2')));
        assert_eq!(rx.try_recv().unwrap(), Reply::Reject(None));
        // Drawn whole.
        let (tx, mut rx) = oneshot::channel();
        a.on_event(Ev::Relayed(request(), None, tx));
        a.guard_until = None;
        set_fits(&a, true);
        a.on_key(key(KeyCode::Char('2')));
        assert_eq!(rx.try_recv().unwrap(), Reply::Always(None));
        // A bound "always" key does nothing when it isn't offered.
        let mut a = with_keybinds(&[("permission.allow.always", "a")]);
        let (tx, mut rx) = oneshot::channel();
        a.on_event(Ev::Relayed(request(), None, tx));
        a.guard_until = None;
        set_fits(&a, false);
        a.on_key(key(KeyCode::Char('a')));
        assert!(a.modal().is_some() && rx.try_recv().is_err());
        set_fits(&a, true);
        a.on_key(key(KeyCode::Char('a')));
        assert_eq!(rx.try_recv().unwrap(), Reply::Always(None));
    }

    // A prompt a phone answered first closes, says so, and starts the
    // guard, so a key meant for it can't answer the next one; one still
    // waited for stays.
    #[test]
    fn a_prompt_answered_elsewhere_closes() {
        let mut a = App::new();
        let (tx, rx) = oneshot::channel();
        a.on_event(Ev::Permission(req(), tx));
        a.prompt_closed("Phone", None);
        assert!(a.modal().is_some(), "its asker still waits: it stays");
        drop(rx);
        a.prompt_guard = std::time::Duration::from_secs(30);
        a.on_event(Ev::PromptClosed {
            by: "Phone".into(),
            answer: Some("allowed once"),
        });
        assert!(a.modal().is_none());
        assert!(a
            .entries
            .iter()
            .any(|e| matches!(e, Entry::Notice(n) if n.contains("📱 Answered on Phone"))));
        let (tx2, mut rx2) = oneshot::channel();
        a.on_event(Ev::Permission(req(), tx2));
        assert!(a.on_key(key(KeyCode::Enter)).is_none());
        assert!(rx2.try_recv().is_err(), "the next prompt wasn't answered");
        // A question nobody answered in time goes the same way.
        let mut b = App::new();
        let (qtx, qrx) = oneshot::channel();
        b.on_event(Ev::Question(vec![], qtx));
        drop(qrx);
        b.prompt_closed("", None);
        assert!(b.modal().is_none());
    }

    /// D112: the ask's keys. Enter answers the highlighted option and
    /// starts on Yes; ↑/↓ stop at the ends; a number answers its option;
    /// one past the last moves to No without answering; Esc is No; a
    /// stray letter does nothing.
    #[test]
    fn permission_answers() {
        let k = |c: char| key(KeyCode::Char(c));
        for (keys, want) in [
            (vec![key(KeyCode::Enter)], Some(Reply::Once(None))),
            (vec![k('1')], Some(Reply::Once(None))),
            (vec![k('2')], Some(Reply::Always(None))),
            (vec![k('3')], Some(Reply::Reject(None))),
            (vec![key(KeyCode::Esc)], Some(Reply::Reject(None))),
            (
                vec![key(KeyCode::Down), key(KeyCode::Enter)],
                Some(Reply::Always(None)),
            ),
            // ↓ stops at No; ↑ stops at Yes.
            (
                vec![
                    key(KeyCode::Down),
                    key(KeyCode::Down),
                    key(KeyCode::Down),
                    key(KeyCode::Enter),
                ],
                Some(Reply::Reject(None)),
            ),
            (
                vec![key(KeyCode::Up), key(KeyCode::Up), key(KeyCode::Enter)],
                Some(Reply::Once(None)),
            ),
            // Past the last moves to No, and Enter then answers it.
            (vec![k('9')], None),
            (vec![k('9'), key(KeyCode::Enter)], Some(Reply::Reject(None))),
            // Letters, y/a/n included, answer nothing.
            (vec![k('y'), k('a'), k('n'), k('q'), k(' ')], None),
            (
                vec![k('y'), k('u'), key(KeyCode::Enter)],
                Some(Reply::Once(None)),
            ),
        ] {
            let mut a = App::new();
            let (tx, mut rx) = oneshot::channel();
            a.on_event(Ev::Permission(req(), tx));
            for k in keys.clone() {
                a.on_key(k);
            }
            match want {
                Some(w) => {
                    assert!(a.modal().is_none(), "{keys:?}");
                    assert_eq!(rx.try_recv().unwrap(), w, "{keys:?}");
                }
                None => {
                    assert!(a.modal().is_some(), "{keys:?}");
                    assert!(rx.try_recv().is_err(), "{keys:?}");
                    assert!(a.input.is_empty(), "nothing typed: {keys:?}");
                }
            }
        }
    }

    /// D112: Tab on Yes or No opens a comment; what is typed goes there
    /// and Enter sends it with that answer; Tab again closes it and keeps
    /// the answer unsent; option 2 takes none; a blank comment is none.
    #[test]
    fn comments_ride_on_yes_and_no() {
        let k = |c: char| key(KeyCode::Char(c));
        let tab = || key(KeyCode::Tab);
        let enter = || key(KeyCode::Enter);
        let mut cases = vec![
            (
                vec![tab(), k('o'), k('k'), enter()],
                Some(Reply::Once(Some("ok".into()))),
            ),
            (
                vec![
                    key(KeyCode::Down),
                    key(KeyCode::Down),
                    tab(),
                    k('n'),
                    k('o'),
                    enter(),
                ],
                Some(Reply::Reject(Some("no".into()))),
            ),
            (
                vec![tab(), k('a'), k('b'), key(KeyCode::Backspace), enter()],
                Some(Reply::Once(Some("a".into()))),
            ),
            // Closed with Tab: nothing sent, and the comment's gone.
            (vec![tab(), k('x'), tab()], None),
            (vec![tab(), k('x'), tab(), enter()], Some(Reply::Once(None))),
            // Esc closes the comment, then answers No.
            (vec![tab(), k('x'), key(KeyCode::Esc)], None),
            (
                vec![tab(), k('x'), key(KeyCode::Esc), key(KeyCode::Esc)],
                Some(Reply::Reject(None)),
            ),
            // Option 2 takes no comment.
            (
                vec![key(KeyCode::Down), tab(), k('x'), enter()],
                Some(Reply::Always(None)),
            ),
            // A blank comment is none.
            (vec![tab(), k(' '), enter()], Some(Reply::Once(None))),
        ];
        // Digits and y/n are text in a comment.
        cases.push((
            vec![tab(), k('2'), k('y'), k('n'), enter()],
            Some(Reply::Once(Some("2yn".into()))),
        ));
        for (keys, want) in cases {
            let mut a = App::new();
            let (tx, mut rx) = oneshot::channel();
            a.on_event(Ev::Permission(req(), tx));
            for k in keys.clone() {
                a.on_key(k);
            }
            match want {
                Some(w) => assert_eq!(rx.try_recv().unwrap(), w, "{keys:?}"),
                None => {
                    assert!(rx.try_recv().is_err(), "{keys:?}");
                    assert!(a.modal().is_some(), "{keys:?}");
                }
            }
            assert!(a.input.is_empty(), "the input box got nothing: {keys:?}");
        }
    }

    /// D112: bound letters answer as before, once a person binds them.
    #[test]
    fn bound_letters_answer() {
        let binds = [
            ("permission.allow.once", "y"),
            ("permission.allow.always", "a"),
            ("permission.reject", "n"),
        ];
        for (c, want) in [
            ('y', Reply::Once(None)),
            ('a', Reply::Always(None)),
            ('n', Reply::Reject(None)),
        ] {
            let mut a = with_keybinds(&binds);
            let (tx, mut rx) = oneshot::channel();
            a.on_event(Ev::Permission(req(), tx));
            a.on_key(key(KeyCode::Char(c)));
            assert_eq!(rx.try_recv().unwrap(), want, "{c}");
        }
    }

    /// D112: answering leaves one line in the transcript saying what was
    /// answered.
    #[test]
    fn an_answer_leaves_its_record() {
        for (keys, want) in [
            (vec![key(KeyCode::Enter)], "✓ Allowed once · $ rm x"),
            (
                vec![key(KeyCode::Char('2'))],
                "✓ Allowed, and saved shell: rm * for this project",
            ),
            (vec![key(KeyCode::Esc)], "✗ Declined · $ rm x"),
            (vec![key(KeyCode::Char('3'))], "✗ Declined · $ rm x"),
        ] {
            let mut a = App::new();
            let (tx, _rx) = oneshot::channel();
            a.on_event(Ev::Permission(req(), tx));
            for k in keys {
                a.on_key(k);
            }
            assert!(
                matches!(a.entries.last(), Some(Entry::Notice(n)) if n == want),
                "{want}: {:?}",
                a.entries.last()
            );
        }
        // A comment is quoted.
        let mut a = App::new();
        let (tx, _rx) = oneshot::channel();
        a.on_event(Ev::Permission(req(), tx));
        a.on_key(key(KeyCode::Down));
        a.on_key(key(KeyCode::Down));
        a.on_key(key(KeyCode::Tab));
        typ(&mut a, "use trash");
        a.on_key(key(KeyCode::Enter));
        assert!(
            matches!(a.entries.last(), Some(Entry::Notice(n)) if n == "✗ Declined · $ rm x · \"use trash\""),
            "{:?}",
            a.entries.last()
        );
    }

    /// An app with these keys bound (`tui.keybinds`).
    fn with_keybinds(binds: &[(&str, &str)]) -> App {
        let mut m = serde_json::Map::new();
        for (id, k) in binds {
            m.insert(id.to_string(), serde_json::Value::String(k.to_string()));
        }
        let mut a = App::new();
        a.keymap = std::sync::Arc::new(super::super::keymap::Keymap::new(
            &m,
            super::super::keymap::LEADER_TIMEOUT_MS,
            false,
        ));
        a
    }

    /// An app whose clock is a counter the test moves.
    fn timed(hold_ms: u64) -> (App, std::sync::Arc<std::sync::atomic::AtomicU64>) {
        use std::sync::atomic::{AtomicU64, Ordering};
        let now = std::sync::Arc::new(AtomicU64::new(10_000));
        let mut a = App::new();
        let n = now.clone();
        a.clock = super::super::quit::Clock(std::sync::Arc::new(move || n.load(Ordering::SeqCst)));
        a.ask_hold = std::time::Duration::from_millis(hold_ms);
        a.prompt_guard = std::time::Duration::ZERO;
        (a, now)
    }

    /// D112: an ask that arrives while you type is held back: your keys,
    /// Enter included, go to the input box and send your message; once
    /// you pause for the hold, the ask takes keys.
    #[test]
    fn an_ask_arriving_while_you_type_waits_for_a_pause() {
        use std::sync::atomic::Ordering;
        let (mut a, now) = timed(1000);
        typ(&mut a, "fix the te");
        let (tx, mut rx) = oneshot::channel();
        a.on_event(Ev::Permission(req(), tx));
        assert!(a.ask_held(), "held while typing");
        assert!(a.hold_left().is_some());
        // Typing on, within the hold: the keys reach the box.
        now.fetch_add(500, Ordering::SeqCst);
        typ(&mut a, "st");
        now.fetch_add(900, Ordering::SeqCst);
        assert!(a.ask_held(), "each key restarts the hold");
        // Enter sends the draft, not an answer.
        let sent = a.on_key(key(KeyCode::Enter));
        assert_eq!(sent, Some(Action::Submit("fix the test".into())));
        assert!(rx.try_recv().is_err());
        assert!(a.modal().is_some());
        // A pause: the ask takes keys.
        now.fetch_add(1001, Ordering::SeqCst);
        assert!(!a.ask_held());
        a.on_key(key(KeyCode::Enter));
        assert_eq!(rx.try_recv().unwrap(), Reply::Once(None));
        assert!(a.input.is_empty());
    }

    /// D112: an ask arriving after a pause takes keys at once (after the
    /// guard); the guard after a hold runs from when the pause began, so a
    /// key long after it counts and one right at the end doesn't.
    #[test]
    fn the_guard_after_a_hold_runs_from_the_pause() {
        use std::sync::atomic::Ordering;
        let (mut a, now) = timed(1000);
        typ(&mut a, "x");
        now.fetch_add(1500, Ordering::SeqCst);
        let (tx, mut rx) = oneshot::channel();
        a.on_event(Ev::Permission(req(), tx));
        assert!(!a.ask_held(), "not typing: not held");
        a.on_key(key(KeyCode::Esc));
        assert_eq!(rx.try_recv().unwrap(), Reply::Reject(None));
        // Held, then a long guard: a key right after the pause is guarded.
        let (mut a, now) = timed(1000);
        a.prompt_guard = std::time::Duration::from_secs(30);
        typ(&mut a, "x");
        let (tx, mut rx) = oneshot::channel();
        a.on_event(Ev::Permission(req(), tx));
        now.fetch_add(1001, Ordering::SeqCst);
        a.on_key(key(KeyCode::Enter));
        assert!(rx.try_recv().is_err(), "within the guard");
        assert!(a.modal().is_some());
        // The guard elapsed (its time is the real clock's): it answers.
        a.guard_until = None;
        a.on_key(key(KeyCode::Enter));
        assert_eq!(rx.try_recv().unwrap(), Reply::Once(None));
    }

    /// D112, D22: a click on an option of a held ask answers nothing.
    #[test]
    fn a_held_ask_ignores_clicks_and_numbers() {
        let (mut a, _now) = timed(1000);
        typ(&mut a, "a");
        let (tx, mut rx) = oneshot::channel();
        a.on_event(Ev::Permission(req(), tx));
        a.ask_hits.borrow_mut().push((
            ratatui::layout::Rect::new(0, 5, 40, 1),
            super::super::ask::Pick::Once,
        ));
        a.select_event(
            super::super::select::Press::Down,
            3,
            5,
            std::time::Instant::now(),
        );
        assert!(rx.try_recv().is_err());
        typ(&mut a, "1");
        assert!(rx.try_recv().is_err());
        assert!(a.input.text().ends_with("a1"), "{}", a.input.text());
    }

    /// D112: a draft typed before an ask survives it, whatever is
    /// answered, and the ask never takes its text.
    #[test]
    fn the_draft_survives_every_ask() {
        use std::sync::atomic::Ordering;
        for answer in [
            key(KeyCode::Enter),
            key(KeyCode::Esc),
            key(KeyCode::Char('2')),
        ] {
            let (mut a, now) = timed(1000);
            typ(&mut a, "half a thought");
            now.fetch_add(5000, Ordering::SeqCst);
            let (tx, _rx) = oneshot::channel();
            a.on_event(Ev::Permission(req(), tx));
            a.on_key(answer);
            assert!(a.modal().is_none());
            assert_eq!(a.input.text(), "half a thought");
        }
    }

    /// Review of #265: a held ask asks the event loop for a tick only
    /// until its pause ends; once it has, none (no busy redraws), and the
    /// frame's settle lets it take keys.
    #[test]
    fn an_idle_held_ask_asks_for_no_ticks() {
        use std::sync::atomic::Ordering;
        let (mut a, now) = timed(1000);
        typ(&mut a, "x");
        let (tx, mut rx) = oneshot::channel();
        a.on_event(Ev::Permission(req(), tx));
        now.fetch_add(400, Ordering::SeqCst);
        assert_eq!(a.hold_left(), Some(std::time::Duration::from_millis(600)));
        now.fetch_add(700, Ordering::SeqCst);
        assert_eq!(a.hold_left(), None, "past the pause: no tick");
        // The loop, idle: each frame settles, and none asks for a tick.
        for _ in 0..1000 {
            a.settle_hold();
            assert_eq!(a.hold_left(), None);
        }
        assert!(!a.ask_held());
        a.on_key(key(KeyCode::Enter));
        assert_eq!(rx.try_recv().unwrap(), Reply::Once(None));
    }

    /// Review of #265: a click that answers an ask shows the next one
    /// waiting behind it.
    #[test]
    fn a_click_answer_shows_the_next_ask() {
        use super::super::ask::Pick;
        let mut a = App::new();
        let (tx1, mut rx1) = oneshot::channel();
        let (tx2, mut rx2) = oneshot::channel();
        a.on_event(Ev::Permission(req(), tx1));
        a.on_event(Ev::Permission(req(), tx2));
        a.ask_hits
            .borrow_mut()
            .push((ratatui::layout::Rect::new(0, 5, 40, 1), Pick::No));
        a.select_event(
            super::super::select::Press::Down,
            3,
            5,
            std::time::Instant::now(),
        );
        assert_eq!(rx1.try_recv().unwrap(), Reply::Reject(None));
        assert!(
            matches!(a.modal(), Some(Modal::Permission { .. })),
            "the second shows"
        );
        a.on_key(key(KeyCode::Enter));
        assert_eq!(rx2.try_recv().unwrap(), Reply::Once(None));
    }

    /// Review of #265: a highlighted No stays No when a resize hides
    /// option 2, with its comment and without.
    #[test]
    fn a_resize_never_turns_no_into_dont_ask_again() {
        let relayed = || Request {
            action: "Bash".into(),
            resources: vec!["Bash: npm test".into()],
            save: vec!["in this project: allow Bash(npm test:*)".into()],
            title: "Claude Code asks: Bash: npm test".into(),
            access: None,
        };
        let set_fits = |a: &App, v: bool| {
            if let Some(Modal::Permission { fits, .. }) = a.modal() {
                fits.set(v);
            }
        };
        for comment in [None, Some("not that")] {
            let mut a = App::new();
            let (tx, mut rx) = oneshot::channel();
            a.on_event(Ev::Relayed(relayed(), None, tx));
            set_fits(&a, true);
            a.on_key(key(KeyCode::Char('9'))); // the highlight on No (3)
            if let Some(c) = comment {
                a.on_key(key(KeyCode::Tab));
                typ(&mut a, c);
            }
            // The window shrank: option 2 went, No is now option 2.
            set_fits(&a, false);
            a.on_key(key(KeyCode::Enter));
            assert_eq!(
                rx.try_recv().unwrap(),
                Reply::Reject(comment.map(str::to_string)),
                "{comment:?}"
            );
        }
        // Highlighted option 2 that went is Yes once, and its comment
        // (none can be typed there) never rides along.
        let mut a = App::new();
        let (tx, mut rx) = oneshot::channel();
        a.on_event(Ev::Relayed(relayed(), None, tx));
        set_fits(&a, true);
        a.on_key(key(KeyCode::Down));
        set_fits(&a, false);
        a.on_key(key(KeyCode::Enter));
        assert_eq!(rx.try_recv().unwrap(), Reply::Once(None));
    }

    /// Review of #265: a comment is capped at 4 KiB, typed or pasted, and
    /// a paste never puts a control character in it.
    #[test]
    fn a_comment_is_capped() {
        let mut a = App::new();
        let (tx, mut rx) = oneshot::channel();
        a.on_event(Ev::Permission(req(), tx));
        a.on_key(key(KeyCode::Tab));
        a.on_paste(&format!("{}\x1b[2K", "é".repeat(100_000)));
        typ(&mut a, "more");
        a.on_key(key(KeyCode::Enter));
        let Reply::Once(Some(c)) = rx.try_recv().unwrap() else {
            panic!()
        };
        assert!(c.len() <= super::super::ask::MAX_COMMENT, "{}", c.len());
        assert!(!c.contains('\x1b') && !c.contains("more"));
    }

    /// Review of #265: no comment is offered where it can't be sent: a
    /// tailbus ask takes none, a background agent's Claude Code prompt
    /// takes one only on No.
    #[test]
    fn comments_go_only_where_they_can_be_sent() {
        let mut a = App::new();
        let (tx, mut rx) = oneshot::channel();
        a.on_event(Ev::Uncommented(req(), tx));
        a.on_key(key(KeyCode::Tab));
        typ(&mut a, "x");
        a.on_key(key(KeyCode::Down));
        a.on_key(key(KeyCode::Down));
        a.on_key(key(KeyCode::Tab));
        typ(&mut a, "y");
        a.on_key(key(KeyCode::Enter));
        assert_eq!(rx.try_recv().unwrap(), Reply::Reject(None));
        let bg = || Request {
            action: "Bash".into(),
            resources: vec!["Bash: ls".into()],
            save: vec![],
            title: "Background agent \"Review\" asks: Bash: ls".into(),
            access: None,
        };
        let mut a = App::new();
        let (tx, mut rx) = oneshot::channel();
        a.on_event(Ev::Relayed(bg(), None, tx));
        a.on_key(key(KeyCode::Tab));
        typ(&mut a, "x");
        a.on_key(key(KeyCode::Enter));
        assert_eq!(rx.try_recv().unwrap(), Reply::Once(None), "no Yes comment");
        let mut a = App::new();
        let (tx, mut rx) = oneshot::channel();
        a.on_event(Ev::Relayed(bg(), None, tx));
        a.on_key(key(KeyCode::Down));
        a.on_key(key(KeyCode::Tab));
        typ(&mut a, "why");
        a.on_key(key(KeyCode::Enter));
        assert_eq!(rx.try_recv().unwrap(), Reply::Reject(Some("why".into())));
    }

    /// Review of #265: a number with Alt answers nothing.
    #[test]
    fn alt_digits_answer_nothing() {
        let mut a = App::new();
        let (tx, mut rx) = oneshot::channel();
        a.on_event(Ev::Permission(req(), tx));
        a.on_key(KeyEvent::new(KeyCode::Char('1'), KeyModifiers::ALT));
        assert!(rx.try_recv().is_err());
        assert!(a.modal().is_some());
    }

    /// Review of #265: the tip is for people upgrading (an earlier
    /// prompt history), and not for those who bound the letters again.
    #[test]
    fn the_tip_is_for_upgraders_who_kept_the_defaults() {
        let d = tempfile::tempdir().unwrap();
        let new = d.path().join("new");
        assert_eq!(tip_file(&new), None, "a new install");
        assert_eq!(tip_file(&new), None, "nor after");
        let old = d.path().join("old");
        std::fs::create_dir_all(&old).unwrap();
        std::fs::write(old.join(super::super::history::FILE), "").unwrap();
        let file = tip_file(&old).expect("an upgrade");
        let mut a = with_keybinds(&[("permission.allow.once", "y")]);
        a.ask_tip = Some(file.clone());
        let (tx, _rx) = oneshot::channel();
        a.on_event(Ev::Permission(req(), tx));
        assert!(!a.tip_showing, "bound again: no tip");
        assert!(!file.exists());
        let mut a = App::new();
        a.ask_tip = Some(file);
        let (tx, _rx) = oneshot::channel();
        a.on_event(Ev::Permission(req(), tx));
        assert!(a.tip_showing);
    }

    /// D112: the tip shows under the first ask that takes keys, once ever.
    #[test]
    fn the_tip_shows_once() {
        let d = tempfile::tempdir().unwrap();
        let file = d.path().join("data").join(TIP_FILE);
        let mut a = App::new();
        a.ask_tip = Some(file.clone());
        let (tx, _rx) = oneshot::channel();
        a.on_event(Ev::Permission(req(), tx));
        assert!(a.tip_showing);
        assert!(file.exists());
        a.on_key(key(KeyCode::Enter));
        assert!(!a.tip_showing);
        let mut b = App::new();
        b.ask_tip = Some(file);
        let (tx, _rx) = oneshot::channel();
        b.on_event(Ev::Permission(req(), tx));
        assert!(!b.tip_showing, "once ever");
    }

    #[test]
    fn edit_permissions_carry_the_running_tools_diff() {
        let mut a = App::new();
        let d = super::super::diff::diff("a\n", "b\n", 1);
        a.on_event(Ev::ToolStart {
            id: "c".into(),
            name: "edit".into(),
            detail: "x.rs".into(),
            diff: Some(d.clone()),
        });
        let (tx, _rx) = oneshot::channel();
        a.on_event(Ev::Permission(
            Request {
                action: "edit".into(),
                resources: vec!["x.rs".into()],
                save: vec![],
                title: "Edit x.rs".into(),
                access: None,
            },
            tx,
        ));
        assert!(matches!(a.modal(), Some(Modal::Permission { diff: Some(x), .. }) if *x == d));
    }

    #[test]
    fn questions_are_answered_in_order() {
        let p = |q: &str| telchar_core::question::Prompt {
            question: q.into(),
            header: String::new(),
            options: vec![telchar_core::question::Choice {
                label: "Yes".into(),
                description: String::new(),
            }],
            multiple: false,
        };
        let mut a = App::new();
        let (tx, mut rx) = oneshot::channel();
        a.on_event(Ev::Question(vec![p("A?"), p("B?")], tx));
        // A number picks a choice and moves to the next question.
        typ(&mut a, "1");
        assert!(a.modal().is_some());
        // Its custom row takes a typed answer.
        a.on_key(key(KeyCode::Down));
        typ(&mut a, "maybe");
        a.on_key(key(KeyCode::Enter));
        assert!(a.modal().is_some());
        a.on_key(key(KeyCode::Enter));
        assert!(a.modal().is_none());
        assert_eq!(
            rx.try_recv().unwrap(),
            Some(vec![vec!["Yes".to_string()], vec!["maybe".to_string()]])
        );
    }

    #[test]
    fn cancelling_a_prompt_rejects_it() {
        let mut a = App::new();
        let (tx, mut rx) = oneshot::channel();
        a.on_event(Ev::Permission(req(), tx));
        a.cancel_modal();
        assert_eq!(rx.try_recv().unwrap(), Reply::Reject(None));
    }

    fn items(labels: &[&str]) -> Vec<PickItem> {
        labels
            .iter()
            .map(|l| PickItem {
                id: format!("id-{l}"),
                label: l.to_string(),
                detail: String::new(),
                current: *l == "beta",
            })
            .collect()
    }

    #[test]
    fn a_refreshed_picker_keeps_its_filter_and_selection() {
        let item = |id: &str| PickItem {
            id: id.into(),
            label: id.into(),
            detail: String::new(),
            current: false,
        };
        let mut p = Picker::new(Pick::Model, "Models", vec![item("a/one"), item("a/two")]);
        p.filter = "a/".into();
        p.refilter();
        p.sel = 1;
        p.replace_items(vec![
            item("a/new"),
            item("a/one"),
            item("a/two"),
            item("b/x"),
        ]);
        assert_eq!(p.filter, "a/");
        assert_eq!(p.shown.len(), 3, "b/x is filtered out");
        assert_eq!(p.selected().unwrap().id, "a/two");
        p.replace_items(vec![item("a/one")]);
        assert_eq!(
            p.selected().unwrap().id,
            "a/one",
            "a gone item moves the selection"
        );
    }

    #[test]
    fn pickers_filter_and_choose() {
        let mut a = App::new();
        a.set_modal(Some(Modal::Picker(Picker::new(
            Pick::Model,
            "Models",
            items(&["alpha", "beta", "gamma"]),
        ))));
        let Some(Modal::Picker(p)) = a.modal() else {
            unreachable!()
        };
        assert_eq!(p.sel, 1, "starts on the current item");
        typ(&mut a, "gam");
        let Some(Modal::Picker(p)) = a.modal() else {
            unreachable!()
        };
        assert_eq!(p.shown.len(), 1);
        assert_eq!(
            a.on_key(key(KeyCode::Enter)),
            Some(Action::Picked(Pick::Model, "id-gamma".into()))
        );
        assert!(a.modal().is_none());
        a.set_modal(Some(Modal::Picker(Picker::new(
            Pick::Session,
            "Sessions",
            items(&["alpha"]),
        ))));
        typ(&mut a, "zz");
        assert_eq!(a.on_key(key(KeyCode::Enter)), None, "nothing matches");
        a.on_key(key(KeyCode::Backspace));
        a.on_key(key(KeyCode::Backspace));
        a.on_key(key(KeyCode::Esc));
        assert!(a.modal().is_none());
    }

    #[test]
    fn context_and_cost() {
        let mut a = App::new();
        assert_eq!(a.context_percent(), None);
        a.header.context_limit = Some(1000);
        a.on_event(Ev::StepEnd(Usage {
            input: 200,
            output: 50,
            cache_read: 0,
            cache_write: 0,
            ..Default::default()
        }));
        assert_eq!(a.context_percent(), Some(25));
        assert_eq!(a.cost(), None);
        a.header.cost = Some(Cost {
            input: 1.0,
            output: 2.0,
            cache_read: 0.0,
            cache_write: 0.0,
        });
        let c = a.cost().unwrap();
        assert!((c - 0.0003).abs() < 1e-9, "{c}");
        // A step the provider billed counts at its billed cost.
        a.on_event(Ev::StepEnd(Usage {
            input: 1_000_000,
            cost: Some(0.01),
            ..Default::default()
        }));
        let c = a.cost().unwrap();
        assert!((c - 0.0103).abs() < 1e-9, "{c}");
        a.header.cost = None;
        assert_eq!(a.cost(), Some(0.01));
    }

    #[test]
    fn scrolling_and_toggles() {
        let mut a = App::new();
        a.on_key(key(KeyCode::PageUp));
        a.on_key(key(KeyCode::PageUp));
        assert_eq!(a.scroll, 20);
        a.on_key(key(KeyCode::PageDown));
        assert_eq!(a.scroll, 10);
        a.on_key(ctrl('o'));
        assert!(a.expand_tools);
        typ(&mut a, "x");
        a.on_key(key(KeyCode::Enter));
        assert_eq!(a.scroll, 0, "sending jumps to the bottom");
    }

    #[test]
    fn paste_inserts_at_the_cursor() {
        let mut a = App::new();
        typ(&mut a, "ac");
        a.on_key(key(KeyCode::Left));
        a.on_paste("b\r\nb");
        assert_eq!(a.input.text(), "ab\nbc");
    }
}

/// Rebuild the transcript from a session's stored history (when continuing).
/// The name an imported context block is drawn under.
pub const IMPORT_TOOL: &str = "context-import";

pub fn replay(messages: &[telchar_ai::Message]) -> Vec<Entry> {
    replay_ends(messages, &[]).0
}

/// [`replay_marked`] of messages that are all stored ones: each reads
/// the mark of its own store number.
#[cfg(test)]
pub fn replay_with_artifacts(
    messages: &[telchar_ai::Message],
    seqs: &[Option<i64>],
    marks: &std::collections::HashMap<i64, String>,
    records: &[telchar_core::artifact::Record],
    shown: &str,
    owner: &str,
) -> Vec<Entry> {
    replay_marked(
        messages,
        seqs,
        seqs,
        marks,
        records,
        shown,
        owner,
        (&[], None),
    )
}

/// [`replay`] with the cards of the session's bucket (D106) where each
/// item was made: `seqs` are the messages' store numbers, `sources` the
/// stored message each stands for
/// ([`telchar_core::session::Session::sources`]: a native window's copy
/// of a stored prompt has no store number, but stands for the prompt it
/// copies, #340), `marks` the mark Telchar recorded with each stored
/// prompt by its store number (D113,
/// [`telchar_core::session::Session::said_marks`]), read for each message
/// by its source, `records` the bucket's history, `shown` the session
/// shown and `owner` the bucket's. Cards are placed by `seqs` alone.
/// `todos`, the session's list, goes after the message its index names
/// (the one with the result of the call that applied it,
/// [`telchar_core::session::Session::todos_after`]), else last; an empty
/// list shows nothing.
#[allow(clippy::too_many_arguments)]
fn replay_marked(
    messages: &[telchar_ai::Message],
    seqs: &[Option<i64>],
    sources: &[Option<i64>],
    marks: &std::collections::HashMap<i64, String>,
    records: &[telchar_core::artifact::Record],
    shown: &str,
    owner: &str,
    (todos, at): (&[Todo], Option<usize>),
) -> Vec<Entry> {
    let by_message: Vec<Option<&str>> = sources
        .iter()
        .map(|s| s.and_then(|s| marks.get(&s)).map(String::as_str))
        .collect();
    let (mut out, mut ends) = replay_ends(messages, &by_message);
    if !todos.is_empty() {
        let pos = at.and_then(|i| ends.get(i).copied()).unwrap_or(out.len());
        out.insert(pos, Entry::Todos(todos.to_vec()));
        // The messages from that one on end one entry later.
        if let Some(i) = at {
            for e in ends.iter_mut().skip(i) {
                *e += 1;
            }
        }
    }
    let mine: Vec<&telchar_core::artifact::Record> =
        super::artifacts::shown_in(records, shown, owner).collect();
    super::artifacts::place(&mut out, &ends, seqs, &mine, shown);
    out
}

/// The transcript of a session opened again: its stored history
/// ([`replay_marked`]), each prompt read with the mark Telchar
/// recorded with it (D113, #335), a native window's copy with that of the
/// prompt it copies (#340), the cards of the session's bucket where each
/// item was made (D106), and the session's todo list after the call that
/// applied it, as the turn showed it (#370, #379).
pub fn reloaded(s: &telchar_core::session::Session) -> Vec<Entry> {
    let owner = s.bucket_owner().unwrap_or(&s.id).to_string();
    replay_marked(
        &s.messages,
        s.seqs(),
        &s.sources(),
        s.said_marks(),
        &s.artifact_history(),
        &s.id,
        &owner,
        (&s.todos, s.todos_after()),
    )
}

/// A stored prompt that is exactly a transport's frame for a message from
/// another session or agent ([`telchar_core::relayed`], D123), as the turn
/// showed it live (`⇄ Request from
/// …`, #144), a headless agent's place line on the heading, apart from
/// the sender's text (#323); `None` for anything else, and for a prompt
/// whose recorded `mark` says it was the user's own (D113: a frame typed
/// or pasted, #335). An unmarked prompt (stored before marks, 1.0
/// included) goes by its frame ([`telchar_core::relayed::stored`]). The
/// TUI's reload and ACP's replay (#310) both show it this way.
pub(crate) fn relayed_shown(t: &str, mark: Option<&str>) -> Option<String> {
    telchar_core::relayed::stored(t, mark).map(|r| r.shown())
}

/// A stored prompt as the transcript shows it: [`relayed_shown`] when it
/// is a relayed message's frame; anything else as its user typed it.
fn prompt_shown(t: &str, mark: Option<&str>) -> String {
    relayed_shown(t, mark).unwrap_or_else(|| super::attach::typed(t).to_string())
}

/// [`replay`], and where each message's entries end. `marks` are the
/// messages' recorded marks, in order ([`relayed_shown`]); a message past
/// its end has none.
fn replay_ends(
    messages: &[telchar_ai::Message],
    marks: &[Option<&str>],
) -> (Vec<Entry>, Vec<usize>) {
    use telchar_ai::{Part, Role};
    let mut out: Vec<Entry> = Vec::new();
    let mut ends: Vec<usize> = Vec::with_capacity(messages.len());
    for (i, m) in messages.iter().enumerate() {
        let mark = marks.get(i).copied().flatten();
        // A provider's own state in a user message (the user items of an
        // endpoint compaction's window) is never shown as the user's words
        // ([`telchar_core::runner::is_engine`]), as the phone's history
        // leaves it out (#349). ACP's replay shows the stored prompts
        // themselves instead.
        if m.is_provider_state() {
            ends.push(out.len());
            continue;
        }
        for p in &m.parts {
            match (&m.role, p) {
                // The engine's own notes (the compaction continue note).
                (Role::System, _) => {}
                // A background task's report Telchar recorded (D109): its
                // heading, as shown live.
                (Role::User, Part::Text(t)) if t.report.is_some() => {
                    out.push(Entry::Notice(t.report.clone().unwrap_or_default()));
                }
                (Role::User, Part::Text(t)) if t.starts_with("<conversation-checkpoint>") => {
                    out.push(Entry::Notice("(earlier conversation summarized)".into()));
                }
                // Imported context: a block of its own, never your message;
                // Ctrl+O shows exactly what the model is given.
                (Role::User, Part::Text(t)) if telchar_core::context::is_import_text(t) => {
                    let line = telchar_core::context::describe_text(t);
                    out.push(Entry::Tool(Tool {
                        id: format!("import-{}", out.len()),
                        name: IMPORT_TOOL.into(),
                        detail: line,
                        result: Some(("context for the model, not a prompt".into(), false)),
                        output: t.to_string(),
                        ..Default::default()
                    }))
                }
                // A command the user ran with `!`.
                (Role::User, Part::Text(t)) if telchar_core::user_shell::parse(t).is_some() => {
                    let shown = telchar_core::user_shell::parse(t).unwrap();
                    out.push(Entry::Tool(Tool {
                        id: format!("user-shell-{}", out.len()),
                        name: "shell".into(),
                        detail: shown.command.lines().next().unwrap_or("").to_string(),
                        result: Some((first_line(&shown.text), shown.failed)),
                        output: shown.text,
                        ..Default::default()
                    }))
                }
                // Instruction files a read brought in.
                (Role::User, Part::Text(t)) if telchar_core::nearby::paths_of(t).is_some() => out
                    .push(Entry::Instructions(
                        telchar_core::nearby::paths_of(t).unwrap_or_default(),
                    )),
                (Role::User, Part::Text(t))
                    if t.starts_with("<shell ")
                        || t.starts_with("<system-reminder>")
                        || telchar_core::runner::is_engine_message(t) => {}
                (Role::User, Part::Text(t)) => out.push(Entry::User(prompt_shown(t, mark))),
                (Role::User, Part::Media(m)) => out.push(Entry::Notice(format!(
                    "attached {}",
                    telchar_core::media::label(m)
                ))),
                (Role::Assistant, Part::Text(t)) => out.push(Entry::Assistant(t.to_string())),
                (Role::Assistant, Part::Reasoning(t)) => out.push(Entry::Reasoning(t.to_string())),
                (Role::Assistant, Part::Media(m)) => out.push(Entry::Media(media_label(m))),
                (
                    Role::Assistant,
                    Part::ToolCall {
                        id, name, input, ..
                    },
                ) => out.push(Entry::Tool(Tool {
                    id: id.clone(),
                    name: name.clone(),
                    detail: crate::render::describe(name, input),
                    ..Default::default()
                })),
                // A tool the provider ran: already settled.
                (Role::Assistant, Part::Hosted(h)) => {
                    let (output, failed) = match h.summary() {
                        Some(s) => (s, h.result.as_ref().is_some_and(|r| r.is_error)),
                        None => ("Tool result missing".to_string(), true),
                    };
                    out.push(Entry::Tool(Tool {
                        id: h.id.clone(),
                        name: h.name.clone(),
                        detail: crate::render::describe(&h.name, &h.input),
                        result: Some((first_line(&output), failed)),
                        output,
                        ..Default::default()
                    }))
                }
                (
                    Role::User,
                    Part::ToolResult {
                        id,
                        name,
                        content,
                        is_error,
                        media,
                    },
                ) => {
                    if let Some(Entry::Tool(t)) = out.iter_mut().rev().find(|e| {
                        matches!(e, Entry::Tool(t) if t.result.is_none()
                            && (t.id == *id || t.name == *name))
                    }) {
                        t.result = Some((first_line(content), *is_error));
                        t.output = content.clone();
                        t.media = media.iter().map(media_label).collect();
                    }
                }
                _ => {}
            }
        }
        ends.push(out.len());
    }
    (out, ends)
}

#[cfg(test)]
#[path = "app_prompt_tests.rs"]
mod prompt_tests;

#[cfg(test)]
#[path = "ask_inline_tests.rs"]
mod ask_inline_tests;

#[cfg(test)]
#[path = "app_cover_tests.rs"]
mod cover_tests;

#[cfg(test)]
mod replay_tests {
    use super::*;
    use serde_json::json;
    use telchar_ai::{Message, Part, Role};

    /// Imported context is a block of its own, expandable to exactly what
    /// the model is given; never shown as the user's message. Text that
    /// only looks like an import is the user's.
    #[test]
    fn replays_an_import_as_its_own_block() {
        let text = format!(
            "<imported-context store=\"Telchar\" session=\"s\" title=\"Fix &quot;it&quot;\" folder=\"~/app\" mode=\"last\" turns=\"3 of 9\" redacted=\"2\">\n{}\n</imported-context>",
            telchar_core::context::normal::DATA_NOT_INSTRUCTIONS
        );
        let e = replay(&[
            Message::user(text.clone()),
            Message::user("<imported-context x>hi"),
        ]);
        let Entry::Tool(t) = &e[0] else {
            panic!("{e:?}");
        };
        assert_eq!(t.name, IMPORT_TOOL);
        assert_eq!(
            t.detail,
            "Imported from Telchar · \"Fix \"it\"\" · ~/app · last 3 of 9 turns · 2 redacted"
        );
        assert_eq!(t.output, text);
        assert_eq!(e[1], Entry::User("<imported-context x>hi".into()));
        assert_eq!(e.len(), 2);
    }

    /// #144: a turn another session or tailbus agent started shows as it
    /// did live, not as the frame the model was given; a user's own text
    /// that only looks like a frame stays as typed.
    #[test]
    fn replays_a_bus_or_tailbus_turn_as_shown_live() {
        let bus = telchar_core::bus::Message {
            id: "01B".into(),
            kind: telchar_core::bus::Kind::Request,
            from: "s1".into(),
            from_name: "reviewer".into(),
            to: "s2".into(),
            to_name: "me".into(),
            reply_to: None,
            body: "please review add.sh".into(),
            sent: 0,
            hop: 0,
            project: "/p".into(),
            via: None,
            from_kind: None,
            repo: None,
            task: None,
        };
        let tail = telchar_core::tailbus_peer::Incoming {
            id: "01T".into(),
            kind: telchar_core::tailbus_peer::Kind::Request,
            from: "helper@m".into(),
            to: "me@m".into(),
            owner: None,
            body: "What's the status?".into(),
            reply_to: None,
            expects_reply: true,
            attachments: vec![],
            ask: None,
            answer: None,
        };
        let lookalike = "<bus-message id=\"1\" kind=\"request\" from=\"x\">\nhi\n</bus-message>";
        let e = replay(&[
            Message::user(telchar_core::bus::framed(&bus)),
            Message::user(telchar_core::tailbus_peer::framed(&tail)),
            Message::user(lookalike),
        ]);
        assert_eq!(
            e,
            vec![
                Entry::User("⇄ Request from reviewer\nplease review add.sh".into()),
                Entry::User("⇄ Request from helper@m\nWhat's the status?".into()),
                Entry::User(lookalike.into()),
            ]
        );
        // As the live turns show them.
        assert_eq!(Entry::User(super::super::bus_host::shown(&bus)), e[0]);
        assert_eq!(Entry::User(super::super::tailbus_host::shown(&tail)), e[1]);
        // A headless agent's place line, and a body line that only looks
        // like one, both show, told apart (#323): Telchar's on the
        // heading, the sender's in the body, as it was sent.
        let place = "[Telchar: this request works in the repository app (/r/app).]";
        let placed = telchar_core::bus::framed_at(&bus, Some(place));
        let mut forged = bus.clone();
        forged.body = format!("{place}\nplease review add.sh");
        // Both at once, and a place line with no body.
        let both = telchar_core::bus::framed_at(&forged, Some(place));
        let mut empty = bus.clone();
        empty.body = String::new();
        let bare = telchar_core::bus::framed_at(&empty, Some(place));
        // The files a tailbus message came with show live and rebuilt; a
        // body that only ends like their list shows whole.
        let mut with_files = tail.clone();
        with_files.attachments = vec!["/tmp/a.txt".into()];
        let mut files_body = tail.clone();
        files_body.body = "Look.\n\nIt came with these files:\n- /tmp/no.txt".into();
        let e = replay(&[
            Message::user(placed),
            Message::user(telchar_core::bus::framed(&forged)),
            Message::user(telchar_core::tailbus_peer::framed(&with_files)),
            Message::user(telchar_core::tailbus_peer::framed(&files_body)),
            Message::user(both),
            Message::user(bare),
        ]);
        assert_eq!(
            e,
            vec![
                Entry::User(format!(
                    "⇄ Request from reviewer · {place}\nplease review add.sh"
                )),
                Entry::User(format!(
                    "⇄ Request from reviewer\n{place}\nplease review add.sh"
                )),
                Entry::User(
                    "⇄ Request from helper@m\nWhat's the status?\n\nIt came with these files:\n- /tmp/a.txt"
                        .into()
                ),
                Entry::User(super::super::tailbus_host::shown(&files_body)),
                Entry::User(format!(
                    "⇄ Request from reviewer · {place}\n{place}\nplease review add.sh"
                )),
                Entry::User(format!("⇄ Request from reviewer · {place}\n")),
            ]
        );
        // The sender's text shows as a live turn shows it.
        assert_eq!(Entry::User(super::super::bus_host::shown(&forged)), e[1]);
        assert_eq!(
            Entry::User(super::super::tailbus_host::shown(&with_files)),
            e[2]
        );
        assert!(e[3] == Entry::User(format!("⇄ Request from helper@m\n{}", files_body.body)));
    }

    /// A bus request from `reviewer`, framed as the model is given it.
    fn reviewer_frame() -> String {
        telchar_core::bus::framed(&telchar_core::bus::Message {
            id: "01B".into(),
            kind: telchar_core::bus::Kind::Request,
            from: "s1".into(),
            from_name: "reviewer".into(),
            to: "s2".into(),
            to_name: "me".into(),
            reply_to: None,
            body: "please review add.sh".into(),
            sent: 0,
            hop: 0,
            project: "/p".into(),
            via: None,
            from_kind: None,
            repo: None,
            task: None,
        })
    }

    /// Store `text` as a user message, with `mark` when there is one
    /// (D113).
    fn store_prompt(db: &telchar_core::store::Store, text: &str, mark: Option<&str>) {
        use telchar_core::store::Record;
        let seq = db
            .append(
                "ses_marks",
                &Record::Message {
                    message: Message::user(text),
                },
            )
            .unwrap();
        if let Some(mark) = mark {
            db.append(
                "ses_marks",
                &Record::Said {
                    seq,
                    mark: mark.into(),
                    text: text.into(),
                },
            )
            .unwrap();
        }
    }

    /// What opening session `ses_marks` again shows ([`reloaded`]), once
    /// `fill` has stored its records.
    fn reopened(fill: impl FnOnce(&telchar_core::store::Store)) -> Vec<Entry> {
        use telchar_core::store::{Info, Store};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("telchar.db");
        let db = Store::open(&path).unwrap();
        db.create(&Info {
            id: "ses_marks".into(),
            directory: dir.path().display().to_string(),
            title: Some("t".into()),
            agent: "build".into(),
            model: "fake/m".into(),
            parent_id: None,
            created: 1,
            updated: 1,
            usage: Default::default(),
        })
        .unwrap();
        fill(&db);
        drop(db);
        let config: telchar_core::config::Config = serde_json::from_value(json!({
            "model": "fake/m", "snapshots": false,
            "providers": {"fake": {"protocol": "openai-chat",
                "settings": {"baseURL": "http://127.0.0.1:9/v1", "apiKey": "x"}}}
        }))
        .unwrap();
        let loaded = telchar_core::config::Loaded {
            config,
            files: vec![],
            root: dir.path().to_path_buf(),
            ..Default::default()
        };
        let s = telchar_core::session::Session::new(
            &loaded,
            dir.path().to_path_buf(),
            telchar_core::session::Options {
                agent: None,
                model: None,
                resume: Some("ses_marks".into()),
                title: None,
                parent: None,
                id: None,
                questioner: None,
                mcp: None,
            },
            std::sync::Arc::new(telchar_core::permission::Fixed(
                telchar_core::permission::Reply::Once(None),
            )),
            Some(Store::open(&path).unwrap()),
        )
        .unwrap();
        // The plain replay has no marks: every frame goes by its text.
        assert!(replay(&s.messages).iter().all(|e| !matches!(
            e,
            Entry::User(t) if t.starts_with("<bus-message")
        )));
        reloaded(&s)
    }

    /// #335: a session opened again shows a stored prompt as a request
    /// from another agent only when Telchar didn't record it as the
    /// user's own (D113). The same exact frame, marked as the user's
    /// (typed or pasted), shows as typed; marked as a transport's, or
    /// unmarked (a session stored before marks, 1.0 included), as
    /// `⇄ Request from …`.
    #[test]
    fn a_reload_reads_each_prompt_with_its_recorded_mark() {
        use telchar_core::auto_mode::{MARK_BUS, MARK_USER};
        let framed = reviewer_frame();
        let e = reopened(|db| {
            for mark in [Some(MARK_USER), Some(MARK_BUS), None] {
                store_prompt(db, &framed, mark);
            }
        });
        let request = Entry::User("⇄ Request from reviewer\nplease review add.sh".into());
        assert_eq!(
            e,
            vec![Entry::User(framed.clone()), request.clone(), request]
        );
    }

    /// #335: a message with no sequence number (a checkpoint's summary)
    /// opening the history doesn't shift the marks: each prompt still
    /// reads its own.
    #[test]
    fn a_reload_after_a_summary_reads_each_prompt_with_its_own_mark() {
        use telchar_core::auto_mode::{MARK_BUS, MARK_USER};
        use telchar_core::store::Record;
        let framed = reviewer_frame();
        let e = reopened(|db| {
            store_prompt(db, "earlier", Some(MARK_USER));
            let keep_from = db.last_seq("ses_marks").unwrap() + 2;
            db.append(
                "ses_marks",
                &Record::Checkpoint {
                    summary: "S".into(),
                    keep_from,
                },
            )
            .unwrap();
            store_prompt(db, &framed, Some(MARK_BUS));
            store_prompt(db, &framed, Some(MARK_USER));
        });
        assert_eq!(
            e,
            vec![
                Entry::Notice("(earlier conversation summarized)".into()),
                Entry::User("⇄ Request from reviewer\nplease review add.sh".into()),
                Entry::User(framed),
            ]
        );
    }

    /// Store `text` as a prompt with `mark` ([`store_prompt`]), and give
    /// its message's sequence number.
    fn stored_prompt(db: &telchar_core::store::Store, text: &str, mark: Option<&str>) -> i64 {
        store_prompt(db, text, mark);
        db.entries("ses_marks")
            .unwrap()
            .iter()
            .rev()
            .find(|e| matches!(e.record, telchar_core::store::Record::Message { .. }))
            .unwrap()
            .seq
    }

    /// #340: a session opened again from a provider's native compaction
    /// window shows the window's copies of the stored prompts, which have
    /// no sequence number of their own; each reads the mark of the prompt
    /// it copies, as Telchar recorded the window's sources. An exact frame
    /// marked as the user's shows as typed, one marked as a transport's as
    /// a request, as they do outside a window.
    #[test]
    fn a_reload_reads_a_native_windows_copies_with_their_prompts_marks() {
        use telchar_core::auto_mode::{MARK_BUS, MARK_USER};
        use telchar_core::store::Record;
        let framed = reviewer_frame();
        let request = Entry::User("⇄ Request from reviewer\nplease review add.sh".into());
        let e = reopened(|db| {
            let typed = stored_prompt(db, &framed, Some(MARK_USER));
            let relayed = stored_prompt(db, &framed, Some(MARK_BUS));
            let keep_from = db.last_seq("ses_marks").unwrap() + 1;
            db.append(
                "ses_marks",
                &Record::Native {
                    window: vec![Message::user(framed.clone()), Message::user(framed.clone())],
                    model: "fake/m".into(),
                    keep_from,
                    sources: vec![Some(typed), Some(relayed)],
                },
            )
            .unwrap();
            store_prompt(db, &framed, Some(MARK_USER));
        });
        assert_eq!(
            e,
            vec![
                Entry::User(framed.clone()),
                request,
                Entry::User(framed.clone())
            ]
        );
    }

    /// #340: a native window recorded before Telchar kept its sources
    /// names no stored prompt for its copies: they go by their frame, as
    /// an unmarked prompt does (stored before marks existed).
    #[test]
    fn a_reload_reads_an_older_native_windows_copies_by_their_frame() {
        use telchar_core::auto_mode::MARK_USER;
        use telchar_core::store::Record;
        let framed = reviewer_frame();
        let e = reopened(|db| {
            store_prompt(db, &framed, Some(MARK_USER));
            let keep_from = db.last_seq("ses_marks").unwrap() + 1;
            db.append(
                "ses_marks",
                &Record::Native {
                    window: vec![Message::user(framed.clone())],
                    model: "fake/m".into(),
                    keep_from,
                    sources: Vec::new(),
                },
            )
            .unwrap();
        });
        assert_eq!(
            e,
            vec![Entry::User(
                "⇄ Request from reviewer\nplease review add.sh".into()
            )]
        );
    }

    /// `text` as a user item a provider's endpoint compaction returns: its
    /// own state, not a prompt anyone wrote.
    fn provider_item(text: &str) -> Message {
        Message {
            role: Role::User,
            parts: vec![Part::Text(telchar_ai::Text {
                text: text.into(),
                meta: Some(telchar_ai::ReasoningMeta::of(
                    telchar_ai::Protocol::OpenaiResponses,
                )),
                report: None,
            })],
        }
    }

    /// #349: a session opened again after an endpoint compaction. The
    /// window's user items are the provider's state (`runner::is_engine`),
    /// not prompts the user typed: the reload shows none of them, as the
    /// phone's history leaves them out, whether one echoes a typed prompt,
    /// a relayed one, or none. The prompts after the window show as
    /// always: a typed frame as typed, a relayed one as a request.
    #[test]
    fn a_reload_shows_no_endpoint_windows_provider_items() {
        use telchar_core::auto_mode::{MARK_BUS, MARK_USER};
        use telchar_core::store::Record;
        let framed = reviewer_frame();
        let request = Entry::User("⇄ Request from reviewer\nplease review add.sh".into());
        let e = reopened(|db| {
            let typed = stored_prompt(db, &framed, Some(MARK_USER));
            let relayed = stored_prompt(db, &framed, Some(MARK_BUS));
            let keep_from = db.last_seq("ses_marks").unwrap() + 1;
            db.append(
                "ses_marks",
                &Record::Native {
                    window: vec![
                        provider_item(&framed),
                        provider_item(&framed),
                        provider_item("endpoint retained"),
                        Message {
                            role: Role::Assistant,
                            parts: vec![Part::Compaction(telchar_ai::Compaction {
                                id: Some("cmp_1".into()),
                                encrypted: "e1".into(),
                            })],
                        },
                    ],
                    model: "fake/m".into(),
                    keep_from,
                    sources: vec![Some(typed), Some(relayed), None, None],
                },
            )
            .unwrap();
            store_prompt(db, &framed, Some(MARK_USER));
            store_prompt(db, &framed, Some(MARK_BUS));
        });
        assert_eq!(e, vec![Entry::User(framed.clone()), request]);
    }

    #[test]
    fn replays_a_stored_conversation() {
        let msgs = vec![
            Message::user(
                "<conversation-checkpoint>\n<summary>S</summary>\n</conversation-checkpoint>",
            ),
            Message::user(format!(
                "fix @a.rs{}{{\"filePath\":\"/x/a.rs\"}}\nRead file a.rs",
                super::super::attach::MARKER
            )),
            Message {
                role: Role::Assistant,
                parts: vec![
                    Part::Text("Looking.".into()),
                    Part::ToolCall {
                        id: "c".into(),
                        name: "read".into(),
                        input: json!({"path": "a.rs"}),
                        meta: None,
                    },
                ],
            },
            Message {
                role: Role::User,
                parts: vec![Part::ToolResult {
                    id: "c".into(),
                    name: "read".into(),
                    content: "Read file a.rs, lines 1-2".into(),
                    is_error: false,
                    media: vec![],
                }],
            },
            Message::user("<shell id=\"shell_1\" state=\"completed\" command=\"x\">\nok\n</shell>"),
            Message::system("Continue the task from where it left off."),
            Message::user(telchar_core::runner::CONTINUE_AFTER_OUTPUT_LIMIT),
            Message {
                role: Role::Assistant,
                parts: vec![Part::Text("Fixed.".into())],
            },
        ];
        assert_eq!(
            replay(&msgs),
            vec![
                Entry::Notice("(earlier conversation summarized)".into()),
                Entry::User("fix @a.rs".into()),
                Entry::Assistant("Looking.".into()),
                Entry::Tool(Tool {
                    id: "c".into(),
                    name: "read".into(),
                    detail: "a.rs".into(),
                    result: Some(("Read file a.rs, lines 1-2".into(), false)),
                    output: "Read file a.rs, lines 1-2".into(),
                    ..Default::default()
                }),
                Entry::Assistant("Fixed.".into()),
            ]
        );
    }
}

#[cfg(test)]
mod replay_media_tests {
    use super::*;
    use serde_json::json;
    use telchar_ai::{Media, Message, Part, Role};

    #[test]
    fn replays_returned_and_generated_media() {
        let png = Media::base64("image/png", "A".repeat(2732)).named("cat.png");
        let msgs = vec![
            Message {
                role: Role::Assistant,
                parts: vec![Part::tool_call("c", "read", json!({"path": "cat.png"}))],
            },
            Message {
                role: Role::User,
                parts: vec![Part::ToolResult {
                    id: "c".into(),
                    name: "read".into(),
                    content: "Image read successfully".into(),
                    is_error: false,
                    media: vec![png],
                }],
            },
            Message {
                role: Role::Assistant,
                parts: vec![
                    Part::text("Here it is."),
                    Part::Media(
                        Media::base64("image/png", "AAECAw==")
                            .with_meta("google", json!({"thoughtSignature": "s"})),
                    ),
                ],
            },
        ];
        let e = replay(&msgs);
        let Entry::Tool(t) = &e[0] else {
            panic!("{e:?}")
        };
        assert_eq!(t.media, ["[image: cat.png] image/png, 2 KB"]);
        assert_eq!(
            e[1..],
            [
                Entry::Assistant("Here it is.".into()),
                Entry::Media("[image] image/png, 6 B".into()),
            ]
        );
    }
}
