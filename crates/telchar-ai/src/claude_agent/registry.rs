//! The running sessions (OpenCode's `ClaudeSessions`): one `claude` per
//! Telchar session, kept between requests, and a throwaway one for each
//! side call (a title, a summary, a compaction).
//!
//! A session's process lives as long as the session, as Claude Code's own
//! does (#257): its MCP servers stay connected, and what Claude Code holds
//! for the session (folders and rules added "for this session") lasts
//! between turns. It is stopped ("retired") only when
//!
//! - a request needs a different launch ([`LaunchKey`]: the system prompt,
//!   Telchar's tools, the folder, the connection, the output limit, the
//!   protected paths), or a history Claude Code's process can't switch to
//!   (an undo, a branch, a compaction);
//! - it exited by itself;
//! - another process needs its slot ([`Pool::max_processes`]);
//! - its session closed ([`Registry::session_closed`]: the last front end
//!   holding it let it go; a request running then ends first) or moved to
//!   another provider ([`Registry::session_left`]), or Telchar closed the
//!   registry (it quits: [`super::close_on_quit`]);
//! - its parked turn (below) didn't take the interrupt.
//!
//! Each start and stop is written, with the reason, to
//! [`PROCESS_LOG`] in the registry's storage folder.
//!
//! A turn left waiting for tool results once Telchar stopped running the
//! session ([`Registry::idle`]) is interrupted after [`Timing::parked`],
//! so it holds its slot no longer; the process goes on if it takes it.
//!
//! The pool ([`Pool`]) bounds and warms these processes:
//!
//! - **One session per process.** A process is bound to one session's
//!   entry when it starts (or when a spare is claimed) and leaves it only
//!   by stopping. Nothing moves a bound process to another entry or back
//!   to the spares, so a process that carried a conversation never serves
//!   another session. A subagent's child session has an entry, and so a
//!   process, of its own.
//! - **Spares.** Claude Code takes its system prompt and tools in its
//!   start-up request, so a spare is started with a launch (system prompt,
//!   tools, folder, connection, output limit) and only a session starting
//!   a new Claude session with the same launch may claim it; the model and
//!   effort are set on it as on any running process. A spare never had a
//!   turn, and on claim it leaves the pool for good.
//! - **The cap.** Every process holds a slot until its child is reaped,
//!   and at most [`Pool::max_processes`] slots are taken. To make room a
//!   spare is stopped first, then the least recently used idle session's
//!   process (it resumes its Claude session next time). A running or
//!   parked turn is never stopped for room: the request waits for one to
//!   finish, failing after [`Timing::queue`]. An unclaimed spare stops
//!   after [`Timing::spare`].
//! - **Background agents** (D109). Claude Code's background agents and
//!   workflows run on in its process after their turn. A process running
//!   one isn't idle: it is never stopped for room, so it holds its slot
//!   like a running turn; a request that finds every slot held fails after
//!   [`Timing::queue`], naming the sessions whose agents hold them. No
//!   other cap applies.
//! - **Prewarm** starts a session's process as its turn begins, exactly as
//!   the turn would (resuming its Claude session or starting a new one);
//!   the turn still decides everything about the history, and stops a
//!   prewarmed process it cannot use.

use super::catalog::{self, Catalog, State};
use super::guard::Guard;
use super::history::{self, Decision, Msg, ReplyPart};
use super::probe::{self, Probe};
use super::process::Handler;
use super::query::{Launch, Own, System};
use super::relay;
use super::report::{self, Report};
use super::session::{Board, OwnTurn, Session, Step, MAX_OWN_TURNS};
use super::store::{Record, Records};
use super::tasks::Task;
use super::tools::{self, Outcome, Pending};
use super::{Io, Pool, Timing};
use crate::ToolSpec;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::watch;

/// The error of a request that was cancelled.
pub const CANCELLED: &str = "cancelled";

/// The file in the registry's storage folder each process start and stop
/// is written to, with the reason (#257).
pub const PROCESS_LOG: &str = "processes.log";

/// How big [`PROCESS_LOG`] grows before it is moved to `processes.log.1`
/// (replacing the one before) and started again.
pub const PROCESS_LOG_MAX: u64 = 1 << 20;

/// Why a `claude` process was stopped ("retired"), as the log says it.
#[derive(Debug, Clone, PartialEq)]
pub enum Why {
    /// A request needs a different launch: the parts that changed.
    Launch(Vec<&'static str>),
    /// The history changed in a way the process can't follow: an undo, a
    /// branch or a compaction (a new Claude session, or a branch of it).
    History,
    /// A parked turn's tool results weren't in the next request.
    Results,
    /// It exited by itself: its exit code, `None` for a signal.
    Exited(Option<i32>),
    /// Its slot was needed for another process.
    Evicted,
    /// Its session closed: the last front end holding it let it go.
    SessionClosed,
    /// Its session moved to another provider.
    ProviderChanged,
    /// Telchar closed the registry (quitting, or a new login).
    Closing,
    /// It did not start, or started without Telchar's guard (D96).
    Failed(&'static str),
    /// A side call's throwaway process, done.
    SideCall,
    /// An unclaimed spare's time ran out, or the pool keeps fewer now.
    Spare,
}

impl std::fmt::Display for Why {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Why::Launch(parts) => write!(f, "launch changed ({})", parts.join(", ")),
            Why::History => f.write_str("history changed (an undo, a branch or a compaction)"),
            Why::Results => f.write_str("the tool results its turn waited for weren't sent"),
            Why::Exited(Some(c)) => write!(f, "exited with code {c}"),
            Why::Exited(None) => f.write_str("ended by a signal"),
            Why::Evicted => f.write_str("evicted to make room (claude_agent.max_processes)"),
            Why::SessionClosed => f.write_str("session closed"),
            Why::ProviderChanged => f.write_str("the session moved to another provider"),
            Why::Closing => f.write_str("Telchar closed its Claude Code processes"),
            Why::Failed(what) => write!(f, "failed: {what}"),
            Why::SideCall => f.write_str("side call done"),
            Why::Spare => f.write_str("spare not needed"),
        }
    }
}

/// Write one line to the registry's [`PROCESS_LOG`]: when, which session
/// and process, and `what` happened. Best effort: a log that can't be
/// written never fails a request.
fn log_line(storage: &std::path::Path, session: Option<&str>, pid: Option<u32>, what: &str) {
    use std::io::Write;
    let path = storage.join(PROCESS_LOG);
    if std::fs::metadata(&path).is_ok_and(|m| m.len() > PROCESS_LOG_MAX) {
        let _ = std::fs::rename(&path, storage.join(format!("{PROCESS_LOG}.1")));
    }
    if std::fs::create_dir_all(storage).is_err() {
        return;
    }
    let mut o = std::fs::OpenOptions::new();
    o.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    let Ok(mut file) = o.open(&path) else {
        return;
    };
    let when = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let session = session.unwrap_or("-");
    let pid = pid.map_or_else(|| "-".to_string(), |p| p.to_string());
    let _ = writeln!(file, "{when} session={session} pid={pid} {what}");
}

/// What the user is told when Claude Code refused permission mode `mode`
/// (D113): its own reason, and that the mode stays as it was.
pub fn mode_refused(mode: &str, reason: &str) -> String {
    let name = match mode {
        "default" => "build mode",
        "plan" => "plan mode",
        "auto" => "auto mode",
        "acceptEdits" => "accept edits",
        _ => "that mode",
    };
    let reason: String = reason
        .chars()
        .filter(|c| !c.is_control())
        .take(300)
        .collect();
    format!("Claude Code didn't switch to {name}: {reason}")
}

/// Why a session left Claude Code's own tools for Telchar's (D96): its
/// Claude Code did not register Telchar's guard on the hosting files.
pub const GUARD_REFUSED: &str = "This Claude Code did not register Telchar's guard on the hosting files, so this session uses Telchar's tools instead of Claude Code's own. Update Claude Code (`claude update`) to use its own tools.";

/// What one model request asks of Claude Code.
#[derive(Debug, Clone)]
pub struct Request {
    /// The Telchar session; only chat steps have one. Side calls run in a
    /// throwaway process.
    pub session_id: Option<String>,
    /// The session a fork or a side call copies its history from.
    pub source_id: Option<String>,
    pub model: String,
    pub effort: Option<String>,
    pub max_output: Option<u32>,
    pub connection: BTreeMap<String, String>,
    pub directory: Option<PathBuf>,
    pub system: System,
    pub prompt: Vec<Msg>,
    pub tools: Vec<ToolSpec>,
    /// Tool calls that were stopped rather than run.
    pub aborted: HashSet<String>,
    /// Claude Code runs its own tools (D96); `tools` then holds only
    /// Telchar's tools that are not Claude Code's own.
    pub own: Option<Own>,
    /// With [`Request::own`], every tool Telchar offers, for a session
    /// that falls back to Telchar's tools.
    pub fallback_tools: Vec<ToolSpec>,
    /// Show the next turn Claude Code started by itself (D109, see
    /// [`super::ADOPT_OPTION`]) instead of sending anything.
    pub adopt: bool,
    /// With Claude Code's own tools: the permission mode the session is in
    /// (D113), as Claude Code names it. A new process starts in it, and a
    /// running one is switched to it before the turn's input; it never
    /// needs a new process. `None`: Claude Code's own settings decide.
    pub permission_mode: Option<String>,
    /// With Claude Code's own tools: its `--max-turns`, a headless agent's
    /// step limit (D117). `None`: no limit. It needs a new process to
    /// change.
    pub max_turns: Option<u32>,
    /// With Claude Code's own tools: a command of Claude Code's own
    /// (`/compact`, D119, see [`super::COMMAND_OPTION`]) sent instead of
    /// new input, its reply shown and never recorded.
    pub command: Option<String>,
}

impl Request {
    /// What needs a new process to change. Model, effort and permission
    /// mode change on the running one.
    pub fn launch(&self) -> LaunchKey {
        LaunchKey {
            max_output: self.max_output,
            connection: self.connection.clone(),
            system: self.system.clone(),
            tools: self
                .tools
                .iter()
                .map(|t| (t.name.clone(), t.description.clone(), t.parameters.clone()))
                .collect(),
            directory: self.directory.clone(),
            own: self
                .own
                .as_ref()
                .map(|o| (o.read_only, o.protected.clone())),
            max_turns: self.max_turns,
        }
    }

    /// The same request on Telchar's tools.
    pub fn telchar(&self) -> Request {
        if self.own.is_none() {
            return self.clone();
        }
        Request {
            own: None,
            tools: self.fallback_tools.clone(),
            fallback_tools: Vec::new(),
            max_turns: None,
            ..self.clone()
        }
    }

    /// Every tool name a reply may call: Telchar's whole list in Claude
    /// Code's own mode (a superset of what it offers), else what it offers.
    pub fn known_tools(&self) -> &[ToolSpec] {
        if self.own.is_some() {
            &self.fallback_tools
        } else {
            &self.tools
        }
    }
}

/// What a `claude` was launched with that it can't change while it runs
/// (see [`Request::launch`]): a request that differs in any of it needs a
/// new process. Compared by value: JSON (a tool's parameters) is equal
/// whatever order its keys were built in.
#[derive(Debug, Clone, PartialEq)]
pub struct LaunchKey {
    max_output: Option<u32>,
    connection: BTreeMap<String, String>,
    system: System,
    /// Each of Telchar's tools offered: name, description, parameters.
    tools: Vec<(String, String, Value)>,
    directory: Option<PathBuf>,
    /// Claude Code's own tools: read-only, and the protected paths.
    own: Option<(bool, Vec<String>)>,
    /// Its `--max-turns` (D117).
    max_turns: Option<u32>,
}

impl LaunchKey {
    /// The names of the parts that differ from `other`, for the log: never
    /// their values (the connection may carry a header's secret).
    pub fn changed(&self, other: &LaunchKey) -> Vec<&'static str> {
        let mut out = Vec::new();
        if self.max_output != other.max_output {
            out.push("output limit");
        }
        if self.connection != other.connection {
            out.push("connection");
        }
        if self.system != other.system {
            out.push("system prompt");
        }
        if self.tools != other.tools {
            out.push("Telchar's tools");
        }
        if self.directory != other.directory {
            out.push("folder");
        }
        match (&self.own, &other.own) {
            (Some(a), Some(b)) => {
                if a.0 != b.0 {
                    out.push("read-only");
                }
                if a.1 != b.1 {
                    out.push("protected paths");
                }
            }
            (None, None) => {}
            _ => out.push("whose tools"),
        }
        if self.max_turns != other.max_turns {
            out.push("turn limit");
        }
        out
    }
}

struct Live {
    session: Arc<Session>,
    pending: Arc<Pending>,
    handler: Arc<ChatHandler>,
    /// Started with Claude Code's own tools.
    own: bool,
    model: String,
    effort: Option<String>,
    launch: LaunchKey,
    /// The calls a parked turn waits on.
    waiting: Option<Vec<String>>,
    /// Started for a new Claude session rather than resuming one.
    fresh: bool,
    /// Its start-up report (the model list) was recorded.
    reported: bool,
    /// Bound by this request (started or claimed): when the request ends a
    /// spare takes its place, so the spare's start never competes with
    /// this turn's.
    refill: bool,
    /// The permission mode it was launched in (`--permission-mode`, D113).
    /// Spares have none, so one tab's mode never reaches another session.
    mode_launched: Option<String>,
}

/// A never-used process, waiting for a new session launched like it.
struct Spare {
    id: u64,
    live: Live,
}

/// The slots processes hold (see [`Pool::max_processes`]).
struct Slots {
    taken: Mutex<usize>,
    /// Bumped whenever a slot is given back or a process becomes idle. Bump
    /// for an idle process only after unlocking its session: a waiter woken
    /// sooner cannot stop it, and no other wake-up may come.
    changed: watch::Sender<u64>,
}

impl Slots {
    fn bump(&self) {
        self.changed.send_modify(|g| *g = g.wrapping_add(1));
    }
}

/// One process's slot, given back when its child has been reaped.
struct Slot(Arc<Slots>);

impl Drop for Slot {
    fn drop(&mut self) {
        *self.0.taken.lock().unwrap() -= 1;
        self.0.bump();
    }
}

/// Turns Claude Code started by itself that outlived their process,
/// shared by an entry and its state (D109).
type Leftovers = Arc<Mutex<VecDeque<OwnTurn>>>;

#[derive(Default)]
struct EntryState {
    process: Option<Live>,
    record: Option<Record>,
    /// Claude Code refused the guard: Telchar's tools from now on.
    fallback: bool,
    /// The finished turns Claude Code started by itself that no front end
    /// showed before their process stopped: shown (and recorded) by the
    /// next one (D109).
    leftover: Leftovers,
}

/// Keep `turns` for the next front end, bounded.
fn keep(leftover: &Leftovers, turns: Vec<OwnTurn>) {
    if turns.is_empty() {
        return;
    }
    let mut l = leftover.lock().unwrap();
    l.extend(turns);
    while l.len() > MAX_OWN_TURNS {
        l.pop_front();
    }
}

struct Entry {
    state: tokio::sync::Mutex<EntryState>,
    /// Bumped to disarm the timer of a parked turn Telchar left.
    parked: AtomicU64,
    /// Cancels the running request.
    active: Mutex<Option<watch::Sender<bool>>>,
    /// The session was let go while a request ran or held the state: why,
    /// for whoever holds it next to retire the process (#257). A new
    /// request clears it.
    closed: Mutex<Option<Why>>,
    /// When it was last used (the registry's clock), for eviction.
    used: AtomicU64,
    /// The process bound now, to read what it runs without waiting for a
    /// request that holds `state`.
    current: Mutex<Option<Arc<Session>>>,
    /// [`EntryState::leftover`], readable without `state`.
    leftover: Leftovers,
    /// Bumped whenever what the session's process runs changes, across
    /// processes: what a front end waits on to show a turn Claude Code
    /// started by itself (D109).
    wake: Arc<watch::Sender<u64>>,
    /// The reports Telchar's last turn took, until Telchar's session takes
    /// them to record after its reply (D109).
    carried: Mutex<Vec<Report>>,
    /// Claude Code's copies of reports found in its transcript, by task id,
    /// so each is read once (bounded: see [`MAX_RESOLVED`]).
    resolved: Mutex<HashMap<String, (String, Option<String>)>>,
    /// The terminal asked and its user agreed (D109, Q6): the next change
    /// that needs a new process restarts it even while background agents
    /// run, instead of waiting for them to end. It holds the agents that
    /// ran when the user agreed: one started since (Claude Code's report
    /// turn may start one again) wasn't agreed to, so it is held or asked
    /// about again (#212). Taken by the next request; dropped when a turn
    /// Claude Code started by itself is shown.
    restart: Mutex<Option<HashSet<String>>>,
    /// A change that needs a new process waits for the background agents
    /// (Q6): said once, until a request applies a change again.
    deferred_said: std::sync::atomic::AtomicBool,
}

/// The most copies [`Entry::resolved`] keeps before it starts over.
const MAX_RESOLVED: usize = 256;

/// How much of the end of Claude Code's transcript is read for a report's
/// copy, first, and at most (D109): it was written just before the turn
/// that took it, so it is near the end.
pub const TRANSCRIPT_TAIL: u64 = 4 << 20;
pub const TRANSCRIPT_TAIL_MAX: u64 = 32 << 20;

impl Default for Entry {
    fn default() -> Self {
        let leftover = Leftovers::default();
        Entry {
            state: tokio::sync::Mutex::new(EntryState {
                leftover: leftover.clone(),
                ..EntryState::default()
            }),
            parked: AtomicU64::new(0),
            active: Mutex::default(),
            closed: Mutex::default(),
            used: AtomicU64::new(0),
            current: Mutex::default(),
            leftover,
            wake: Arc::new(watch::channel(0).0),
            carried: Mutex::default(),
            resolved: Mutex::default(),
            restart: Default::default(),
            deferred_said: Default::default(),
        }
    }
}

impl Entry {
    /// `session` is the process bound now: what it runs bumps the entry's
    /// signal.
    fn bind(&self, session: &Arc<Session>) {
        *self.current.lock().unwrap() = Some(session.clone());
        session.board().link(self.wake.clone());
    }
}

struct Continuation {
    end: usize,
    results: Vec<(String, Outcome)>,
}

struct Inner {
    io: Io,
    timing: Timing,
    records: Records,
    entries: Mutex<HashMap<String, Arc<Entry>>>,
    temporary: Mutex<Vec<Arc<Entry>>>,
    status: watch::Sender<State>,
    checking: tokio::sync::Mutex<()>,
    checked: Mutex<HashSet<String>>,
    pool: Mutex<Pool>,
    slots: Arc<Slots>,
    /// Oldest first.
    spares: Mutex<Vec<Spare>>,
    filling: tokio::sync::Mutex<()>,
    clock: AtomicU64,
    /// Prewarms and spare fills still running.
    warming: watch::Sender<usize>,
    /// Processes started, for tests.
    started: AtomicUsize,
    /// Processes prewarming bound, for tests.
    prewarmed: AtomicUsize,
    /// Requests waiting for a slot.
    queued: watch::Sender<usize>,
    /// Notices for sessions, taken by Telchar's session (the guard's
    /// fallback).
    notices: Mutex<HashMap<String, String>>,
    /// Per session: why Claude Code refused the session's permission mode
    /// at the last turn's start (D113), once.
    mode_notices: Mutex<HashMap<String, String>>,
    /// Per session: why a folder with a carve-out in it (a private one,
    /// #258, or the agents', #282) was denied whole in Claude Code's
    /// settings as its process started, once.
    settings_notices: Mutex<HashMap<String, String>>,
    /// Notices that a change waits for background agents to end (D109,
    /// Q6), taken by Telchar's session.
    deferred: Mutex<HashMap<String, String>>,
}

/// The registry of running sessions.
#[derive(Clone)]
pub struct Registry(Arc<Inner>);

/// Both a request's own cancel and the registry closing it.
struct Cancel {
    own: watch::Receiver<bool>,
    closed: watch::Receiver<bool>,
}

impl Cancel {
    fn is_set(&self) -> bool {
        *self.own.borrow() || *self.closed.borrow()
    }

    async fn wait(&mut self) {
        loop {
            if self.is_set() {
                return;
            }
            tokio::select! {
                r = self.own.changed() => if r.is_err() { std::future::pending::<()>().await },
                r = self.closed.changed() => if r.is_err() { std::future::pending::<()>().await },
            }
        }
    }
}

#[derive(Debug, PartialEq)]
enum Warm {
    Bound,
    Skip,
    /// No slot is free.
    Room,
}

/// Counts something (a background task, a queued request) while it lasts.
struct Counted(watch::Sender<usize>);

impl Drop for Counted {
    fn drop(&mut self) {
        self.0.send_modify(|n| *n -= 1);
    }
}

/// Whether the terminal's agreement `permit` covers what `live` runs now:
/// every background agent running was running when its user agreed
/// (#212).
fn permits(live: Option<&Live>, permit: Option<&HashSet<String>>) -> bool {
    let Some(agreed) = permit else {
        return false;
    };
    live.is_none_or(|l| {
        l.session
            .board()
            .agents()
            .iter()
            .all(|t| agreed.contains(&t.id))
    })
}

/// Note [`STOPPED_RESTART`] on each background agent still running on the
/// process about to be stopped for a change the terminal's user agreed to
/// (D109, Q6), so whatever shows them says why.
fn note_restart(st: &EntryState) {
    if let Some(live) = &st.process {
        for t in live.session.board().agents() {
            live.session.board().set_why(&t.id, STOPPED_RESTART);
        }
    }
}

/// The launch of the entry's process, if it has one.
fn live_key(st: &EntryState) -> Option<LaunchKey> {
    st.process.as_ref().map(|l| l.launch.clone())
}

async fn stop(st: &mut EntryState) {
    if let Some(live) = st.process.take() {
        live.session.stop().await;
        live.pending.clear();
        // What it ran by itself and nobody showed yet is the next front
        // end's to show (D109).
        keep(&st.leftover, live.session.take_own_turns());
    }
}

/// The most turns Claude Code started by itself one resume shows: what a
/// process and the leftovers of the one before keep, at most.
pub const MAX_SHOWN: usize = 2 * MAX_OWN_TURNS;

/// What a request to show a Claude-started turn fails with when none
/// waits.
pub const NOTHING_TO_SHOW: &str = "Claude Code has no turn of its own to show";

/// Why a turn Claude Code started by itself is shown only in part: its
/// process stopped before it ended (D109).
pub const CUT_SHORT: &str =
    "Claude Code stopped before its turn ended; it is kept as far as it got";

async fn interrupt(st: &mut EntryState) -> Result<(), String> {
    if let Some(live) = st.process.as_mut() {
        live.session.interrupt().await?;
        live.pending.clear();
        live.waiting = None;
    }
    Ok(())
}

/// Answers Claude Code's hook callbacks and the tool server's messages,
/// and with Claude Code's own tools its permission requests.
struct ChatHandler {
    pending: Arc<Pending>,
    tools: Vec<ToolSpec>,
    cancelled: Mutex<HashSet<String>>,
    /// Claude Code's own tools (D96): the guard on the hosting files, and
    /// the folder relative paths resolve against.
    own: Option<(Guard, PathBuf)>,
    /// The folder Claude Code runs in, which its suggested `/path` and
    /// relative path rules start from (D116).
    dir: Option<PathBuf>,
    /// The Telchar session the process serves now, whose relay shows
    /// Claude Code's prompts.
    session: Mutex<Option<String>>,
    /// What the process runs besides Telchar's turn (D109).
    board: Arc<Board>,
}

/// What a call of one of Telchar's own tools gets outside Telchar's turn
/// (D109): a background agent's, or one in a turn Claude Code started by
/// itself. They run only inside Telchar's steps, so it is refused at once
/// rather than left waiting for a step that never takes it (which would
/// hold that turn, and the process, for good).
pub const MAIN_ONLY: &str = "Telchar's own tools work only in a turn Telchar started: a background agent, or a turn Claude Code started by itself, can't use them. Carry on without it, or say in your report what you needed.";

/// How long a Telchar tool's hook waits for the reader to read the call
/// it is about, to tell whose turn it is in.
const CLASSIFY_WAIT: std::time::Duration = std::time::Duration::from_secs(2);

/// Why Telchar stops a session's background agents when the last front
/// end holding the session lets it go, or the person agreed to leave
/// (D109, Q3).
pub const CLOSED_SESSION: &str = "Stopped: Telchar closed the session";

/// Why Telchar stops a background agent its user stopped from the
/// terminal's subagent panel (D109).
pub const STOPPED_HERE: &str = "Stopped: you stopped it in the terminal";

/// Why Telchar stops a background agent a device stopped (D109).
pub const STOPPED_REMOTE: &str = "Stopped: stopped from a paired device";

/// Why Telchar stops the background agents a change that needs a new
/// Claude Code process ends, once its user agreed in the terminal (D109,
/// Q6).
pub const STOPPED_RESTART: &str = "Stopped: Claude Code restarted for a change";

/// What a request fails with, before anything is sent or stopped, when
/// its history changed (an undo, a branch, a compaction: a new Claude
/// session or a branch of the saved one, which needs a new Claude Code
/// process) while background agents run, unless the terminal's user agreed
/// to stop them (D109, Q6; #212). Telchar's session then waits for the
/// agents to end, or stops them first when the change can't wait (the
/// compaction after Claude Code rejected the prompt as too long,
/// mid-turn), and sends the request again.
pub const HISTORY_HELD: &str = "The history changed while Claude Code's background agents run: a new Claude Code process would stop them";

/// What a session is told while a request held for a history change waits
/// for `agents` to end ([`HISTORY_HELD`]).
pub fn history_wait_notice(agents: &[super::tasks::Task]) -> String {
    let names: Vec<String> = agents
        .iter()
        .map(|a| format!("\"{}\"", super::tasks::one_line(&a.description, 60)))
        .collect();
    format!(
        "waiting for {} background agent{}: {}. The history changed (an undo, a branch or a compaction), which needs a new Claude Code process, and that would stop them; this goes on once they end.",
        agents.len(),
        if agents.len() == 1 { "" } else { "s" },
        names.join(", ")
    )
}

/// What a session is told while a request held for a history change waits
/// for the turn Claude Code starts with a finished background agent's
/// report ([`HISTORY_HELD`]): expected for up to
/// [`super::session::REPORT_GRACE`], or running.
pub const HISTORY_REPORT_NOTICE: &str = "waiting for Claude Code's report on a finished background agent: the history changed, which needs a new Claude Code process, and that would cut it short";

/// What a session is told when a history change that can't wait (Claude
/// Code rejected the prompt as too long, mid-turn) stopped `n` background
/// agents ([`HISTORY_HELD`]), each noted [`STOPPED_RESTART`].
pub fn history_stopped_notice(n: usize) -> String {
    format!(
        "stopped {n} background agent{}: the compaction after Claude Code rejected the prompt as too long needs a new Claude Code process to go on",
        if n == 1 { "" } else { "s" }
    )
}

/// What a session is told when such a change also cuts short the turn
/// Claude Code started (or was about to start) with a background agent's
/// report: what it got to is kept, and shown after the reply.
pub const HISTORY_CUT_NOTICE: &str = "Claude Code's turn on a finished background agent's report is cut short by the restart; what it got to is kept";

/// What a session is told when a change that needs a new Claude Code
/// process waits for its background agents to end (D109, Q6).
pub fn deferred_notice(agents: usize) -> String {
    format!(
        "This change needs a new Claude Code process, which would stop {agents} background agent{}: it applies once they end. Until then Claude Code goes on as it was.",
        if agents == 1 { "" } else { "s" }
    )
}

/// How a stop of one background agent went (D109).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AgentStop {
    /// It was running; Claude Code was asked to stop it.
    Stopped,
    /// It is a background agent of this session's, but it had ended.
    Ended,
    /// No background agent or workflow of this session's has the id: an
    /// unknown id, a foreground subagent's, a background shell's or
    /// monitor's.
    Unknown,
}

fn mcp(id: &Value, result: Value) -> Value {
    json!({"mcp_response": {"jsonrpc": "2.0", "id": id, "result": result}})
}

fn mcp_error(id: &Value, code: i64, message: String) -> Value {
    json!({"mcp_response": {"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}}})
}

impl Handler for Arc<ChatHandler> {
    fn handle(
        &self,
        request: Value,
        cancel: relay::Cancel,
    ) -> futures_util::future::BoxFuture<'static, Option<Result<Value, String>>> {
        let me = self.clone();
        Box::pin(async move { me.answer(request, cancel).await })
    }
}

impl ChatHandler {
    /// Why the guard refuses a call of Claude Code's own (D96).
    fn guard_denies(&self, tool: &str, input: &Value) -> Option<String> {
        let (guard, dir) = self.own.as_ref()?;
        let cwd = input["cwd"]
            .as_str()
            .filter(|c| !c.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| dir.clone());
        guard.check(tool, &input["tool_input"], &cwd)
    }

    /// Whether a call of one of Telchar's own tools must be refused at
    /// once: whenever no Telchar turn it belongs to runs, with or without
    /// the hook's `agent_id`. That is a call read in a turn Claude Code
    /// started by itself (between turns, or racing Telchar's prompt), any
    /// call while no Telchar turn is bound, and a background agent's (or
    /// one nested under it, or a workflow's) at any time.
    async fn main_only(&self, input: &Value) -> bool {
        let id = input["tool_use_id"].as_str().unwrap_or_default();
        if self.board.classified(id, CLASSIFY_WAIT).await == Some(false) {
            return true;
        }
        let agent = input["agent_id"].as_str();
        !self.board.by(agent).ours()
    }

    /// Claude Code asks permission, or asks the user a question: shown by
    /// the session's relay, which blocks until answered. A background
    /// agent's prompt is headed with the agent (D109); with no relay (no
    /// front end holds the session) it is refused as nobody can answer now.
    /// Once Claude Code withdraws it (`cancel`, #203) it closes wherever it
    /// shows, and `None`: nothing is sent back.
    async fn permission(&self, request: &Value, cancel: &relay::Cancel) -> Option<Value> {
        let tool = request["tool_name"].as_str().unwrap_or_default();
        // The guard holds whatever is answered.
        let check = json!({"tool_input": request["input"]});
        if let Some(why) = self.guard_denies(tool, &check) {
            return Some(relay::refusal(request, &why, false));
        }
        let by = self.board.by(request["agent_id"].as_str());
        // Telchar's own turn asking with nobody to show it is refused as
        // before (D96); anything else, as nobody can answer now (D109).
        let ours = by.ours();
        let session = self.session.lock().unwrap().clone();
        let Some(r) = session.as_deref().and_then(relay::get) else {
            return Some(if tool == "AskUserQuestion" {
                let why = if ours {
                    relay::NOBODY_QUESTIONS
                } else {
                    relay::NOBODY_NOW_QUESTION
                };
                relay::refusal(request, why, false)
            } else {
                let why = if ours {
                    relay::NOBODY
                } else {
                    relay::NOBODY_NOW
                };
                relay::refusal(request, why, false)
            });
        };
        if cancel.is_cancelled() {
            return None;
        }
        if tool == "AskUserQuestion" {
            if !r.asks_questions() {
                let why = if ours {
                    relay::NOBODY_QUESTIONS
                } else {
                    relay::NOBODY_NOW_QUESTION
                };
                return Some(relay::refusal(request, why, false));
            }
            let qs = match relay::questions(&request["input"]) {
                Ok(q) => q,
                Err(e) => return Some(relay::refusal(request, &e, false)),
            };
            let asked = qs.clone();
            let who = by.clone();
            let c = cancel.clone();
            let shown =
                tokio::task::spawn_blocking(move || r.questions_until(&who, &asked, &c)).await;
            // Withdrawn while it showed: answered or not, nothing goes back.
            if cancel.is_cancelled() {
                return None;
            }
            return Some(match shown {
                Ok(Some(relay::Asked::Answered(a))) => relay::answered(request, &qs, &a),
                // Only the turn on screen is stopped by a dismissal.
                Ok(Some(relay::Asked::Dismissed)) => {
                    relay::refusal(request, relay::DISMISSED, ours)
                }
                Ok(Some(relay::Asked::Nobody)) => {
                    relay::refusal(request, relay::NOBODY_NOW_QUESTION, false)
                }
                // Closed though nobody withdrew it: not a person's answer.
                Ok(None) => relay::refusal(request, relay::NOBODY_NOW_QUESTION, false),
                Err(_) => relay::refusal(request, relay::UNSHOWN_QUESTION, false),
            });
        }
        let mut ask = relay::ask_in(request, self.dir.as_deref());
        ask.by = by.clone();
        // Only a person's refusal stops the turn, and only the turn on
        // screen's: a prompt that failed to show is refused saying so.
        // The reply sends the updates this prompt shows, worked out once
        // here (#228).
        let c = cancel.clone();
        let asked = ask.clone();
        let shown = tokio::task::spawn_blocking(move || r.permission_until(&asked, &c)).await;
        if cancel.is_cancelled() {
            return None;
        }
        Some(match shown {
            Ok(Some(answer)) => {
                let mut r = relay::reply_to(&ask, request, &answer);
                // A comment given with the approval (D112) reaches Claude
                // as a user message after the call: its allow answer has no
                // room for text. Only the turn on screen's: a message sent
                // to a background agent's process would start a turn.
                if let Some(said) = answer.comment().filter(|_| by.ours()) {
                    if r["behavior"] == "allow" {
                        let text = relay::approved_message(tool, said);
                        r[super::process::FOLLOW_UP] = json!([Session::follow_up(&text)]);
                    }
                }
                r
            }
            Ok(None) => relay::reply_to(&ask, request, &relay::Answer::Nobody),
            Err(_) => relay::refusal(request, relay::UNSHOWN, false),
        })
    }

    async fn answer(&self, request: Value, cancel: relay::Cancel) -> Option<Result<Value, String>> {
        match request["subtype"].as_str() {
            Some("hook_callback") => {
                let input = &request["input"];
                let id = input["tool_use_id"]
                    .as_str()
                    .or(request["tool_use_id"].as_str())
                    .unwrap_or_default();
                let name = input["tool_name"].as_str().unwrap_or_default();
                let refuse = input["hook_event_name"] == "PreToolUse"
                    && name.starts_with(tools::PREFIX)
                    && self.main_only(input).await;
                Some(match input["hook_event_name"].as_str() {
                    // A call outside a Telchar turn is refused at once: no
                    // step would ever take it (D109).
                    Some("PreToolUse") if refuse => Ok(json!({"hookSpecificOutput": {
                        "hookEventName": "PreToolUse",
                        "permissionDecision": "deny",
                        "permissionDecisionReason": MAIN_ONLY,
                    }})),
                    Some("PreToolUse") if name.starts_with(tools::PREFIX) => {
                        self.pending.before(id, name).map(|_| json!({}))
                    }
                    Some(event @ ("PreToolUse" | "PreSkillShellCommand")) => {
                        Ok(match self.guard_denies(name, input) {
                            Some(why) => json!({"hookSpecificOutput": {
                                "hookEventName": event,
                                "permissionDecision": "deny",
                                "permissionDecisionReason": why,
                            }}),
                            None => json!({}),
                        })
                    }
                    Some("PostToolUse") => Ok(match self.pending.after(id) {
                        Some(content) => json!({"hookSpecificOutput": {
                            "hookEventName": "PostToolUse",
                            "updatedMCPToolOutput": content,
                        }}),
                        None => json!({}),
                    }),
                    _ => Ok(json!({})),
                })
            }
            Some("mcp_message") => {
                if request["server_name"] != tools::SERVER {
                    return Some(Err(format!(
                        "Unknown MCP server {}",
                        request["server_name"]
                    )));
                }
                let m = &request["message"];
                let id = m["id"].clone();
                let method = m["method"].as_str().unwrap_or_default();
                if id.is_null() {
                    // A notification. A cancelled call is never answered.
                    if method == "notifications/cancelled" {
                        let call = m["params"]["requestId"].to_string();
                        self.cancelled.lock().unwrap().insert(call);
                    }
                    return Some(Ok(
                        json!({"mcp_response": {"jsonrpc": "2.0", "result": {}, "id": 0}}),
                    ));
                }
                Some(Ok(match method {
                    "initialize" => mcp(&id, tools::initialize_result()),
                    "tools/list" => mcp(&id, json!({"tools": tools::definitions(&self.tools)})),
                    "tools/call" => {
                        let name = format!(
                            "{}{}",
                            tools::PREFIX,
                            m["params"]["name"].as_str().unwrap_or_default()
                        );
                        if tools::original(&name, &self.tools).is_none() {
                            mcp_error(
                                &id,
                                -32602,
                                format!("Claude Code called an unregistered Telchar tool: {name}"),
                            )
                        } else {
                            let result = self.pending.call(&name).await;
                            if self.cancelled.lock().unwrap().remove(&id.to_string()) {
                                return None;
                            }
                            match result {
                                Ok(r) => mcp(&id, r),
                                Err(e) => mcp_error(&id, -32603, e),
                            }
                        }
                    }
                    _ => mcp_error(&id, -32601, format!("Method not found: {method}")),
                }))
            }
            Some("can_use_tool") if self.own.is_some() => {
                Some(Ok(self.permission(&request, &cancel).await?))
            }
            // Claude Code asks nothing with `dontAsk`; refuse if it does.
            Some("can_use_tool") => Some(Ok(json!({
                "behavior": "deny",
                "message": "Only Telchar's tools may run, and Telchar checks them itself.",
            }))),
            other => Some(Err(format!(
                "Unsupported control request {}",
                other.unwrap_or("?")
            ))),
        }
    }
}

/// The reply as it arrives, for the checkpoints.
#[derive(Default)]
struct Reply {
    parts: Vec<ReplyPart>,
    tool_messages: HashMap<String, String>,
    seen: HashSet<String>,
    message_id: Option<String>,
    waiting: Vec<String>,
}

impl Registry {
    pub fn new(io: Io, timing: Timing) -> Registry {
        let (status, _) = watch::channel(State::Checking);
        Registry(Arc::new(Inner {
            records: Records::new(&io.storage),
            io,
            timing,
            entries: Mutex::default(),
            temporary: Mutex::default(),
            status,
            checking: tokio::sync::Mutex::new(()),
            checked: Mutex::default(),
            pool: Mutex::new(Pool::default()),
            slots: Arc::new(Slots {
                taken: Mutex::new(0),
                changed: watch::channel(0).0,
            }),
            spares: Mutex::default(),
            filling: tokio::sync::Mutex::new(()),
            clock: AtomicU64::new(0),
            warming: watch::channel(0).0,
            started: AtomicUsize::new(0),
            prewarmed: AtomicUsize::new(0),
            queued: watch::channel(0).0,
            notices: Mutex::default(),
            mode_notices: Mutex::default(),
            settings_notices: Mutex::default(),
            deferred: Mutex::default(),
        }))
    }

    /// A registry with these pool settings.
    pub fn with_pool(io: Io, timing: Timing, pool: Pool) -> Registry {
        let r = Registry::new(io, timing);
        r.set_pool(pool);
        r
    }

    /// The pool settings in force.
    pub fn pool(&self) -> Pool {
        *self.0.pool.lock().unwrap()
    }

    /// Change the pool settings (clamped, see [`Pool::clamped`]). Running
    /// processes are not stopped for a lower cap: the next process to
    /// start makes room. Spares over the new count are stopped.
    pub fn set_pool(&self, pool: Pool) {
        let pool = pool.clamped();
        let surplus: Vec<Spare> = {
            let mut current = self.0.pool.lock().unwrap();
            if *current == pool {
                return;
            }
            *current = pool;
            let mut spares = self.0.spares.lock().unwrap();
            let n = spares.len().saturating_sub(pool.spare);
            spares.drain(..n).collect()
        };
        if !surplus.is_empty() {
            let me = self.clone();
            self.background(async move {
                for s in surplus {
                    me.retire_live(s.live, None, Why::Spare).await;
                }
            });
        }
        self.0.slots.bump();
    }

    /// Live `claude` processes: every one that holds a slot (sessions',
    /// spares, side calls and login checks), until it is reaped.
    pub fn live(&self) -> usize {
        *self.0.slots.taken.lock().unwrap()
    }

    /// Wait until the live count satisfies `f`.
    pub async fn live_until(&self, f: impl Fn(usize) -> bool) {
        let mut changed = self.0.slots.changed.subscribe();
        loop {
            changed.mark_unchanged();
            if f(self.live()) {
                return;
            }
            if changed.changed().await.is_err() {
                return;
            }
        }
    }

    /// How many processes prewarming bound to a session.
    pub fn prewarmed(&self) -> usize {
        self.0.prewarmed.load(Ordering::SeqCst)
    }

    /// How many `claude` processes this registry has started.
    pub fn started(&self) -> usize {
        self.0.started.load(Ordering::SeqCst)
    }

    /// How many requests wait for a slot.
    pub fn queued(&self) -> watch::Receiver<usize> {
        self.0.queued.subscribe()
    }

    /// Spares waiting to be claimed.
    pub fn spares(&self) -> usize {
        self.0.spares.lock().unwrap().len()
    }

    /// The process id of each session's process.
    pub async fn pids(&self) -> BTreeMap<String, u32> {
        let all: Vec<(String, Arc<Entry>)> = self
            .0
            .entries
            .lock()
            .unwrap()
            .iter()
            .map(|(k, e)| (k.clone(), e.clone()))
            .collect();
        let mut out = BTreeMap::new();
        for (id, e) in all {
            let st = e.state.lock().await;
            if let Some(pid) = st.process.as_ref().and_then(|p| p.session.pid()) {
                out.insert(id, pid);
            }
        }
        out
    }

    /// Wait until prewarms and spare fills finished and every process
    /// they started answered its start-up request.
    pub async fn settled(&self) {
        let mut rx = self.0.warming.subscribe();
        let _ = rx.wait_for(|n| *n == 0).await;
        let spares: Vec<Arc<Session>> = self
            .0
            .spares
            .lock()
            .unwrap()
            .iter()
            .map(|s| s.live.session.clone())
            .collect();
        let entries: Vec<Arc<Entry>> = self.0.entries.lock().unwrap().values().cloned().collect();
        let mut sessions = spares;
        for e in entries {
            if let Ok(st) = e.state.try_lock() {
                if let Some(p) = &st.process {
                    sessions.push(p.session.clone());
                }
            }
        }
        for s in sessions {
            let _ = tokio::time::timeout(self.0.timing.startup, s.ready()).await;
        }
    }

    fn background(&self, f: impl std::future::Future<Output = ()> + Send + 'static) {
        self.0.warming.send_modify(|n| *n += 1);
        let counted = Counted(self.0.warming.clone());
        tokio::spawn(async move {
            let _counted = counted;
            f.await;
        });
    }

    fn tick(&self) -> u64 {
        self.0.clock.fetch_add(1, Ordering::SeqCst) + 1
    }

    /// Write `what` happened to `session`'s process `pid` to the log.
    fn log(&self, session: Option<&str>, pid: Option<u32>, what: &str) {
        log_line(&self.0.io.storage, session, pid, what);
    }

    /// Stop `session`'s process (if it has one) for `why`, saying so in
    /// the log.
    async fn retire(&self, st: &mut EntryState, session: Option<&str>, why: Why) {
        // One that exited by itself was logged as it did.
        if let Some(live) = st
            .process
            .as_ref()
            .filter(|l| l.session.exit_code().is_none())
        {
            self.log(session, live.session.pid(), &format!("stopped: {why}"));
        }
        stop(st).await;
    }

    /// Log `session`'s exit if it ends by itself, not stopped by Telchar
    /// (whose stops are logged with their reason, [`Registry::retire`]).
    fn log_exit(&self, session: &Arc<Session>, id: Option<String>) {
        let weak = Arc::downgrade(session);
        let mut changed = session.board().watch();
        let me = self.clone();
        tokio::spawn(async move {
            loop {
                changed.mark_unchanged();
                let Some(s) = weak.upgrade() else {
                    return;
                };
                if let Some(code) = s.exit_code() {
                    if !s.stopping() {
                        let why = Why::Exited(code);
                        me.log(id.as_deref(), s.pid(), &format!("stopped: {why}"));
                    }
                    return;
                }
                drop(s);
                if changed.changed().await.is_err() {
                    return;
                }
            }
        });
    }

    /// Stop a process that isn't bound to a session's entry (a spare, or
    /// one a request could not use) for `why`, saying so in the log.
    async fn retire_live(&self, live: Live, session: Option<&str>, why: Why) {
        self.log(session, live.session.pid(), &format!("stopped: {why}"));
        live.session.stop().await;
    }

    /// A slot, if one is free now.
    fn try_slot(&self) -> Option<Slot> {
        let max = self.pool().max_processes;
        let mut taken = self.0.slots.taken.lock().unwrap();
        if *taken >= max {
            return None;
        }
        *taken += 1;
        Some(Slot(self.0.slots.clone()))
    }

    /// A slot now, making room if needed, or none.
    async fn slot_now(&self) -> Option<Slot> {
        loop {
            if let Some(s) = self.try_slot() {
                return Some(s);
            }
            if !self.make_room().await {
                return None;
            }
        }
    }

    /// A slot, making room if needed, else waiting for a busy process to
    /// finish (or be cancelled), up to [`Timing::queue`].
    async fn slot(&self, mut cancel: Option<&mut Cancel>) -> Result<Slot, String> {
        let deadline = tokio::time::Instant::now() + self.0.timing.queue;
        loop {
            let mut changed = self.0.slots.changed.subscribe();
            changed.mark_unchanged();
            if let Some(s) = self.slot_now().await {
                return Ok(s);
            }
            let cancelled = async {
                match cancel.as_mut() {
                    Some(c) => c.wait().await,
                    None => std::future::pending().await,
                }
            };
            self.0.queued.send_modify(|n| *n += 1);
            let _queued = Counted(self.0.queued.clone());
            tokio::select! {
                _ = changed.changed() => {}
                _ = cancelled => return Err(CANCELLED.into()),
                _ = tokio::time::sleep_until(deadline) => {
                    return Err(self.full());
                }
            }
        }
    }

    /// Why no slot could be had: every process is busy, and which sessions'
    /// background agents keep theirs (D109).
    fn full(&self) -> String {
        let mut e = format!(
            "Telchar is already running {} Claude Code processes (claude_agent.max_processes) and none of them is idle",
            self.pool().max_processes
        );
        let mut holding: Vec<(String, usize)> = self
            .0
            .entries
            .lock()
            .unwrap()
            .iter()
            .filter_map(|(id, en)| {
                let n = en.current.lock().unwrap().as_ref()?.board().agents().len();
                (n > 0).then(|| (id.clone(), n))
            })
            .collect();
        if !holding.is_empty() {
            holding.sort();
            let list: Vec<String> = holding
                .iter()
                .map(|(id, n)| {
                    let agents = if *n == 1 { "agent" } else { "agents" };
                    format!("{id} ({n} background {agents})")
                })
                .collect();
            e.push_str(&format!(
                ". Claude Code background agents keep these sessions' processes running: {}. Wait for them to finish, or close those sessions (closing one stops its agents).",
                list.join(", ")
            ));
        }
        e
    }

    /// Stop one process to make room: a spare first (it never carried a
    /// conversation), else the least recently used idle session's (it
    /// resumes its Claude session next time). False when every process is
    /// busy.
    async fn make_room(&self) -> bool {
        let spare = {
            let mut spares = self.0.spares.lock().unwrap();
            (!spares.is_empty()).then(|| spares.remove(0))
        };
        if let Some(s) = spare {
            self.retire_live(s.live, None, Why::Evicted).await;
            return true;
        }
        let mut all: Vec<(u64, String, Arc<Entry>)> = self
            .0
            .entries
            .lock()
            .unwrap()
            .iter()
            .map(|(id, e)| (e.used.load(Ordering::SeqCst), id.clone(), e.clone()))
            .collect();
        all.sort_by_key(|(used, _, _)| *used);
        for (_, id, e) in all {
            if e.active.lock().unwrap().is_some() {
                continue;
            }
            // A request holds the lock for as long as it runs.
            let Ok(mut st) = e.state.try_lock() else {
                continue;
            };
            // Background agents keep it busy (D109).
            let idle = st
                .process
                .as_ref()
                .is_some_and(|p| p.waiting.is_none() && !p.session.running() && !p.session.busy());
            if !idle {
                continue;
            }
            e.parked.fetch_add(1, Ordering::SeqCst);
            self.retire(&mut st, Some(&id), Why::Evicted).await;
            return true;
        }
        false
    }

    /// Start a process for `request`'s entry: resuming `resume`, else a new
    /// Claude session.
    fn spawn(
        &self,
        request: &Request,
        mut launch: Launch,
        resume: Option<String>,
        slot: Slot,
    ) -> Result<Live, String> {
        let pending = Arc::new(Pending::default());
        launch.directory = request.directory.clone();
        launch.model = Some(request.model.clone());
        launch.effort = request.effort.clone();
        launch.max_output = request.max_output;
        launch.system = Some(request.system.clone());
        launch.tools = request.tools.clone();
        launch.chat = true;
        launch.persist = request.session_id.is_some();
        launch.session_id = resume.is_none().then(super::uuid);
        let fresh = resume.is_none();
        launch.resume = resume;
        launch.own = request.own.clone();
        launch.permission_mode = request.permission_mode.clone();
        launch.max_turns = request.max_turns;
        let own = request.own.as_ref().map(|o| {
            let home = launch
                .env
                .get("HOME")
                .filter(|h| !h.is_empty())
                .map(PathBuf::from)
                .or_else(dirs::home_dir);
            let dir = request
                .directory
                .clone()
                .or_else(|| std::env::current_dir().ok())
                .unwrap_or_default();
            (Guard::new(&o.protected, home), dir)
        });
        let board = Arc::new(Board::default());
        let handler = Arc::new(ChatHandler {
            pending: pending.clone(),
            tools: request.tools.clone(),
            cancelled: Mutex::default(),
            own,
            dir: request
                .directory
                .clone()
                .or_else(|| std::env::current_dir().ok()),
            session: Mutex::new(request.session_id.clone()),
            board: board.clone(),
        });
        // Its settings go in a file: they grow with the sessions' buckets
        // past what one argument may hold. The file is removed once the
        // process is reaped; its name isn't part of the launch key.
        let settings = match &launch.own {
            Some(o) => {
                let (value, problems) = o.rules();
                let file =
                    super::query::write_settings(&self.0.io.storage.join("settings"), &value)
                        .map_err(|e| format!("could not write Claude Code's settings: {e}"))?;
                launch.settings_path = Some(file.path().to_path_buf());
                if let (false, Some(id)) = (problems.is_empty(), &request.session_id) {
                    self.0
                        .settings_notices
                        .lock()
                        .unwrap()
                        .insert(id.clone(), problems.join(" "));
                }
                Some(file)
            }
            None => None,
        };
        let session = Session::start(
            &launch,
            Arc::new(handler.clone()),
            Some(Box::new((slot, settings))),
            board,
        )?;
        self.0.started.fetch_add(1, Ordering::SeqCst);
        self.log(
            request.session_id.as_deref(),
            session.pid(),
            if fresh {
                "started: a new Claude session"
            } else {
                "started: resuming its Claude session"
            },
        );
        let session = Arc::new(session);
        self.log_exit(&session, request.session_id.clone());
        Ok(Live {
            session,
            pending,
            handler,
            own: request.own.is_some(),
            model: request.model.clone(),
            effort: request.effort.clone(),
            launch: request.launch(),
            waiting: None,
            fresh,
            reported: false,
            refill: true,
            mode_launched: launch.permission_mode.clone(),
        })
    }

    /// Take a spare launched like `request`, binding it to the caller.
    fn claim(&self, request: &Request) -> Option<Live> {
        request.session_id.as_ref()?;
        let launch = request.launch();
        let mut spares = self.0.spares.lock().unwrap();
        spares.retain(|s| !s.live.session.ended());
        // A spare is launched in no permission mode (D113): the claiming
        // session's own is set on it as its request starts.
        let i = spares
            .iter()
            .position(|s| s.live.launch == launch && s.live.mode_launched.is_none())?;
        let mut live = spares.remove(i).live;
        debug_assert!(!live.session.used());
        live.refill = true;
        Some(live)
    }

    /// Keep a spare launched like `request` (a session's request) for the
    /// next new session, while there are fewer than [`Pool::spare`], in a
    /// free slot only: a spare never stops a session's process for room,
    /// nor another spare (which would only trade one launch for another,
    /// as a subagent's would each time).
    async fn fill(&self, request: &Request) {
        let pool = self.pool();
        if pool.spare == 0 || request.session_id.is_none() {
            return;
        }
        let _one = self.0.filling.lock().await;
        {
            let mut spares = self.0.spares.lock().unwrap();
            spares.retain(|s| !s.live.session.ended());
            if spares.len() >= pool.spare {
                return;
            }
        }
        let Some(base) = self.launch_base(&request.connection) else {
            return;
        };
        let Some(slot) = self.try_slot() else {
            return;
        };
        // Never the session's permission mode (D113): the spare is for
        // another session, which sets its own once it claims it.
        let mut request = request.clone();
        request.permission_mode = None;
        let Ok(mut live) = self.spawn(&request, base, None, slot) else {
            return;
        };
        live.refill = false;
        let id = self.tick();
        self.0.spares.lock().unwrap().push(Spare { id, live });
        // An unclaimed spare stops after a while: it never carried a
        // conversation, so nothing is lost.
        let me = self.clone();
        let after = self.0.timing.spare;
        tokio::spawn(async move {
            tokio::time::sleep(after).await;
            let spare = {
                let mut spares = me.0.spares.lock().unwrap();
                spares
                    .iter()
                    .position(|s| s.id == id)
                    .map(|i| spares.remove(i))
            };
            if let Some(s) = spare {
                me.retire_live(s.live, None, Why::Spare).await;
            }
        });
    }

    fn fill_later(&self, request: &Request) {
        if self.pool().spare == 0 || request.session_id.is_none() {
            return;
        }
        let me = self.clone();
        let request = request.clone();
        self.background(async move { me.fill(&request).await });
    }

    /// Start the process `request`'s session will use, in the background,
    /// so its turn does not wait for Claude Code to start. It binds to that
    /// session at once, resuming its Claude session (if Claude Code still
    /// has it) or starting a new one, from a spare when one matches. Does
    /// nothing while the session runs a request or has a process, for a
    /// fork's first request (which branches its source), or when no slot
    /// can be had without waiting (after stopping a spare or an idle
    /// session's process, as a request would). The turn decides about the
    /// history as it always does, and stops a prewarmed process it cannot
    /// use.
    pub fn prewarm(&self, request: Request) {
        if !self.pool().prewarm || request.session_id.is_none() {
            return;
        }
        // Bound before this returns when a slot is free; making room (which
        // stops another process) goes on in the background.
        if self.warm(&request, false) == Warm::Room {
            let me = self.clone();
            self.background(async move {
                if me.make_room().await {
                    me.warm(&request, true);
                }
            });
        }
    }

    /// Bind a process to `request`'s session, if it should have one now;
    /// [`Warm::Room`] when it should but no slot is free.
    fn warm(&self, request: &Request, again: bool) -> Warm {
        let Some(session_id) = &request.session_id else {
            return Warm::Skip;
        };
        let entry = self.entry_for(request);
        if entry.active.lock().unwrap().is_some() {
            return Warm::Skip;
        }
        let Ok(mut st) = entry.state.try_lock() else {
            return Warm::Skip;
        };
        if st.process.is_some() {
            return Warm::Skip;
        }
        if st.record.is_none() {
            st.record = self.0.records.get(session_id);
        }
        let resume = match &st.record {
            Some(r) => {
                let saved = r.history.as_ref().is_some_and(|h| !h.is_empty());
                if !saved || !self.0.io.transcripts().exists(&r.claude_session_id) {
                    return Warm::Skip;
                }
                Some(r.claude_session_id.clone())
            }
            None if request.source_id.is_some() => return Warm::Skip,
            None => None,
        };
        let live = match resume.is_none().then(|| self.claim(request)).flatten() {
            Some(live) => live,
            None => {
                let Some(base) = self.launch_base(&request.connection) else {
                    return Warm::Skip;
                };
                let Some(slot) = self.try_slot() else {
                    return if again { Warm::Skip } else { Warm::Room };
                };
                match self.spawn(request, base, resume, slot) {
                    Ok(live) => live,
                    Err(_) => return Warm::Skip,
                }
            }
        };
        entry.bind(&live.session);
        st.process = Some(live);
        entry.used.store(self.tick(), Ordering::SeqCst);
        drop(st);
        self.0.prewarmed.fetch_add(1, Ordering::SeqCst);
        self.0.slots.bump();
        Warm::Bound
    }

    pub fn io(&self) -> &Io {
        &self.0.io
    }

    pub fn records(&self) -> &Records {
        &self.0.records
    }

    /// Claude Code's status, as last checked or reported.
    pub fn status(&self) -> watch::Receiver<State> {
        self.0.status.subscribe()
    }

    /// The saved model list.
    pub fn catalog(&self) -> Catalog {
        Catalog::load(&self.0.io.storage)
    }

    fn launch_base(&self, connection: &BTreeMap<String, String>) -> Option<Launch> {
        let executable = (self.0.io.which)()?;
        Some(Launch {
            executable,
            env: (self.0.io.env)(),
            connection: connection.clone(),
            ..Default::default()
        })
    }

    /// Check Claude Code now (the login check): its login and models,
    /// which are saved. Checks run one at a time, so a reconnect checks
    /// again after a check already running.
    pub async fn refresh(&self, connection: &BTreeMap<String, String>) -> State {
        let _one = self.0.checking.lock().await;
        let state = match self.launch_base(connection) {
            None => State::Missing,
            Some(launch) => match self.slot(None).await {
                Ok(slot) => self.probe(&launch, slot).await,
                Err(e) => State::Failed(e),
            },
        };
        self.report(state.clone(), connection);
        state
    }

    async fn probe(&self, launch: &Launch, slot: Slot) -> State {
        self.0.started.fetch_add(1, Ordering::SeqCst);
        match probe::run_with(launch, self.0.timing.startup, Some(Box::new(slot))).await {
            Ok(probe) => State::Ready {
                probe,
                from_chat: false,
            },
            Err(e) => State::Failed(e),
        }
    }

    /// A check a chat's report asked for, only if a slot is free: it is
    /// not worth stopping or waiting for anything.
    async fn recheck(&self, connection: &BTreeMap<String, String>) {
        let _one = self.0.checking.lock().await;
        let Some(launch) = self.launch_base(connection) else {
            return;
        };
        let Some(slot) = self.try_slot() else {
            return;
        };
        let state = self.probe(&launch, slot).await;
        self.report(state, connection);
    }

    /// Record what Claude Code reported: the status, and with a report its
    /// model list. A chat's start reports no context windows, so a model
    /// listed without a known one gets one full check.
    fn report(&self, state: State, connection: &BTreeMap<String, String>) {
        if let State::Ready { probe, from_chat } = &state {
            let saved = self.catalog();
            let base = catalog::base_url(connection, &(self.0.io.env)());
            let next = Catalog::from_probe(probe, &saved, base.as_deref());
            let unknown: Vec<String> = next
                .models
                .iter()
                .filter(|m| m.context_window.is_none())
                .map(|m| m.id.clone())
                .filter(|id| !self.0.checked.lock().unwrap().contains(id))
                .collect();
            if *from_chat && self.0.io.recheck && !unknown.is_empty() {
                self.0.checked.lock().unwrap().extend(unknown);
                let me = self.clone();
                let connection = connection.clone();
                tokio::spawn(async move {
                    me.recheck(&connection).await;
                });
            }
            if next != saved {
                let _ = next.save(&self.0.io.storage);
            }
        }
        self.0.status.send_replace(state);
    }

    fn entry_for(&self, request: &Request) -> Arc<Entry> {
        match &request.session_id {
            Some(id) => self
                .0
                .entries
                .lock()
                .unwrap()
                .entry(id.clone())
                .or_default()
                .clone(),
            None => {
                let e = Arc::new(Entry::default());
                self.0.temporary.lock().unwrap().push(e.clone());
                e
            }
        }
    }

    /// Run one model request, handing each of Claude Code's messages to
    /// `emit`. Cancelling it (through `cancel`) interrupts the turn and
    /// drains it before the session takes another request.
    pub async fn run(
        &self,
        request: Request,
        emit: &mut (dyn FnMut(&Value) + Send),
        cancel: watch::Receiver<bool>,
    ) -> Result<(), String> {
        let entry = self.entry_for(&request);
        let (close_tx, close_rx) = watch::channel(false);
        let mut cancel = Cancel {
            own: cancel,
            closed: close_rx,
        };
        let mut st = tokio::select! {
            g = entry.state.lock() => g,
            _ = cancel.wait() => {
                self.forget(&entry, &request);
                return Err(CANCELLED.into());
            }
        };
        entry.parked.fetch_add(1, Ordering::SeqCst);
        entry.used.store(self.tick(), Ordering::SeqCst);
        // The session is in use again: a close before this request
        // started is over (#257). Before `active`, so a close that sees no
        // request running waits for the state and finds its mark.
        entry.closed.lock().unwrap().take();
        *entry.active.lock().unwrap() = Some(close_tx);
        // Reports a turn took that Telchar's session never collected (its
        // step failed after them) are stale now.
        entry.carried.lock().unwrap().clear();
        if request.adopt {
            // The user agreed to stop what ran then; what this turn starts
            // is another matter (#212).
            entry.restart.lock().unwrap().take();
            let r = self
                .adopt(&entry, &mut st, &request, emit, &mut cancel)
                .await;
            self.release(&entry, &mut st, &request).await;
            drop(st);
            self.0.slots.bump();
            return r;
        }
        let mut request = request;
        let r = async {
            loop {
                if st.fallback {
                    request = request.telchar();
                }
                let permit = entry.restart.lock().unwrap().take();
                let restart = permits(st.process.as_ref(), permit.as_ref());
                let (start, continuation) = self
                    .prepare(&entry, &mut st, &request, restart)
                    .await
                    .map_err(|e| {
                        // `/compact` says why in its own words (D119).
                        if e == HISTORY_HELD && request.command.is_some() {
                            COMMAND_HELD.to_string()
                        } else {
                            e
                        }
                    })?;
                match self
                    .turn(
                        &entry,
                        &mut st,
                        &request,
                        start,
                        continuation,
                        emit,
                        &mut cancel,
                    )
                    .await
                {
                    // Claude Code did not take the guard: the session goes
                    // on with Telchar's tools, and is told why.
                    Err(e) if e == GUARD_REFUSED && request.own.is_some() => {
                        st.fallback = true;
                        if let Some(id) = &request.session_id {
                            self.0
                                .notices
                                .lock()
                                .unwrap()
                                .insert(id.clone(), GUARD_REFUSED.to_string());
                        }
                    }
                    r => break r,
                }
            }
        }
        .await;
        self.release(&entry, &mut st, &request).await;
        drop(st);
        // A waiting request may now stop this process for room.
        self.0.slots.bump();
        r
    }

    /// What of `prompt` Claude Code would be given from Telchar's history
    /// rather than hold in its own session (D119): where the request would
    /// start in `prompt` (0: a new Claude session, from everything) and
    /// the characters of the history it would be sent, the turns it missed
    /// (new user input after them not counted). As the next request would
    /// decide, from the saved record: no record, a history that no longer
    /// matches with no checkpoint to branch at, or a transcript that's
    /// gone with no process running it all start from 0.
    pub fn unseen(&self, session_id: &str, prompt: &[history::Msg]) -> Unseen {
        let record = self.0.records.get(session_id);
        let start = match history::decide(prompt, record.as_ref()) {
            Decision::Fresh => 0,
            Decision::Changed => history::boundary(prompt, record.as_ref()).map_or(0, |b| b.start),
            d => {
                let gone = record.as_ref().is_some_and(|r| {
                    self.current(session_id).is_none()
                        && !self.0.io.transcripts().exists(&r.claude_session_id)
                });
                if gone {
                    0
                } else {
                    d.start()
                }
            }
        };
        let missed = &prompt[start.min(prompt.len())..];
        let end = if start == 0 {
            missed.len()
        } else {
            history::groups(missed, &[])
                .iter()
                .rev()
                .find(|g| g.who != history::Who::User)
                .map_or(0, |g| g.end)
        };
        Unseen {
            start,
            chars: missed[..end].iter().map(history::chars).sum(),
        }
    }

    /// A notice for `session_id`'s user, once: why it fell back to
    /// Telchar's tools.
    pub fn take_notice(&self, session_id: &str) -> Option<String> {
        self.0.notices.lock().unwrap().remove(session_id)
    }

    /// A notice for `session_id`'s user, once: why Claude Code refused the
    /// session's permission mode as its last turn started (D113).
    pub fn take_mode_notice(&self, session_id: &str) -> Option<String> {
        self.0.mode_notices.lock().unwrap().remove(session_id)
    }

    /// A notice for `session_id`'s user, once: a folder with a carve-out
    /// in it that Claude Code's settings deny whole, since Telchar couldn't
    /// list it (#258, #282).
    pub fn take_settings_notice(&self, session_id: &str) -> Option<String> {
        self.0.settings_notices.lock().unwrap().remove(session_id)
    }

    /// Claude Code's permission mode in `session_id`'s process, as Claude
    /// Code last said (D113): `None` with no process, or before it said.
    pub fn permission_mode(&self, session_id: &str) -> Option<String> {
        self.current(session_id)
            .filter(|s| !s.ended())
            .and_then(|s| s.mode())
    }

    /// Switch `session_id`'s running Claude Code to permission mode `mode`
    /// now (D113), a turn running or not: the mode now in effect, or
    /// Claude Code's reason for refusing it. `None` when no process runs:
    /// the next one starts in the mode its request carries.
    pub async fn set_permission_mode(
        &self,
        session_id: &str,
        mode: &str,
    ) -> Option<Result<String, String>> {
        if !super::query::settable(mode) {
            return Some(Err(format!("{mode} isn't a mode Telchar sets")));
        }
        let session = self.current(session_id).filter(|s| !s.ended())?;
        if session.ready().await.is_err() {
            return None;
        }
        Some(session.set_permission_mode(mode).await)
    }

    /// A notice for `session_id`'s user, once: a change that needs a new
    /// Claude Code process waits for its background agents (D109, Q6).
    pub fn take_deferred(&self, session_id: &str) -> Option<String> {
        self.0.deferred.lock().unwrap().remove(session_id)
    }

    /// The terminal's user agreed to restart `session_id`'s Claude Code
    /// for a change that needs a new process (D109, Q6): its background
    /// agents stop, each noted [`STOPPED_RESTART`], and the next request
    /// that changes the launch restarts the process instead of waiting.
    pub async fn allow_restart(&self, session_id: &str) -> usize {
        self.permit_restart(session_id);
        self.stop_agents(session_id, STOPPED_RESTART).await
    }

    /// The first half of [`Registry::allow_restart`], at once: the next
    /// request that changes the launch restarts the process.
    pub fn permit_restart(&self, session_id: &str) {
        let agreed: HashSet<String> = self
            .current(session_id)
            .map(|s| s.board().agents().into_iter().map(|t| t.id).collect())
            .unwrap_or_default();
        if let Some(e) = self.0.entries.lock().unwrap().get(session_id) {
            *e.restart.lock().unwrap() = Some(agreed);
        }
    }

    fn forget(&self, entry: &Arc<Entry>, request: &Request) {
        if request.session_id.is_none() {
            self.0
                .temporary
                .lock()
                .unwrap()
                .retain(|e| !Arc::ptr_eq(e, entry));
        }
    }

    async fn release(&self, entry: &Arc<Entry>, st: &mut EntryState, request: &Request) {
        entry.active.lock().unwrap().take();
        entry.used.store(self.tick(), Ordering::SeqCst);
        if request.session_id.is_none() {
            self.retire(st, None, Why::SideCall).await;
            if let Some(r) = st.record.take() {
                let _ = self.0.io.transcripts().remove(&r.claude_session_id);
            }
            self.forget(entry, request);
            return;
        }
        // The session was let go while this request ran (#257).
        let closed = entry.closed.lock().unwrap().take();
        if let Some(why) = closed {
            entry.parked.fetch_add(1, Ordering::SeqCst);
            self.retire(st, request.session_id.as_deref(), why).await;
            return;
        }
        if let Some(live) = st.process.as_mut().filter(|l| l.refill) {
            live.refill = false;
            self.fill_later(request);
        }
        // The process stays for the session's next turn (#257): there is
        // no idle limit. A parked turn waits for Telchar's tools (see
        // `idle`).
    }

    /// Interrupt the entry's parked turn after [`Timing::parked`], unless
    /// a request comes first: Telchar stopped running the session, so its
    /// tool results won't come. The process stays; the interrupted turn no
    /// longer holds its slot.
    fn arm_parked(&self, entry: &Arc<Entry>, session_id: &str) {
        let generation = entry.parked.fetch_add(1, Ordering::SeqCst) + 1;
        let entry = entry.clone();
        let me = self.clone();
        let session_id = session_id.to_string();
        tokio::spawn(async move {
            tokio::time::sleep(me.0.timing.parked).await;
            if entry.parked.load(Ordering::SeqCst) != generation {
                return;
            }
            let mut st = entry.state.lock().await;
            if entry.parked.load(Ordering::SeqCst) != generation {
                return;
            }
            let Some(live) = st.process.as_ref() else {
                return;
            };
            if live.waiting.is_none() || !live.session.running() || live.session.ended() {
                return;
            }
            let pid = live.session.pid();
            me.log(
                Some(&session_id),
                pid,
                "interrupted a turn left waiting for tool results (the process stays)",
            );
            // One that won't take the interrupt would hold its slot for
            // good: it stops instead.
            let r = tokio::time::timeout(me.0.timing.parked, interrupt(&mut st)).await;
            if !matches!(r, Ok(Ok(()))) {
                let why =
                    Why::Failed("its turn left waiting for tool results didn't take the interrupt");
                if let Some(live) = st.process.as_ref() {
                    me.log(
                        Some(&session_id),
                        live.session.pid(),
                        &format!("stopped: {why}"),
                    );
                    // It doesn't answer: no interrupt on the way out.
                    live.session.kill();
                }
                stop(&mut st).await;
            }
            drop(st);
            // A request waiting for a slot may now stop it for room.
            me.0.slots.bump();
        });
    }

    /// Telchar stopped running the session, so a turn still waiting for
    /// tool results will not get them: it is interrupted after
    /// [`Timing::parked`] unless a request comes first.
    pub async fn idle(&self, session_id: &str) {
        let Some(entry) = self.0.entries.lock().unwrap().get(session_id).cloned() else {
            return;
        };
        if entry.active.lock().unwrap().is_some() {
            return;
        }
        let Ok(st) = entry.state.try_lock() else {
            return;
        };
        if st.process.as_ref().is_some_and(|p| p.waiting.is_some()) {
            drop(st);
            self.arm_parked(&entry, session_id);
        }
    }

    /// Stop everything: cancel running requests (they drain), then stop
    /// every process.
    pub async fn close(&self) {
        let mut warming = self.0.warming.subscribe();
        let _ = warming.wait_for(|n| *n == 0).await;
        let spares: Vec<Spare> = self.0.spares.lock().unwrap().drain(..).collect();
        for s in spares {
            self.retire_live(s.live, None, Why::Closing).await;
        }
        let all: Vec<(Option<String>, Arc<Entry>)> = {
            let entries = self.0.entries.lock().unwrap();
            let temporary = self.0.temporary.lock().unwrap();
            entries
                .iter()
                .map(|(id, e)| (Some(id.clone()), e.clone()))
                .chain(temporary.iter().map(|e| (None, e.clone())))
                .collect()
        };
        for (_, e) in &all {
            if let Some(c) = e.active.lock().unwrap().as_ref() {
                let _ = c.send(true);
            }
        }
        for (id, e) in &all {
            let mut st = e.state.lock().await;
            e.parked.fetch_add(1, Ordering::SeqCst);
            self.retire(&mut st, id.as_deref(), Why::Closing).await;
        }
        self.0.entries.lock().unwrap().clear();
        // A spare a cancelled request asked for meanwhile.
        let _ = warming.wait_for(|n| *n == 0).await;
        let spares: Vec<Spare> = self.0.spares.lock().unwrap().drain(..).collect();
        for s in spares {
            self.retire_live(s.live, None, Why::Closing).await;
        }
    }

    /// The running background agents and workflows of `session_id`'s
    /// process (D109), oldest first; none without a running process.
    pub fn agents(&self, session_id: &str) -> Vec<Task> {
        self.current(session_id)
            .map(|s| s.board().agents())
            .unwrap_or_default()
    }

    /// Every task `session_id`'s running process ran (shells and monitors
    /// too), oldest first; none once it stopped.
    pub fn tasks(&self, session_id: &str) -> Vec<Task> {
        self.current(session_id)
            .map(|s| s.board().tasks())
            .unwrap_or_default()
    }

    /// A signal bumped whenever what `session_id`'s process runs changes,
    /// while that process lives; `None` without one.
    pub fn agents_changed(&self, session_id: &str) -> Option<watch::Receiver<u64>> {
        self.current(session_id).map(|s| s.board().watch())
    }

    /// How many turns Claude Code started by itself on `session_id`'s
    /// process have ended (D109; for tests).
    pub fn own_turns(&self, session_id: &str) -> u64 {
        self.current(session_id).map_or(0, |s| s.own_turns())
    }

    /// Stop one running task of `session_id`'s process with Claude Code's
    /// `stop_task`: any task it lists, a background shell or monitor as
    /// well as an agent or workflow.
    pub async fn stop_task(&self, session_id: &str, task_id: &str) -> Result<(), String> {
        let Some(s) = self.current(session_id) else {
            return Err(format!("Session {session_id} has no running Claude Code"));
        };
        s.stop_task(task_id).await
    }

    /// The last front end holding `session_id` let it go (D109): stop its
    /// background agents and workflows with `stop_task`, each noted as
    /// [`CLOSED_SESSION`] (the terminal UI asks first, Q3), then its
    /// process (#257), which resumes its Claude session if the session is
    /// opened again. A request running by then (the session was opened
    /// again meanwhile) keeps it.
    pub async fn session_closed(&self, session_id: &str) {
        self.session_left(session_id, Why::SessionClosed).await;
    }

    /// [`Registry::session_closed`], for `why`: the session closed, or
    /// moved to another provider. A request running then retires the
    /// process as it ends; one that holds the state briefly, once it lets
    /// go. A request that starts meanwhile (the session was opened again)
    /// keeps it.
    pub async fn session_left(&self, session_id: &str, why: Why) {
        self.stop_agents(session_id, CLOSED_SESSION).await;
        let Some(entry) = self.0.entries.lock().unwrap().get(session_id).cloned() else {
            return;
        };
        *entry.closed.lock().unwrap() = Some(why);
        if entry.active.lock().unwrap().is_some() {
            // The request retires it as it ends (`release`).
            return;
        }
        let mut st = entry.state.lock().await;
        // A request took the state first and saw the close, or a new one
        // took it back.
        let Some(why) = entry.closed.lock().unwrap().take() else {
            return;
        };
        entry.parked.fetch_add(1, Ordering::SeqCst);
        self.retire(&mut st, Some(session_id), why).await;
        drop(st);
        self.0.slots.bump();
    }

    /// Stop every running background agent and workflow of `session_id`'s
    /// process with `stop_task`, each noted `why` first (D109): how many
    /// were asked to stop.
    pub async fn stop_agents(&self, session_id: &str, why: &str) -> usize {
        let Some(s) = self.current(session_id) else {
            return 0;
        };
        let mut n = 0;
        for t in s.board().agents() {
            s.board().set_why(&t.id, why);
            if s.stop_task(&t.id).await.is_ok() {
                n += 1;
            } else {
                // Not stopped: the reason isn't true (unless it ended).
                s.board().clear_why(&t.id);
            }
        }
        n
    }

    /// Note `why` on every running background agent of `session_id`'s
    /// process, without waiting: for a process about to be stopped with
    /// them (quitting), so whatever shows them says why.
    pub fn note_agents(&self, session_id: &str, why: &str) {
        if let Some(s) = self.current(session_id) {
            for t in s.board().agents() {
                s.board().set_why(&t.id, why);
            }
        }
    }

    /// Stop the background agent or workflow `task_id` of `session_id`'s
    /// process, noted `why` (D109): the panel's ctrl+d and a device's
    /// stop. Never a foreground subagent, a background shell or monitor,
    /// or another session's task.
    pub async fn stop_agent(
        &self,
        session_id: &str,
        task_id: &str,
        why: &str,
    ) -> Result<AgentStop, String> {
        let Some(s) = self.current(session_id) else {
            return Ok(AgentStop::Unknown);
        };
        let Some(t) = s.board().tasks().into_iter().find(|t| t.id == task_id) else {
            return Ok(AgentStop::Unknown);
        };
        if !(t.background && super::tasks::HOLDING_KINDS.contains(&t.kind.as_str())) {
            return Ok(AgentStop::Unknown);
        }
        if !t.running {
            return Ok(AgentStop::Ended);
        }
        s.board().set_why(task_id, why);
        match s.stop_task(task_id).await {
            Ok(()) => Ok(AgentStop::Stopped),
            // It ended meanwhile.
            Err(_)
                if !s
                    .board()
                    .tasks()
                    .iter()
                    .any(|t| t.id == task_id && t.running) =>
            {
                Ok(AgentStop::Ended)
            }
            Err(e) => {
                // Still running: it wasn't stopped, so not for `why`.
                s.board().clear_why(task_id);
                Err(e)
            }
        }
    }

    /// The running process bound to `session_id`; one that stopped is
    /// forgotten here.
    fn current(&self, session_id: &str) -> Option<Arc<Session>> {
        let e = self.0.entries.lock().unwrap().get(session_id).cloned()?;
        let mut c = e.current.lock().unwrap();
        if let Some(s) = c.as_ref().filter(|s| s.ended()) {
            // Its own turns nobody showed are the next front end's (D109).
            keep(&e.leftover, s.take_own_turns());
            *c = None;
        }
        c.clone()
    }

    /// The reports of the next turn Claude Code started by itself that
    /// `session_id`'s front end should show (D109): one left from a
    /// stopped process first, then the running process's. `None` when
    /// none waits, or while a turn runs. Each report carries Claude Code's
    /// own copy when its transcript has it.
    pub async fn adoptable(&self, session_id: &str) -> Option<Vec<Report>> {
        let current = self.current(session_id);
        let e = self.0.entries.lock().unwrap().get(session_id).cloned()?;
        let left = e
            .leftover
            .lock()
            .unwrap()
            .front()
            .map(|t| (t.claude_session_id.clone(), t.reports.clone()));
        let (claude, mut reports) = match left {
            Some(l) => l,
            None => {
                let s = current?;
                (s.id.clone(), s.adoptable()?)
            }
        };
        self.resolve(&e, &claude, &mut reports).await;
        Some(reports)
    }

    /// Whether a turn Claude Code started by itself waits for
    /// `session_id`'s front end to show it (see [`Registry::adoptable`]).
    pub fn turn_waiting(&self, session_id: &str) -> bool {
        let current = self.current(session_id);
        let left = self
            .0
            .entries
            .lock()
            .unwrap()
            .get(session_id)
            .is_some_and(|e| !e.leftover.lock().unwrap().is_empty());
        left || current.is_some_and(|s| s.adoptable().is_some())
    }

    /// Whether a turn Claude Code started by itself runs now on
    /// `session_id`'s process.
    pub fn own_turn_running(&self, session_id: &str) -> bool {
        self.current(session_id)
            .is_some_and(|s| s.board().own_running())
    }

    /// Whether `session_id`'s process may yet start a turn by itself: a
    /// background task runs, or such a turn does (D109).
    pub fn wakeful(&self, session_id: &str) -> bool {
        self.current(session_id)
            .is_some_and(|s| s.board().wakeful())
    }

    /// Whether a one-shot caller of `session_id` still waits (see
    /// [`super::session::Board::settling`]): agents and workflows, not
    /// background shells or monitors.
    pub fn settling(&self, session_id: &str) -> bool {
        self.current(session_id)
            .is_some_and(|s| s.board().settling())
    }

    /// A signal bumped whenever what `session_id`'s process runs changes,
    /// whichever process that is (D109): a front end waits on it to show a
    /// turn Claude Code started by itself.
    pub fn wake(&self, session_id: &str) -> watch::Receiver<u64> {
        self.0
            .entries
            .lock()
            .unwrap()
            .entry(session_id.to_string())
            .or_default()
            .wake
            .subscribe()
    }

    /// The reports `session_id`'s last turn took (a notification Claude
    /// Code folded into it), once: Telchar's session records them right
    /// after that turn's reply, as the record of Claude's session expects
    /// (D109).
    pub fn take_carried(&self, session_id: &str) -> Vec<Report> {
        self.0
            .entries
            .lock()
            .unwrap()
            .get(session_id)
            .map(|e| std::mem::take(&mut *e.carried.lock().unwrap()))
            .unwrap_or_default()
    }

    /// Fill `reports` from Claude session `claude`'s transcript: each
    /// found once and kept, read from the transcript's end only (a bounded
    /// tail, grown once if a copy isn't in it), off the async workers.
    async fn resolve(&self, entry: &Entry, claude: &str, reports: &mut [Report]) {
        {
            let known = entry.resolved.lock().unwrap();
            for r in reports.iter_mut().filter(|r| r.text.is_none()) {
                if let Some((t, u)) = known.get(&r.task_id) {
                    r.text = Some(t.clone());
                    r.claude_uuid = u.clone();
                }
            }
        }
        if claude.is_empty() || reports.iter().all(|r| r.text.is_some()) {
            return;
        }
        let transcripts = self.0.io.transcripts();
        let (claude, mut missing) = (claude.to_string(), reports.to_vec());
        let found = tokio::task::spawn_blocking(move || {
            let mut size = TRANSCRIPT_TAIL;
            while let Ok((entries, whole)) = transcripts.tail(&claude, size) {
                report::resolve(&entries, &mut missing);
                if whole || size >= TRANSCRIPT_TAIL_MAX || missing.iter().all(|r| r.text.is_some())
                {
                    break;
                }
                size = TRANSCRIPT_TAIL_MAX;
            }
            missing
        })
        .await;
        let Ok(found) = found else {
            return;
        };
        let mut known = entry.resolved.lock().unwrap();
        if known.len() > MAX_RESOLVED {
            known.clear();
        }
        for (r, f) in reports.iter_mut().zip(found) {
            if let (None, Some(t)) = (&r.text, &f.text) {
                known.insert(r.task_id.clone(), (t.clone(), f.claude_uuid.clone()));
                r.text = f.text;
                r.claude_uuid = f.claude_uuid;
            }
        }
    }

    /// How many sessions have a running process.
    pub async fn running(&self) -> usize {
        let all: Vec<Arc<Entry>> = self.0.entries.lock().unwrap().values().cloned().collect();
        let mut n = 0;
        for e in all {
            if e.state.lock().await.process.is_some() {
                n += 1;
            }
        }
        n
    }

    async fn prepare(
        &self,
        entry: &Entry,
        st: &mut EntryState,
        request: &Request,
        restart: bool,
    ) -> Result<(usize, Option<Continuation>), String> {
        // A history change (an undo, a branch, a compaction) needs a new
        // process, which would stop the background agents: never unasked
        // (D109, Q6; #212). The request is held before anything is
        // stopped or sent, and Telchar's session waits for them, or stops
        // them first when the change can't wait, then sends it again.
        if !restart && self.history_held(st, request) {
            return Err(HISTORY_HELD.into());
        }
        // Retire an exited or incompatible process first. A launch change
        // waits for a parked turn to end (stopping it would record its
        // calls as refused), unless this step offers no tools (the step
        // limit), since the old process still offers them. It waits for
        // running background agents too (D109, Q6), unless the terminal's
        // user agreed to stop them.
        let mut held = false;
        let key = request.launch();
        let sid = request.session_id.as_deref();
        if let Some(p) = &st.process {
            let parked = p.waiting.is_some() && p.session.running() && !request.tools.is_empty();
            let differs = p.launch.changed(&key);
            let changed = !differs.is_empty();
            let agents = p.session.board().agents().len();
            held = changed && !p.session.ended() && agents > 0 && !restart;
            if held {
                if !entry.deferred_said.swap(true, Ordering::SeqCst) {
                    if let Some(id) = &request.session_id {
                        self.0
                            .deferred
                            .lock()
                            .unwrap()
                            .insert(id.clone(), deferred_notice(agents));
                    }
                }
            } else {
                // Applied, or taken back (the request matches the process
                // again): a later held change says so again, and a notice
                // not yet shown for this one is dropped.
                if entry.deferred_said.swap(false, Ordering::SeqCst) {
                    if let Some(id) = &request.session_id {
                        self.0.deferred.lock().unwrap().remove(id);
                    }
                }
            }
            if p.session.ended() || (changed && !parked && !held) {
                if restart {
                    note_restart(st);
                }
                self.retire(st, sid, Why::Launch(differs)).await;
            }
        }
        let Some(session_id) = &request.session_id else {
            return Ok((self.snapshot(st, request).await?, None));
        };
        if st.record.is_none() {
            st.record = self.0.records.get(session_id);
        }
        let decision = history::decide(&request.prompt, st.record.as_ref());
        let start = match decision {
            Decision::Fresh | Decision::Changed => {
                // A process that never carried a turn and resumes nothing
                // (a prewarmed one) is what a new Claude session starts
                // with anyway: it stays if the request starts one.
                let unused = match &st.process {
                    Some(p) if p.fresh && !p.session.used() => st.process.take(),
                    _ => None,
                };
                if restart {
                    note_restart(st);
                }
                self.retire(st, sid, Why::History).await;
                let previous = st.record.take();
                let start = if decision == Decision::Changed {
                    self.branch(st, request, previous.as_ref())
                } else if previous.is_none() {
                    self.snapshot(st, request).await
                } else {
                    Ok(0)
                };
                if let Some(live) = unused {
                    if st.record.is_none() {
                        st.process = Some(live);
                    } else {
                        self.retire_live(live, sid, Why::History).await;
                    }
                }
                start?
            }
            _ if st.process.is_some() || st.record.is_none() => decision.start(),
            _ => {
                let id = st.record.as_ref().unwrap().claude_session_id.clone();
                if self.0.io.transcripts().exists(&id) {
                    decision.start()
                } else {
                    st.record = None;
                    0
                }
            }
        };
        let Some(live) = st.process.as_ref() else {
            return Ok((start, None));
        };
        let same_launch = held || live.launch == key;
        let Some(waiting) = live.waiting.clone().filter(|_| live.session.running()) else {
            return Ok((start, None));
        };
        let collected = tools::collect(&request.prompt, start, &request.aborted)?;
        let mut continuation = Continuation {
            end: collected.end,
            results: Vec::new(),
        };
        for id in waiting {
            match collected.results.get(&id) {
                Some(r) => continuation.results.push((id, r.clone())),
                None => {
                    self.retire(st, sid, Why::Results).await;
                    st.record = None;
                    return Ok((0, None));
                }
            }
        }
        if collected.aborted {
            // A stopped Telchar turn needs a fresh Claude turn; steering
            // would only go on with the old one. After a launch change it
            // needs a new process too.
            if same_launch {
                interrupt(st).await?;
            } else {
                let differs = live_key(st).map(|k| k.changed(&key)).unwrap_or_default();
                self.retire(st, sid, Why::Launch(differs)).await;
            }
            return Ok((start, None));
        }
        Ok((start, Some(continuation)))
    }

    /// Whether `request` changes the history Claude's session saw (a new
    /// Claude session or a branch, [`Decision::Fresh`] or
    /// [`Decision::Changed`]) while the live process may still report to
    /// it: a background agent or workflow runs, or the turn its report
    /// starts runs or is expected ([`super::session::Board::settling`]).
    /// Either change needs a new process: Claude Code's process is bound to
    /// the Claude session it was started with (`--resume`), and its
    /// control protocol can't switch or rewind that conversation.
    fn history_held(&self, st: &mut EntryState, request: &Request) -> bool {
        let (Some(p), Some(id)) = (&st.process, &request.session_id) else {
            return false;
        };
        if p.session.ended() || !p.session.board().settling() {
            return false;
        }
        if st.record.is_none() {
            st.record = self.0.records.get(id);
        }
        matches!(
            history::decide(&request.prompt, st.record.as_ref()),
            Decision::Fresh | Decision::Changed
        )
    }

    /// Copy the settled part of `source`'s transcript into a branch this
    /// entry continues from, at the last checkpoint the prompt agrees on.
    /// The prompt index the branch continues from (0: start over).
    fn branch(
        &self,
        st: &mut EntryState,
        request: &Request,
        source: Option<&Record>,
    ) -> Result<usize, String> {
        let Some(source) = source else {
            return Ok(0);
        };
        let Some(boundary) = history::boundary(&request.prompt, Some(source)) else {
            return Ok(0);
        };
        // Check the catch-up first: never fork for a request that fails.
        history::catch_up(&request.prompt, boundary.start)?;
        let fork = self
            .0
            .io
            .transcripts()
            .fork(&source.claude_session_id, &boundary.message_id)
            .map_err(|e| e.to_string())?;
        let Some(fork) = fork else {
            return Ok(0);
        };
        let history = boundary
            .history
            .iter()
            .map(|c| super::store::Checkpoint {
                hash: c.hash.clone(),
                claude_message_id: c
                    .claude_message_id
                    .as_ref()
                    .and_then(|id| fork.messages.get(id).cloned()),
            })
            .collect();
        st.record = Some(Record {
            claude_session_id: fork.session_id,
            history: Some(history),
            interrupted: None,
        });
        Ok(boundary.start)
    }

    /// A fork's first request, or a side call: branch the source session.
    async fn snapshot(&self, st: &mut EntryState, request: &Request) -> Result<usize, String> {
        let Some(source_id) = &request.source_id else {
            return Ok(0);
        };
        let source = self.0.entries.lock().unwrap().get(source_id).cloned();
        // Hold the source only while copying its settled prefix.
        let record = match &source {
            Some(e) => {
                let s = e.state.lock().await;
                s.record.clone().or_else(|| self.0.records.get(source_id))
            }
            None => self.0.records.get(source_id),
        };
        self.branch(st, request, record.as_ref())
    }

    async fn open(
        &self,
        st: &mut EntryState,
        request: &Request,
        cancel: &mut Cancel,
    ) -> Result<(Arc<Session>, Arc<Pending>), String> {
        if st.process.is_none() {
            let Some(launch) = self.launch_base(&request.connection) else {
                self.report(State::Missing, &request.connection);
                return Err(super::MISSING.into());
            };
            let resume = st.record.as_ref().map(|r| r.claude_session_id.clone());
            let live = match resume.is_none().then(|| self.claim(request)).flatten() {
                Some(live) => live,
                None => {
                    let slot = self.slot(Some(cancel)).await?;
                    self.spawn(request, launch, resume, slot)?
                }
            };
            st.process = Some(live);
        }
        let session = st.process.as_ref().unwrap().session.clone();
        let startup = self.0.timing.startup;
        let ready = tokio::select! {
            r = tokio::time::timeout(startup, session.ready()) => match r {
                Ok(r) => r,
                Err(_) => Err(format!("claude did not start within {} seconds", startup.as_secs().max(1))),
            },
            _ = cancel.wait() => Err(CANCELLED.to_string()),
        };
        let probe: Probe = match ready {
            Ok(p) => p,
            Err(e) => {
                let why = if e == CANCELLED {
                    "cancelled while it started"
                } else {
                    "it didn't start"
                };
                self.retire(st, request.session_id.as_deref(), Why::Failed(why))
                    .await;
                return Err(e);
            }
        };
        // Claude Code's own tools run only under Telchar's guard.
        if st
            .process
            .as_ref()
            .is_some_and(|l| l.own && !l.session.hooks_applied())
        {
            self.retire(
                st,
                request.session_id.as_deref(),
                Why::Failed("it didn't register Telchar's guard"),
            )
            .await;
            return Err(GUARD_REFUSED.into());
        }
        // A new process reports its version, login and models, which keeps
        // the model list current without a separate check.
        let live = st.process.as_mut().unwrap();
        if !live.reported {
            live.reported = true;
            self.report(
                State::Ready {
                    probe,
                    from_chat: true,
                },
                &request.connection,
            );
        }
        // Controls go before input or parked results.
        let live = st.process.as_mut().unwrap();
        if let Some(id) = &request.session_id {
            if let Some(e) = self.0.entries.lock().unwrap().get(id) {
                e.bind(&live.session);
            }
        }
        // A claimed spare served another session's request when it started.
        *live.handler.session.lock().unwrap() = request.session_id.clone();
        if live.model != request.model {
            live.session.set_model(&request.model).await?;
            live.model = request.model.clone();
        }
        if live.effort != request.effort {
            live.session.set_effort(request.effort.as_deref()).await?;
            live.effort = request.effort.clone();
        }
        // The session's mode (D113): Claude Code started in it, or is
        // switched to it now. A refusal (auto mode its account or model
        // doesn't allow) leaves Claude Code's mode as it was, and the turn
        // goes on in it: the user is told why.
        if live.own {
            if let Some(m) = &request.permission_mode {
                let session = live.session.clone();
                if session.mode().as_deref() != Some(m.as_str()) {
                    if let Err(e) = session.set_permission_mode(m).await {
                        if let Some(id) = &request.session_id {
                            self.0
                                .mode_notices
                                .lock()
                                .unwrap()
                                .insert(id.clone(), mode_refused(m, &e));
                        }
                    }
                }
            }
        }
        let live = st.process.as_mut().unwrap();
        Ok((live.session.clone(), live.pending.clone()))
    }

    /// Show the next turn Claude Code started by itself (D109), as the
    /// reply to `request`'s history (which ends with the reports it took):
    /// one left from a stopped process, else the running process's, read
    /// from its first message and, while it runs, as it comes. Nothing is
    /// sent; cancelling interrupts it (sparing background agents), and its
    /// drained transcript then owns the partial reply, as for any turn.
    /// Telchar's tools are never called from it (they were refused).
    ///
    /// Once taken, the turn is recorded whatever happens next: completed,
    /// or interrupted as far as it got (cancelled, its process gone, or
    /// cut by a stop before it was shown), with its reports, so a retry
    /// never shows it, or another turn, under the same reports again.
    async fn adopt(
        &self,
        entry: &Entry,
        st: &mut EntryState,
        request: &Request,
        emit: &mut (dyn FnMut(&Value) + Send),
        cancel: &mut Cancel,
    ) -> Result<(), String> {
        let Some(session_id) = &request.session_id else {
            return Err(NOTHING_TO_SHOW.into());
        };
        if st.process.as_ref().is_some_and(|p| p.session.ended()) {
            self.retire(st, Some(session_id), Why::Exited(None)).await;
        }
        if st.record.is_none() {
            st.record = self.0.records.get(session_id);
        }
        let mut reply = Reply::default();
        let (mut completed, mut interrupted) = (false, false);
        let left = st.leftover.lock().unwrap().pop_front();
        let (claude, mut reports, behind, step) = match left {
            Some(t) => {
                let pending = Pending::default();
                let mut r = Ok(());
                for m in &t.messages {
                    if let Err(e) = observe(m, &[], &pending, &mut reply) {
                        r = Err(e);
                        break;
                    }
                    emit(m);
                }
                if r.is_ok() && t.cut {
                    r = Err(CUT_SHORT.to_string());
                }
                completed = r.is_ok() && t.finished;
                interrupted = !completed;
                (t.claude_session_id, t.reports, t.behind, r)
            }
            None => {
                let Some(live) = st.process.as_ref() else {
                    return Err(NOTHING_TO_SHOW.into());
                };
                let (session, pending) = (live.session.clone(), live.pending.clone());
                let Some((reports, behind)) = session.adopt() else {
                    return Err(NOTHING_TO_SHOW.into());
                };
                let step: Result<(), String> = async {
                    let mut handle = |m: &Value| -> Result<(), String> {
                        observe(m, &[], &pending, &mut reply)?;
                        emit(m);
                        Ok(())
                    };
                    tokio::select! {
                        r = session.read_step(&mut handle, &[]) => r?,
                        _ = cancel.wait() => return Err(CANCELLED.to_string()),
                    };
                    completed = true;
                    Ok(())
                }
                .await;
                if !completed {
                    interrupted = true;
                    if !session.ended() {
                        let _ = interrupt(st).await;
                    }
                }
                (session.id.clone(), reports, behind, step)
            }
        };
        self.resolve(entry, &claude, &mut reports).await;
        // Recorded only on the Claude session the record follows: one left
        // from before a branch is shown, never made the session's.
        let same = st
            .record
            .as_ref()
            .is_none_or(|r| r.claude_session_id == claude);
        if same && (completed || interrupted) {
            let previous: Vec<super::store::Checkpoint> = st
                .record
                .as_ref()
                .and_then(|r| r.history.clone())
                .unwrap_or_default();
            let mut history = history::checkpoints(history::Checkpoints {
                prompt: &request.prompt,
                previous: st.record.as_ref(),
                user_id: reports.iter().rev().find_map(|r| r.claude_uuid.as_deref()),
                reply: if completed { &reply.parts } else { &[] },
                message_id: if completed {
                    reply.message_id.as_deref()
                } else {
                    None
                },
                tool_messages: &reply.tool_messages,
            });
            // In Claude's transcript it came before Telchar's last turn,
            // which Telchar shows first: its reports and reply map to that
            // turn's end, so a branch never starts before a message
            // Telchar's history has.
            if behind {
                let anchor = previous
                    .iter()
                    .rev()
                    .find_map(|c| c.claude_message_id.clone());
                for c in history.iter_mut().skip(previous.len()) {
                    c.claude_message_id = anchor.clone();
                }
            }
            let record = Record {
                claude_session_id: claude,
                history: Some(history),
                interrupted: Some(interrupted && !completed),
            };
            let _ = self.0.records.set(session_id, &record);
            st.record = Some(record);
        }
        step
    }

    #[allow(clippy::too_many_arguments)]
    async fn turn(
        &self,
        entry: &Arc<Entry>,
        st: &mut EntryState,
        request: &Request,
        start: usize,
        continuation: Option<Continuation>,
        emit: &mut (dyn FnMut(&Value) + Send),
        cancel: &mut Cancel,
    ) -> Result<(), String> {
        if let Some(command) = &request.command {
            return self
                .command(st, request, start, continuation, command, emit, cancel)
                .await;
        }
        // Check before opening a process: a rejected rebuild must not pair
        // an empty process with the old record.
        let content = if request.session_id.is_some() || st.record.is_some() {
            history::catch_up(
                &request.prompt,
                continuation.as_ref().map_or(start, |c| c.end),
            )?
        } else {
            history::content(&request.prompt)?
        };
        let (session, pending) = self.open(st, request, cancel).await?;
        let adds_user = continuation.is_none() || !content.is_empty();
        let user_id = adds_user.then(super::uuid);
        let mut reply = Reply::default();
        let mut carried: Vec<Report> = Vec::new();
        let (mut completed, mut interrupted, mut started, mut parked) =
            (false, false, false, false);

        let step: Result<(), String> = async {
            match &continuation {
                None => {
                    // Waiting for a turn Claude Code started by itself can
                    // be called off: then nothing is sent.
                    let sent = session
                        .begin(
                            content,
                            user_id.as_deref().unwrap_or_default(),
                            cancel.wait(),
                        )
                        .await?;
                    if !sent {
                        return Err(CANCELLED.to_string());
                    }
                }
                Some(c) => {
                    if let Some(u) = &user_id {
                        session.add_user(content, u).await?;
                    }
                    for (id, outcome) in &c.results {
                        pending.resolve(id, outcome.clone())?;
                    }
                }
            }
            started = true;
            let tools = &request.tools;
            let mut handle = |m: &Value| -> Result<(), String> {
                observe(m, tools, &pending, &mut reply)?;
                // The turn ends: the reports it took (D109) are recorded
                // after its reply, by Telchar's session, which collects
                // them before it sees the end.
                if m["type"] == "result"
                    && m["parent_tool_use_id"].is_null()
                    && m["subtype"] == "success"
                    && m["is_error"] != true
                {
                    carried.extend(session.take_carried());
                }
                emit(m);
                Ok(())
            };
            let outcome = tokio::select! {
                r = session.read_step(&mut handle, tools) => r?,
                _ = cancel.wait() => {
                    interrupted = true;
                    return Err(CANCELLED.to_string());
                }
            };
            parked = outcome == Step::Tools;
            completed = true;
            Ok(())
        }
        .await;
        if let Some(live) = st.process.as_mut() {
            live.waiting = parked.then(|| reply.waiting.clone());
        }
        // Their copies are read now, never in the stream's reader; Telchar's
        // session collects them once the stream ends.
        if !carried.is_empty() {
            self.resolve(entry, &session.id, &mut carried).await;
            entry
                .carried
                .lock()
                .unwrap()
                .extend(carried.iter().cloned());
        }

        // A tool boundary ends only the Telchar step; the Claude turn
        // waits for the results. Anything else interrupts and drains it.
        if !parked {
            let _ = interrupt(st).await;
        }
        if let Some(session_id) = &request.session_id {
            if started && session.persisted() {
                let history = (completed || interrupted).then(|| {
                    let mut h = history::checkpoints(history::Checkpoints {
                        prompt: &request.prompt,
                        previous: st.record.as_ref(),
                        user_id: user_id.as_deref(),
                        reply: if completed { &reply.parts } else { &[] },
                        message_id: if completed {
                            reply.message_id.as_deref()
                        } else {
                            None
                        },
                        tool_messages: &reply.tool_messages,
                    });
                    // The reports the turn took come right after its reply
                    // in Telchar's history (D109).
                    if completed && !parked {
                        h.extend(report_checkpoint(&carried, reply.message_id.as_deref()));
                    }
                    h
                });
                let record = Record {
                    claude_session_id: session.id.clone(),
                    history,
                    interrupted: Some(interrupted && !completed),
                };
                let _ = self.0.records.set(session_id, &record);
                st.record = Some(record);
            }
        }
        step
    }
}

impl Registry {
    /// Send Claude Code one of its own commands (`/compact`, D119) in the
    /// Claude session that already saw the whole history: alone, as Claude
    /// Code's own input (not composed by Telchar, so Claude Code runs it),
    /// its reply read to its result. Nothing is recorded: Telchar's history
    /// stays as it was, and the next request continues the session.
    #[allow(clippy::too_many_arguments)]
    async fn command(
        &self,
        st: &mut EntryState,
        request: &Request,
        start: usize,
        continuation: Option<Continuation>,
        command: &str,
        emit: &mut (dyn FnMut(&Value) + Send),
        cancel: &mut Cancel,
    ) -> Result<(), String> {
        if continuation.is_some() {
            return Err(COMMAND_MID_TURN.into());
        }
        if st.record.is_none() {
            return Err(COMMAND_NO_SESSION.into());
        }
        if !history::catch_up(&request.prompt, start)?.is_empty() {
            return Err(COMMAND_BEHIND.into());
        }
        let (session, pending) = self.open(st, request, cancel).await?;
        let mut reply = Reply::default();
        let mut completed = false;
        let step: Result<(), String> = async {
            let sent = session.begin_command(command, cancel.wait()).await?;
            if !sent {
                return Err(CANCELLED.to_string());
            }
            let tools = &request.tools;
            let mut handle = |m: &Value| -> Result<(), String> {
                observe(m, tools, &pending, &mut reply)?;
                emit(m);
                Ok(())
            };
            tokio::select! {
                r = session.read_step(&mut handle, &[]) => r?,
                _ = cancel.wait() => return Err(CANCELLED.to_string()),
            };
            completed = true;
            Ok(())
        }
        .await;
        if !completed {
            let _ = interrupt(st).await;
        }
        step
    }
}

/// What [`Registry::unseen`] found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Unseen {
    pub start: usize,
    pub chars: usize,
}

/// Why `/compact` can't go to Claude Code (D119): background agents run
/// and the history changed, which needs a new process; it can run once
/// they end.
pub const COMMAND_HELD: &str = "Claude Code can't compact now: the history changed (an undo or an edit) while background agents run, which needs a new Claude Code process. /compact can run once they end";

/// Why `/compact` can't go to Claude Code (D119): a turn of Telchar's
/// waits there for its tools' results.
pub const COMMAND_MID_TURN: &str =
    "Claude Code is still in the middle of a turn: /compact can run once it ends";
/// Why `/compact` can't go to Claude Code: it has no session for this one.
pub const COMMAND_NO_SESSION: &str = "Claude Code has no conversation to compact yet";
/// Why `/compact` can't go to Claude Code: the history has messages it
/// hasn't seen (another model's turns, an undo), which only a prompt
/// gives it.
pub const COMMAND_BEHIND: &str =
    "Claude Code hasn't seen the latest history yet: send a prompt first, then /compact";

/// The checkpoint of the message Telchar records for `reports` (see
/// [`report::message`]) right after the reply of the turn that took them,
/// mapped to that reply (`reply_id`): in Claude's transcript the
/// notification came before the reply, so a branch from the report's own
/// copy would leave out the reply (and the prompt, when it came first)
/// that Telchar's history has before it. None without reports.
fn report_checkpoint(
    reports: &[Report],
    reply_id: Option<&str>,
) -> Option<super::store::Checkpoint> {
    if reports.is_empty() {
        return None;
    }
    let msgs = history::from_messages(&[report::message(reports)]);
    let g = history::groups(&msgs, &[]).into_iter().next()?;
    Some(super::store::Checkpoint {
        hash: g.hash,
        claude_message_id: reply_id.map(str::to_string),
    })
}

/// What a step keeps from each message: the reply's text and Telchar
/// tool calls (each noted as waiting), and which transcript message holds
/// each tool result. Fails closed when Telchar's tool server did not
/// connect: Claude never falls back to its own tools.
fn observe(
    m: &Value,
    offered: &[ToolSpec],
    pending: &Pending,
    reply: &mut Reply,
) -> Result<(), String> {
    if m["type"] == "system" && m["subtype"] == "init" && !offered.is_empty() {
        let connected = m["mcp_servers"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|s| s["name"] == tools::SERVER && s["status"] == "connected");
        if !connected {
            return Err("The Telchar tool server did not connect to Claude Code".into());
        }
    }
    let uuid = m["uuid"].as_str().unwrap_or_default();
    if m["type"] == "assistant"
        && m["parent_tool_use_id"].is_null()
        && m["error"].is_null()
        && reply.seen.insert(uuid.to_string())
    {
        reply.message_id = Some(uuid.to_string());
        for part in m["message"]["content"].as_array().into_iter().flatten() {
            match part["type"].as_str() {
                Some("text") => reply.parts.push(ReplyPart::Text(
                    part["text"].as_str().unwrap_or_default().into(),
                )),
                Some("tool_use") => {
                    let called = part["name"].as_str().unwrap_or_default();
                    let id = part["id"].as_str().unwrap_or_default();
                    let name = tools::original(called, offered);
                    if name.is_none() && called.starts_with(tools::PREFIX) {
                        // A tool removed since this process started is still
                        // on its server; answer here so the turn goes on.
                        pending.expect(id, called)?;
                        pending.resolve(id, tools::error_outcome(tools::REMOVED))?;
                    }
                    let Some(name) = name else {
                        continue;
                    };
                    pending.expect(id, called)?;
                    reply.waiting.push(id.to_string());
                    reply.parts.push(ReplyPart::Call {
                        id: id.into(),
                        name: name.into(),
                        input: part["input"].clone(),
                    });
                }
                _ => {}
            }
        }
    }
    if m["type"] == "user" && !uuid.is_empty() {
        for part in m["message"]["content"].as_array().into_iter().flatten() {
            if part["type"] == "tool_result" {
                if let Some(t) = part["tool_use_id"].as_str() {
                    reply.tool_messages.insert(t.into(), uuid.into());
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
#[path = "registry_tests.rs"]
mod tests;
