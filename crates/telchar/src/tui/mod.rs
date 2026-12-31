//! The interactive terminal UI (`telchar` with no subcommand).
//!
//! The session runs each turn on its own task and talks to the UI through
//! `bridge::Ev` messages; the UI owns the session between turns. Every
//! message is already in the store, so an interrupted turn is recovered by
//! reloading the session.
//!
//! A turn ends when the model answers, even while background commands it
//! started still run. While the UI is idle it waits for one to finish and
//! then resumes the session as a new turn (OpenCode wakes an idle session
//! the same way), so the model acts on the result without a prompt. A
//! prompt sent first reports the finished command itself.

mod agents_host;
mod app;
mod artifacts;
mod artifacts_host;
mod ask;
mod ask_view;
pub(crate) mod attach;
mod attention;
#[cfg(test)]
mod bench;
mod bridge;
mod browse_host;
mod browser;
mod bus_host;
mod cluster_host;
mod complete;
mod context_host;
mod diff;
mod diff_draw;
mod diff_source;
mod diff_tree;
mod diff_view;
pub(crate) mod dirs;
mod editor;
pub(crate) mod effort;
mod leave;
mod mode;
mod mode_host;
mod quit;
mod select;
mod shared_host;
mod tailbus_host;

/// The model spec `--effort LEVEL` runs `base` at, from its variants.
pub(crate) fn effort_spec(base: &str, variants: &[String], level: &str) -> Result<String, String> {
    effort::choose(base, &effort::levels(variants), level)
}
#[cfg(test)]
mod bg_agents_tests;
mod export_view;
mod external;
mod fit;
mod follow;
mod form;
mod group;
mod history;
pub(crate) mod keymap;
mod local_host;
pub(crate) mod login_view;
mod markdown;
mod mcp_view;
mod mention;
mod models;
mod mouse;
#[cfg(test)]
mod mouse_tests;
mod mux;
mod navigation;
mod outside;
mod panel;
#[cfg(test)]
mod parity;
#[cfg(test)]
mod parity_browser;
#[cfg(test)]
mod parity_diff;
#[cfg(test)]
mod parity_form;
#[cfg(test)]
mod parity_groups;
#[cfg(test)]
mod parity_keys;
#[cfg(test)]
mod parity_panel;
#[cfg(test)]
mod parity_prompt;
#[cfg(test)]
mod parity_tabs;
#[cfg(test)]
mod parity_ui;
mod port_view;
pub(crate) mod provider_pick;
mod remote_host;
mod replies;
pub(crate) mod settings;
mod stash;
mod swap;
mod tabs;
mod tabs_host;
pub(crate) mod term;
pub(crate) mod theme;
mod toast;
mod tool_group;
#[cfg(test)]
mod tool_group_tests;
mod turn;
mod usage;
mod view;
mod web_search;

pub(crate) use app::relayed_shown;
#[cfg(test)]
pub(crate) use app::reloaded;
pub(crate) use app::PickItem;
pub(crate) use view::display_safe;

use anyhow::{anyhow, Result};
pub(crate) use app::Entry;
use app::{Action, App, Modal, Pick, Picker};
use bridge::{turn_sink, ChanPrompter, ChanSink, Ev};
use ratatui::crossterm::event::{self, Event, KeyEventKind};
use ratatui::crossterm::execute;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use telchar_core::config::{self, Loaded};
use telchar_core::permission::{Approvals, Asker};
use telchar_core::question::Questioner;
use telchar_core::remote::tap::{self as remote, Hub, Origin, Tap, TapSlot};
use telchar_core::session::{self, Options, Session};
use telchar_core::snapshot::Snapshots;
use telchar_core::store::{self, Store};
use telchar_core::tool::shell::Jobs;
use telchar_core::tool::websearch;
use telchar_core::{agent, command};
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender};

/// How often an open output viewer looks at its command's output.
const SHELL_POLL: Duration = Duration::from_millis(250);

pub struct Opts {
    pub resume: Option<String>,
    pub agent: Option<String>,
    pub model: Option<String>,
    pub prompt: Option<String>,
    pub auto: bool,
    /// `--any-folder`: start outside a repository without asking.
    pub any_folder: bool,
    /// `--permission-mode` (D113): the mode the UI starts in.
    pub permission_mode: Option<telchar_core::permission_mode::Mode>,
}

struct Runner {
    app: App,
    loaded: Loaded,
    cwd: PathBuf,
    tx: UnboundedSender<Ev>,
    asker: Arc<dyn Asker>,
    questioner: Option<Arc<dyn Questioner>>,
    mcp: Arc<telchar_core::mcp::Mcp>,
    agent: Option<String>,
    model: Option<String>,
    session: Option<Session>,
    session_id: String,
    task: Option<tokio::task::JoinHandle<()>>,
    /// The UI's prompter (none with `--auto`), told when a turn is stopping.
    prompter: Option<Arc<ChanPrompter>>,
    /// The current session's "always" approvals, kept across reloads.
    approvals: Approvals,
    /// An interrupted turn is still finishing a blocking call.
    stopping: bool,
    /// `Done` messages of interrupted turns that finished anyway, to ignore.
    skip_done: usize,
    /// Waits, while the UI is idle, for one of the session's background
    /// commands to finish, then sends `Ev::Background`.
    waiter: Option<tokio::task::JoinHandle<()>>,
    /// After an interrupt, how many finished background commands are not
    /// resumed for (see [`Session::idle_wake`]).
    resume_held: Option<usize>,
    /// The current session's background commands, given to every rebuild
    /// of it (interrupt, undo, an agent or model switch), so they outlive
    /// the session object a turn's task dropped. Stopped when its tab is
    /// closed, when the TUI exits, or, with tabs off, when it moves to
    /// another session (`/new`, `/sessions`).
    jobs: Jobs,
    /// The theme selection.
    themes: theme::Themes,
    /// The theme `tui.theme.name` configures (the theme chosen in the UI is
    /// remembered against it).
    configured_theme: Option<String>,
    /// The terminal's mode, when it reported its background.
    detected: Option<theme::doc::Mode>,
    /// The theme to go back to when the theme picker is closed.
    theme_before: Option<String>,
    /// `ctrl+z` was pressed: suspend before the next frame.
    suspend: bool,
    /// `prompt.editor`: edit the prompt in `$EDITOR` before the next frame.
    edit: bool,
    /// Run `claude setup-token` before the next frame, for this sign-in
    /// choice (see `create_token`).
    setup_token: Option<usize>,
    /// Install Claude Code on the terminal before the next frame, for
    /// this sign-in choice (D114, see `setup_claude`).
    claude_setup: Option<usize>,
    /// Claude Code's own login before the next frame, for this choice
    /// (see `claude_login`).
    claude_login: Option<usize>,
    /// Claude Code was just installed: its check's end opens the model
    /// picker on its models.
    after_claude_setup: bool,
    /// Hand the terminal to `telchar` with these arguments before the
    /// next frame (the sign-in picker's ways to sign in elsewhere).
    handoff: Option<Vec<String>>,
    /// The `/mobile` the handoff runs, if it's one that shows the session
    /// on a phone: what remote.db had before it (#448).
    mobile_before: Option<follow::Before>,
    /// Addresses typed in the port dialog that answered but wanted a key:
    /// used in this run, and saved only once a key works there (see
    /// `local_host`).
    pending_base: std::collections::HashMap<String, String>,
    /// An oMLX cluster question waiting for its answer (see
    /// `cluster_host`).
    cluster_ask: Option<cluster_host::Ask>,
    /// Local servers being asked because the user chose one: what's
    /// pasted meanwhile, with no dialog open, waits for the dialog that
    /// answer may open (its key entry), not the prompt (see `local_host`).
    connecting: usize,
    held_pastes: Vec<String>,
    /// `tui.diffs`, which the diff viewer's remembered layout is kept against.
    diffs: settings::Diffs,
    /// The open session tabs; the fields above from `app` to `jobs` are
    /// the shown tab's (see `tabs_host`).
    tabs: tabs_host::Host,
    /// A tab not shown has its state swapped in, to act on one of its
    /// own events: no message from another agent starts its turn there,
    /// and the local bus doesn't follow its session (#512).
    background: bool,
    /// The window title, notifications and program status.
    outside: outside::Outside,
    /// The prompt history file.
    history: history::Store,
    /// Model favourites, recents and variants.
    models: models::Repository,
    /// The model each agent had in each session.
    selections: models::Selections,
    /// The `!command` running, until its turn is done.
    shell_command: Option<String>,
    /// Goals written (`/goal`), for the status line.
    goals: tokio::sync::broadcast::Receiver<telchar_core::plugin::goal::Change>,
    /// The open menu chose a session or folder elsewhere: the UI closes
    /// and starts again there.
    relaunch: Option<browse_host::Relaunch>,
    /// The folder the process was launched in, where `/new` goes back to
    /// (unless `tui.session.new_location` is `inherit`).
    launch: PathBuf,
    new_inherit: bool,
    /// The next `/new` starts here (the open menu chose this folder).
    new_here: bool,
    /// A draft for the next new session (the MCP view's investigation):
    /// put in its input once the session is new, never in the one left
    /// (#219: with tabs off, `/new` may only have asked).
    new_draft: Option<String>,
    /// The sign-in picker's running login: its number, its task, and
    /// where redirects pasted into the picker go.
    login: Option<(
        u64,
        tokio::task::JoinHandle<()>,
        tokio::sync::mpsc::Sender<String>,
    )>,
    /// The number the next login gets.
    login_seq: u64,
    /// The provider the running login signs in to.
    login_provider: Option<String>,
    /// This UI on the local bus (see `bus_host`), following the session
    /// shown.
    bus: Option<telchar_core::bus::Bus>,
    /// Messages from other sessions waiting for a turn.
    /// Each with its place in the arrival order across transports.
    bus_queue: std::collections::VecDeque<(u64, telchar_core::bus::Message)>,
    /// Asks shown for headless agents serving this session's requests
    /// (D101), so a withdrawn one closes.
    bus_asked: Arc<telchar_core::bus::ask::Asked>,
    /// The message the running turn answers, and the id of the session it
    /// runs in (see `tailbus_running`).
    bus_running: Option<(String, telchar_core::bus::Message)>,
    /// `/bus pause`.
    bus_paused: bool,
    /// The UI's calls for its bus member, made one after another (see
    /// `bus_host`, #512).
    bus_ops: Option<UnboundedSender<bus_host::BusJob>>,
    /// The member waits to follow the session shown: what it's on holds
    /// it (a turn there, an ask shown, #512).
    bus_pending: bool,
    /// Closed tabs whose turn is still stopping: the member stays on such
    /// a session until it has (#512).
    bus_closing: std::collections::HashSet<String>,
    /// Messages for the background tab whose turn holds the member, kept
    /// for it until it's shown (#512).
    bus_kept: std::collections::VecDeque<(u64, telchar_core::bus::Message)>,
    /// The channel of the tab running `bus_running`'s turn.
    bus_running_tx: Option<UnboundedSender<Ev>>,
    /// A move of the member the bus refused or never got, and when: tried
    /// again after a while, or on a reconnect (#512).
    bus_failed: Option<(String, std::time::Instant)>,
    /// The sessions whose refused move was said, once each.
    bus_refused_said: std::collections::HashSet<String>,
    /// The session whose turn a peer's cancel is stopping: that stop holds
    /// no waiting messages (#512).
    stop_by_cancel: Option<String>,
    /// The name this UI holds on tailbus (D91, see `tailbus_host`), when
    /// tailbus's launcher started it.
    tailbus_agent: Option<String>,
    /// The MCP server it's on tailbus through.
    tailbus_server: Option<String>,
    /// The model tailbus was last told about.
    tailbus_model: Option<String>,
    /// tailbus messages already taken (delivery is at least once).
    tailbus_seen: std::collections::HashSet<String>,
    /// tailbus messages waiting for a turn.
    /// Each with its place in the arrival order across transports.
    tailbus_queue: std::collections::VecDeque<(u64, telchar_core::tailbus_peer::Incoming)>,
    /// The tailbus message the running turn answers, with the session and
    /// tab it runs in: only that session's turn ending, or being stopped,
    /// ends it (another tab's turn may end first).
    tailbus_running: Option<tailbus_host::Running>,
    /// Marks the tailbus messages this UI has dealt with handled (#507).
    tailbus_acker: Option<telchar_core::tailbus_peer::Acker>,
    /// The requests every session shown here sent over tailbus whose
    /// responses haven't come (#397): one list, since tailbus delivers to
    /// this UI, whichever session it shows.
    tailbus_awaited: telchar_core::relayed::Awaited,
    /// The messages every session shown here answered (#397): one set, so
    /// closing doesn't answer a tailbus request a session already did.
    tailbus_answered: telchar_core::relayed::Answered,
    /// A wake is set for when the limit on turns from other agents has
    /// room again (D125).
    relayed_timer: bool,
    /// The person was told messages wait for that limit, since the queues
    /// last had room.
    relayed_said: bool,
    /// The next message from another agent's place in the order they
    /// came, over every transport: the oldest waiting starts first.
    relayed_seq: u64,
    /// The shown session's count of turns from other agents, kept by its
    /// id across rebuilds (an interrupt, an undo, a model change), which
    /// make a new `Session` (D125).
    relayed_kept: Option<(String, telchar_core::relayed::Limit)>,
    /// The running turn's session's cancelled-request set.
    tailbus_cancels: Option<std::sync::Arc<std::sync::Mutex<std::collections::HashSet<String>>>>,
    /// The `/context-import` in progress.
    context_flow: context_host::Flow,
    /// An `/artifacts save` waiting to be told whether it may replace a
    /// file (D106).
    artifact_pending: Option<artifacts_host::Pending>,
    /// A `/shared save` waiting to be told whether it may replace a file.
    shared_pending: Option<shared_host::Pending>,
    /// The session, title, agent and model the bus last heard about.
    bus_seen: Option<(String, Option<String>, String, String)>,
    /// Remote access: phones follow this UI's sessions through the hub.
    hub: Hub,
    /// The shown tab's session's tap, which its asker and questioner
    /// report to.
    tap_slot: TapSlot,
    /// The running turn told the phones it started (`/compact` doesn't).
    remote_turn: bool,
    /// The running `/compact` went to Claude Code (D119): if it compacted
    /// there, the history didn't change and phones needn't reload.
    compact_in_claude: bool,
    /// The turn about to start is a device's (see `remote_host`).
    from_device: Option<remote_host::FromDevice>,
    /// The id of the turn `remote_start` last started.
    last_turn: Option<String>,
    /// A device's change of agent and model waiting for the shown tab's
    /// turn to end (C3).
    remote_pending: Option<(String, String)>,
    /// What the phones are told stopped the next interrupted turn.
    stop_reason: &'static str,
    /// A session whose Claude Code still runs this agent because a
    /// device's switch away from it waits for its background agents (D109,
    /// Q6): switching back to it needs no restart.
    held_agent: Option<(String, String)>,
    /// The devices following the shown tab (#448): whatever session it
    /// shows next is shown on them too. Kept per tab, in memory.
    followers: Vec<follow::Follower>,
}

/// How often the UI looks again whether its bus member may follow the tab
/// shown, while an ask shown for an agent holds it (#512).
const BUS_RETRY: Duration = Duration::from_millis(500);

/// Whether the UI is on its way out, quitting (`quit`) or starting again
/// in another folder (`relaunching`): no message from another agent starts
/// a turn then (#512). What waits is answered on quitting, or carried to
/// the folder opened.
fn leaving(quit: bool, relaunching: bool) -> bool {
    quit || relaunching
}

#[cfg(test)]
mod leaving_tests {
    /// #512: once the UI quits or starts again elsewhere, nothing starts.
    #[test]
    fn nothing_starts_on_the_way_out() {
        assert!(!super::leaving(false, false));
        assert!(super::leaving(true, false));
        assert!(super::leaving(false, true));
        assert!(super::leaving(true, true));
    }
}

/// How long an interrupt waits for the turn's task to stop. A tool parked
/// in a blocking call only notices the abort when that call returns.
const STOP_WAIT: Duration = Duration::from_secs(10);

fn open_store() -> Option<Store> {
    Store::open(&store::default_path()).ok()
}

impl Runner {
    /// As a session starts, fetch Bifrost's model list for the key afresh
    /// (beside everything else), then refresh an open picker and say so if
    /// the saved list stands in.
    fn fetch_bifrost_models(&self) {
        let Some(f) = telchar_core::providers::bifrost::session_start(&self.loaded.config) else {
            return;
        };
        let tx = self.tx.clone();
        tokio::spawn(async move {
            let notice = crate::cli::bifrost_wait(f).await;
            let _ = tx.send(Ev::LocalModels);
            if let Some(n) = notice {
                let _ = tx.send(Ev::Notice(n));
            }
        });
    }

    fn make(&self, resume: Option<String>) -> Result<Session> {
        self.make_as(resume, None)
    }

    /// [`Runner::make`], for a session not stored yet that keeps `id`
    /// (#447). `None` gives a new one.
    fn make_as(&self, resume: Option<String>, id: Option<String>) -> Result<Session> {
        self.fetch_bifrost_models();
        let mut s = Session::new(
            &self.loaded,
            self.cwd.clone(),
            Options {
                agent: self.agent.clone(),
                model: self.model.clone(),
                resume,
                title: None,
                parent: None,
                id,
                questioner: self.questioner.clone(),
                mcp: Some(self.mcp.clone()),
            },
            self.asker.clone(),
            open_store(),
        )?;
        s.share_approvals(self.approvals.clone());
        s.adopt_jobs(self.jobs.clone());
        // The terminal waits for an answer to a background agent's prompt
        // between turns, as Claude Code's own does (D109, Q2).
        s.answer_claude_between_turns();
        // A person watches here: at a step limit they set, the turn asks
        // to go on (D120).
        s.ask_at_step_limit();
        Ok(s)
    }

    /// Start over with no approvals, for a different session.
    fn forget_approvals(&mut self) {
        self.approvals = Approvals::default();
    }

    /// With tabs off, leaving the current session for another: stop its
    /// background commands (the TUI then shows and wakes one session only,
    /// so nothing would report them) and start the next one with none.
    fn end_jobs(&mut self) {
        self.stop_waiting();
        self.resume_held = None;
        let old = std::mem::take(&mut self.jobs);
        tokio::spawn(async move { old.stop_all().await });
    }

    /// Install a session and refresh the header (and transcript when continuing).
    fn install(&mut self, mut s: Session, replay: bool) {
        // Opening a session is a use of it (D105, D106).
        s.touch_bucket();
        // The same session, rebuilt, keeps counting its turns from other
        // agents (D125).
        let limit = carried_limit(&mut self.relayed_kept, &s.id, s.relayed_limit());
        s.set_relayed_limit(limit);
        // Its tailbus requests' responses are known as its own, and what
        // it answered is known to every session here (#397).
        s.set_relayed_awaited(self.tailbus_awaited.clone());
        s.set_answers(self.tailbus_answered.clone());
        self.bus_follow(&mut s);
        if s.id != self.session_id && !self.session_id.is_empty() {
            // This tab moved to another session: the phones see the old
            // one closed.
            self.tap_slot.get().release();
        }
        let switched = s.id != self.session_id;
        self.mode_installed(&mut s);
        self.tap_slot.set(self.hub.tap(&s));
        self.tap_slot.get().permission_mode(self.app.modes.wire());
        if switched && !self.followers.is_empty() {
            // The phones following this tab follow it to its new session
            // (#448); a rebuild that keeps the id needs nothing.
            self.followers = follow::current(&self.followers);
            follow::follow(&s.id, self.followers.clone(), &self.hub, &self.tx);
        }
        self.selections.record(&s.id, &s.agent.id, &s.model_spec);
        self.app.header.agent = s.agent.name.clone();
        self.app.header.next_agent = self
            .next_agent(&s.agent.id, 1)
            .and_then(|id| telchar_core::agent::resolve(&self.loaded.config, &id).map(|a| a.name));
        self.app.header.model = format!("{}/{}", s.model.provider_id, s.model.model_id);
        self.app.header.session = s.id.clone();
        self.app.parent = s.parent().map(str::to_string);
        self.app.goal = telchar_core::plugin::goal::shared()
            .get(&s.id)
            .map(|g| g.status);
        self.app.header.title = s.title.clone();
        self.app.header.context_limit = s.model.context;
        self.app.header.cost = self.loaded.config.cost(&self.app.header.model);
        if s.id != self.session_id {
            self.app.context = 0;
            self.app.usage_log = Default::default();
        }
        self.app.usage = s.usage;
        self.app.spend = s.spend();
        if replay {
            self.app.set_entries(app::reloaded(&s));
        }
        self.learn_mentions();
        self.session_id = s.id.clone();
        self.session = Some(s);
    }

    /// Look up the titles of the sessions the transcript mentions that
    /// are not known yet.
    fn learn_mentions(&mut self) {
        let ids = self.app.unknown_mentions();
        if ids.is_empty() {
            return;
        }
        let db = open_store();
        for id in ids {
            let title = db.as_ref().and_then(|db| {
                let info = db.get(&id).ok().flatten()?;
                if db.archived(&id).ok().flatten().is_some() {
                    return None;
                }
                Some(
                    info.title
                        .unwrap_or_else(|| tabs::NEW_SESSION_TITLE.to_string()),
                )
            });
            self.app.session_labels.insert(id, title);
        }
    }

    /// Reload the current session from the store (or, if it was never
    /// saved, start it afresh under the same id), with this tab's agent
    /// and model. A rebuild for any other reason than a choice (a stop,
    /// an undo) records nothing: the stored selection stays what was last
    /// chosen, here or in another process on the same session (#370).
    fn reload(&mut self) -> Result<()> {
        self.rebuild(false)
    }

    /// [`Runner::reload`] for a choice the user made (the model picker,
    /// `/model`, an agent or mode switch, a phone's change): a stored
    /// session records it, so `-s` and automations keep it.
    fn reload_chosen(&mut self) -> Result<()> {
        self.rebuild(true)
    }

    fn rebuild(&mut self, chosen: bool) -> Result<()> {
        let db = open_store();
        let stored = db
            .as_ref()
            .and_then(|db| db.get(&self.session_id).ok().flatten())
            .is_some();
        // One not stored yet (nothing sent) keeps its id, as Claude Code
        // keeps its across `/model`: the phones it was shown on, its bus
        // registration and whatever else is keyed on it follow it (#447).
        // One deleted elsewhere since it was stored doesn't come back.
        let was_stored = self.session.as_ref().is_none_or(|s| s.stored());
        let s = match rebuilt_as(stored, &self.session_id, was_stored) {
            Rebuilt::Resume(id) => self.make(Some(id))?,
            Rebuilt::Keep(id) => self.make_as(None, Some(id))?,
            Rebuilt::New => self.make(None)?,
        };
        if let Some(db) = db.filter(|_| stored && chosen) {
            let _ = db.set_selection(&s.id, &s.agent.id, &s.model_spec);
        }
        self.install(s, stored);
        Ok(())
    }

    /// Tell the phones a turn starts; the tap its events go to.
    fn remote_start(&mut self, origin: Origin, text: Option<&str>) -> Tap {
        let t = self.tap_slot.get();
        let id = match &self.from_device {
            // A device's: its origin, and its text exactly as sent.
            Some(d) => {
                t.turn_start_with(&d.origin, Some(&d.text), d.client_id.as_deref(), &d.photos)
            }
            None => t.turn_start(&origin, text),
        };
        self.last_turn = Some(id);
        self.remote_turn = true;
        t
    }

    /// Undo the shown session's latest turn (or redo the latest undo),
    /// reload it, and tell the phones its history changed. `None` when
    /// there was nothing to do; an error without snapshots.
    pub(super) fn undo_redo(
        &mut self,
        undo: bool,
    ) -> Result<Option<telchar_core::snapshot::Restored>> {
        let db = open_store().ok_or_else(|| anyhow!("the session store is unavailable"))?;
        let root = config::project_root(&self.cwd);
        let snaps = Snapshots::for_project(&root)
            .ok_or_else(|| anyhow!("snapshots are not kept for {}", root.display()))?;
        let changes = if undo {
            session::undo(&db, &self.session_id, &snaps)?
        } else {
            session::redo(&db, &self.session_id, &snaps)?
        };
        if changes.is_some() {
            self.reload()?;
            if let Some(s) = &self.session {
                self.tap_slot.get().history_changed(s);
            }
        }
        Ok(changes)
    }

    /// Undo (or redo) the shown session's latest turn and say what it did.
    pub(super) fn undo_redo_said(&mut self, undo: bool) -> Result<()> {
        let name = if undo { "undo" } else { "redo" };
        match self.undo_redo(undo)? {
            Some(ch) => {
                let files: Vec<String> = ch.iter().map(|c| c.path.clone()).collect();
                let mut said = format!(
                    "{} the latest turn; {} file(s)",
                    if undo { "undid" } else { "redid" },
                    ch.len(),
                );
                if !files.is_empty() {
                    said.push_str(&format!(": {}", files.join(", ")));
                }
                if let Some(note) = ch.note() {
                    said.push_str(&format!(". {note}"));
                }
                self.app.notice(said);
            }
            None => self.app.notice(format!("nothing to {name}")),
        }
        Ok(())
    }

    /// Whether an undo (or redo) of the shown session would change
    /// anything, so its question is never asked for nothing; when the
    /// store can't tell, it may.
    pub(super) fn history_possible(&self, undo: bool) -> bool {
        let Some(db) = open_store() else {
            return true;
        };
        match db.entries(&self.session_id) {
            Ok(entries) if undo => telchar_core::store::undo_target(&entries).is_some(),
            Ok(entries) => telchar_core::store::redo_target(&entries).is_some(),
            Err(_) => true,
        }
    }

    /// Compact the shown session on a task of its own.
    pub(super) fn compact_now(&mut self) {
        let Some(mut s) = self.session.take() else {
            return;
        };
        self.app.busy = true;
        self.compact_in_claude = s.claude_compacts();
        let tx = self.tx.clone();
        let cwd = s.cwd.clone();
        self.task = Some(tokio::spawn(async move {
            let mut sink = ChanSink::new(tx.clone(), cwd);
            let result = s.compact(&mut sink).await.map_err(|e| format!("{e:#}"));
            let _ = tx.send(Ev::Done {
                result,
                session: Box::new(s),
            });
        }));
    }

    /// Run a custom or MCP command: its prompt (an MCP prompt fetched
    /// first, `` !`cmd` `` output filled in) sent, or run in a child session.
    fn submit_command(&mut self, shown: String, c: command::Command, args: String) {
        if self.app.busy {
            self.app
                .notice("A turn is still running. Press Esc to interrupt it first.");
            return;
        }
        let Some(mut s) = self.session.take() else {
            self.app.error("no session");
            return;
        };
        // A prompt is a use of the session (D105, D106).
        s.touch_bucket();
        self.app.entries.push(Entry::User(shown.clone()));
        self.app.start_turn();
        let tap = self.remote_start(Origin::terminal(), Some(&shown));
        // A device's photos go with the command's prompt.
        let media = self.device_media();
        let tx = self.tx.clone();
        let cwd = s.cwd.clone();
        self.task = Some(tokio::spawn(async move {
            let mut sink = turn_sink(tx.clone(), cwd, &tap);
            let result = s
                .run_command(&shown, &c, &args, media, &mut sink)
                .await
                .map_err(|e| format!("{e:#}"));
            let _ = tx.send(Ev::Done {
                result,
                session: Box::new(s),
            });
        }));
    }

    fn submit(&mut self, shown: String, text: String, media: Vec<telchar_ai::Media>) {
        if self.app.busy {
            self.app
                .notice("A turn is still running. Press Esc to interrupt it first.");
            return;
        }
        let Some(mut s) = self.session.take() else {
            self.app.error("no session");
            return;
        };
        // A prompt is a use of the session (D105, D106).
        s.touch_bucket();
        // The prompt as typed, not as expanded for the model (S7, S25).
        let tap = self.remote_start(Origin::terminal(), Some(&shown));
        s.set_typed(&shown);
        self.app.entries.push(Entry::User(shown));
        self.app.start_turn();
        let tx = self.tx.clone();
        let cwd = s.cwd.clone();
        self.task = Some(tokio::spawn(async move {
            let mut sink = turn_sink(tx.clone(), cwd, &tap);
            let result = s
                .prompt_with(&text, media, &mut sink)
                .await
                .map_err(|e| format!("{e:#}"));
            let _ = tx.send(Ev::Done {
                result,
                session: Box::new(s),
            });
        }));
    }

    /// Run `!command` as the user (OpenCode's shell mode): shown as a shell
    /// row, recorded for the model's next step, no model call.
    fn user_shell(&mut self, command: String) {
        if self.app.busy {
            self.app
                .notice("A turn is still running. Press Esc to interrupt it first.");
            return;
        }
        let Some(mut s) = self.session.take() else {
            self.app.error("no session");
            return;
        };
        self.app.busy = true;
        self.shell_command = Some(command.clone());
        let tap = self.remote_start(Origin::terminal(), None);
        let tx = self.tx.clone();
        let cwd = s.cwd.clone();
        self.task = Some(tokio::spawn(async move {
            use telchar_core::session::Sink;
            let mut sink = turn_sink(tx.clone(), cwd, &tap);
            let id = format!("user-shell-{}", session::new_id());
            sink.tool_start(&id, "shell", &serde_json::json!({"command": command}));
            let result = match s.shell(&command).await {
                Ok(ran) => {
                    let shown = telchar_core::user_shell::parse(&ran.text)
                        .map_or(ran.output.clone(), |v| v.text);
                    sink.tool_end(&id, "shell", &shown, ran.failed());
                    Ok(())
                }
                // It could not run: the prompt comes back (see `shell_failed`).
                Err(e) => {
                    sink.tool_end(&id, "shell", &format!("{e:#}"), true);
                    Err(format!("{e:#}"))
                }
            };
            let _ = tx.send(Ev::Done {
                result,
                session: Box::new(s),
            });
        }));
    }

    /// Run a native command (`/review`, `/calibrate`) on a task; its report
    /// joins the session as an exchange.
    fn native(&mut self, name: &str, args: &str) {
        if self.app.busy {
            self.app
                .notice("A turn is still running. Press Esc to interrupt it first.");
            return;
        }
        let Some(mut s) = self.session.take() else {
            self.app.error("no session");
            return;
        };
        let shown = if args.is_empty() {
            format!("/{name}")
        } else {
            format!("/{name} {args}")
        };
        self.app.entries.push(Entry::User(shown.clone()));
        self.app.start_turn();
        let env = telchar_core::review::Env::new(
            &self.loaded,
            s.cwd.clone(),
            Some(s.model_spec.clone()),
            Some(store::default_path()),
            Some(s.id.clone()),
            None,
        );
        let tap = self.remote_start(Origin::terminal(), Some(&shown));
        let (tx, name, args) = (self.tx.clone(), name.to_string(), args.to_string());
        self.task = Some(tokio::spawn(async move {
            let notes = tx.clone();
            let progress = move |m: String| {
                let _ = notes.send(Ev::Notice(m));
            };
            let result =
                match telchar_core::review::run_command(&name, &args, &env, &progress).await {
                    Ok((report, usage)) => {
                        let _ = tx.send(Ev::Text(report.clone()));
                        tap.push(serde_json::json!({"type": "text", "delta": report}));
                        s.append_exchange(&shown, &report, &usage)
                            .map_err(|e| format!("{e:#}"))
                    }
                    Err(e) => Err(format!("{e:#}")),
                };
            let _ = tx.send(Ev::Done {
                result,
                session: Box::new(s),
            });
        }));
    }

    /// Stop the running turn and reload the session from the store. The
    /// task is awaited first: until it stops it can still record a result
    /// (a declined permission), and a session reloaded before that would
    /// see the call unanswered and answer it a second time.
    async fn interrupt(&mut self) {
        if self.stopping {
            self.app
                .notice("still stopping the interrupted turn; it reloads when it ends");
            return;
        }
        if let Some(p) = &self.prompter {
            p.set_stopping(true);
        }
        // An auto mode check waiting on its model ends at once (#482).
        telchar_core::auto_mode::stop_checks(&self.session_id);
        self.app.cancel_modal();
        // Requests this turn sent headless agents, still unanswered, are
        // called off: an agent serving one stops, and one still waiting is
        // dropped. Earlier turns' go on (D101), and other tabs'. The
        // broker takes a cancel only from the request's sender, so they go
        // as this tab's session, in the UI's queue for its member: ahead of
        // the move to the tab shown that the stop may let go (#520).
        if self.task.is_some() {
            if let Some(b) = self.bus.clone() {
                let tx = self.tx.clone();
                let session = self.session_id.clone();
                // The turn stopped now: another may begin before the
                // queue gets to these, and its requests aren't this one's.
                let turn = b.turn_of(&session);
                self.bus_spawn(async move {
                    let done = b.cancel_turn(&session, turn).await;
                    if !done.is_empty() {
                        let _ = tx.send(Ev::Notice(format!(
                            "⇄ cancelled this turn's request{} to headless agents: {}",
                            if done.len() == 1 { "" } else { "s" },
                            done.join(", ")
                        )));
                    }
                });
            }
        }
        if let Some(mut t) = self.task.take() {
            t.abort();
            match tokio::time::timeout(STOP_WAIT, &mut t).await {
                // It ended before the abort landed; its `Done` is queued.
                Ok(Ok(())) => self.skip_done += 1,
                Ok(Err(_)) => {}
                Err(_) => {
                    self.stopping = true;
                    let tx = self.tx.clone();
                    self.task = Some(tokio::spawn(async move {
                        let _ = t.await;
                        let _ = tx.send(Ev::Stopped);
                    }));
                    self.app.notice(
                        "stopping: a tool is still finishing; the session reloads when it ends",
                    );
                    return;
                }
            }
        }
        self.stopped();
    }

    /// The interrupted turn has stopped: reload its session.
    fn stopped(&mut self) {
        if let Some(p) = &self.prompter {
            p.set_stopping(false);
        }
        self.stopping = false;
        self.task = None;
        self.app.busy = false;
        self.app.ended = Some(app::TurnEnd::Interrupted);
        self.app.end_turn(true);
        self.app.drop_forming();
        self.app.notice("interrupted");
        let reason = std::mem::replace(&mut self.stop_reason, "interrupted");
        if std::mem::take(&mut self.remote_turn) {
            self.tap_slot.get().end_stopped(reason);
        }
        if let Err(e) = self.reload() {
            self.app.error(format!("{e:#}"));
        }
        // A mode chosen meanwhile (Shift+Tab into or out of Plan, a
        // phone's, D113) applies now, as at a turn's end.
        self.mode_after_turn();
        self.apply_remote_pending();
        self.tap_slot.get().idle();
        // The user stopped the turn: commands that already finished wait
        // for the next prompt (or another to finish) instead of resuming
        // the session at once, which after an interrupted resume would
        // restart it.
        self.resume_held = self.session.as_ref().map(|s| s.background_finished());
        // A stop a peer's cancel caused holds nothing: the next message may
        // start (#512).
        let by_cancel = self.stop_by_cancel.as_deref() == Some(self.session_id.as_str());
        if by_cancel {
            self.stop_by_cancel = None;
        }
        self.bus_interrupted(!by_cancel);
        self.tailbus_interrupted(!by_cancel);
        // Stopped in a tab not shown: the member may follow the tab shown
        // now (#512).
        if self.background {
            let _ = self.tabs.main().send(Ev::RelayedNext);
        } else if by_cancel {
            self.relayed_next();
        }
    }

    /// The tab of `session` was closed: a turn it ran for another agent's
    /// message, over either transport, is over (a request is told it was
    /// stopped; anything else stays open, to come again), and the next
    /// message may start in the tab shown now.
    fn relayed_tab_closed(&mut self, session: &str) {
        let bus = self.bus_tab_closed(session);
        let tailbus = self.tailbus_tab_closed(session);
        if bus || tailbus {
            self.relayed_next();
        }
    }

    /// Whether a turn a message from another agent started runs, over any
    /// transport: no other transport's message starts one meanwhile.
    fn relayed_running(&self) -> bool {
        self.bus_running.is_some() || self.tailbus_running.is_some()
    }

    /// Messages from other agents waiting for a turn, over every
    /// transport.
    fn relayed_waiting(&self) -> usize {
        self.bus_queue.len() + self.bus_kept.len() + self.tailbus_queue.len()
    }

    /// The next place in the arrival order of messages from other agents.
    fn relayed_arrived(&mut self) -> u64 {
        self.relayed_seq += 1;
        self.relayed_seq
    }

    /// Which queue's front came first (D125: they start in order).
    fn relayed_first(&self) -> Option<First> {
        first(
            // A bus message waiting for another session's tab holds up
            // nothing here (#512).
            self.bus_queue
                .front()
                .filter(|(_, m)| m.to == self.session_id)
                .map(|(n, _)| *n),
            self.tailbus_queue.front().map(|(n, _)| *n),
        )
    }

    /// Start the next message from another agent that waits, whichever
    /// transport carried it, the oldest first, in the tab shown (D125):
    /// called from a tab not shown, it asks the tab shown to look, on the
    /// UI's own channel (#512). Called wherever the session comes back or
    /// room opens, so no queue is left waiting. Nothing starts once the
    /// UI is closing or starting again elsewhere: what waits is answered,
    /// or carried there.
    fn relayed_next(&mut self) {
        if self.background {
            let _ = self.tabs.main().send(Ev::RelayedNext);
            return;
        }
        if leaving(self.app.quit, self.relaunch.is_some()) {
            return;
        }
        self.bus_next();
        self.tailbus_next();
    }

    /// Whether the session shown may start a turn for another agent's
    /// message now, by the limit on them (D125): 30 in any 10 minutes.
    /// When it may not, the messages wait in their queues; the person is
    /// told once, and both queues are tried again when there is room.
    fn relayed_room(&mut self) -> bool {
        let Some(wait) = self.session.as_ref().and_then(|s| s.relayed_limit().wait()) else {
            if self.relayed_waiting() <= 1 {
                self.relayed_said = false;
            }
            return true;
        };
        if !self.relayed_said {
            self.relayed_said = true;
            let line = telchar_core::relayed::limit::waiting_line(self.relayed_waiting(), wait);
            self.relayed_notice(line);
        }
        if !self.relayed_timer {
            self.relayed_timer = true;
            // The UI's own channel: a tab closed meanwhile can't lose the
            // wake (#512).
            let tx = self.tabs.main();
            tokio::spawn(async move {
                tokio::time::sleep(wait).await;
                let _ = tx.send(Ev::RelayedRoom);
            });
        }
        false
    }

    /// A line about messages from other agents (D125): in the transcript,
    /// and to the phones as a plain `notice` event.
    fn relayed_notice(&mut self, line: String) {
        self.notice_everywhere(line);
    }

    /// A notice in the transcript that the phones get too, as a plain
    /// `notice` event with the same text.
    fn notice_everywhere(&mut self, line: String) {
        notice_to(&self.tap_slot.get(), &mut self.app, line);
    }

    /// Keep the status line's background count current and, while idle,
    /// resume the session when one of its background commands has
    /// finished, or wait for one that still runs. Called before every
    /// redraw; a turn in progress reports finished commands itself.
    fn watch_background(&mut self) {
        self.watch_agents();
        self.watch_mode();
        let Some(s) = &self.session else {
            // The session is on a turn's task: keep the last count.
            self.stop_waiting();
            return;
        };
        self.app.background = s.background_running();
        if self.app.busy || self.stopping {
            self.stop_waiting();
            return;
        }
        let wake = s.idle_wake(&mut self.resume_held);
        if wake == session::IdleWake::Resume {
            self.stop_waiting();
            self.resume_background();
            return;
        }
        if self.waiter.as_ref().is_some_and(|w| !w.is_finished()) {
            return;
        }
        let (reaper, tx) = (s.reaper(), self.tx.clone());
        self.waiter = match wake {
            // A resume failed: try again once it has backed off.
            session::IdleWake::At(due) => Some(tokio::spawn(async move {
                tokio::time::sleep_until(due.into()).await;
                let _ = tx.send(Ev::Background);
            })),
            session::IdleWake::Finish(seen) => Some(tokio::spawn(async move {
                reaper.wait_more(seen).await;
                let _ = tx.send(Ev::Background);
            })),
            session::IdleWake::Resume | session::IdleWake::Idle => None,
        };
    }

    /// Start the loads the diff viewer asked for, and remember its layout
    /// when it changed.
    fn pump_diff(&mut self) {
        for req in self.app.take_diff_requests() {
            let tx = self.tx.clone();
            let root = config::project_root(&self.cwd);
            let session = self.session_id.clone();
            tokio::task::spawn_blocking(move || {
                let turn = || {
                    let db = open_store().ok_or("the session store is unavailable")?;
                    let snaps = Snapshots::for_project(&root)
                        .ok_or_else(|| format!("snapshots are not kept for {}", root.display()))?;
                    diff_source::turn_diff(&db, &session, &snaps)
                };
                let src = diff_view::Git(turn);
                let _ = tx.send(Ev::Diff(Box::new(diff_view::run(req.job, req.seq, &src))));
            });
        }
        if std::mem::take(&mut self.app.diff_prefs_changed) {
            let text = diff_view::remember_text(&self.diffs, self.app.diff_prefs);
            let _ = telchar_core::paths::write_private(&diff_view::state_file(), text.as_bytes());
        }
    }

    fn stop_waiting(&mut self) {
        if let Some(w) = self.waiter.take() {
            w.abort();
        }
    }

    /// Resume the idle session for its finished background commands, as a
    /// turn of its own (Esc interrupts it like any other).
    fn resume_background(&mut self) {
        let Some(mut s) = self.session.take() else {
            return;
        };
        self.app.start_turn();
        let tap = self.remote_start(Origin::resumed(), None);
        let tx = self.tx.clone();
        let cwd = s.cwd.clone();
        self.task = Some(tokio::spawn(async move {
            let mut sink = turn_sink(tx.clone(), cwd, &tap);
            let result = s
                .resume_background(&mut sink)
                .await
                .map_err(|e| format!("{e:#}"));
            let _ = tx.send(Ev::Done {
                result,
                session: Box::new(s),
            });
        }));
    }

    fn idle_or_say(&mut self) -> bool {
        if self.app.busy {
            self.app
                .notice("Wait for the current turn to finish, or press Esc to interrupt it.");
            return false;
        }
        true
    }

    fn slash(&mut self, name: &str, args: &str) -> Result<()> {
        let Some(name) = builtin(name, args) else {
            return self.command(name, args);
        };
        match name {
            "exit" | "quit" | "q" => self.leave(leave::Leave::Quit),
            "upgrade" => self.upgrade_command(),
            "help" => self.app.open(Modal::Help(0)),
            "export" => self
                .app
                .open(Modal::Export(Box::new(export_view::ExportView::new(
                    &self.session_id,
                    &self.cwd,
                    self.app.show_reasoning,
                )))),
            "themes" | "theme" => self.theme_command(args),
            "login" => self.open_login(),
            "clear" => self.app.set_entries(Vec::new()),
            "editor" => self.edit = true,
            "mouse" => self.mouse_command(args)?,
            "web-search" => self.web_search_command(args),
            "shared" => self.shared_command(args),
            "artifacts" => self.artifacts_command(args),
            "diff" => {
                let dir = self
                    .session
                    .as_ref()
                    .map(|s| s.cwd.clone())
                    .unwrap_or_else(|| self.cwd.clone());
                self.app.toggle_diff(dir);
            }
            "thinking" => {
                self.app.show_reasoning = !self.app.show_reasoning;
                self.app.notice(format!(
                    "reasoning {}",
                    if self.app.show_reasoning {
                        "shown"
                    } else {
                        "hidden"
                    }
                ));
            }
            "verbosity" => {
                let arg = args.trim();
                if arg.is_empty() {
                    self.app.verbosity = self.app.verbosity.next();
                } else {
                    match group::Verbosity::parse(&arg.to_ascii_lowercase()) {
                        Some(v) => self.app.verbosity = v,
                        None => anyhow::bail!("verbosity is low, medium or high, not {arg}"),
                    }
                }
                self.app
                    .notice(format!("verbosity: {}", self.app.verbosity.key()));
            }
            // As OpenCode's `session.new_location: "launch"`: a new session
            // starts where the UI was launched.
            "new"
                if !self.new_inherit
                    && !std::mem::take(&mut self.new_here)
                    && !browse_host::same_dir(&self.launch, &self.cwd) =>
            {
                self.relaunch(self.launch.clone(), None)
            }
            "new" if self.tabs.on() => self.new_tab(),
            // Tabs off: the session is left, so its background commands
            // and agents would stop: asked first (D109, Q3, #219).
            "new" if self.idle_or_say() => {
                let draft = self.new_draft.take();
                if !self.ask_leave_session(leave::Away::New(draft.clone())) {
                    self.new_session_now(draft)?;
                }
            }
            "sessions" if self.tabs.on() || self.idle_or_say() => {
                let db = open_store();
                let list = db
                    .as_ref()
                    .map(|db| folder_sessions(db, &self.cwd))
                    .transpose()?
                    .unwrap_or_default();
                // A bucket whose unsaved items expire within 7 days is
                // flagged (D106).
                let (buckets, now) = (telchar_core::session_bucket::Buckets::here(), store::now());
                let items = list
                    .into_iter()
                    .map(|i| {
                        let flag = db
                            .as_ref()
                            .and_then(|db| artifacts::flag_for(db, &buckets, &i.id, now))
                            .map(|f| format!(" · {f}"))
                            .unwrap_or_default();
                        PickItem {
                            current: i.id == self.session_id,
                            label: i.title.clone().unwrap_or_else(|| "(untitled)".into()),
                            detail: format!(
                                "{} · {}{}{flag}",
                                ago(i.updated),
                                i.id,
                                self.tab_note(&i.id)
                            ),
                            id: i.id,
                        }
                    })
                    .collect();
                self.app
                    .open(Modal::Picker(Picker::new(Pick::Session, "Sessions", items)));
            }
            "context-import" if self.idle_or_say() => self.context_import(args)?,
            "open" | "projects" | "project" => self.open_browser(),
            "worktrees" => self.open_worktrees(),
            "fork" if self.idle_or_say() => {
                let Some(s) = &self.session else {
                    return Ok(());
                };
                if !s.seqs().iter().any(Option::is_some) {
                    self.app.notice("nothing to fork yet");
                    return Ok(());
                }
                let mut items = vec![PickItem {
                    current: false,
                    label: "the whole session".into(),
                    detail: "through the latest message".into(),
                    id: String::new(),
                }];
                // Your prompts, newest first: the fork stops before the one picked.
                let prompts = telchar_core::fork::user_prompts(&s.messages, s.seqs())
                    .into_iter()
                    .filter_map(|(seq, m)| Some((prompt_text(m)?, seq)));
                let mut prompts: Vec<_> = prompts.collect();
                prompts.reverse();
                items.extend(prompts.into_iter().map(|(text, seq)| PickItem {
                    current: false,
                    label: text.lines().next().unwrap_or("").chars().take(80).collect(),
                    detail: format!("before message {seq}"),
                    id: seq.to_string(),
                }));
                self.app
                    .open(Modal::Picker(Picker::new(Pick::Fork, "Fork", items)));
            }
            // With background agents running, the new history needs a new
            // Claude Code process: asked first (#212).
            "undo" | "redo" | "compact" if self.idle_or_say() => {
                if let Some(change) = agents_host::history_slash(name) {
                    self.history_command(change)?;
                }
            }
            "agent" if self.idle_or_say() => {
                if args.is_empty() {
                    let current = self.current_agent();
                    let items = agent::list(&self.loaded.config)
                        .into_iter()
                        .filter_map(|id| agent::resolve(&self.loaded.config, &id))
                        .map(|a| PickItem {
                            current: a.id == current,
                            label: a.id.clone(),
                            detail: if a.mode == "subagent" {
                                format!("(subagent) {}", a.description)
                            } else {
                                a.description.clone()
                            },
                            id: a.id,
                        })
                        .collect();
                    self.app
                        .open(Modal::Picker(Picker::new(Pick::Agent, "Agents", items)));
                } else {
                    self.app.modes.after_plan = None;
                    self.set_agent(args)?;
                }
            }
            "model" if self.idle_or_say() => {
                if args.is_empty() {
                    self.open_model_picker();
                } else {
                    self.set_model(args)?;
                }
            }
            "provider" if self.idle_or_say() => {
                if args.is_empty() {
                    self.open_provider_picker();
                } else {
                    self.choose_provider(args.trim())?;
                }
            }
            "variant" if self.idle_or_say() => self.set_variant(args)?,
            "bus" => self.bus_command(args),
            "mobile" => self.mobile_command(args),
            "effort" if self.idle_or_say() => {
                if args.trim().is_empty() {
                    self.open_effort_picker();
                } else {
                    self.set_effort(args);
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// Run a custom, native or MCP command. Their names, unlike the
    /// built-ins', are matched exactly, as in OpenCode.
    fn command(&mut self, other: &str, args: &str) -> Result<()> {
        let all = crate::all_commands_with(&self.cwd, &self.loaded, &self.mcp);
        let c = match all.get(other) {
            Some(c) => c.clone(),
            None if builtin(other, "").is_some() => {
                return Err(anyhow!("/{other} takes no arguments"));
            }
            None => return Err(anyhow!("unknown command /{other}; /help lists commands")),
        };
        if c.native {
            self.native(other, args);
            return Ok(());
        }
        if let Some(n) = c.agent_notice(other) {
            self.app.notice(n);
        }
        let mut rebuild = false;
        // A subagent command runs in a child session and leaves this one's
        // agent and model alone.
        let child = c.runs_as_subagent(&self.loaded.config);
        if !child && c.agent.is_some() && c.agent != self.agent {
            self.agent = c.agent.clone();
            rebuild = true;
        }
        if !child && c.model.is_some() && c.model != self.model {
            self.model = c.model.clone();
            rebuild = true;
        }
        if rebuild {
            self.reload_chosen()?;
        }
        let shown = if args.is_empty() {
            format!("/{other}")
        } else {
            format!("/{other} {args}")
        };
        self.submit_command(shown, c, args.to_string());
        Ok(())
    }

    /// Switch to agent `id`. On Claude Code its system prompt needs a new
    /// process: with background agents running, it asks first (D109, Q6).
    fn set_agent(&mut self, id: &str) -> Result<()> {
        let held = self
            .held_agent
            .as_ref()
            .filter(|(s, _)| *s == self.session_id)
            .map(|(_, a)| a.as_str());
        match agents_host::switch(&self.current_agent(), id, held, self.app.agents.len()) {
            agents_host::Switch::Ask => {
                if self.ask_restart(agents_host::Restart::Agent(id.into())) {
                    return Ok(());
                }
            }
            agents_host::Switch::Back => self.held_agent = None,
            agents_host::Switch::Apply => {}
        }
        self.apply_agent(id)
    }

    fn apply_agent(&mut self, id: &str) -> Result<()> {
        let prev = self.agent.replace(id.to_string());
        // The agent's model in this session, else its configured one.
        let configured =
            telchar_core::agent::resolve(&self.loaded.config, id).and_then(|a| a.model);
        let model = self
            .selections
            .for_agent(&self.session_id, id, configured.as_deref());
        let prev_model = match model {
            Some(m) => self.model.replace(m),
            None => self.model.clone(),
        };
        if let Err(e) = self.reload_chosen() {
            self.agent = prev;
            self.model = prev_model;
            return Err(e);
        }
        self.app.notice(format!("agent: {id}"));
        Ok(())
    }

    fn set_model(&mut self, spec: &str) -> Result<()> {
        // Refused before anything is sent when it names no model the user
        // can run; spacing, case and partial names are forgiven.
        let resolved = telchar_core::model_spec::resolve(&self.loaded.config, spec)?;
        let spec = resolved.spec.as_str();
        let prev = self.model.replace(spec.to_string());
        if let Err(e) = self.reload_chosen() {
            self.model = prev;
            return Err(e);
        }
        if let Some(note) = &resolved.note {
            self.app.notice(note.clone());
        }
        if let Some(m) = models::Model::parse(spec) {
            self.models.add_recent(&m);
            let (_, variant) = config::split_variant(spec);
            self.models.save_variant(&m, variant.unwrap_or("default"));
        }
        self.app.notice(format!("model: {spec}"));
        Ok(())
    }

    /// Select a model variant (`/variant high`, `/variant default`), or
    /// with no name move to the next one, wrapping back to the default.
    fn set_variant(&mut self, name: &str) -> Result<()> {
        let Some(s) = &self.session else {
            return Ok(());
        };
        let (base, current) = config::split_variant(&s.model_spec);
        let base = base.to_string();
        let variants = s.model.variants.clone();
        if variants.is_empty() {
            self.app.notice(format!("{base} has no variants"));
            return Ok(());
        }
        let next = match name {
            "" => match current.and_then(|c| variants.iter().position(|v| v == c)) {
                None => variants.first().cloned(),
                Some(i) => variants.get(i + 1).cloned(),
            },
            "default" => None,
            n => Some(n.to_string()),
        };
        match next {
            Some(v) => self.set_model(&format!("{base}#{v}")),
            None => self.set_model(&base),
        }
    }

    /// The session model without its variant, the variant, and the model's
    /// effort levels as its provider lists them now.
    fn effort_levels(&self) -> Option<(String, Option<String>, Vec<String>)> {
        let spec = &self.session.as_ref()?.model_spec;
        let (base, current) = config::split_variant(spec);
        let variants = self
            .loaded
            .config
            .resolve_model(base)
            .map(|m| m.variants)
            .unwrap_or_default();
        Some((
            base.to_string(),
            current.map(str::to_string),
            effort::levels(&variants),
        ))
    }

    /// The effort picker's rows.
    fn effort_items(&self) -> Vec<PickItem> {
        match self.effort_levels() {
            Some((_, current, levels)) if !levels.is_empty() => {
                effort::items(&levels, current.as_deref())
            }
            _ => vec![],
        }
    }

    /// `/effort`: pick the model's effort level, for a model that has any.
    /// A stale hosted list is asked again meanwhile, so the levels are the
    /// provider's own.
    fn open_effort_picker(&mut self) {
        let Some((base, _, levels)) = self.effort_levels() else {
            return;
        };
        let pid = self.current_provider();
        refresh_hosted_models(&self.loaded.config, vec![pid], self.tx.clone());
        if levels.is_empty() {
            self.app.notice(effort::no_levels(&base));
            return;
        }
        let items = self.effort_items();
        let title = format!("Effort · {base}");
        self.app
            .open(Modal::Picker(Picker::new(Pick::Effort, &title, items)));
    }

    /// `/effort LEVEL` (or `default`).
    fn set_effort(&mut self, arg: &str) {
        let Some((base, _, levels)) = self.effort_levels() else {
            return;
        };
        match effort::choose(&base, &levels, arg) {
            Ok(spec) => {
                if let Err(e) = self.set_model(&spec) {
                    self.app.error(format!("{e:#}"));
                }
            }
            Err(why) => self.app.notice(why),
        }
    }

    /// The provider the session's model is on.
    fn current_provider(&self) -> String {
        provider_pick::provider_of(&self.app.header.model).to_string()
    }

    /// The model picker, for the current provider. The kept lists show at
    /// once; local servers, a stale hosted list and Claude Code's list are
    /// asked again meanwhile.
    fn open_model_picker(&mut self) {
        let pid = self.current_provider();
        let items = self.model_items();
        let title = format!("Models · {}", self.provider_name(&pid));
        self.app
            .open(Modal::Picker(Picker::new(Pick::Model, &title, items)));
        refresh_local_models(&self.loaded.config, self.tx.clone());
        swap::refresh(&self.loaded.config, self.tx.clone());
        refresh_hosted_models(&self.loaded.config, vec![pid.clone()], self.tx.clone());
        if pid == telchar_core::providers::claude_agent::ID {
            refresh_claude_models(&self.loaded.config, self.tx.clone());
        }
    }

    /// The model picker on Claude Code's models (after its install).
    fn open_claude_models(&mut self) {
        let pid = telchar_core::providers::claude_agent::ID;
        let items = provider_pick::model_items(&self.loaded.config, &self.app.header.model, pid);
        let title = format!("Models · {}", self.provider_name(pid));
        self.app
            .open(Modal::Picker(Picker::new(Pick::Model, &title, items)));
        refresh_claude_models(&self.loaded.config, self.tx.clone());
    }

    /// A provider's display name.
    fn provider_name(&self, pid: &str) -> String {
        self.loaded
            .config
            .provider(pid)
            .and_then(|p| p.name)
            .unwrap_or_else(|| pid.to_string())
    }

    /// The provider picker's rows, with each provider's state.
    fn provider_items(&self) -> Vec<PickItem> {
        let choices = telchar_core::providers::signin::choices(
            &self.loaded.config,
            &telchar_core::paths::auth_file(),
            &telchar_core::providers::process_env(),
        );
        let list = provider_pick::providers(&self.loaded.config, &choices);
        provider_pick::provider_items(&list, &self.current_provider())
    }

    /// `/provider`: every provider and whether it is ready. The ready ones'
    /// stale lists and the local servers are asked again meanwhile.
    fn open_provider_picker(&mut self) {
        let items = self.provider_items();
        let ready: Vec<String> = items
            .iter()
            .filter(|i| i.detail.starts_with("ready"))
            .map(|i| i.id.clone())
            .collect();
        self.app.open(Modal::Picker(Picker::new(
            Pick::Provider,
            "Providers",
            items,
        )));
        refresh_local_models(&self.loaded.config, self.tx.clone());
        refresh_hosted_models(&self.loaded.config, ready, self.tx.clone());
    }

    /// Switch to provider `pid`: its model used last, else its newest. A
    /// provider that needs a sign-in opens the sign-in picker on it.
    fn choose_provider(&mut self, pid: &str) -> Result<()> {
        let choices = telchar_core::providers::signin::choices(
            &self.loaded.config,
            &telchar_core::paths::auth_file(),
            &telchar_core::providers::process_env(),
        );
        let list = provider_pick::providers(&self.loaded.config, &choices);
        let Some(p) = list
            .iter()
            .find(|p| p.id == pid)
            .or_else(|| list.iter().find(|p| p.id.eq_ignore_ascii_case(pid)))
            .cloned()
        else {
            return Err(anyhow!("unknown provider {pid:?}; /provider lists them"));
        };
        // An oMLX cluster's head is looked for (D122) until a route to it
        // is in use and it listed its models.
        if p.id == telchar_core::providers::omlx_cluster::ID
            && telchar_core::providers::omlx_cluster::configured_base(&self.loaded.config).is_none()
            && (telchar_core::providers::omlx_cluster::current_base().is_none()
                || !matches!(p.status, provider_pick::Status::Ready(_))
                || p.models == 0)
        {
            self.connect_cluster();
            return Ok(());
        }
        // A local server is asked now, with its key: it may have just
        // started, or want a key, or be on another port.
        if self.is_local_provider(&p.id) {
            use provider_pick::Status;
            let ask = matches!(p.status, Status::NeedsKey | Status::NotThisServer)
                || (matches!(p.status, Status::Local(_) | Status::Ready(_)) && p.models == 0);
            if ask {
                self.connect_local(&p.id);
                return Ok(());
            }
        }
        match p.status {
            provider_pick::Status::SignIn => {
                self.open_login();
                if let Some(Modal::Login(v)) = self.app.modal_mut() {
                    v.focus(&p.id);
                }
                return Ok(());
            }
            provider_pick::Status::Local(0) => {
                refresh_local_models(&self.loaded.config, self.tx.clone());
                return Err(anyhow!(
                    "{} is not answering; start it, then try again",
                    p.name
                ));
            }
            _ => {}
        }
        let recent = self.models.read().recent;
        match provider_pick::model_for(&self.loaded.config, &p.id, &recent) {
            Some(spec) => {
                let remembered =
                    models::Model::parse(&spec).and_then(|m| self.models.resolve_variant(&m));
                match remembered {
                    Some(v) if self.set_model(&format!("{spec}#{v}")).is_ok() => {}
                    _ => self.set_model(&spec)?,
                }
                self.app.notice(format!(
                    "provider: {} · /model to pick another model",
                    p.name
                ));
            }
            None => {
                // Nothing listed yet: fetch the list and let the user pick.
                refresh_hosted_models(&self.loaded.config, vec![p.id.clone()], self.tx.clone());
                self.app.input.set(format!("/model {}/", p.id));
                self.app.notice(format!(
                    "{} lists no models yet; type one after /model {}/",
                    p.name, p.id
                ));
            }
        }
        Ok(())
    }

    /// The model picker's items: the current provider's models, favourites
    /// and recent ones first, then a row to switch provider.
    fn model_items(&self) -> Vec<PickItem> {
        let prefs = self.models.read();
        let pid = self.current_provider();
        let mut items =
            provider_pick::model_items(&self.loaded.config, &self.app.header.model, &pid);
        // The models the server can load with a `swap` setting, last.
        let swaps = swap::items(&self.loaded.config, &items);
        items.extend(swaps.into_iter().filter(|i| {
            i.id.trim_start_matches(swap::PREFIX)
                .starts_with(&format!("{pid}/"))
        }));
        let rank = |id: &str| {
            let key = id.split('#').next().unwrap_or(id);
            if prefs.favorite.iter().any(|m| m.key() == key) {
                0
            } else if prefs.recent.iter().any(|m| m.key() == key) {
                1
            } else {
                2
            }
        };
        for i in &mut items {
            match rank(&i.id) {
                0 => i.detail = format!("★ favorite · {}", i.detail),
                1 => i.detail = format!("recent · {}", i.detail),
                _ => {}
            }
        }
        // Recents in the order used; the sort is stable for the rest.
        let order = |id: &str| {
            let key = id.split('#').next().unwrap_or(id);
            prefs
                .favorite
                .iter()
                .chain(&prefs.recent)
                .position(|m| m.key() == key)
                .unwrap_or(usize::MAX)
        };
        items.sort_by_key(|i| (rank(&i.id), order(&i.id)));
        items.push(provider_pick::other_providers_item(
            &pid,
            &self.provider_name(&pid),
        ));
        items
    }

    /// ctrl+f in the model picker: the model goes on or off the
    /// favourites, and the picker opens again on it.
    fn toggle_favorite(&mut self, id: &str) {
        if id.starts_with(swap::PREFIX) {
            self.app
                .notice("a model the server has yet to load cannot be a favorite");
            return;
        }
        let Some(m) = models::Model::parse(id) else {
            return;
        };
        let on = self.models.toggle_favorite(&m);
        let filter = match self.app.modal() {
            Some(Modal::Picker(p)) => p.filter.clone(),
            _ => String::new(),
        };
        let mut p = Picker::new(Pick::Model, "Models", self.model_items());
        p.set_filter(&filter);
        p.select(id);
        self.app.open(Modal::Picker(p));
        self.app.notice(format!(
            "{} {}",
            m.key(),
            if on {
                "added to favorites"
            } else {
                "removed from favorites"
            }
        ));
    }

    /// F2 and friends: the next or previous recent (or favourite) model.
    fn cycle_model(&mut self, favorites: bool, dir: i32) -> Result<()> {
        if !self.idle_or_say() {
            return Ok(());
        }
        let prefs = self.models.read();
        let list = if favorites {
            &prefs.favorite
        } else {
            &prefs.recent
        };
        let current = models::Model::parse(&self.app.header.model);
        let Some(next) = models::cycle(list, current.as_ref(), dir) else {
            self.app.notice(if favorites {
                "no favorite models yet: ctrl+f in the model picker adds one"
            } else {
                "no recent models yet"
            });
            return Ok(());
        };
        let key = next.key();
        let spec = match self.models.resolve_variant(&next) {
            Some(v) => format!("{key}#{v}"),
            None => key.clone(),
        };
        if spec.contains('#') && self.set_model(&spec).is_ok() {
            return Ok(());
        }
        self.set_model(&key)
    }

    fn current_agent(&self) -> String {
        self.session
            .as_ref()
            .map(|s| s.agent.id.clone())
            .or_else(|| self.agent.clone())
            .unwrap_or_default()
    }

    /// Switch to the next or previous primary agent (Tab / Shift+Tab).
    fn cycle_agent(&mut self, dir: i32) -> Result<()> {
        if !self.idle_or_say() {
            return Ok(());
        }
        match self.next_agent(&self.current_agent(), dir) {
            Some(next) => {
                // Leaving plan by Tab is Build with that agent (D113).
                self.app.modes.after_plan = None;
                self.set_agent(&next)
            }
            None => Ok(()),
        }
    }

    /// The agent `dir` steps from `cur` among the ones that can be picked
    /// (build and plan, and your own), or `None` when there's only one.
    fn next_agent(&self, cur: &str, dir: i32) -> Option<String> {
        let primary: Vec<String> = agent::list(&self.loaded.config)
            .into_iter()
            .filter(|id| {
                agent::resolve(&self.loaded.config, id).is_some_and(|a| agent::selectable(&a))
            })
            .collect();
        if primary.len() < 2 {
            return None;
        }
        let i = primary.iter().position(|a| a == cur).unwrap_or(0) as i32;
        let n = primary.len() as i32;
        Some(primary[((i + dir) % n + n) as usize % primary.len()].clone())
    }

    /// Leave the shown session for a new one in this tab (tabs off),
    /// without asking: its background commands stop with it. `draft` goes
    /// in the new session's input.
    fn new_session_now(&mut self, draft: Option<String>) -> Result<()> {
        self.forget_approvals();
        self.end_jobs();
        let s = self.make(None)?;
        self.app.set_entries(Vec::new());
        self.install(s, false);
        self.app.notice("new session");
        if let Some(d) = draft {
            self.app.restore_prompt(&d);
        }
        Ok(())
    }

    /// Open session `id` in this tab (tabs off), without asking: another
    /// session's background commands stop as this one is left.
    fn open_session_now(&mut self, id: String) -> Result<()> {
        if id != self.session_id {
            self.forget_approvals();
            self.end_jobs();
        }
        let s = self.make(Some(id))?;
        self.install(s, true);
        Ok(())
    }

    /// Fork the shown session before message `id` (empty: all of it), and
    /// open the fork: in a tab of its own with tabs on, else in this one,
    /// without asking.
    fn fork_now(&mut self, id: String) -> Result<()> {
        let before = id.parse::<i64>().ok();
        let mut db = open_store().ok_or_else(|| anyhow!("the session store is unavailable"))?;
        let to = session::new_id();
        db.fork_at(&self.session_id, &to, before)?;
        // As in OpenCode, the prompt forked before is back in the input to edit.
        let text = before.and_then(|b| {
            let s = self.session.as_ref()?;
            let prompts = telchar_core::fork::user_prompts(&s.messages, s.seqs());
            let (_, m) = prompts.into_iter().find(|(seq, _)| *seq == b)?;
            prompt_text(m)
        });
        if self.tabs.on() {
            // The fork opens in a tab of its own; this one goes on.
            self.open_session_tab(to)?;
        } else {
            self.forget_approvals();
            self.end_jobs();
            let s = self.make(Some(to))?;
            self.install(s, true);
        }
        if let Some(t) = text {
            self.app.restore_prompt(&t);
        }
        self.app.notice("forked the session");
        Ok(())
    }

    fn picked(&mut self, kind: Pick, id: String) -> Result<()> {
        match kind {
            // Not while a turn (a resumed one may start while the picker
            // is open) holds the session and its commands.
            Pick::Session if self.tabs.on() => self.open_session_tab(id)?,
            // Tabs off: another session leaves this one, so its background
            // commands and agents would stop: asked first (D109, Q3, #219).
            Pick::Session if self.idle_or_say() => {
                if id == self.session_id || !self.ask_leave_session(leave::Away::Open(id.clone())) {
                    self.open_session_now(id)?;
                }
            }
            // Tabs off, the fork takes this session's place: asked first
            // while its background commands or agents run (#219).
            Pick::Fork if self.idle_or_say() => {
                if self.tabs.on() || !self.ask_leave_session(leave::Away::Fork(id.clone())) {
                    self.fork_now(id)?;
                }
            }
            Pick::Agent if self.idle_or_say() => {
                self.app.modes.after_plan = None;
                self.set_agent(&id)?
            }
            Pick::Theme => {
                self.theme_before = None;
                self.set_theme(&id, true);
            }
            // A model the provider's server can load: only ever started here,
            // by a person choosing it.
            Pick::Model if id.starts_with(swap::PREFIX) => match swap::parse_id(&id) {
                None => {
                    let pid = id.trim_start_matches(swap::PREFIX).trim_end_matches('/');
                    self.app.error(format!(
                        "{pid} could not list the models it can load; see the picker entry"
                    ));
                }
                Some(_) if !self.idle_or_say() => {}
                Some((pid, model)) => {
                    match swap::start(&self.loaded.config, &pid, &model, self.tx.clone()) {
                        Ok(()) => self
                            .app
                            .open(Modal::Swap(swap::SwapView::new(&pid, &model))),
                        Err(e) => self.app.error(e),
                    }
                }
            },
            Pick::Model if id == provider_pick::OTHER_PROVIDERS => self.open_provider_picker(),
            Pick::Provider if self.idle_or_say() => self.choose_provider(&id)?,
            Pick::Effort if self.idle_or_say() => self.set_effort(&id),
            Pick::WebSearch => self.set_web_search(&id),
            Pick::SharedOverwrite => self.shared_overwrite_picked(&id),
            Pick::Artifact => self.artifact_open(&id),
            Pick::ArtifactOverwrite => self.artifact_overwrite_picked(&id),
            Pick::ClusterHead if self.idle_or_say() => self.cluster_head_picked(&id),
            Pick::ClusterConfirm => self.cluster_confirm_picked(&id),
            // A provider without listed models: let the user type the model.
            Pick::Model if id.ends_with('/') => self.app.input.set(format!("/model {id}")),
            // A Claude Code model with no Claude Code here: the API or a
            // subscription first (D114).
            Pick::Model
                if provider_pick::provider_of(&id) == telchar_core::providers::claude_agent::ID
                    && crate::claude_setup::find().is_none() =>
            {
                self.open_login();
                if let Some(Modal::Login(v)) = self.app.modal_mut() {
                    v.focus(telchar_core::providers::claude_agent::ID);
                }
            }
            Pick::Model if self.idle_or_say() => {
                // A model without a variant gets the one chosen for it last.
                let remembered = (!id.contains('#'))
                    .then(|| models::Model::parse(&id))
                    .flatten()
                    .and_then(|m| self.models.resolve_variant(&m));
                match remembered {
                    Some(v) if self.set_model(&format!("{id}#{v}")).is_ok() => {}
                    _ => self.set_model(&id)?,
                }
            }
            Pick::DiffSource | Pick::DiffBase => self.app.diff_picked(kind, &id),
            Pick::ContextStore if self.idle_or_say() => self.context_store_picked(&id)?,
            Pick::ContextSession if self.idle_or_say() => self.context_session_picked(&id)?,
            Pick::ContextMode if self.idle_or_say() => self.context_mode_picked(&id)?,
            Pick::ContextConfirm if id != "send" || self.idle_or_say() => {
                self.context_confirmed(&id)?
            }
            // The app runs what the palette chose.
            Pick::Command
            | Pick::Session
            | Pick::Fork
            | Pick::Agent
            | Pick::Model
            | Pick::Provider
            | Pick::Effort
            | Pick::ContextStore
            | Pick::ContextSession
            | Pick::ContextMode
            | Pick::ContextConfirm
            | Pick::ClusterHead => {}
        }
        Ok(())
    }

    /// Show the current theme from the next frame.
    fn apply_theme(&mut self) {
        theme::install(self.themes.palette());
        for (name, e) in std::mem::take(&mut self.themes.errors) {
            self.app
                .error(format!("theme {name} did not load, using opencode: {e}"));
        }
    }

    /// Remember the theme and mode chosen in the UI.
    fn remember_theme(&self) {
        let mode = self.themes.locked().then(|| self.themes.mode());
        theme::remember(
            self.configured_theme.as_deref(),
            self.themes.selected(),
            mode,
        );
    }

    fn set_theme(&mut self, name: &str, persist: bool) {
        if !self.themes.set(name) {
            self.app.error(format!("there is no theme {name}"));
            return;
        }
        self.apply_theme();
        if persist {
            self.remember_theme();
            self.app
                .notice(format!("theme: {}", self.themes.selected()));
        }
    }

    /// `/themes`: pick a theme; `/themes <name>` choose one; `/themes
    /// dark`, `light` or `system` set the mode.
    fn theme_command(&mut self, args: &str) {
        let arg = args.trim();
        match arg {
            "" => {
                let current = self.themes.selected().to_string();
                let items = self
                    .themes
                    .names()
                    .into_iter()
                    .map(|n| PickItem {
                        current: n == current,
                        detail: String::new(),
                        label: n.clone(),
                        id: n,
                    })
                    .collect();
                self.theme_before = Some(current);
                self.app
                    .open(Modal::Picker(Picker::new(Pick::Theme, "Themes", items)));
            }
            "dark" | "light" => self.set_mode(theme::doc::Mode::parse(arg).unwrap()),
            "system" => {
                self.themes.unlock(self.detected);
                self.apply_theme();
                self.remember_theme();
                self.app.notice("theme mode: follows the terminal");
            }
            name => self.set_theme(name, true),
        }
    }

    fn set_mode(&mut self, mode: theme::doc::Mode) {
        if !self.themes.set_mode(mode) {
            self.app.error(format!(
                "theme {} has no {} mode",
                self.themes.selected(),
                mode.key()
            ));
            return;
        }
        self.apply_theme();
        self.remember_theme();
        self.app.notice(format!("theme mode: {}", mode.key()));
    }

    fn try_run(&mut self, f: impl FnOnce(&mut Self) -> Result<()>) {
        if let Err(e) = f(self) {
            self.app.error(format!("{e:#}"));
        }
    }

    /// A command the app hands over: theme mode switches and suspend.
    fn run_command(&mut self, id: &str) {
        match id {
            "theme.switch_mode" => self.set_mode(self.themes.mode().other()),
            "theme.mode.lock" if self.themes.locked() => self.theme_command("system"),
            "theme.mode.lock" => {
                self.themes.lock();
                self.remember_theme();
                self.app
                    .notice(format!("theme mode: {} (pinned)", self.themes.mode().key()));
            }
            "terminal.suspend" => self.suspend = true,
            "prompt.editor" => self.edit = true,
            "model.cycle_recent" => self.try_run(|r| r.cycle_model(false, 1)),
            "model.cycle_recent_reverse" => self.try_run(|r| r.cycle_model(false, -1)),
            "model.cycle_favorite" => self.try_run(|r| r.cycle_model(true, 1)),
            "model.cycle_favorite_reverse" => self.try_run(|r| r.cycle_model(true, -1)),
            "tui.mouse.toggle" => {
                let on = !term::MODES.mouse();
                self.set_mouse(on);
            }
            "terminal.title.toggle" => {
                let on = self.outside.toggle_title();
                self.app.notice(if on {
                    "terminal title: on"
                } else {
                    "terminal title: off"
                });
            }
            "mcp.list" if self.app.modal().is_none() => {
                let servers = self
                    .mcp
                    .statuses()
                    .iter()
                    .map(|(n, s)| mcp_view::Server::from_core(n, s))
                    .collect();
                self.app.open(Modal::Mcp(mcp_view::McpView::new(servers)));
            }
            id if id.starts_with("session.tab.") => self.tab_command(id),
            _ => {}
        }
    }

    /// Make the export the dialog asked for: the stored session as Markdown
    /// or JSON (see `telchar_core::export`), copied through the terminal
    /// or saved to the file the dialog named. A file already there is
    /// replaced only once the dialog confirmed it.
    fn export(&mut self, out: export_view::Outcome) {
        use export_view::Outcome;
        let (options, target) = match out {
            Outcome::Copy(o) => (o, None),
            Outcome::Save {
                options,
                path,
                overwrite,
            } => (options, Some((path, overwrite))),
            _ => return,
        };
        let content = match self.export_text(options) {
            Ok(c) => c,
            Err(e) => {
                self.app.close_dialog();
                self.app.error(e);
                return;
            }
        };
        let Some((path, overwrite)) = target else {
            self.app.close_dialog();
            self.app.clipboard = Some(content);
            self.app.toast(toast::Toast::new(
                toast::Variant::Success,
                "Copied to clipboard",
            ));
            return;
        };
        let result = telchar_core::export::save(&path, &content, overwrite);
        let Some(Modal::Export(v)) = self.app.modal_mut() else {
            return;
        };
        match result {
            Ok(()) => v.saved(path),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => v.exists(path),
            Err(e) => v.failed(&path, format!("Could not save: {e}")),
        }
    }

    /// The export's text, credentials scrubbed.
    fn export_text(&self, o: export_view::Options) -> std::result::Result<String, String> {
        use telchar_core::export;
        let db = open_store().ok_or("the session store is unavailable")?;
        let e = match db.get(&self.session_id) {
            Ok(Some(_)) => db.export(&self.session_id).map_err(|e| format!("{e:#}"))?,
            _ => return Err("Nothing to export yet: the session has no messages".into()),
        };
        let secrets = export::known_secrets(&self.loaded.config);
        Ok(if !o.json {
            export::markdown(
                &e,
                export::Transcript {
                    thinking: o.thinking,
                    tools: o.tools,
                },
                &secrets,
            )
        } else {
            let v = if o.sanitize {
                export::sanitized(&e)
            } else {
                export::raw_json(&e, &secrets)
            };
            serde_json::to_string_pretty(&v).unwrap_or_default() + "\n"
        })
    }

    /// Start a remote MCP server's OAuth login on a task (the browser
    /// opens on its authorization page); the dialog hears how it ended.
    fn mcp_sign_in(&mut self, name: String) {
        use telchar_core::mcp::{oauth, ServerConfig};
        let tx = self.tx.clone();
        let Some(ServerConfig::Remote {
            url,
            oauth: setting,
            ..
        }) = self.loaded.config.mcp.servers.get(&name).cloned()
        else {
            let _ = tx.send(Ev::McpSignedIn {
                server: name,
                result: Err("it is not a remote server".into()),
            });
            return;
        };
        if !oauth::Setting::enabled(setting.as_ref()) {
            let _ = tx.send(Ev::McpSignedIn {
                server: name,
                result: Err("OAuth is turned off for it (\"oauth\": false)".into()),
            });
            return;
        }
        let mcp = self.mcp.clone();
        tokio::spawn(async move {
            let r = oauth::login(
                &reqwest::Client::new(),
                &oauth::store_path(),
                &name,
                &url,
                setting.as_ref(),
                oauth::open_browser,
            )
            .await;
            let mut result = r.map(|_| ()).map_err(|e| format!("{e:#}"));
            // Signed in: connect it now with the new token.
            if result.is_ok() {
                result = match mcp.restart(&name).await {
                    Some(telchar_core::mcp::Status::Connected { .. }) => Ok(()),
                    Some(telchar_core::mcp::Status::Failed(e)) => {
                        Err(format!("signed in, but connecting failed: {e}"))
                    }
                    _ => Err("signed in, but it did not connect".into()),
                };
            }
            let _ = tx.send(Ev::McpSignedIn {
                server: name,
                result,
            });
        });
    }

    /// Open the sign-in picker (`/login`).
    fn open_login(&mut self) {
        let (choices, help) = login_view::load(
            &self.loaded.config,
            &telchar_core::paths::auth_file(),
            &telchar_core::providers::process_env(),
        );
        let v = login_view::LoginView::new(choices, help).with_claude(
            crate::claude_setup::find().is_none(),
            telchar_core::permission::read_only(),
        );
        self.app.open(Modal::Login(Box::new(v)));
    }

    /// The sign-in picker's states again, after a sign-in or out.
    fn refresh_login(&mut self) {
        if let Some(Modal::Login(v)) = self.app.modal_mut() {
            let (choices, help) = login_view::load(
                &self.loaded.config,
                &telchar_core::paths::auth_file(),
                &telchar_core::providers::process_env(),
            );
            v.refresh(choices, help);
            v.claude_missing = crate::claude_setup::find().is_none();
        }
    }

    /// After signing in to `provider`: when no model was chosen (on the
    /// command line, in this session, by the agent or in telchar.json),
    /// switch to the provider's newest model and save it as the default.
    /// What changed, for the sign-in picker.
    fn adopt_login(&mut self, provider: &str) -> Option<String> {
        use telchar_core::model_spec;
        let data = telchar_core::paths::data_dir();
        let auto = model_spec::auto_model(&data);
        let agent_model = telchar_core::agent::resolve(&self.loaded.config, &self.current_agent())
            .and_then(|a| a.model)
            .is_some();
        if model_chosen(self.model.as_deref(), auto.as_deref(), agent_model) {
            return None;
        }
        let access = model_spec::Access::current(&self.loaded.config);
        let a = model_spec::adopt_login(
            &self.loaded.config,
            provider,
            &access,
            &telchar_core::paths::config_dir(),
            &data,
        )?;
        self.loaded.config.model = Some(a.spec.clone());
        let saved = match &a.saved {
            Ok(p) => format!("saved as the default in {}", p.display()),
            Err(e) => format!("not saved as the default: {e}"),
        };
        if self.app.busy || self.session.is_none() {
            let line = format!(
                "{} is the default for new sessions ({saved}); /model {} switches now",
                a.spec, a.spec
            );
            self.app.notice(line.clone());
            return Some(line);
        }
        // Named, as a session that ran a turn keeps its own model
        // otherwise; it matches what the login saved, so it still counts as
        // the default for a later login.
        let prev = self.model.replace(a.spec.clone());
        match self.reload_chosen() {
            Ok(()) => {
                self.app.notice(format!("model: {} ({saved})", a.spec));
                Some(format!("Now using {} ({saved}).", a.spec))
            }
            Err(e) => {
                self.model = prev;
                self.app
                    .error(format!("could not switch to {}: {e:#}", a.spec));
                None
            }
        }
    }

    /// Carry out what the sign-in picker asked for.
    fn login_action(&mut self, out: login_view::Outcome) {
        use login_view::Outcome;
        match out {
            Outcome::Login(req) => self.start_login(req),
            Outcome::SetupToken { choice } => self.setup_token = Some(choice),
            Outcome::InstallClaude { choice } => self.claude_setup = Some(choice),
            Outcome::ClaudeLogin { choice } => self.claude_login = Some(choice),
            Outcome::Handoff(args) => self.handoff = Some(args),
            Outcome::Logout(id) => {
                let r = crate::cli::logout(&telchar_core::paths::auth_file(), &id)
                    .map_err(|e| format!("{e:#}"));
                // Claude Code's next turn signs in without the token.
                if id == telchar_core::providers::claude_agent::ID {
                    tokio::spawn(crate::claude_token::restart_claude_code());
                }
                self.refresh_login();
                if let Some(Modal::Login(v)) = self.app.modal_mut() {
                    v.signed_out(r);
                }
            }
            // Only http(s) pages open (see `open_browser`).
            Outcome::OpenUrl(url) => telchar_core::mcp::oauth::open_browser(&url),
            Outcome::Paste(s) => {
                if let Some((_, _, tx)) = &self.login {
                    let _ = tx.try_send(s.0);
                }
            }
            Outcome::Cancel => {
                // Dropping the login closes its callback listener.
                if let Some((_, task, _)) = self.login.take() {
                    task.abort();
                }
            }
            Outcome::Nothing | Outcome::Close => {}
        }
    }

    /// Run a sign-in from the picker on its own task: what it would print
    /// comes back as `Ev::Login`, the browser opens as from the terminal,
    /// and nothing reads the terminal.
    fn start_login(&mut self, req: crate::cli::LoginRequest) {
        use login_view::LoginEv;
        if let Some((_, task, _)) = self.login.take() {
            task.abort();
        }
        self.login_seq += 1;
        let n = self.login_seq;
        self.login_provider = Some(req.provider.clone());
        let (paste_tx, paste_rx) = tokio::sync::mpsc::channel(4);
        let tx = self.tx.clone();
        let send = move |e: LoginEv| {
            let _ = tx.send(Ev::Login(n, e));
        };
        let io = crate::cli::LoginIo {
            open: Arc::new({
                let send = send.clone();
                move |url: &str, _paste: bool| {
                    send(LoginEv::Url(url.to_string()));
                    telchar_core::mcp::oauth::open_browser(url);
                }
            }),
            device: Arc::new({
                let send = send.clone();
                move |uri: &str, code: &str, complete: Option<&str>| {
                    send(LoginEv::Device {
                        uri: uri.to_string(),
                        code: code.to_string(),
                    });
                    telchar_core::mcp::oauth::open_browser(complete.unwrap_or(uri));
                }
            }),
            note: Arc::new({
                let send = send.clone();
                move |m: &str| send(LoginEv::Note(m.to_string()))
            }),
            pasted: crate::cli::Pasted::Channel(paste_rx),
            terminal: false,
        };
        let (file, cwd) = (telchar_core::paths::auth_file(), self.cwd.clone());
        let task = tokio::spawn(async move {
            let r = crate::cli::run_login(&file, &cwd, None, req, io)
                .await
                .map_err(|e| format!("{e:#}"));
            send(LoginEv::Done(r));
        });
        self.login = Some((n, task, paste_tx));
    }

    /// Hand the terminal to `claude setup-token` and save the token it
    /// prints; when it printed none Telchar could read, ask for it to be
    /// pasted in the sign-in picker.
    async fn create_token(
        &mut self,
        terminal: &mut ratatui::DefaultTerminal,
        cursor: settings::Cursor,
        choice: usize,
    ) {
        pause_input(true);
        let made = tokio::task::spawn_blocking(|| {
            term::write(&term::MODES.leave());
            ratatui::restore();
            crate::claude_token::create_on_terminal()
        })
        .await
        .unwrap_or_else(|e| Err(anyhow!("{e}")));
        let _ = ratatui::crossterm::terminal::enable_raw_mode();
        let _ = execute!(
            std::io::stdout(),
            ratatui::crossterm::terminal::EnterAlternateScreen
        );
        term::write(&term::MODES.enter());
        if let Some(c) = cursor_style(cursor) {
            let _ = execute!(std::io::stdout(), c);
        }
        let _ = term::clear_screen(terminal);
        pause_input(false);
        let file = telchar_core::paths::auth_file();
        match made.map(|t| t.map(|t| crate::claude_token::save(&file, &t))) {
            Ok(Some(Ok(done))) => {
                crate::claude_token::restart_claude_code().await;
                self.app.close_dialog();
                self.refresh_login();
                self.app.notice(done);
            }
            Ok(Some(Err(e))) | Err(e) => {
                self.app.error(format!("{e:#}"));
                self.ask_token(choice);
            }
            Ok(None) => {
                self.app.notice(
                    "Telchar couldn't find the token in Claude Code's output. Paste it in the sign-in picker.",
                );
                self.ask_token(choice);
            }
        }
    }

    /// Leave the UI for the terminal (as `create_token` does), run `f`
    /// there, then take the terminal back.
    async fn on_terminal<T: Send + 'static>(
        &mut self,
        terminal: &mut ratatui::DefaultTerminal,
        cursor: settings::Cursor,
        f: impl FnOnce() -> T + Send + 'static,
    ) -> Option<T> {
        pause_input(true);
        let r = tokio::task::spawn_blocking(move || {
            term::write(&term::MODES.leave());
            ratatui::restore();
            f()
        })
        .await
        .ok();
        let _ = ratatui::crossterm::terminal::enable_raw_mode();
        let _ = execute!(
            std::io::stdout(),
            ratatui::crossterm::terminal::EnterAlternateScreen
        );
        term::write(&term::MODES.enter());
        if let Some(c) = cursor_style(cursor) {
            let _ = execute!(std::io::stdout(), c);
        }
        let _ = term::clear_screen(terminal);
        pause_input(false);
        r
    }

    /// The subscription with no Claude Code (D114): the confirmed install
    /// and its login on the terminal, then back in the sign-in picker for
    /// the check (or the token, or the API key).
    async fn setup_claude(
        &mut self,
        terminal: &mut ratatui::DefaultTerminal,
        cursor: settings::Cursor,
        choice: usize,
    ) {
        use crate::claude_setup::{self, Outcome};
        // Only the dialog's own pick can install.
        let picked = match self.app.modal_mut() {
            Some(Modal::Login(v)) => claude_setup::picked_in_dialog(v, choice),
            _ => None,
        };
        let Some(picked) = picked else {
            return;
        };
        let rt = tokio::runtime::Handle::current();
        let outcome = self
            .on_terminal(terminal, cursor, move || {
                let Some(mut tty) = claude_setup::Tty::open() else {
                    return Outcome::Stopped;
                };
                eprintln!();
                let o = rt.block_on(claude_setup::subscription(
                    &mut tty,
                    &claude_setup::Setup::here(),
                    picked,
                ));
                tty.pause("\nPress Enter to go back to Telchar. ");
                o
            })
            .await
            .unwrap_or(Outcome::Stopped);
        self.refresh_login();
        match outcome {
            Outcome::SignedIn(_) => {
                self.after_claude_setup = true;
                self.check_claude(choice);
            }
            Outcome::Token(t) => {
                let file = telchar_core::paths::auth_file();
                match crate::claude_token::save(&file, &t.0) {
                    Ok(done) => {
                        crate::claude_token::restart_claude_code().await;
                        self.app.notice(done);
                        self.after_claude_setup = true;
                        self.check_claude(choice);
                    }
                    Err(e) => {
                        self.app.error(format!("{e:#}"));
                        self.ask_token(choice);
                    }
                }
            }
            Outcome::PasteToken => self.ask_token(choice),
            Outcome::NotSignedIn(f) => self.app.notice(format!(
                "Claude Code is installed ({}) but not signed in: /login, then Claude Pro/Max.",
                f.path.display()
            )),
            Outcome::UseApi => {
                if let Some(Modal::Login(v)) = self.app.modal_mut() {
                    v.ask_api_key();
                }
            }
            Outcome::Stopped => self.app.notice("Claude wasn't set up."),
        }
    }

    /// Claude Code's own login entry: `claude auth login` on the terminal
    /// when it isn't logged in (and no token is saved), then the check.
    async fn claude_login(
        &mut self,
        terminal: &mut ratatui::DefaultTerminal,
        cursor: settings::Cursor,
        choice: usize,
    ) {
        let token =
            telchar_core::providers::claude_agent::token_in(&telchar_core::paths::auth_file())
                .is_some();
        if let Some(found) = crate::claude_setup::find().filter(|_| !token) {
            let path = found.path.clone();
            let logged_in =
                tokio::task::spawn_blocking(move || crate::claude_setup::logged_in(&path))
                    .await
                    .unwrap_or(false);
            if !logged_in {
                let path = found.path.clone();
                self.on_terminal(terminal, cursor, move || {
                    crate::claude_setup::auth_login_on_terminal(&path)
                })
                .await;
            }
        }
        self.check_claude(choice);
    }

    /// Run Claude Code's check for sign-in `choice`, shown in the picker.
    fn check_claude(&mut self, choice: usize) {
        let req = match self.app.modal_mut() {
            Some(Modal::Login(v)) => v.check_claude(choice),
            _ => None,
        };
        if let Some(req) = req {
            self.start_login(req);
        }
    }

    /// Hand the terminal to `telchar ARGS` (a way to sign in elsewhere
    /// from the sign-in picker), wait for Enter once it ends so what it
    /// said can be read, then take the terminal back.
    async fn hand_off(
        &mut self,
        terminal: &mut ratatui::DefaultTerminal,
        cursor: settings::Cursor,
        args: Vec<String>,
    ) {
        pause_input(true);
        let cwd = self.cwd.clone();
        let shown = args.join(" ");
        let ran = tokio::task::spawn_blocking(move || {
            term::write(&term::MODES.leave());
            ratatui::restore();
            let exe = std::env::current_exe()?;
            eprintln!("\n$ telchar {}\n", args.join(" "));
            let mut cmd = std::process::Command::new(exe);
            cmd.args(&args).current_dir(&cwd);
            let status = crate::claude_token::run_interruptible(&mut cmd);
            eprint!("\nPress Enter to go back to Telchar. ");
            let mut line = String::new();
            let _ = std::io::stdin().read_line(&mut line);
            status
        })
        .await
        .map_err(std::io::Error::other)
        .and_then(|r| r);
        let _ = ratatui::crossterm::terminal::enable_raw_mode();
        let _ = execute!(
            std::io::stdout(),
            ratatui::crossterm::terminal::EnterAlternateScreen
        );
        term::write(&term::MODES.enter());
        if let Some(c) = cursor_style(cursor) {
            let _ = execute!(std::io::stdout(), c);
        }
        let _ = term::clear_screen(terminal);
        pause_input(false);
        self.refresh_login();
        let before = self.mobile_before.take();
        if let (Some(b), Ok(s)) = (&before, &ran) {
            if s.success() && b.session == self.session_id {
                let more = follow::after(b);
                if let Some(n) = follow::following(&more) {
                    self.followers = follow::merged(&follow::current(&self.followers), more);
                    self.app.notice(n);
                }
            }
        }
        match ran {
            Ok(s) if s.success() => self.app.notice(format!("telchar {shown}: done")),
            Ok(s) => self.app.error(format!("telchar {shown} ended: {s}")),
            Err(e) => self.app.error(format!("couldn't run telchar {shown}: {e}")),
        }
    }

    /// `/mobile [pair|devices|status|id|stop|revoke DEVICE]`: the
    /// terminal is handed to `telchar remote …`, which shows this session
    /// on the paired phones, or the QR code and its confirmation on this
    /// terminal (docs/remote.md, D81).
    fn mobile_command(&mut self, args: &str) {
        match mobile_args(args, &self.session_id, self.app.header.title.as_deref()) {
            Ok(a) => {
                // One that shows this session on a phone: the phones it
                // shows it on follow this tab after (#448).
                self.mobile_before = (a.get(1).map(String::as_str) == Some("mobile"))
                    .then(|| follow::before(&self.session_id, a.iter().any(|w| w == "--pair")));
                self.handoff = Some(a);
            }
            Err(e) => self.app.notice(e),
        }
    }

    /// `/mouse [on|off]`: turn mouse reporting off or on (with no
    /// argument, the other way) until Telchar exits.
    fn mouse_command(&mut self, args: &str) -> Result<()> {
        let on = match args.trim().to_ascii_lowercase().as_str() {
            "" => !term::MODES.mouse(),
            "on" => true,
            "off" => false,
            other => anyhow::bail!("/mouse takes on or off, not {other}"),
        };
        self.set_mouse(on);
        Ok(())
    }

    /// `/web-search [choice]`: pick the search the model uses, or set it.
    fn web_search_command(&mut self, args: &str) {
        let cfg = &self.loaded.config.websearch;
        if args.trim().is_empty() {
            let items = web_search::items(websearch::mode(cfg), cfg.searxng());
            self.app.open(Modal::Picker(Picker::new(
                Pick::WebSearch,
                "Web search",
                items,
            )));
            return;
        }
        self.set_web_search(args);
    }

    /// Use web search `choice` from the next request on, and save it.
    fn set_web_search(&mut self, choice: &str) {
        match web_search::choose(choice, self.loaded.config.websearch.searxng()) {
            Ok(m) => {
                let saved = web_search::apply(m, &telchar_core::paths::config_dir());
                self.loaded.config.websearch.mode = Some(m);
                self.app.notice(web_search::notice(m, &saved));
            }
            Err(why) => self.app.notice(why),
        }
    }

    /// Turn the mouse on or off now, for the rest of this run (a relaunch
    /// in another folder included), and say so.
    fn set_mouse(&mut self, on: bool) {
        MOUSE_CHOSEN.store(if on { 2 } else { 1 }, std::sync::atomic::Ordering::SeqCst);
        term::write(&term::MODES.set_mouse(on));
        self.app.toast(toast::Toast::new(
            toast::Variant::Info,
            if on {
                "Mouse on: the wheel scrolls, and a drag selects and copies. /mouse turns it off."
            } else {
                "Mouse off: the terminal selects and scrolls on its own. /mouse turns it back on."
            },
        ));
    }

    /// Show the sign-in picker asking for a pasted Claude Code token.
    fn ask_token(&mut self, choice: usize) {
        if let Some(Modal::Login(v)) = self.app.modal_mut() {
            v.ask_token(choice);
        }
    }

    /// Edit the prompt in the external editor, the terminal handed to it
    /// and taken back after.
    async fn edit_prompt(
        &mut self,
        terminal: &mut ratatui::DefaultTerminal,
        cursor: settings::Cursor,
    ) {
        let Some(editor) = external::configured(&|k| std::env::var(k).ok()) else {
            self.app
                .error("Failed to open editor: Set $VISUAL or $EDITOR to open an external editor");
            return;
        };
        let value = self.app.input.text().to_string();
        let cwd = self.cwd.clone();
        pause_input(true);
        let result = tokio::task::spawn_blocking(move || {
            external::open(
                &value,
                Some(&editor),
                &cwd,
                &mut || {
                    term::write(&term::MODES.leave());
                    ratatui::restore();
                },
                &mut || {},
            )
        })
        .await
        .unwrap_or_else(|e| Err(anyhow!("{e}")));
        let _ = ratatui::crossterm::terminal::enable_raw_mode();
        let _ = execute!(
            std::io::stdout(),
            ratatui::crossterm::terminal::EnterAlternateScreen
        );
        term::write(&term::MODES.enter());
        if let Some(c) = cursor_style(cursor) {
            let _ = execute!(std::io::stdout(), c);
        }
        let _ = term::clear_screen(terminal);
        pause_input(false);
        match result {
            Ok(Some(text)) => {
                let text = app::strip_escapes(external::normalize(&text));
                self.app.input.set(text);
            }
            Ok(None) => {}
            Err(e) => self.app.error(format!("Failed to open editor: {e:#}")),
        }
    }

    /// Bring the title, notifications and program status up to date, and
    /// write what changed.
    fn attend(&mut self) {
        if let Some(text) = self.app.clipboard.take() {
            copy_locally(&text);
            let seq = term::copy(&text);
            self.outside
                .out
                .push_str(&if std::env::var_os("TMUX").is_some() {
                    format!("\x1bPtmux;{}\x1b\\", seq.replace('\x1b', "\x1b\x1b"))
                } else {
                    seq
                });
        }
        let views = self.tab_views();
        let title = self.app.header.title.clone();
        self.outside.observe(views.clone(), title.as_deref());
        for t in std::mem::take(&mut self.outside.toasts) {
            let title = views
                .iter()
                .find(|v| v.session == t.session)
                .and_then(|v| v.title.clone());
            let toast = toast::Toast {
                title: Some(t.title),
                message: t.message,
                variant: toast::Variant::Error,
                duration: toast::DURATION,
            };
            self.app.toast_for(&t.session, title, toast);
        }
        for (_, file) in std::mem::take(&mut self.outside.sounds) {
            match file {
                Some(f) => outside::play(f, self.outside.attention.volume),
                None => self.outside.out.push('\x07'),
            }
        }
        self.flush_outside();
    }

    /// Keep the prompts submitted since in the history file.
    fn keep_history(&mut self) {
        for e in std::mem::take(&mut self.app.history_new) {
            self.history.append(e);
        }
    }

    fn flush_outside(&mut self) {
        if self.outside.out.is_empty() {
            return;
        }
        use std::io::Write;
        let mut out = std::io::stdout();
        let _ = out.write_all(std::mem::take(&mut self.outside.out).as_bytes());
        let _ = out.flush();
    }

    /// While the shell panel or a command's output is open, list the
    /// session's background commands and read the output's new part.
    /// Returns whether the output viewer is open (it is looked at again
    /// after [`SHELL_POLL`]).
    fn sync_shells(&mut self) -> bool {
        match self.app.modal_mut() {
            Some(Modal::Panel(_)) => {}
            Some(Modal::ShellOutput(v)) => {
                v.status = panel::status(self.jobs.job(&v.id).as_ref());
                v.refresh();
            }
            _ => return false,
        }
        self.app.shells = self
            .jobs
            .running_jobs()
            .into_iter()
            .filter(|j| j.notice.is_none())
            .map(|j| panel::Shell {
                id: j.id,
                command: j.command,
                file: j.file,
            })
            .collect();
        matches!(self.app.modal(), Some(Modal::ShellOutput(_)))
    }

    async fn handle(&mut self, ev: Ev) {
        match ev {
            Ev::Key(k) => {
                #[cfg(all(debug_assertions, unix))]
                log_key(&self.app, &k);
                let result = match self.app.on_key(k) {
                    Some(Action::Submit(t)) if user_command(&t).is_some() => {
                        let command = user_command(&t).unwrap_or_default().to_string();
                        self.user_shell(command);
                        Ok(())
                    }
                    Some(Action::Submit(t)) => {
                        let limits = self.loaded.config.media.image;
                        let pending = std::mem::take(&mut self.app.attachments);
                        match attach::load(&pending, &t, &limits) {
                            Ok(pasted) => {
                                let held = pending.clone();
                                let mut e = attach::expand(&t, &self.cwd, &limits);
                                e.media.extend(pasted);
                                let mut names = e.files;
                                names.extend(
                                    pending
                                        .iter()
                                        .filter(|p| t.contains(&p.label))
                                        .map(|p| p.label.clone()),
                                );
                                // A prompt that compacts first under
                                // background agents asks (#212).
                                self.submit_typed(t, e.text, e.media, held);
                                if !names.is_empty() {
                                    self.app.notice(format!("attached {}", names.join(", ")));
                                }
                                Ok(())
                            }
                            Err(err) => {
                                // Keep the prompt and its attachments to fix and resend.
                                self.app.input.set(t);
                                self.app.attachments = pending;
                                Err(anyhow::anyhow!(err))
                            }
                        }
                    }
                    Some(Action::Slash { name, args }) => self.slash(&name, &args),
                    Some(Action::Interrupt) => {
                        self.interrupt().await;
                        Ok(())
                    }
                    Some(Action::Background) => {
                        let moved = self.jobs.background_all();
                        self.app.notice(match moved.len() {
                            0 => "Nothing is running in the foreground.".to_string(),
                            1 => format!("Moved {} to the background.", moved[0].id),
                            n => format!("Moved {n} commands to the background."),
                        });
                        Ok(())
                    }
                    Some(Action::Picked(kind, id)) => self.picked(kind, id),
                    Some(Action::Preview(Pick::Theme, id)) => {
                        self.set_theme(&id, false);
                        Ok(())
                    }
                    Some(Action::Cancelled(Pick::Theme)) => {
                        if let Some(before) = self.theme_before.take() {
                            self.set_theme(&before, false);
                        }
                        Ok(())
                    }
                    Some(Action::Preview(..) | Action::Cancelled(_)) => Ok(()),
                    Some(Action::McpSignIn(name)) => {
                        self.mcp_sign_in(name);
                        Ok(())
                    }
                    Some(Action::Login(out)) => {
                        self.login_action(out);
                        Ok(())
                    }
                    // The draft goes to the new session: with tabs off,
                    // `/new` takes it along (it may ask first, #219);
                    // otherwise it's put in the input `/new` leaves shown.
                    Some(Action::Investigate(prompt)) => {
                        self.new_draft = Some(prompt);
                        let r = self.slash("new", "");
                        if let Some(d) = self.new_draft.take() {
                            self.app.restore_prompt(&d);
                        }
                        r
                    }
                    Some(Action::KillShell(id)) => {
                        self.jobs.cancel(&id);
                        Ok(())
                    }
                    Some(Action::OpenArtifact(aid)) => {
                        self.artifact_launch(&aid);
                        Ok(())
                    }
                    Some(Action::OpenUrl(url)) => {
                        // Only http(s) links open (see `open_browser`).
                        telchar_core::mcp::oauth::open_browser(&url);
                        Ok(())
                    }
                    Some(Action::Run(id)) => {
                        self.run_command(id);
                        Ok(())
                    }
                    Some(Action::Export(out)) => {
                        self.export(out);
                        Ok(())
                    }
                    Some(Action::Port(out)) => {
                        self.port_action(out);
                        Ok(())
                    }
                    Some(Action::Open(t)) => self.open_target(t),
                    Some(Action::MoveSession { session, dir }) => {
                        self.move_session(session, dir);
                        Ok(())
                    }
                    Some(Action::CycleAgent(d)) => self.cycle_agent(d),
                    Some(Action::CycleMode) => self.cycle_mode(),
                    Some(Action::StopAgent { id, description }) => {
                        self.ask_stop_agent(id, description);
                        Ok(())
                    }
                    Some(Action::Favorite(id)) => {
                        self.toggle_favorite(&id);
                        Ok(())
                    }
                    Some(Action::QuitArmed) => {
                        self.quit_armed();
                        Ok(())
                    }
                    Some(Action::Quit) | None => Ok(()),
                };
                if let Err(e) = result {
                    self.app.error(format!("{e:#}"));
                }
            }
            // A key pasted while a server the user chose is asked, before
            // its key entry opens, waits for it rather than landing in
            // the prompt.
            Ev::Paste(s) if self.connecting > 0 && self.app.modal().is_none() => {
                self.held_pastes.push(s)
            }
            Ev::Paste(s) => self.app.on_paste(&s),
            Ev::Wheel { col, row, up } => {
                if let Some(Action::Preview(Pick::Theme, id)) = self.app.wheel(col, row, up) {
                    self.set_theme(&id, false);
                }
            }
            Ev::Resize => self.app.resized(),
            Ev::Focus(f) => {
                self.outside.focus = if f {
                    attention::Focus::Focused
                } else {
                    attention::Focus::Blurred
                }
            }
            Ev::Hangup => self.app.quit = true,
            Ev::Leave(why) => self.leave_now(why),
            Ev::StopAgent {
                session,
                id,
                description,
            } => self.stop_agent(session, id, description),
            Ev::Restart(what) => self.restart_now(*what),
            Ev::ModeAsked {
                session,
                mode,
                result,
            } => self.mode_asked(&session, mode, result),
            Ev::ModeSet {
                session,
                mode,
                seq,
                before,
                result,
            } => self.mode_set(&session, mode, seq, before, result),
            Ev::CloseTab(session) => self.close_tab_confirmed(&session),
            Ev::LeaveSession { from, away } => {
                if let Err(e) = self.leave_session_confirmed(from, away) {
                    self.app.error(format!("{e:#}"));
                }
            }
            Ev::Select { kind, col, row } => {
                self.app
                    .select_event(kind, col, row, std::time::Instant::now())
            }
            Ev::UpgradeChecked(m, r) => self.upgrade_checked(m, r),
            Ev::Files(f) => {
                self.app.set_files(f);
            }
            Ev::Login(n, e) => {
                if self.login.as_ref().is_some_and(|l| l.0 == n) {
                    let done = matches!(e, login_view::LoginEv::Done(_));
                    let ok = matches!(e, login_view::LoginEv::Done(Ok(_)));
                    if done {
                        self.login = None;
                    }
                    if let Some(Modal::Login(v)) = self.app.modal_mut() {
                        v.event(e);
                    }
                    if done {
                        let provider = self.login_provider.take();
                        // A local server is asked again, with the key.
                        if let Some(p) = provider.as_deref().filter(|_| ok) {
                            if self.is_local_provider(p) {
                                self.connect_after_login(p);
                            }
                        }
                        // Signing in selects the provider, unless a model
                        // was chosen.
                        let claude = ok
                            && provider.as_deref()
                                == Some(telchar_core::providers::claude_agent::ID);
                        let adopted = provider.filter(|_| ok).and_then(|p| self.adopt_login(&p));
                        if let (Some(line), Some(Modal::Login(v))) = (adopted, self.app.modal_mut())
                        {
                            v.add_note(&line);
                        }
                        self.refresh_login();
                        // Just installed: pick among Claude Code's models.
                        if std::mem::take(&mut self.after_claude_setup) && claude {
                            self.open_claude_models();
                        }
                    }
                }
            }
            Ev::Swap(swap::Progress::Line(l)) => {
                if let Some(Modal::Swap(v)) = self.app.modal_mut() {
                    v.push(l);
                }
            }
            Ev::Swap(swap::Progress::Done { provider, result }) => {
                let outcome = match result {
                    Ok(id) => {
                        let spec = format!("{provider}/{id}");
                        refresh_local_models(&self.loaded.config, self.tx.clone());
                        match self.set_model(&spec) {
                            Ok(()) => swap::Status::Done(spec),
                            Err(e) => swap::Status::Failed(format!(
                                "the server loaded {id}, but {spec} could not be selected: {e:#}"
                            )),
                        }
                    }
                    Err(e) => swap::Status::Failed(e),
                };
                match (&outcome, self.app.modal_mut()) {
                    (_, Some(Modal::Swap(v))) => v.status = outcome,
                    (swap::Status::Done(spec), _) => {
                        self.app.notice(format!("the server now serves {spec}"))
                    }
                    (swap::Status::Failed(e), _) => {
                        self.app.error(format!("model swap failed: {e}"))
                    }
                    (swap::Status::Running, _) => {}
                }
            }
            Ev::Connected(c) => self.connected(c),
            Ev::ClusterRoute(r) => self.cluster_routed(*r),
            Ev::LocalModels => {
                let kind = match self.app.modal() {
                    Some(Modal::Picker(p)) => Some(p.kind),
                    _ => None,
                };
                let items = match kind {
                    Some(Pick::Model) => Some(self.model_items()),
                    Some(Pick::Provider) => Some(self.provider_items()),
                    // An effort picker emptied by a newer list stays as it was.
                    Some(Pick::Effort) => Some(self.effort_items()).filter(|i| !i.is_empty()),
                    _ => None,
                };
                if let (Some(items), Some(Modal::Picker(p))) = (items, self.app.modal_mut()) {
                    p.replace_items(items);
                }
            }
            // An interrupted turn that finished anyway: already reloaded,
            // or reloading once `Stopped` arrives.
            Ev::Done { .. } if self.skip_done > 0 || self.stopping => {
                self.skip_done = self.skip_done.saturating_sub(1);
                self.app.drop_forming();
            }
            Ev::Stopped => self.stopped(),
            Ev::TailbusCalledOff(id) => self.tailbus_called_off(&id).await,
            Ev::BusCalledOff(id) => self.bus_called_off(&id).await,
            Ev::BusMoved { target, result } => self.bus_moved(target, result),
            // Acted on by `watch_background` before the next redraw.
            Ev::Background => {}
            Ev::Done { result, session } => {
                self.task = None;
                self.app.busy = false;
                self.app.modes.turns += 1;
                self.app.drop_forming();
                self.app.ended = Some(match &result {
                    Ok(()) => app::TurnEnd::Done,
                    Err(e) => app::TurnEnd::Failed(e.clone()),
                });
                self.app.end_turn(false);
                let tap = self.tap_slot.get();
                let in_claude = std::mem::take(&mut self.compact_in_claude);
                if std::mem::take(&mut self.remote_turn) {
                    tap.end(&session, result.as_ref().err().map(String::as_str));
                } else if agents_host::compact_rewrote(in_claude, session.claude_compacts()) {
                    // `/compact` rewrote the history.
                    tap.history_changed(&session);
                }
                match (result, self.shell_command.take()) {
                    (Err(e), Some(command)) => self.app.shell_failed(&command, &e),
                    (Err(e), None) => {
                        // No Claude Code: the error, and where to set it up
                        // (D114).
                        let missing = e.contains(telchar_ai::claude_agent::MISSING);
                        self.app.error(e);
                        if missing {
                            self.app.notice(
                                "Set up Claude: /login (your subscription through Claude Code, or an API key)",
                            );
                        }
                    }
                    _ => {}
                }
                self.install(*session, false);
                self.mode_after_turn();
                self.app.diff_turn_done();
                self.apply_remote_pending();
                self.bus_turn_done();
                self.tailbus_turn_done();
                // Only now: a message started by either would be taken by
                // the other as the turn that just ended.
                self.relayed_next();
                if self.task.is_none() {
                    tap.idle();
                }
            }
            Ev::Remote(r) => self.on_remote(*r).await,
            Ev::Bus(m) => self.on_bus(*m),
            Ev::Tailbus(m) => self.on_tailbus(*m).await,
            Ev::TailbusRefused(s) => self.tailbus_refused(*s),
            Ev::RelayedRoom => {
                self.relayed_timer = false;
                self.relayed_next();
                // Nothing could start (the session was out for a refusal,
                // say) while messages wait: try again shortly, so none is
                // left waiting for a wake that already came.
                if !self.relayed_timer
                    && self.relayed_waiting() > 0
                    && !self.relayed_running()
                    && !self.bus_paused
                    && self.task.is_none()
                {
                    self.relayed_timer = true;
                    let tx = self.tabs.main();
                    tokio::spawn(async move {
                        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
                        let _ = tx.send(Ev::RelayedRoom);
                    });
                }
            }
            // A turn ended or stopped in a tab not shown: the member may
            // follow the tab shown now (#512), and the next message start.
            Ev::RelayedNext => {
                self.bus_settle();
                self.relayed_next();
            }
            // A closed tab's turn has stopped: the member may leave its
            // session (#512).
            Ev::TabTornDown(session) => {
                self.bus_closing.remove(&session);
                self.bus_settle();
                self.relayed_next();
            }
            Ev::Context(l) => self.on_context(*l),
            Ev::BusStatus(st) => self.on_bus_status(st),
            Ev::Diff(r) => self.app.diff_answer(*r),
            Ev::Browse(r) => {
                let result = match self.app.browse_answer(*r) {
                    Some(Action::Open(t)) => self.open_target(t),
                    Some(Action::MoveSession { session, dir }) => {
                        self.move_session(session, dir);
                        Ok(())
                    }
                    _ => Ok(()),
                };
                if let Err(e) = result {
                    self.app.error(format!("{e:#}"));
                }
            }
            other => self.app.on_event(other),
        }
    }
}

/// Notice `line` in `app`'s transcript and to the phones on `tap`, as a
/// plain `notice` event whose `message` is the same text.
fn notice_to(tap: &Tap, app: &mut App, line: String) {
    tap.push(serde_json::json!({"type": "notice", "message": line}));
    app.notice(line);
}

/// How long ago a unix timestamp (seconds or milliseconds) was.
fn ago(t: i64) -> String {
    let secs = if t > 10_000_000_000 { t / 1000 } else { t };
    let d = (chrono::Utc::now().timestamp() - secs).max(0);
    match d {
        0..=59 => "just now".into(),
        60..=3599 => format!("{}m ago", d / 60),
        3600..=86_399 => format!("{}h ago", d / 3600),
        _ => format!("{}d ago", d / 86_400),
    }
}

/// How long the model picker waits for the local servers it asks.
const LOCAL_MODELS_WAIT: Duration = Duration::from_secs(3);

/// Ask the local servers that may be asked unprompted for their models (as
/// `telchar models` does), in the background and briefly, then send
/// `Ev::LocalModels`. One refresh runs at a time.
fn refresh_local_models(cfg: &config::Config, tx: UnboundedSender<Ev>) {
    use std::sync::atomic::{AtomicBool, Ordering};
    static RUNNING: AtomicBool = AtomicBool::new(false);
    if RUNNING.swap(true, Ordering::SeqCst) {
        return;
    }
    let cfg = cfg.clone();
    tokio::spawn(async move {
        let found = tokio::time::timeout(
            LOCAL_MODELS_WAIT,
            telchar_core::providers::local::discover_local(
                &cfg,
                &telchar_core::providers::live::file(),
            ),
        )
        .await;
        RUNNING.store(false, Ordering::SeqCst);
        // Also when none listed models: one may want a key, or be another
        // kind of server, which the picker shows.
        if found.is_ok() {
            let _ = tx.send(Ev::LocalModels);
        }
    });
}

/// How long one hosted provider's model list may take.
const HOSTED_MODELS_WAIT: Duration = Duration::from_secs(10);

/// Fetch the model lists of the hosted providers among `pids` whose kept
/// list is stale (missing, a day old, or for another key), then refresh an
/// open picker. Only providers with a key are asked; nothing runs while
/// idle.
fn refresh_hosted_models(cfg: &config::Config, pids: Vec<String>, tx: UnboundedSender<Ev>) {
    use telchar_core::providers::{hosted, live, oauth};
    static RUNNING: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());
    let now = oauth::now_ms();
    let due: Vec<String> = pids
        .into_iter()
        .filter(|p| hosted::hosted(p) && !cfg.provider_disabled(p))
        .filter(|p| {
            let acct = cfg.live_account(p).unwrap_or_default();
            acct.starts_with("key:")
                && acct != hosted::account(None)
                && hosted::stale(live::load(p).as_ref(), &acct, now)
        })
        .filter(|p| {
            let mut running = RUNNING.lock().unwrap_or_else(|e| e.into_inner());
            if running.contains(p) {
                return false;
            }
            running.push(p.clone());
            true
        })
        .collect();
    if due.is_empty() {
        return;
    }
    let cfg = cfg.clone();
    tokio::spawn(async move {
        let client = reqwest::Client::new();
        let mut set = tokio::task::JoinSet::new();
        for pid in due {
            let (cfg, client) = (cfg.clone(), client.clone());
            set.spawn(async move {
                let ok = match cfg.resolve_model(&format!("{pid}/_")) {
                    Ok(m) => {
                        let settings = cfg.provider(&pid).unwrap_or_default().settings;
                        matches!(
                            tokio::time::timeout(
                                HOSTED_MODELS_WAIT,
                                live::refresh(&client, &pid, &m.provider, &settings),
                            )
                            .await,
                            Ok(Some(Ok(_)))
                        )
                    }
                    Err(_) => false,
                };
                RUNNING
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .retain(|p| p != &pid);
                ok
            });
        }
        let mut any = false;
        while let Some(r) = set.join_next().await {
            any |= r.unwrap_or(false);
        }
        if any {
            let _ = tx.send(Ev::LocalModels);
        }
    });
}

/// Ask Claude Code for its models again when its kept list is missing or a
/// day old (no prompt is sent), then refresh an open picker.
fn refresh_claude_models(cfg: &config::Config, tx: UnboundedSender<Ev>) {
    use std::sync::atomic::{AtomicBool, Ordering};
    use telchar_core::providers::{claude_agent, hosted};
    static RUNNING: AtomicBool = AtomicBool::new(false);
    let file = telchar_ai::claude_agent::catalog::Catalog::file(&claude_agent::storage());
    let fresh = std::fs::metadata(&file)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.elapsed().ok())
        .is_some_and(|age| age.as_millis() < hosted::MAX_AGE_MS as u128);
    if fresh || RUNNING.swap(true, Ordering::SeqCst) {
        return;
    }
    let p = cfg.provider(claude_agent::ID).unwrap_or_default();
    tokio::spawn(async move {
        let state = tokio::time::timeout(
            HOSTED_MODELS_WAIT * 3,
            claude_agent::check(&claude_agent::connection(&p)),
        )
        .await;
        RUNNING.store(false, Ordering::SeqCst);
        if state.is_ok_and(|s| s.problem().is_none()) {
            let _ = tx.send(Ev::LocalModels);
        }
    });
}

/// Close as on exit when the terminal hangs up.
fn spawn_hangup(tx: UnboundedSender<Ev>) {
    #[cfg(unix)]
    tokio::spawn(async move {
        use tokio::signal::unix::{signal, SignalKind};
        let Ok(mut s) = signal(SignalKind::hangup()) else {
            return;
        };
        while s.recv().await.is_some() {
            if tx.send(Ev::Hangup).is_err() {
                break;
            }
        }
    });
    #[cfg(not(unix))]
    drop(tx);
}

/// `/mouse` this run: 0 not used, 1 off, 2 on. Kept across a relaunch in
/// another folder, which loads the settings again.
static MOUSE_CHOSEN: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

/// Whether the mouse is on: as `/mouse` left it this run, else `tui.mouse`.
fn mouse_wanted(configured: bool) -> bool {
    match MOUSE_CHOSEN.load(std::sync::atomic::Ordering::SeqCst) {
        1 => false,
        2 => true,
        _ => configured,
    }
}

/// The input thread stops reading while this is set (an external editor
/// has the terminal), and says so in [`INPUT_IDLE`].
static INPUT_PAUSED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static INPUT_IDLE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Stop (or start again) reading the terminal's input. Pausing waits, for
/// at most half a second, until the reader is idle.
fn pause_input(pause: bool) {
    use std::sync::atomic::Ordering;
    INPUT_PAUSED.store(pause, Ordering::SeqCst);
    if !pause {
        return;
    }
    let until = std::time::Instant::now() + Duration::from_millis(500);
    while !INPUT_IDLE.load(Ordering::SeqCst) && std::time::Instant::now() < until {
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Where the input thread sends: the running UI's channel (the thread
/// outlives a UI that starts again in another folder).
static INPUT_TX: std::sync::Mutex<Option<UnboundedSender<Ev>>> = std::sync::Mutex::new(None);
static INPUT_STARTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Whether the input thread runs (a UI ran before in this process).
fn input_started() -> bool {
    INPUT_STARTED.load(std::sync::atomic::Ordering::SeqCst)
}

fn spawn_input(tx: UnboundedSender<Ev>) {
    use std::sync::atomic::Ordering;
    *INPUT_TX.lock().unwrap() = Some(tx);
    if INPUT_STARTED.swap(true, Ordering::SeqCst) {
        return;
    }
    std::thread::spawn(move || {
        // Late terminal replies (a color answer after the query stopped
        // waiting) are dropped here, never typed into the prompt.
        let mut replies = replies::Filter::default();
        let send = |events: Vec<Event>| {
            for e in events {
                let ev = match e {
                    Event::Key(k) if k.kind != KeyEventKind::Release => Ev::Key(k),
                    Event::Paste(s) => Ev::Paste(s),
                    // The wheel, and the left button for selecting (D95);
                    // moves without a button are dropped here, so a moving
                    // pointer costs no frames.
                    Event::Mouse(m) => match wheel(&m).or_else(|| press(&m)) {
                        Some(w) => w,
                        None => continue,
                    },
                    Event::Resize(..) => Ev::Resize,
                    Event::FocusGained => Ev::Focus(true),
                    Event::FocusLost => Ev::Focus(false),
                    _ => continue,
                };
                let tx = INPUT_TX.lock().unwrap().clone();
                // Between two UIs (or after the last) a key goes nowhere.
                if let Some(tx) = tx {
                    let _ = tx.send(ev);
                }
            }
        };
        loop {
            if INPUT_PAUSED.load(Ordering::SeqCst) {
                INPUT_IDLE.store(true, Ordering::SeqCst);
                std::thread::sleep(Duration::from_millis(20));
                continue;
            }
            INPUT_IDLE.store(false, Ordering::SeqCst);
            // Polled, so a pause is seen within one wait, and what the
            // reply filter holds is let go once nothing more comes.
            match event::poll(replies::GAP) {
                Ok(true) => {}
                Ok(false) => {
                    send(replies.expire(std::time::Instant::now()));
                    continue;
                }
                Err(_) => break,
            }
            if INPUT_PAUSED.load(Ordering::SeqCst) {
                continue;
            }
            match event::read() {
                Ok(e) => send(deliver(&mut replies, e, std::time::Instant::now())),
                Err(_) => break,
            }
        }
    });
}

/// What the input thread delivers for an event crossterm read at `now`:
/// the keys it is (Esc then a control key is two, D107), past the reply
/// filter, which so sees the keys the user pressed.
fn deliver(replies: &mut replies::Filter, e: Event, now: std::time::Instant) -> Vec<Event> {
    let mut out = Vec::new();
    for e in keymap::split_event(e) {
        out.extend(replies.push(e, now));
    }
    out
}

/// The end-to-end tests' key log (`TELCHAR_KEY_LOG`): debug builds on
/// Unix only, so a release build never records keys.
#[cfg(all(debug_assertions, unix))]
fn key_log_path() -> Option<std::ffi::OsString> {
    std::env::var_os("TELCHAR_KEY_LOG")
}

/// A key as the key log writes it: as shown (`ctrl+d`, `alt+b`, `esc`),
/// or `<secret>` while the login dialog, which takes keys masked, is open.
#[cfg(any(test, all(debug_assertions, unix)))]
fn key_log_line(app: &App, k: &ratatui::crossterm::event::KeyEvent) -> String {
    if matches!(app.modal(), Some(Modal::Login(_))) {
        return "<secret>".into();
    }
    keymap::stroke(k)
        .map(|s| keymap::show(&s))
        .unwrap_or_else(|| format!("{:?}", k.code))
}

/// Append the key the UI is about to handle to the key log, if set: a
/// file of the user's alone (0600), never through a symlink.
#[cfg(all(debug_assertions, unix))]
fn log_key(app: &App, k: &ratatui::crossterm::event::KeyEvent) {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let Some(path) = key_log_path() else { return };
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)
    {
        let _ = writeln!(f, "{}", key_log_line(app, k));
    }
}

/// The event a wheel notch is: up or down (with any modifier held, as
/// terminals send Shift+wheel too); `None` for everything else.
fn wheel(m: &ratatui::crossterm::event::MouseEvent) -> Option<Ev> {
    use ratatui::crossterm::event::MouseEventKind as K;
    let up = match m.kind {
        K::ScrollUp => true,
        K::ScrollDown => false,
        _ => return None,
    };
    Some(Ev::Wheel {
        col: m.column,
        row: m.row,
        up,
    })
}

/// Whether this UI runs a background session, in the host's tmux (D92).
fn background_session() -> bool {
    std::env::var_os(telchar_core::host::BACKGROUND_ENV).is_some_and(|v| v == "1")
}

/// Put `text` on this machine's clipboard where the terminal may not
/// (OSC 52 is sent too): `pbcopy` on a Mac, unless over SSH (the
/// clipboard to fill is then the other end's, which OSC 52 reaches).
/// `TELCHAR_COPY_FILE` (tests) writes it to that file instead.
fn copy_locally(text: &str) {
    if let Some(f) = std::env::var_os("TELCHAR_COPY_FILE") {
        let _ = std::fs::write(f, text);
        return;
    }
    let remote =
        std::env::var_os("SSH_CONNECTION").is_some() || std::env::var_os("SSH_TTY").is_some();
    if cfg!(target_os = "macos") && !remote {
        use std::io::Write;
        if let Ok(mut c) = std::process::Command::new("/usr/bin/pbcopy")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
        {
            if let Some(mut i) = c.stdin.take() {
                let _ = i.write_all(text.as_bytes());
            }
            let _ = c.wait();
        }
    }
}

/// A left-button press, drag or release; `None` for everything else.
fn press(m: &ratatui::crossterm::event::MouseEvent) -> Option<Ev> {
    use ratatui::crossterm::event::{MouseButton as B, MouseEventKind as K};
    use select::Press;
    let kind = match m.kind {
        K::Down(B::Left) => Press::Down,
        K::Drag(B::Left) => Press::Drag,
        K::Up(B::Left) => Press::Up,
        _ => return None,
    };
    Some(Ev::Select {
        kind,
        col: m.column,
        row: m.row,
    })
}

/// The cursor shape `tui.cursor` asks for.
fn cursor_style(c: settings::Cursor) -> Option<ratatui::crossterm::cursor::SetCursorStyle> {
    use ratatui::crossterm::cursor::SetCursorStyle as S;
    use settings::CursorStyle;
    Some(match (c.style, c.blinking) {
        (CursorStyle::Default, _) => return None,
        (CursorStyle::Block, true) => S::BlinkingBlock,
        (CursorStyle::Block, false) => S::SteadyBlock,
        (CursorStyle::Underline, true) => S::BlinkingUnderScore,
        (CursorStyle::Underline, false) => S::SteadyUnderScore,
        (CursorStyle::Line, true) => S::BlinkingBar,
        (CursorStyle::Line, false) => S::SteadyBar,
    })
}

/// Stop to the shell (`ctrl+z`), and take the terminal back on `fg`.
#[cfg(unix)]
fn suspend(terminal: &mut ratatui::DefaultTerminal, cursor: settings::Cursor) {
    use ratatui::crossterm::terminal::{enable_raw_mode, EnterAlternateScreen};
    term::write(&term::MODES.leave());
    ratatui::restore();
    // SAFETY: raising a signal at ourselves; the default action stops the
    // process until it is continued.
    unsafe {
        libc::raise(libc::SIGTSTP);
    }
    let _ = enable_raw_mode();
    let _ = execute!(std::io::stdout(), EnterAlternateScreen);
    term::write(&term::MODES.enter());
    if let Some(c) = cursor_style(cursor) {
        let _ = execute!(std::io::stdout(), c);
    }
    let _ = term::clear_screen(terminal);
}

#[cfg(not(unix))]
fn suspend(_: &mut ratatui::DefaultTerminal, _: settings::Cursor) {}

pub async fn run(cwd: PathBuf, opts: Opts) -> Result<()> {
    // Expired session buckets go, now and once a day (D105, D106).
    telchar_core::session_bucket::housekeeping(telchar_core::session_bucket::Buckets::here());
    let launch = cwd.clone();
    let (mut cwd, mut opts) = (cwd, opts);
    // What tailbus left waiting goes on in the UI started again (#397).
    let mut kept = tailbus_host::Kept::default();
    loop {
        let Some(next) = run_in(cwd, &launch, &opts, &mut kept).await? else {
            return Ok(());
        };
        // `/upgrade` (D93): upgrade with the UI closed, then start the new
        // Telchar on the same session. When that start fails, carry on
        // here, in this one.
        if let Some(method) = next.upgrade {
            let args = leave::resume_args(next.resume.as_deref(), opts.any_folder, opts.auto);
            leave::upgrade_and_resume(method, args).await;
        }
        // The open menu chose a session or folder elsewhere: start again
        // there, as if launched in it.
        std::env::set_current_dir(&next.cwd)?;
        cwd = next.cwd;
        opts.resume = next.resume;
        opts.prompt = None;
    }
}

/// Run the UI in `cwd` until it closes; where to start it again, when the
/// open menu chose another folder.
async fn run_in(
    cwd: PathBuf,
    launch: &std::path::Path,
    opts: &Opts,
    kept: &mut tailbus_host::Kept,
) -> Result<Option<browse_host::Relaunch>> {
    let opts = Opts {
        resume: opts.resume.clone(),
        agent: opts.agent.clone(),
        model: opts.model.clone(),
        prompt: opts.prompt.clone(),
        auto: opts.auto,
        any_folder: opts.any_folder,
        permission_mode: opts.permission_mode,
    };
    // Before the UI takes the terminal: a folder outside any repository
    // is asked about.
    crate::cli::folder_check(&cwd, opts.any_folder)?;
    let loaded = config::load(&cwd)?;
    let (tui, tui_warnings) = settings::load(&loaded.config.tui);
    let (custom, theme_errors) = theme::discover(&theme::theme_dirs(
        &telchar_core::paths::config_dir(),
        &loaded.repo_dirs(),
    ));
    let (remembered, remembered_mode) = theme::remembered(tui.theme.as_deref());
    let themes = theme::Themes::new(
        remembered.as_deref().or(tui.theme.as_deref()),
        remembered_mode.or(tui.mode),
        None,
        custom,
    );
    let (tx, mut rx): (UnboundedSender<Ev>, UnboundedReceiver<Ev>) = unbounded_channel();
    let mut tabs = tabs_host::Host::new(tx.clone(), opts.auto, cwd.clone(), tui.tabs);
    // Each tab's session talks on a channel of its own.
    let (first_tab, parts) = tabs.parts();
    {
        // Once per process: the scheduler is the store's, not the folder's.
        use std::sync::atomic::{AtomicBool, Ordering};
        static SCHEDULED: AtomicBool = AtomicBool::new(false);
        if !SCHEDULED.swap(true, Ordering::SeqCst) {
            telchar_core::automation::spawn_scheduler(&loaded);
        }
        // Once per process, off the UI's thread: another Telchar on PATH
        // that differs from this one (D85).
        static SPLIT: AtomicBool = AtomicBool::new(false);
        if !cfg!(test) && !SPLIT.swap(true, Ordering::SeqCst) {
            let notes = tx.clone();
            tokio::task::spawn_blocking(move || {
                if let Some(n) = crate::split::check_here() {
                    let _ = notes.send(Ev::Notice(n));
                }
            });
        }
    }
    let mcp = crate::connect_mcp(&loaded, false).await;
    let mcp_failures: Vec<String> = mcp
        .statuses()
        .iter()
        .filter_map(|(n, s)| match s {
            telchar_core::mcp::Status::Failed(e) => {
                Some(format!("MCP server {n} failed to start: {e}"))
            }
            telchar_core::mcp::Status::NeedsAuth => Some(format!(
                "MCP server {n} needs authorization: run `telchar mcp auth {n}`"
            )),
            _ => None,
        })
        .collect();
    // `-m` or `--agent`: the user's choice (#370).
    let flags_chose = opts.agent.is_some() || opts.model.is_some();
    let mut r = Runner {
        app: App::new(),
        loaded,
        cwd,
        tx: parts.tx,
        asker: parts.asker,
        questioner: parts.questioner,
        tap_slot: parts.slot,
        // Tests never reach the user's own gateway.
        hub: if cfg!(test) {
            Hub::inert()
        } else {
            // A background session (D92) says so to the gateway.
            let h = Hub::start(if background_session() {
                remote::kind::BACKGROUND
            } else {
                remote::kind::TUI
            });
            h.set_controller(std::sync::Arc::new(remote_host::Remote(tx.clone())));
            // The gateway stopped and couldn't come back, say (D85).
            let notes = tx.clone();
            h.on_notice(std::sync::Arc::new(move |m: String| {
                let _ = notes.send(Ev::Notice(m));
            }));
            h
        },
        remote_turn: false,
        compact_in_claude: false,
        from_device: None,
        last_turn: None,
        remote_pending: None,
        held_agent: None,
        followers: Vec::new(),
        stop_reason: "interrupted",
        mcp,
        agent: opts.agent,
        model: opts.model,
        session: None,
        session_id: String::new(),
        task: None,
        prompter: parts.prompter,
        approvals: Approvals::default(),
        stopping: false,
        skip_done: 0,
        waiter: None,
        resume_held: None,
        jobs: Jobs::default(),
        themes,
        configured_theme: tui.theme.clone(),
        detected: None,
        theme_before: None,
        suspend: false,
        edit: false,
        setup_token: None,
        claude_setup: None,
        claude_login: None,
        after_claude_setup: false,
        handoff: None,
        mobile_before: None,
        pending_base: Default::default(),
        cluster_ask: None,
        connecting: 0,
        held_pastes: Vec::new(),
        diffs: settings::Diffs::default(),
        tabs,
        background: false,
        history: history::Store::default(),
        models: models::Repository::new(models::Repository::default_file()),
        selections: Default::default(),
        shell_command: None,
        goals: telchar_core::plugin::goal::shared().subscribe(),
        relaunch: None,
        launch: launch.to_path_buf(),
        new_inherit: tui.new_inherit,
        new_here: false,
        new_draft: None,
        login: None,
        login_provider: None,
        login_seq: 0,
        bus: None,
        bus_queue: Default::default(),
        bus_asked: telchar_core::bus::ask::Asked::new(),
        bus_running: None,
        bus_paused: false,
        bus_ops: None,
        bus_pending: false,
        bus_closing: Default::default(),
        bus_kept: Default::default(),
        bus_running_tx: None,
        bus_failed: None,
        bus_refused_said: Default::default(),
        stop_by_cancel: None,
        tailbus_agent: None,
        tailbus_model: None,
        tailbus_server: None,
        tailbus_seen: std::mem::take(&mut kept.seen),
        tailbus_queue: std::mem::take(&mut kept.queue),
        tailbus_running: None,
        tailbus_acker: None,
        relayed_timer: false,
        relayed_said: false,
        relayed_seq: kept.seq,
        relayed_kept: None,
        tailbus_awaited: kept.awaited.clone(),
        tailbus_answered: kept.answered.clone(),
        tailbus_cancels: None,
        context_flow: Default::default(),
        shared_pending: None,
        artifact_pending: None,
        bus_seen: None,
        outside: outside::Outside::new(tui.terminal_title, tui.attention.clone(), &|k| {
            std::env::var(k).ok()
        }),
    };
    r.app.background_session = background_session();
    // The starting permission mode (D113): `--permission-mode`, else the
    // global `permissionMode`. Plan starts in the plan agent.
    let start = r.starting_mode(opts.permission_mode);
    let (modes, agent) = mode::fresh_tab(start, r.agent.take(), opts.resume.is_none());
    r.agent = agent;
    r.app.modes = modes;
    r.tabs.set_start_mode(start);
    let keymap = keymap::Keymap::new(&tui.keybinds, tui.leader_timeout, cfg!(unix));
    for w in tui_warnings
        .iter()
        .chain(&keymap.warnings)
        .chain(&theme_errors)
    {
        r.app.error(w.clone());
    }
    // The upgrade's notices: what moved from 0.8, and old names no longer
    // read (D104).
    for n in telchar_core::legacy::take() {
        match n {
            telchar_core::legacy::Notice::Text(t) => r.app.notice(t),
            telchar_core::legacy::Notice::Summary(s) => r.app.entries.push(Entry::Rename(s)),
        }
    }
    r.app.keymap = Arc::new(keymap);
    r.app.show_reasoning = tui.thinking.unwrap_or(false);
    r.app.reasoning_source = tui.markdown == settings::Markdown::Source;
    r.app.verbosity = tui.verbosity;
    r.app.grouping = tui.grouping;
    r.app.tps = tui.tps;
    r.app.paste_full = tui.paste_full;
    r.app.still = !tui.animations;
    // The plain hammer inside GNU screen (read once) and `tui.colors` (D83).
    r.app.output = mux::Output::new(tui.colors, mux::inside_screen(|k| std::env::var(k).ok()));
    r.app.turn_tokens = tui.turn_tokens;
    r.diffs = tui.diffs;
    r.app.diff_source = tui.diffs.source;
    r.app.diff_prefs = diff_view::remembered(
        &tui.diffs,
        std::fs::read_to_string(diff_view::state_file())
            .ok()
            .as_deref(),
    );
    let cmds: Vec<(String, String)> = crate::all_commands_with(&r.cwd, &r.loaded, &r.mcp)
        .into_iter()
        .map(|(n, c)| (n, c.description.unwrap_or_default()))
        .collect();
    r.app.set_commands(&cmds);
    let skills: Vec<(String, String)> = telchar_core::skill::for_folder(&r.cwd, &r.loaded)
        .into_iter()
        .map(|s| (s.id, s.description))
        .collect();
    r.app
        .set_mentions(&agent::subagents(&r.loaded.config), &skills);
    r.app.cwd = r.cwd.clone();
    r.history = history::Store::load(history::file());
    r.app.stash = stash::Stash::load(stash::Stash::file());
    r.app.frecency = stash::Frecency::load(stash::Frecency::file());
    for e in &r.history.entries {
        r.app.history.push(history::text(e));
        r.app.history_files.push(history::files(e));
    }
    {
        let (tx, root) = (tx.clone(), r.cwd.clone());
        tokio::task::spawn_blocking(move || {
            let _ = tx.send(Ev::Files(complete::project_files(&root, 20_000)));
        });
    }
    let first = r.make(opts.resume.clone())?;
    // `-m` or `--agent` is the user's choice: a continued session records
    // it, as the picker does; a plain `-s` records nothing (#370).
    if opts.resume.is_some() && flags_chose {
        if let Some(db) = open_store() {
            let _ = db.set_selection(&first.id, &first.agent.id, &first.model_spec);
        }
    }
    r.install(first, opts.resume.is_some());
    r.join_bus();
    r.join_tailbus().await;
    r.start_tabs(first_tab, opts.resume.is_some());
    if r.app.entries.is_empty() {
        // The folder last: a long one wraps without splitting the hint.
        r.app.notice(format!(
            "Telchar {} · /help for commands · {}",
            env!("CARGO_PKG_VERSION"),
            r.cwd.display()
        ));
        // Once a day, the sessions whose unsaved artifacts expire within
        // 7 days, with the command that opens each (D106).
        let tx = tx.clone();
        tokio::task::spawn_blocking(move || {
            let Some(db) = open_store() else {
                return;
            };
            let today = chrono::Local::now().format("%Y-%m-%d").to_string();
            let buckets = telchar_core::session_bucket::Buckets::here();
            if let Some(text) = artifacts::daily(
                &db,
                &buckets,
                store::now(),
                &artifacts::daily_file(),
                &today,
            ) {
                let _ = tx.send(Ev::Notice(text));
            }
        });
    }
    for f in mcp_failures {
        r.app.notice(f);
    }
    if let Some(p) = opts.prompt.filter(|p| !p.trim().is_empty()) {
        match user_command(&p) {
            Some(c) => r.user_shell(c.to_string()),
            None => r.submit(p.clone(), p, vec![]),
        }
    }

    // Before ratatui's own hook, so a panic leaves the alternate screen
    // and then turns the mouse off.
    term::install_panic_hook();
    term::MODES.configure(mouse_wanted(tui.mouse), tui.hover);
    let mut terminal = ratatui::init();
    let _ = execute!(
        std::io::stdout(),
        ratatui::crossterm::event::EnableFocusChange
    );
    term::write(&term::MODES.enter());
    if let Some(c) = cursor_style(tui.cursor) {
        let _ = execute!(std::io::stdout(), c);
    }
    // The terminal's colors give the mode (unless one is pinned) and the
    // `system` theme. Asked before input is read, so the reply is not
    // taken for keys.
    let reading = input_started();
    if reading {
        pause_input(true);
    }
    // Up to a second: a terminal answers the closing device attributes
    // query at once, so this waits only as long as the colors take
    // (iTerm2 can take longer than 200 ms for all 18).
    let colors = theme::system::query(Duration::from_secs(1));
    if reading {
        pause_input(false);
    }
    if let Some(colors) = colors {
        r.detected = theme::system::terminal_mode(&colors);
        r.themes.set_palette(colors);
    }
    r.apply_theme();
    spawn_hangup(tx.clone());
    spawn_input(tx);
    if let Some(warn) = crate::claude_token::expiry_warning() {
        r.app.notice(warn);
    }
    // The end-to-end tests' crash, to see the panic hook turn the modes
    // off (debug builds only).
    #[cfg(debug_assertions)]
    if std::env::var_os("TELCHAR_TEST_PANIC").is_some() {
        terminal.draw(|f| view::draw(f, &r.app))?;
        panic!("TELCHAR_TEST_PANIC is set");
    }
    let result: Result<()> = async {
        loop {
            r.watch_all();
            // The member follows the tab shown once nothing holds it where
            // it is (#512).
            if r.bus_pending {
                r.bus_settle();
            }
            r.sync_tabs();
            r.attend();
            r.keep_history();
            while let Ok(c) = r.goals.try_recv() {
                if c.session_id == r.app.header.session {
                    r.app.goal = c.goal.map(|g| g.status);
                }
            }
            let following = r.sync_shells();
            let toast = r.app.toasts.tick(std::time::Instant::now());
            // Note when the turn became busy, for the forge animation; clear
            // it when idle so the indicator restarts next turn.
            if r.app.busy {
                r.app.busy_since.get_or_insert_with(std::time::Instant::now);
            } else {
                r.app.busy_since = None;
            }
            // A held ask whose pause passed takes keys from this frame on
            // (D112), and asks for no more ticks.
            r.app.settle_hold();
            // A plan approved goes on in Build once its turn is over.
            if !r.app.busy {
                if let Some(a) = r.app.agent_next.take() {
                    // "Use auto mode" or "accept edits" goes on in that
                    // mode instead of Build (D113).
                    r.app.modes.after_plan = r.app.mode_next.take();
                    r.plan_approved(&a);
                    // No plan agent to leave (Claude Code planned by
                    // itself): the mode is set as it is.
                    if let Some(m) = r.app.modes.after_plan.take() {
                        r.mode_now(m);
                    }
                }
            }
            // An edit ask's "allow all edits" applies at once (D113).
            if r.app.agent_next.is_none() {
                if let Some(m) = r.app.mode_next.take() {
                    if let Err(e) = r.request_mode(m) {
                        r.app.error(format!("{e:#}"));
                    }
                }
            }
            terminal.draw(|f| view::draw(f, &r.app))?;
            // A selection just ended: copy what the draw found (D95).
            let copied = r.app.select_text.borrow_mut().take();
            if let Some(text) = copied.filter(|t| !t.is_empty()) {
                let n = text.chars().count();
                r.app.clipboard = Some(text);
                r.app.toast(toast::Toast::new(
                    toast::Variant::Success,
                    format!("Copied {n} character{}", if n == 1 { "" } else { "s" }),
                ));
                continue;
            }
            // The forge hammer swings while a turn runs, even when no events
            // arrive; the shell poll and toasts tick alongside it.
            let anim = r.app.animating().then_some(view::FORGE_FRAME);
            // Background agents' elapsed times and ends between turns.
            let agents = (r.agents_running() > 0).then_some(agents_host::AGENT_POLL);
            // The quit message goes when its second runs out (D109).
            let quit = r.app.quit_hint_left();
            // An ask held while you type takes keys at the pause (D112).
            let hold = r.app.hold_left();
            // An ask shown for an agent holds the member: looked at again
            // shortly once it's answered, as no event says so (#512).
            let bus = (r.bus_pending && r.bus_asked.open() > 0).then_some(BUS_RETRY);
            // A move the bus refused is tried again when its wait is over.
            let moved = r.bus_retry_in().map(|d| d.max(BUS_RETRY));
            // A paused auto mode's ask counts down by the second (D113).
            let countdown = r.app.countdown_left();
            let tick = [
                countdown,
                following.then_some(SHELL_POLL),
                toast,
                anim,
                agents,
                quit,
                hold,
                bus,
                moved,
            ]
            .into_iter()
            .flatten()
            .min();
            let ev = match tick {
                // The spinner moves while nothing else comes in.
                Some(d) => match tokio::time::timeout(d, rx.recv()).await {
                    Ok(ev) => ev,
                    Err(_) => continue,
                },
                None => rx.recv().await,
            };
            let Some(ev) = ev else { break };
            r.dispatch(ev).await;
            // Apply everything already queued (streamed text arrives in bursts) before redrawing.
            while let Ok(ev) = rx.try_recv() {
                r.dispatch(ev).await;
            }
            r.pump_diff();
            r.pump_browser();
            if r.app.quit {
                break;
            }
            if std::mem::take(&mut r.suspend) {
                suspend(&mut terminal, tui.cursor);
            }
            if std::mem::take(&mut r.edit) {
                r.edit_prompt(&mut terminal, tui.cursor).await;
            }
            if let Some(choice) = r.setup_token.take() {
                r.create_token(&mut terminal, tui.cursor, choice).await;
            }
            if let Some(choice) = r.claude_setup.take() {
                r.setup_claude(&mut terminal, tui.cursor, choice).await;
            }
            if let Some(choice) = r.claude_login.take() {
                r.claude_login(&mut terminal, tui.cursor, choice).await;
            }
            if let Some(args) = r.handoff.take() {
                r.hand_off(&mut terminal, tui.cursor, args).await;
            }
        }
        Ok(())
    }
    .await;
    // tailbus requests still waiting are answered, so their senders
    // aren't left waiting (#397), when Telchar ends: quitting, a hangup,
    // an error, or `/upgrade`, which closes the UI and starts the new
    // Telchar in this one's place. Starting again in another folder in
    // this process ends nothing: what waits goes on there, as on a switch.
    // What this UI dealt with is marked handled on tailbus before it goes
    // (#507), alongside the answers, so the wait is the longer of the two,
    // not both; what waits, and a turn still running, stay open. Starting
    // again elsewhere stops a tailbus message's turn still running: its
    // request is told so, and anything else waits again there (#512).
    let closing = r.relaunch.as_ref().is_none_or(|n| n.upgrade.is_some());
    let acker = r.tailbus_acker.take();
    let owed = if closing { r.tailbus_owed() } else { 0 };
    let marking = acker.as_ref().map_or(0, |a| a.pending());
    if let Some(line) = tailbus_host::closing_line(owed, marking) {
        r.app.notice(line);
        let _ = terminal.draw(|f| view::draw(f, &r.app));
    }
    let drain = async {
        if let Some(a) = acker {
            a.drain(telchar_core::tailbus_peer::ACK_WAIT).await;
        }
    };
    if closing {
        tokio::join!(r.tailbus_closing(), drain);
    } else {
        tokio::join!(r.tailbus_cut_off(), drain);
    }
    // The local bus's answers and acknowledgements still queued (#512).
    r.bus_drain().await;
    kept.queue = std::mem::take(&mut r.tailbus_queue);
    kept.seen = std::mem::take(&mut r.tailbus_seen);
    kept.seq = r.relayed_seq;
    // Background agents stop with Telchar, each noted why (D109).
    r.stop_agents_on_exit().await;
    r.close_tabs().await;
    r.stop_waiting();
    if let Some(mut t) = r.task.take() {
        if let Some(p) = &r.prompter {
            p.set_stopping(true);
        }
        telchar_core::auto_mode::stop_checks(&r.session_id);
        r.app.cancel_modal();
        t.abort();
        // Let it stop writing to the store before the process exits.
        let _ = tokio::time::timeout(Duration::from_secs(2), &mut t).await;
    }
    r.outside.close();
    r.flush_outside();
    term::write(&term::MODES.leave());
    let _ = execute!(
        std::io::stdout(),
        ratatui::crossterm::event::DisableFocusChange,
        ratatui::crossterm::cursor::SetCursorStyle::DefaultUserShape
    );
    ratatui::restore();
    if let Some(next) = r.relaunch.take() {
        result?;
        return Ok(Some(next));
    }
    // What continues the session, once it is in the store.
    let stored = (!r.session_id.is_empty())
        .then(open_store)
        .flatten()
        .and_then(|db| db.get(&r.session_id).ok().flatten());
    if let Some(info) = stored {
        let title = info
            .title
            .unwrap_or_else(|| tabs::NEW_SESSION_TITLE.to_string());
        if let Some(text) = term::epilogue(Some((&title, &info.id)), "telchar", None) {
            println!("{text}");
        }
    }
    result.map(|()| None)
}

/// The sessions `/sessions` lists: the top-level ones of the UI's folder,
/// which is the active session's (one elsewhere restarts the UI there).
/// Archived sessions stay out, as in OpenCode's session list.
fn folder_sessions(db: &Store, cwd: &std::path::Path) -> Result<Vec<store::Info>> {
    db.list_archived(Some(&cwd.display().to_string()), false, Some(false))
}

/// The command of a `!command` prompt (OpenCode's shell mode).
fn user_command(text: &str) -> Option<&str> {
    let c = text.trim_start().strip_prefix('!')?.trim();
    (!c.is_empty()).then_some(c)
}

/// The text of a prompt, if it has any.
fn prompt_text(m: &telchar_ai::Message) -> Option<String> {
    let text: Vec<&str> = m
        .parts
        .iter()
        .filter_map(|p| match p {
            telchar_ai::Part::Text(t) => Some(t.text.as_str()),
            _ => None,
        })
        .collect();
    let text = text.join("\n");
    (!text.trim().is_empty()).then_some(text)
}

/// The UI's own commands, and whether each takes an argument.
const BUILTINS: &[(&str, bool)] = &[
    ("exit", false),
    ("quit", false),
    ("upgrade", false),
    ("q", false),
    ("help", false),
    ("clear", false),
    ("thinking", false),
    ("verbosity", true),
    ("themes", true),
    ("theme", true),
    ("new", false),
    ("sessions", false),
    ("open", false),
    ("projects", false),
    ("project", false),
    ("worktrees", false),
    ("fork", false),
    ("undo", false),
    ("redo", false),
    ("compact", false),
    ("export", false),
    ("shared", true),
    ("artifacts", true),
    ("context-import", true),
    ("login", false),
    ("agent", true),
    ("model", true),
    ("provider", true),
    ("variant", true),
    ("effort", true),
    ("bus", true),
    ("mobile", true),
    ("diff", false),
    ("editor", false),
    ("mouse", true),
    ("web-search", true),
];

/// The `telchar` arguments `/mobile ARGS` hands the terminal to, in
/// session `session` (titled `title`), or what to say instead.
pub(crate) fn mobile_args(
    args: &str,
    session: &str,
    title: Option<&str>,
) -> std::result::Result<Vec<String>, String> {
    if !cfg!(all(unix, feature = "remote")) {
        return Err("This Telchar was built without remote access.".into());
    }
    let words: Vec<&str> = args.split_whitespace().collect();
    let mut a: Vec<String> = vec!["remote".into()];
    // This session on a phone (D81): pairing only happens from one.
    let mobile = |a: &mut Vec<String>| -> std::result::Result<(), String> {
        if session.is_empty() {
            return Err(
                "/mobile needs a session: send a message first, then /mobile shows this session on your phone.".into(),
            );
        }
        a.extend([
            "mobile".into(),
            "--session".into(),
            session.to_string(),
            "--title".into(),
            title.unwrap_or("this session").to_string(),
        ]);
        Ok(())
    };
    match words.as_slice() {
        [] => mobile(&mut a)?,
        ["pair"] => {
            mobile(&mut a)?;
            a.push("--pair".into());
        }
        [w @ ("devices" | "status" | "id" | "stop" | "start")] => a.push(w.to_string()),
        ["new-port"] => a.push("new-port".into()),
        ["revoke", d] => a.extend(["revoke".into(), d.to_string()]),
        _ => {
            return Err(
                "/mobile shows this session on your phone; or /mobile pair, devices, status, id, stop, new-port, or revoke DEVICE".into(),
            )
        }
    }
    Ok(a)
}

/// The built-in command `/name args` invokes, if any. As in OpenCode
/// (`mini/prompt.shared`), a built-in's name ignores case, and one that
/// takes no argument is only itself without one: `/Quit` quits, `/quit now`
/// does not.
pub(crate) fn builtin(name: &str, args: &str) -> Option<&'static str> {
    BUILTINS
        .iter()
        .find(|(n, takes)| n.eq_ignore_ascii_case(name) && (*takes || args.is_empty()))
        .map(|(n, _)| *n)
}

/// Whether the session's model was chosen (on the command line, in this
/// session, or by its agent) rather than left to the default; a model a
/// login chose (`auto`) was not.
fn model_chosen(session: Option<&str>, auto: Option<&str>, agent_model: bool) -> bool {
    agent_model || session.is_some_and(|m| auto != Some(m))
}

#[cfg(test)]
mod login_switch_tests {
    use super::model_chosen;

    #[test]
    fn only_a_model_left_to_the_default_follows_a_login() {
        assert!(!model_chosen(None, None, false));
        assert!(!model_chosen(None, Some("claude-agent/opus"), false));
        // The one an earlier login picked is still the default.
        assert!(!model_chosen(
            Some("claude-agent/opus"),
            Some("claude-agent/opus"),
            false
        ));
        // `-m`, /model, the model picker.
        assert!(model_chosen(Some("openai/gpt-5"), None, false));
        assert!(model_chosen(
            Some("openai/gpt-5"),
            Some("claude-agent/opus"),
            false
        ));
        // The agent's own model.
        assert!(model_chosen(None, None, true));
    }
}

#[cfg(all(test, unix, feature = "remote"))]
mod mobile_tests {
    use super::mobile_args;

    #[test]
    fn mobile_hands_the_terminal_to_telchar_remote() {
        let a = |args: &str| mobile_args(args, "ses_1", Some("fix it")).unwrap();
        assert_eq!(
            a(""),
            [
                "remote",
                "mobile",
                "--session",
                "ses_1",
                "--title",
                "fix it"
            ]
        );
        // D81: `/mobile pair` always shows a QR code, to pair another phone.
        assert_eq!(
            a("pair"),
            [
                "remote",
                "mobile",
                "--session",
                "ses_1",
                "--title",
                "fix it",
                "--pair"
            ]
        );
        assert_eq!(a("devices"), ["remote", "devices"]);
        assert_eq!(a("revoke ab12"), ["remote", "revoke", "ab12"]);
        assert_eq!(a("new-port"), ["remote", "new-port"]);
        // No session yet: nothing to show, so no pairing (D81).
        for args in ["", "pair"] {
            let e = mobile_args(args, "", None).unwrap_err();
            assert!(e.contains("/mobile needs a session"), "{e}");
        }
        // An untitled session still names itself.
        assert_eq!(mobile_args("", "ses_2", None).unwrap()[5], "this session");
        // D62, D81: `watch` and `all` are gone: unknown arguments, with the
        // usual usage line.
        for bad in [
            "revoke",
            "nonsense",
            "pair now",
            "revoke a b",
            "watch",
            "all",
            "ALL",
        ] {
            let e = mobile_args(bad, "ses_1", None).unwrap_err();
            assert!(e.starts_with("/mobile shows this session"), "{bad}: {e}");
        }
    }
}

/// Which of two queues' fronts came first, by their places in the arrival
/// order (D125).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum First {
    Bus,
    Tailbus,
}

/// Which front came first: `None` when neither queue has one.
fn first(bus: Option<u64>, tailbus: Option<u64>) -> Option<First> {
    match (bus, tailbus) {
        (Some(b), Some(t)) if t < b => Some(First::Tailbus),
        (Some(_), _) => Some(First::Bus),
        (None, Some(_)) => Some(First::Tailbus),
        (None, None) => None,
    }
}

/// How a rebuild makes the session again.
#[derive(Debug, PartialEq, Eq)]
enum Rebuilt {
    /// Continued from the store.
    Resume(String),
    /// Made afresh under the same id: it was never stored (#447).
    Keep(String),
    /// Made with a new id.
    New,
}

/// How session `current` is made again: continued when `in_store`, kept
/// under its id when it was never stored (`was_stored` false), and
/// otherwise (deleted elsewhere since it was stored, or no session yet)
/// a new one.
fn rebuilt_as(in_store: bool, current: &str, was_stored: bool) -> Rebuilt {
    if in_store {
        Rebuilt::Resume(current.to_string())
    } else if !was_stored && !current.is_empty() {
        Rebuilt::Keep(current.to_string())
    } else {
        Rebuilt::New
    }
}

/// The limit on turns from other agents for session `id`, being installed
/// with `fresh` (D125): the one kept for it when it is the same session
/// rebuilt, else `fresh`, kept from now on.
fn carried_limit(
    kept: &mut Option<(String, telchar_core::relayed::Limit)>,
    id: &str,
    fresh: telchar_core::relayed::Limit,
) -> telchar_core::relayed::Limit {
    match kept {
        Some((k, l)) if k == id => l.clone(),
        _ => {
            *kept = Some((id.to_string(), fresh.clone()));
            fresh
        }
    }
}

#[cfg(test)]
mod relayed_limit_tests {
    use super::{carried_limit, first, First};
    use std::time::{Duration, Instant};
    use telchar_core::relayed::Limit;

    fn fixed() -> Limit {
        let at = Instant::now();
        Limit::with_clock(std::sync::Arc::new(move || at))
    }

    /// D125: a session rebuilt (an interrupt, a reload, a model change)
    /// keeps its count of turns from other agents; another session starts
    /// its own.
    #[test]
    fn the_count_survives_a_rebuild_of_the_same_session() {
        let mut kept = None;
        let first_install = carried_limit(&mut kept, "ses_a", fixed());
        for _ in 0..telchar_core::relayed::limit::MAX_TURNS {
            first_install.start();
        }
        // An interrupt, then a reload: each makes a new Session.
        for _ in 0..2 {
            let rebuilt = carried_limit(&mut kept, "ses_a", fixed());
            assert_eq!(rebuilt.count(), telchar_core::relayed::limit::MAX_TURNS);
            assert!(rebuilt.wait().is_some_and(|w| w > Duration::ZERO));
        }
        let other = carried_limit(&mut kept, "ses_b", fixed());
        assert_eq!(other.count(), 0);
    }

    /// #447: a rebuild of a session never stored keeps its id; a stored
    /// one is continued; one deleted elsewhere since it was stored, or no
    /// session yet, gets a new one.
    #[test]
    fn a_rebuild_keeps_the_id_only_of_a_session_never_stored() {
        use super::{rebuilt_as, Rebuilt};
        let a = || "ses_a".to_string();
        assert_eq!(rebuilt_as(false, "ses_a", false), Rebuilt::Keep(a()));
        assert_eq!(rebuilt_as(true, "ses_a", true), Rebuilt::Resume(a()));
        // Stored by another process since it was made here.
        assert_eq!(rebuilt_as(true, "ses_a", false), Rebuilt::Resume(a()));
        assert_eq!(rebuilt_as(false, "ses_a", true), Rebuilt::New, "deleted");
        assert_eq!(rebuilt_as(false, "", false), Rebuilt::New);
    }

    /// D125: messages from other agents start in the order they came,
    /// whichever transport carried them.
    #[test]
    fn the_oldest_waiting_message_starts_first() {
        assert_eq!(first(None, None), None);
        assert_eq!(first(Some(3), None), Some(First::Bus));
        assert_eq!(first(None, Some(3)), Some(First::Tailbus));
        assert_eq!(first(Some(2), Some(5)), Some(First::Bus));
        assert_eq!(first(Some(7), Some(5)), Some(First::Tailbus));
    }
}
