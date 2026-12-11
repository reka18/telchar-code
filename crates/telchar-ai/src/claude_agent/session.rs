//! One chat's `claude` and its turns (OpenCode's `ClaudeSession`).
//!
//! A Claude turn can outlive a Telchar step: at a tool call the step
//! ends while the turn waits for the results, which the next step hands
//! over. One reader takes every message, so a cancelled turn still drains
//! to its result before another starts.
//!
//! The reader also takes what comes between Telchar's turns (D109): Claude
//! Code's task events, which feed the process's task table ([`Board`]),
//! and the turn Claude Code starts by itself when a background agent ends
//! ([`Router`]). That turn is never filed into Telchar's: a turn Telchar
//! begins waits for it to end, and its messages never reach Telchar's
//! reader.

use super::probe::{version_error_at, Probe};
use super::process::{Guard, Handler, Process, Spawn};
use super::query::Launch;
use super::relay::By;
use super::report::{self, Report};
use super::tasks::{self, Table, Task};
use super::tools;
use crate::ToolSpec;
use serde_json::{json, Value};
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::{watch, Notify, OnceCell};

#[derive(Default)]
struct Turn {
    messages: VecDeque<Value>,
    finished: bool,
    /// The uuid of the user message that began it, when Telchar sent one.
    uuid: Option<String>,
    /// A message stamped with [`Turn::uuid`] arrived: Claude Code is
    /// answering it.
    bound: bool,
}

/// What a process runs besides Telchar's turn, shared by its reader, its
/// control handler and the registry: the task table, whether Telchar's
/// turn is open, and a signal for each change.
#[derive(Debug)]
pub(crate) struct Board {
    tasks: Mutex<Table>,
    turn_open: AtomicBool,
    /// A Claude-started turn is running (see [`Router`]).
    own_turn: AtomicBool,
    changed: watch::Sender<u64>,
    /// The tool calls read so far: `true` for one in Telchar's turn, `false`
    /// for one in a turn Claude Code started by itself.
    calls: Mutex<HashMap<String, bool>>,
    /// Woken when a call is read.
    seen: Notify,
    /// Bumped with [`Board::changed`]: the registry's signal for the
    /// session the process serves, which outlives the process (D109).
    link: Mutex<Option<Arc<watch::Sender<u64>>>>,
    /// Since when a background task's report waits for the turn Claude
    /// Code starts with it (none while Telchar's turn runs, which takes
    /// it): the turn is expected for [`REPORT_GRACE`] (D109).
    expecting: Mutex<Option<std::time::Instant>>,
}

/// How long after a background task's end, with no turn running, the turn
/// Claude Code starts with its report is waited for: a front end that sees
/// the last agent end keeps watching that long, so it shows the turn.
pub const REPORT_GRACE: std::time::Duration = std::time::Duration::from_secs(15);

/// The most calls [`Board`] remembers before it starts over.
const MAX_CALLS: usize = 4096;

impl Default for Board {
    fn default() -> Self {
        Board {
            tasks: Mutex::default(),
            turn_open: AtomicBool::new(false),
            own_turn: AtomicBool::new(false),
            changed: watch::channel(0).0,
            calls: Mutex::default(),
            seen: Notify::new(),
            link: Mutex::default(),
            expecting: Mutex::default(),
        }
    }
}

impl Board {
    fn bump(&self) {
        self.changed.send_modify(|g| *g = g.wrapping_add(1));
        if let Some(l) = self.link.lock().unwrap().as_ref() {
            l.send_modify(|g| *g = g.wrapping_add(1));
        }
    }

    /// Bump `to` too at each change from now on (the session's signal).
    pub fn link(&self, to: Arc<watch::Sender<u64>>) {
        *self.link.lock().unwrap() = Some(to);
        self.bump();
    }

    /// A turn Claude Code started by itself runs now.
    pub fn own_running(&self) -> bool {
        self.own_turn.load(Ordering::SeqCst)
    }

    /// Something may yet start a turn by itself: a running background task
    /// of any kind (its end is reported to the model), or a turn Claude
    /// Code started by itself running now.
    pub fn wakeful(&self) -> bool {
        self.own_turn.load(Ordering::SeqCst)
            || self.expecting_report()
            || self
                .tasks
                .lock()
                .unwrap()
                .all()
                .iter()
                .any(|t| t.running && t.background && t.parent.is_none())
    }

    /// What a one-shot caller (`telchar run`, a headless agent's request)
    /// waits for before it ends (D109): a running background agent or
    /// workflow the main conversation started (never a background shell
    /// or monitor, which may never end), a turn Claude Code started by
    /// itself running, or one a report is expected to start.
    pub fn settling(&self) -> bool {
        self.own_turn.load(Ordering::SeqCst)
            || self.expecting_report()
            || self
                .tasks
                .lock()
                .unwrap()
                .all()
                .iter()
                .any(|t| t.holds() && t.parent.is_none())
    }

    /// A background task's report waits, within [`REPORT_GRACE`], for the
    /// turn Claude Code starts with it.
    pub fn expecting_report(&self) -> bool {
        self.expecting
            .lock()
            .unwrap()
            .is_some_and(|t| t.elapsed() < REPORT_GRACE)
    }

    /// The running background agents and workflows, oldest first.
    pub fn agents(&self) -> Vec<Task> {
        self.tasks.lock().unwrap().agents()
    }

    /// Every task this process ran, oldest first.
    pub fn tasks(&self) -> Vec<Task> {
        self.tasks.lock().unwrap().all()
    }

    /// The description of running background agent `id`, if it is one.
    #[cfg(test)]
    pub fn background_agent(&self, id: &str) -> Option<String> {
        self.tasks.lock().unwrap().background_agent(id)
    }

    /// Telchar's turn is open: begun, and its result not yet read.
    pub fn turn_open(&self) -> bool {
        self.turn_open.load(Ordering::SeqCst)
    }

    /// Telchar's turn is the one running: open, with no turn Claude Code
    /// started by itself going on before it.
    pub fn turn_bound(&self) -> bool {
        self.turn_open() && !self.own_turn.load(Ordering::SeqCst)
    }

    /// Whose turn the tool call `id` was read in: `true` Telchar's, `false`
    /// one Claude Code started by itself; `None` when not read (yet).
    pub fn call(&self, id: &str) -> Option<bool> {
        self.calls.lock().unwrap().get(id).copied()
    }

    /// [`Board::call`], waiting up to `within` for the reader to read the
    /// message with the call (a control request can overtake it).
    pub async fn classified(&self, id: &str, within: std::time::Duration) -> Option<bool> {
        if id.is_empty() {
            return None;
        }
        let wait = async {
            loop {
                let notified = self.seen.notified();
                tokio::pin!(notified);
                notified.as_mut().enable();
                if let Some(c) = self.call(id) {
                    return c;
                }
                notified.await;
            }
        };
        tokio::time::timeout(within, wait).await.ok()
    }

    fn note_calls(&self, m: &Value, telchar: bool) {
        if m["type"] != "assistant" {
            return;
        }
        let ids: Vec<String> = m["message"]["content"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|p| p["type"] == "tool_use")
            .filter_map(|p| p["id"].as_str().map(str::to_string))
            .collect();
        if ids.is_empty() {
            return;
        }
        let mut calls = self.calls.lock().unwrap();
        if calls.len() + ids.len() > MAX_CALLS {
            calls.clear();
        }
        for id in ids {
            calls.insert(id, telchar);
        }
        drop(calls);
        self.seen.notify_waiters();
    }

    /// Who a prompt or call with `agent_id` comes from (D109):
    ///
    /// - no agent: the turn on screen while Telchar's turn runs, else a
    ///   turn Claude Code started by itself;
    /// - an agent running under a background agent or workflow (itself or
    ///   one above it): that background agent's, headed with the asker's
    ///   own description;
    /// - a foreground agent whose chain a call in Telchar's running turn
    ///   started: the turn on screen;
    /// - any other agent the table knows (a workflow's, or one a turn
    ///   Claude Code started by itself started): a background agent's;
    /// - an id no task has (a forged one): the turn on screen while
    ///   Telchar's turn runs, else nobody's Telchar can name.
    pub fn by(&self, agent_id: Option<&str>) -> By {
        let bound = self.turn_bound();
        let Some(a) = agent_id.filter(|a| !a.is_empty()) else {
            return if bound { By::Turn } else { By::Own };
        };
        let t = self.tasks.lock().unwrap();
        let Some(task) = t.get(a) else {
            return if bound { By::Turn } else { By::Other };
        };
        let named = |fallback: &Task| {
            if task.description.is_empty() {
                fallback.description.clone()
            } else {
                task.description.clone()
            }
        };
        if let Some(bg) = t.under_background(a) {
            return By::Agent(named(bg));
        }
        let root = t.root(a).unwrap_or(task);
        let in_turn = root.tool_use_id.as_deref().and_then(|u| self.call(u)) == Some(true);
        if bound && in_turn && task.running {
            By::Turn
        } else {
            By::Agent(named(root))
        }
    }

    /// Note why Telchar stops task `id`.
    pub fn set_why(&self, id: &str, why: &str) {
        self.tasks.lock().unwrap().set_why(id, why);
        self.bump();
    }

    /// [`Table::clear_why`].
    pub fn clear_why(&self, id: &str) {
        self.tasks.lock().unwrap().clear_why(id);
        self.bump();
    }

    /// Something keeps the process busy without Telchar's turn: a running
    /// background agent or workflow, or a turn Claude Code started itself.
    pub fn busy(&self) -> bool {
        self.own_turn.load(Ordering::SeqCst) || self.tasks.lock().unwrap().holding() > 0
    }

    /// Bumped at each change of the tasks or of Claude-started turns.
    pub fn watch(&self) -> watch::Receiver<u64> {
        self.changed.subscribe()
    }
}

/// Which turn a message belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Dest {
    /// Telchar's open turn.
    Turn,
    /// A turn Claude Code started by itself.
    Own,
    /// Neither: between turns, or a task event (the task table has it).
    Drop,
    /// The result of a Claude-started turn that consumed Telchar's user
    /// message: it ends Telchar's turn, the turn's held messages first.
    Fold,
}

/// Tells which turn each message belongs to (D109).
///
/// Claude Code starts a turn by itself when a background agent ends (or a
/// queued notification comes due). Such a turn has no user message on
/// stdout, and its messages carry no `user_message_uuid`, which Claude Code
/// stamps on the first stream event, the first assistant message and the
/// result of a turn a user message started.
///
/// - With no Telchar turn open, a message that opens a turn (a top-level
///   `message_start`, assistant message or result) begins a Claude-started
///   turn, which lasts until its result.
/// - With Telchar's turn open but not yet answered (no message stamped with
///   its uuid seen), a turn-opening message stamped otherwise, or unstamped
///   from a Claude Code that stamps (it stamped any earlier message), is a
///   Claude-started turn that began before Telchar's user message was
///   taken: it goes on to its own result, and Telchar's turn after it.
/// - A Claude-started turn can fold Telchar's user message in between tool
///   rounds. Claude Code 2.1.337 says so only in that turn's result, whose
///   `user_message_uuids` lists every user message the turn consumed (and
///   whose `user_message_uuid` is the last of them): such a result ends
///   Telchar's turn, with the whole of the Claude-started turn as its
///   reply, since where the fold fell can't be told. A turn-opening frame
///   naming Telchar's uuid (`user_message_uuid`, or in its
///   `user_message_uuids`) binds Telchar's turn from there.
///
/// A Claude Code that never stamps (older than these fields) is read as
/// before: everything while a turn is open is that turn's.
#[derive(Debug, Default)]
pub(crate) struct Router {
    /// This Claude Code stamps `user_message_uuid`.
    stamps: bool,
    /// A Claude-started turn is running.
    pub own: bool,
    /// Claude-started turns that ended.
    pub own_turns: u64,
}

/// The most messages of a Claude-started turn kept with their stream
/// events; past it only whole messages are kept (see [`OwnTurn::push`]).
const MAX_HELD: usize = 10_000;

/// The most Claude-started turns a process keeps for showing; past it the
/// oldest go.
pub(crate) const MAX_OWN_TURNS: usize = 16;

/// A turn Claude Code started by itself (D109), kept until Telchar shows
/// it as a resumed turn ([`Session::adopt`]), or until its result turns
/// out to answer Telchar's turn ([`Dest::Fold`]).
#[derive(Debug, Default)]
pub(crate) struct OwnTurn {
    pub messages: VecDeque<Value>,
    pub finished: bool,
    /// The background tasks' reports it took (see [`Report`]).
    pub reports: Vec<Report>,
    /// Past [`MAX_HELD`] messages its stream events were let go: the whole
    /// messages say the same.
    trimmed: bool,
    /// The Claude session it belongs to.
    pub claude_session_id: String,
    /// A turn of Telchar's started after it: in Claude's transcript it
    /// comes before that turn, though Telchar shows it after.
    pub behind: bool,
    /// Its process stopped before it ended: it is kept as far as it got.
    pub cut: bool,
}

impl OwnTurn {
    /// Keep one of its messages, bounded: past [`MAX_HELD`] its stream
    /// events go (a reader then shows the whole messages), and past twice
    /// that only its result is kept.
    fn push(&mut self, m: Value) {
        let stream = m["type"] == "stream_event";
        if self.messages.len() >= MAX_HELD && !self.trimmed {
            self.messages.retain(|m| m["type"] != "stream_event");
            self.trimmed = true;
        }
        if self.trimmed && stream {
            return;
        }
        if self.messages.len() >= 2 * MAX_HELD && m["type"] != "result" {
            return;
        }
        self.messages.push_back(m);
    }
}

/// The view of Telchar's turn [`Router::route`] needs.
#[derive(Debug, Clone, Default)]
pub(crate) struct Open {
    pub uuid: Option<String>,
    pub bound: bool,
}

/// `m` names Telchar's user message `uuid`: as its `user_message_uuid`, or
/// in its `user_message_uuids` (Claude Code 2.1.337 lists there every user
/// message a turn consumed, folded ones included).
fn names(m: &Value, uuid: Option<&str>) -> bool {
    let Some(u) = uuid else {
        return false;
    };
    m["user_message_uuid"].as_str() == Some(u)
        || m["user_message_uuids"]
            .as_array()
            .is_some_and(|a| a.iter().any(|x| x.as_str() == Some(u)))
}

/// `m` carries Claude Code's stamps at all.
fn stamped(m: &Value) -> bool {
    m["user_message_uuid"]
        .as_str()
        .is_some_and(|s| !s.is_empty())
        || m["user_message_uuids"].is_array()
}

fn top(m: &Value) -> bool {
    m["parent_tool_use_id"].is_null() && m.get("agent_id").is_none_or(Value::is_null)
}

/// A message only a turn's start (or its end) sends.
fn opens(m: &Value) -> bool {
    top(m)
        && match m["type"].as_str() {
            Some("assistant") | Some("result") => true,
            Some("stream_event") => m["event"]["type"] == "message_start",
            _ => false,
        }
}

impl Router {
    /// Where `m` goes, with `open` Telchar's open turn, if any (updated
    /// when the message binds it).
    pub fn route(&mut self, m: &Value, open: Option<&mut Open>) -> Dest {
        if tasks::is_task_event(m) {
            return Dest::Drop;
        }
        let stamp = stamped(m);
        if stamp {
            self.stamps = true;
        }
        let is_result = m["type"] == "result" && top(m);
        if self.own {
            // Telchar's user message folded into it: its result answers
            // Telchar's turn, and a frame naming it begins Telchar's reply.
            if let Some(o) = open {
                if names(m, o.uuid.as_deref()) {
                    o.bound = true;
                    self.end_own();
                    return if is_result { Dest::Fold } else { Dest::Turn };
                }
            }
            if is_result {
                self.end_own();
            }
            return Dest::Own;
        }
        let Some(o) = open else {
            if opens(m) {
                self.own = !is_result;
                if is_result {
                    self.own_turns += 1;
                }
                return Dest::Own;
            }
            return Dest::Drop;
        };
        if o.bound {
            return Dest::Turn;
        }
        if names(m, o.uuid.as_deref()) {
            o.bound = true;
            return Dest::Turn;
        }
        if o.uuid.is_some() && opens(m) && (stamp || self.stamps) {
            return self.foreign(is_result);
        }
        Dest::Turn
    }

    fn foreign(&mut self, is_result: bool) -> Dest {
        if is_result {
            self.own_turns += 1;
        } else {
            self.own = true;
        }
        Dest::Own
    }

    fn end_own(&mut self) {
        self.own = false;
        self.own_turns += 1;
    }
}

#[derive(Default)]
struct State {
    turn: Option<Turn>,
    router: Router,
    /// The Claude session this process runs.
    claude_id: String,
    /// Claude-started turns not shown yet, oldest first (D109).
    own: VecDeque<OwnTurn>,
    /// The running Claude-started turn is shown: its messages go to
    /// [`State::turn`].
    adopted_running: bool,
    /// Background tasks' reports no turn took yet.
    pending_reports: Vec<Report>,
    /// The turn shown last came before a turn of Telchar's in Claude's
    /// transcript ([`OwnTurn::behind`]).
    adopted_behind: bool,
    /// The reports Telchar's last turn took (a notification Claude Code
    /// folded into it), until the registry takes them.
    carried: Vec<Report>,
    ended: bool,
    /// How it ended, once it did: its exit code, `None` for a signal.
    exit: Option<Option<i32>>,
    failure: Option<String>,
    initialized: bool,
    persisted: bool,
    stopping: bool,
    /// The start-up answer said the hooks it carried were registered.
    hooks_applied: bool,
    /// Claude Code's permission mode as it last said (D113): its start-up
    /// answer's `current_permission_mode`, a `system` message's
    /// `permissionMode` (`init`, `status`), or its answer to a mode change.
    mode: Option<String>,
    /// Started with Claude Code's own tools and not read-only: the only
    /// process whose mode is the session's, and the only one Telchar
    /// switches (D113).
    mode_settable: bool,
    /// Started with Claude Code's own tools (a read-only run included):
    /// what it says its mode is counts.
    mode_own: bool,
}

impl State {
    /// Open Telchar's turn for user message `uuid` (empty: a command's,
    /// which takes every message to its result). Claude-started turns not
    /// shown yet came before it in Claude's transcript ([`OwnTurn::behind`])
    /// unless it's a command (`/compact`, D119): that adds nothing to
    /// Telchar's history for them to come before.
    fn open_turn(&mut self, uuid: &str, command: bool) {
        self.turn = Some(Turn {
            uuid: (!uuid.is_empty()).then(|| uuid.to_string()),
            ..Turn::default()
        });
        if !command {
            for t in self.own.iter_mut() {
                t.behind = true;
            }
        }
    }

    fn turn_open(&self) -> bool {
        self.turn.as_ref().is_some_and(|t| !t.finished)
    }

    /// See [`Session::adoptable`].
    fn adoptable(&self) -> Option<Vec<Report>> {
        if self.turn_open() || self.adopted_running {
            return None;
        }
        self.own.front().map(|t| t.reports.clone())
    }

    /// See [`Session::adopt`].
    fn adopt(&mut self) -> Option<Vec<Report>> {
        if self.turn_open() || self.adopted_running {
            return None;
        }
        let t = self.own.pop_front()?;
        self.adopted_running = !t.finished && !self.ended;
        self.adopted_behind = t.behind;
        self.turn = Some(Turn {
            messages: t.messages,
            finished: t.finished || self.ended,
            uuid: None,
            bound: true,
        });
        Some(t.reports)
    }
}

/// What a step ended with.
#[derive(Debug, Clone, PartialEq)]
pub enum Step {
    /// The reply called Telchar's tools; the turn waits for their results.
    Tools,
    /// The turn's result.
    Result(Value),
}

pub(crate) struct Session {
    pub id: String,
    process: Arc<Process>,
    state: Arc<Mutex<State>>,
    wake: Arc<Notify>,
    ready: watch::Receiver<Option<Result<Probe, String>>>,
    stopped: OnceCell<()>,
    board: Arc<Board>,
}

/// The report Claude Code gives its model for `m`, when `m` is the end of
/// a background task the main conversation started (a nested agent's goes
/// to the agent that started it, a foreground one's is its call's result).
fn report_of(m: &Value, table: &Table) -> Option<Report> {
    if m["type"] != "system" || m["subtype"] != "task_notification" {
        return None;
    }
    if m["summary_ends_in_waiting_note"] == true || m["waiting_on_agents"] == true {
        return None;
    }
    let task = table.get(m["task_id"].as_str()?)?;
    if !task.background || task.parent.is_some() {
        return None;
    }
    Some(Report::from_event(m, &task.description, &task.kind))
}

/// The running (unfinished) Claude-started turn, taken off the queue.
fn pop_running(q: &mut VecDeque<OwnTurn>) -> Option<OwnTurn> {
    if q.back().is_some_and(|t| !t.finished) {
        q.pop_back()
    } else {
        None
    }
}

/// The permission mode a top-level `system` message (`init`, `status`)
/// says Claude Code is in (D113).
fn reported_mode(m: &Value) -> Option<String> {
    if m["type"] != "system" || !m["parent_tool_use_id"].is_null() {
        return None;
    }
    m["permissionMode"]
        .as_str()
        .filter(|s| valid_mode(s))
        .map(str::to_string)
}

/// A mode name as Claude Code writes them: a short word of letters, never
/// text to show as it came.
fn valid_mode(s: &str) -> bool {
    !s.is_empty() && s.len() <= 32 && s.bytes().all(|b| b.is_ascii_alphabetic())
}

fn bounded_push(v: &mut Vec<Report>, r: Report) {
    if v.len() >= report::MAX_REPORTS {
        v.remove(0);
    }
    v.push(r);
}

/// Take one message into the state: the task table, then the turn it
/// belongs to.
fn take(s: &mut State, board: &Board, m: Value) {
    let kind = m["type"].as_str().unwrap_or_default().to_string();
    if let Some(mode) = reported_mode(&m) {
        s.mode = Some(mode);
    }
    if kind == "assistant" || kind == "result" {
        s.persisted = true;
    }
    let mut changed = {
        let mut table = board.tasks.lock().unwrap();
        let change = table.apply(&m).is_some();
        if let Some(r) = report_of(&m, &table) {
            bounded_push(&mut s.pending_reports, r);
        }
        change
    };
    let open_turn = s.turn.as_mut().filter(|t| !t.finished);
    let mut view = open_turn.as_ref().map(|t| Open {
        uuid: t.uuid.clone(),
        bound: t.bound,
    });
    let was_own = s.router.own;
    let dest = s.router.route(&m, view.as_mut());
    match dest {
        Dest::Turn | Dest::Fold => board.note_calls(&m, true),
        Dest::Own => board.note_calls(&m, false),
        Dest::Drop => {}
    }
    // A Claude-started turn begins: it takes the reports waiting (D109).
    if dest == Dest::Own && !was_own {
        s.adopted_running = false;
        let reports = std::mem::take(&mut s.pending_reports);
        if s.own.len() >= MAX_OWN_TURNS {
            s.own.pop_front();
        }
        s.own.push_back(OwnTurn {
            reports,
            claude_session_id: s.claude_id.clone(),
            ..OwnTurn::default()
        });
        changed = true;
    }
    let own_result = kind == "result" && top(&m);
    match dest {
        Dest::Own if s.adopted_running => {
            // Shown as it runs: Telchar's reader reads it.
            if let Some(t) = s.turn.as_mut() {
                t.messages.push_back(m.clone());
                if own_result {
                    t.finished = true;
                }
            }
            if own_result {
                s.adopted_running = false;
            }
        }
        Dest::Own => {
            if let Some(t) = s.own.back_mut() {
                t.push(m.clone());
                if own_result {
                    t.finished = true;
                    changed = true;
                }
            }
        }
        // It took Telchar's message in: the whole turn is Telchar's reply,
        // and its reports Telchar's turn's.
        Dest::Fold => {
            if let Some(t) = pop_running(&mut s.own) {
                s.carried.extend(t.reports);
                if let Some(turn) = s.turn.as_mut().filter(|t| !t.finished) {
                    turn.messages.extend(t.messages);
                }
            }
        }
        // A frame naming Telchar's message ended it: Telchar's turn from
        // here, with its reports.
        Dest::Turn if was_own && !s.router.own => {
            if let Some(t) = pop_running(&mut s.own) {
                s.carried.extend(t.reports);
            }
        }
        _ => {}
    }
    let open_turn = s.turn.as_mut().filter(|t| !t.finished);
    if let (Some(t), Some(v)) = (open_turn, view) {
        t.bound = v.bound;
        if matches!(dest, Dest::Turn | Dest::Fold) {
            t.messages.push_back(m);
            if kind == "result" {
                t.finished = true;
                // What ended before it is told in it (D109).
                let pending = std::mem::take(&mut s.pending_reports);
                s.carried.extend(pending);
                if s.carried.len() > report::MAX_REPORTS {
                    let excess = s.carried.len() - report::MAX_REPORTS;
                    s.carried.drain(..excess);
                }
            }
        }
    }
    if was_own != s.router.own || (dest == Dest::Own && kind == "result") {
        board.own_turn.store(s.router.own, Ordering::SeqCst);
        changed = true;
    }
    let open = s.turn_open();
    if board.turn_open.swap(open, Ordering::SeqCst) != open {
        changed = true;
    }
    {
        let mut e = board.expecting.lock().unwrap();
        let expecting = !s.pending_reports.is_empty() && !open && !s.router.own;
        match (expecting, e.is_some()) {
            (true, false) => *e = Some(std::time::Instant::now()),
            (false, true) => *e = None,
            _ => {}
        }
    }
    if changed {
        board.bump();
    }
}

impl Session {
    pub fn start(
        launch: &Launch,
        handler: Arc<dyn Handler>,
        guard: Option<Guard>,
        board: Arc<Board>,
    ) -> Result<Session, String> {
        let id = launch
            .resume
            .clone()
            .or_else(|| launch.session_id.clone())
            .unwrap_or_default();
        let process = Arc::new(Process::start(
            Spawn {
                executable: launch.executable.clone(),
                args: launch.args(),
                env: launch.environment(),
                cwd: launch.directory.clone(),
            },
            handler,
            guard,
        )?);
        // The mode it was started in, until it says otherwise (D113).
        let mode = match &launch.own {
            Some(o) if o.read_only => Some("plan".to_string()),
            Some(_) => launch
                .permission_mode
                .clone()
                .filter(|m| super::query::settable(m)),
            None => None,
        };
        let state = Arc::new(Mutex::new(State {
            claude_id: id.clone(),
            mode,
            mode_settable: launch.own.as_ref().is_some_and(|o| !o.read_only),
            mode_own: launch.own.is_some(),
            ..State::default()
        }));
        let wake = Arc::new(Notify::new());
        let (ready_tx, ready) = watch::channel(None);
        {
            let process = process.clone();
            let state = state.clone();
            let init = launch.initialize();
            let executable = launch.executable.clone();
            tokio::spawn(async move {
                let r = process.request(init).await.and_then(|init| {
                    if init["hooks_applied"] == true {
                        state.lock().unwrap().hooks_applied = true;
                    }
                    if let Some(m) = init["current_permission_mode"]
                        .as_str()
                        .filter(|m| valid_mode(m))
                    {
                        state.lock().unwrap().mode = Some(m.to_string());
                    }
                    let probe = Probe::from_init(&init);
                    if let Some(e) = version_error_at(probe.version.as_deref(), &executable) {
                        return Err(e);
                    }
                    Ok(probe)
                });
                if r.is_ok() {
                    state.lock().unwrap().initialized = true;
                }
                let _ = ready_tx.send(Some(r));
            });
        }
        // The only reader, cancelled turns and what comes between turns
        // included.
        {
            let process = process.clone();
            let state = state.clone();
            let wake = wake.clone();
            let board = board.clone();
            tokio::spawn(async move {
                while let Some(m) = process.recv().await {
                    take(&mut state.lock().unwrap(), &board, m);
                    wake.notify_waiters();
                }
                let exit = process.exited().await;
                let mut s = state.lock().unwrap();
                s.ended = true;
                s.exit = Some(exit.code);
                s.failure = exit.error();
                if let Some(t) = s.turn.as_mut() {
                    t.finished = true;
                }
                // Nothing the process ran outlives it.
                s.router.own = false;
                s.adopted_running = false;
                board.tasks.lock().unwrap().end_all("stopped");
                board.own_turn.store(false, Ordering::SeqCst);
                board.turn_open.store(false, Ordering::SeqCst);
                drop(s);
                board.bump();
                wake.notify_waiters();
            });
        }
        Ok(Session {
            id,
            process,
            state,
            wake,
            ready,
            stopped: OnceCell::new(),
            board,
        })
    }

    /// What the process runs besides Telchar's turn.
    pub fn board(&self) -> &Arc<Board> {
        &self.board
    }

    /// Busy without Telchar's turn (see [`Board::busy`]); never once it
    /// ended.
    pub fn busy(&self) -> bool {
        !self.ended() && self.board.busy()
    }

    /// The reports of the turn Claude Code started by itself that is next
    /// to be shown (D109), when one waits and no turn of Telchar's (or one
    /// being shown) runs.
    pub fn adoptable(&self) -> Option<Vec<Report>> {
        self.state.lock().unwrap().adoptable()
    }

    /// Show the next turn Claude Code started by itself: [`Session::read_step`]
    /// then reads it, from its first message, as Telchar's own (the rest as
    /// it comes, when it still runs). Its reports, or `None` when none
    /// waits or a turn runs.
    /// Also whether it came before a turn of Telchar's in Claude's
    /// transcript ([`OwnTurn::behind`]).
    pub fn adopt(&self) -> Option<(Vec<Report>, bool)> {
        let mut s = self.state.lock().unwrap();
        let reports = s.adopt()?;
        let behind = s.adopted_behind;
        let open = s.turn_open();
        drop(s);
        self.board.turn_open.store(open, Ordering::SeqCst);
        self.board.bump();
        self.wake.notify_waiters();
        Some((reports, behind))
    }

    /// The turns Claude Code started by itself not shown yet, for keeping
    /// past this process (it is being stopped): one still running is kept
    /// as far as it got, marked cut, with its reports.
    pub fn take_own_turns(&self) -> Vec<OwnTurn> {
        let mut s = self.state.lock().unwrap();
        let mut all: Vec<OwnTurn> = s.own.drain(..).collect();
        for t in all.iter_mut().filter(|t| !t.finished) {
            t.cut = true;
            t.finished = true;
        }
        all
    }

    /// The reports Telchar's last turn took, once.
    pub fn take_carried(&self) -> Vec<Report> {
        std::mem::take(&mut self.state.lock().unwrap().carried)
    }

    /// How many turns Claude Code started by itself have ended.
    pub fn own_turns(&self) -> u64 {
        self.state.lock().unwrap().router.own_turns
    }

    /// Wait until no turn Claude Code started by itself is running (at
    /// once when none is, or the process ended). Safe to cancel.
    pub async fn own_turn_over(&self) {
        loop {
            let notified = self.wake.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            {
                let s = self.state.lock().unwrap();
                if !s.router.own || s.ended {
                    return;
                }
            }
            notified.await;
        }
    }

    /// Stop one of Claude Code's tasks (`stop_task`): only a running task
    /// of this process's.
    pub async fn stop_task(&self, task_id: &str) -> Result<(), String> {
        let known = self
            .board
            .tasks
            .lock()
            .unwrap()
            .get(task_id)
            .is_some_and(|t| t.running);
        if !known {
            return Err(format!("No running Claude Code task {task_id}"));
        }
        self.process
            .request(json!({"subtype": "stop_task", "task_id": task_id}))
            .await
            .map(|_| ())
    }

    /// The report the process started with.
    pub async fn ready(&self) -> Result<Probe, String> {
        let mut rx = self.ready.clone();
        loop {
            if let Some(r) = rx.borrow().clone() {
                return r;
            }
            if rx.changed().await.is_err() {
                return Err("Claude Code session has stopped".into());
            }
        }
    }

    /// A turn was ever started on this process: it has carried a
    /// conversation, so it belongs to its session for good.
    pub fn used(&self) -> bool {
        self.state.lock().unwrap().turn.is_some()
    }

    /// Claude Code registered the hooks its start-up request carried
    /// (`hooks_applied`): the guard of Claude Code's own tools runs.
    pub fn hooks_applied(&self) -> bool {
        self.state.lock().unwrap().hooks_applied
    }

    pub fn pid(&self) -> Option<u32> {
        self.process.pid()
    }

    pub fn ended(&self) -> bool {
        self.state.lock().unwrap().ended
    }

    /// How the process ended (once it did): its exit code, `None` when a
    /// signal ended it.
    pub fn exit_code(&self) -> Option<Option<i32>> {
        self.state.lock().unwrap().exit
    }

    /// Telchar began stopping it ([`Session::stop`]).
    pub fn stopping(&self) -> bool {
        self.state.lock().unwrap().stopping
    }

    /// Claude saved something of this session.
    pub fn persisted(&self) -> bool {
        self.state.lock().unwrap().persisted
    }

    /// A turn is still going (a parked tool turn among them).
    pub fn running(&self) -> bool {
        self.state
            .lock()
            .unwrap()
            .turn
            .as_ref()
            .is_some_and(|t| !t.finished)
    }

    fn stopped_error(s: &State) -> String {
        s.failure
            .clone()
            .unwrap_or_else(|| "Claude Code session has stopped".into())
    }

    /// A user message of plain `text`, folded into the running turn ahead
    /// of anything queued: what a comment given with an approval becomes
    /// on Claude Code's route (D112).
    pub(crate) fn follow_up(text: &str) -> Value {
        Self::user(
            vec![json!({"type": "text", "text": text})],
            &super::uuid(),
            true,
        )
    }

    fn user(content: Vec<Value>, uuid: &str, next: bool) -> Value {
        let mut m = json!({
            "type": "user",
            "uuid": uuid,
            "message": {"role": "user", "content": content},
            "parent_tool_use_id": null,
            // Sent exactly as given: Telchar already expanded commands
            // and file references, and adds its own context.
            "client_composed": true,
        });
        if next {
            m["priority"] = json!("next");
        }
        m
    }

    /// Start a turn with this input, once a turn Claude Code started by
    /// itself has ended. `false` when `cancel` came first: nothing was sent.
    pub async fn begin(
        &self,
        content: Vec<Value>,
        uuid: &str,
        cancel: impl std::future::Future<Output = ()>,
    ) -> Result<bool, String> {
        let message = Self::user(content, uuid, false);
        self.begin_with(message, uuid, false, cancel).await
    }

    /// Start a turn that runs one of Claude Code's own commands
    /// (`/compact`, D119): the text alone, as Claude Code's own SDK sends a
    /// prompt, so Claude Code runs it rather than taking it as a message
    /// for the model. The turn takes every message until its result, as
    /// Claude Code may not stamp a command's replies.
    pub async fn begin_command(
        &self,
        command: &str,
        cancel: impl std::future::Future<Output = ()>,
    ) -> Result<bool, String> {
        let message = json!({
            "type": "user",
            "uuid": super::uuid(),
            "message": {"role": "user", "content": command},
            "parent_tool_use_id": null,
        });
        self.begin_with(message, "", true, cancel).await
    }

    async fn begin_with(
        &self,
        message: Value,
        uuid: &str,
        command: bool,
        cancel: impl std::future::Future<Output = ()>,
    ) -> Result<bool, String> {
        let mut cancel = std::pin::pin!(cancel);
        loop {
            tokio::select! {
                biased;
                _ = &mut cancel => return Ok(false),
                _ = self.own_turn_over() => {}
            }
            let mut s = self.state.lock().unwrap();
            if s.ended || s.stopping {
                return Err(Self::stopped_error(&s));
            }
            if s.router.own {
                continue;
            }
            if s.turn_open() {
                return Err("Claude Code is still finishing the previous turn".into());
            }
            s.open_turn(uuid, command);
            self.board.turn_open.store(true, Ordering::SeqCst);
            break;
        }
        self.board.bump();
        self.process.send(&message).await.map(|_| true)
    }

    /// Steer the running turn with more input, ahead of anything queued.
    pub async fn add_user(&self, content: Vec<Value>, uuid: &str) -> Result<(), String> {
        self.process.send(&Self::user(content, uuid, true)).await
    }

    /// Read the turn up to its next step boundary: the end of a reply that
    /// called Telchar's tools, or the turn's result. `emit` sees each
    /// message first and may fail the step.
    pub async fn read_step(
        &self,
        emit: &mut (dyn FnMut(&Value) -> Result<(), String> + Send),
        tools: &[ToolSpec],
    ) -> Result<Step, String> {
        let mut called = false;
        loop {
            let notified = self.wake.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            let next = {
                let mut s = self.state.lock().unwrap();
                let Some(turn) = s.turn.as_mut() else {
                    return Err("No Claude turn to read".into());
                };
                match turn.messages.pop_front() {
                    Some(m) => Some(m),
                    None if s.ended => {
                        return Err(s.failure.clone().unwrap_or_else(|| {
                            "Claude Code stopped before finishing its reply".into()
                        }))
                    }
                    None => None,
                }
            };
            let Some(m) = next else {
                notified.await;
                continue;
            };
            emit(&m)?;
            let top = m["parent_tool_use_id"].is_null();
            if m["type"] == "assistant" && top {
                for part in m["message"]["content"].as_array().into_iter().flatten() {
                    // Calls to tools that were not offered get Claude Code's
                    // own error, and the turn goes on without Telchar.
                    if part["type"] == "tool_use"
                        && tools::original(part["name"].as_str().unwrap_or_default(), tools)
                            .is_some()
                    {
                        called = true;
                    }
                }
            }
            let reply_ended =
                m["type"] == "stream_event" && top && m["event"]["type"] == "message_stop";
            if called && reply_ended {
                return Ok(Step::Tools);
            }
            if m["type"] == "result" {
                return Ok(Step::Result(m));
            }
        }
    }

    async fn drained(&self) {
        loop {
            let notified = self.wake.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            {
                let s = self.state.lock().unwrap();
                if s.turn.as_ref().is_none_or(|t| t.finished) {
                    return;
                }
            }
            notified.await;
        }
    }

    /// Interrupt the running turn and wait until it drained to its result,
    /// which comes after the interrupt's own answer.
    pub async fn interrupt(&self) -> Result<(), String> {
        {
            let s = self.state.lock().unwrap();
            if s.ended || s.turn.as_ref().is_none_or(|t| t.finished) {
                return Ok(());
            }
        }
        self.process
            .request(json!({"subtype": "interrupt"}))
            .await?;
        if tokio::time::timeout(DRAIN_WAIT, self.drained())
            .await
            .is_err()
        {
            // Let it go: what it still sends reads as a turn Claude Code
            // started by itself, which the next turn waits for.
            let mut s = self.state.lock().unwrap();
            if let Some(t) = s.turn.as_mut() {
                t.finished = true;
                t.messages.clear();
            }
            drop(s);
            self.board.turn_open.store(false, Ordering::SeqCst);
            self.board.bump();
            return Err(format!(
                "Claude Code didn't finish the interrupted turn within {} seconds",
                DRAIN_WAIT.as_secs()
            ));
        }
        Ok(())
    }

    /// Stop the process: interrupt and drain a running turn (after any
    /// turn at all), close the input, and wait for it to exit (killing it
    /// if it does not).
    pub async fn stop(&self) {
        self.stopped
            .get_or_init(|| async {
                let (initialized, ended, used) = {
                    let mut s = self.state.lock().unwrap();
                    s.stopping = true;
                    (s.initialized, s.ended, s.turn.is_some())
                };
                // A process that never had a turn has nothing to interrupt.
                if initialized && !ended && used {
                    let _ = tokio::time::timeout(STOP_WAIT, async {
                        let _ = self.process.request(json!({"subtype": "interrupt"})).await;
                        self.drained().await;
                    })
                    .await;
                }
                self.process.close_input().await;
                // A process that never started has nothing to flush.
                if !initialized {
                    self.process.kill();
                }
                if tokio::time::timeout(STOP_WAIT, self.process.exited())
                    .await
                    .is_err()
                {
                    self.process.kill();
                    let _ = self.process.exited().await;
                }
            })
            .await;
    }

    /// Kill the process now, as Telchar's stop (not an exit of its own):
    /// for one that no longer answers.
    pub fn kill(&self) {
        self.state.lock().unwrap().stopping = true;
        self.process.kill();
    }

    pub async fn set_model(&self, model: &str) -> Result<(), String> {
        self.process
            .request(json!({"subtype": "set_model", "model": model}))
            .await
            .map(|_| ())
    }

    /// Claude Code's permission mode as it last said (D113), if it said.
    /// `None` for a process on Telchar's tools, whose mode isn't the
    /// session's.
    pub fn mode(&self) -> Option<String> {
        let st = self.state.lock().unwrap();
        st.mode.clone().filter(|_| st.mode_own)
    }

    /// Change Claude Code's permission mode (`set_permission_mode`, the
    /// Agent SDK's `setPermissionMode`, D113): the mode now in effect,
    /// which Claude Code may name (and which can differ from the one asked
    /// for), else `mode`; or Claude Code's reason for refusing it (auto
    /// mode its plan, model or settings don't allow, say), the mode then
    /// unchanged. An answer that doesn't come within [`MODE_WAIT`] is a
    /// refusal.
    pub async fn set_permission_mode(&self, mode: &str) -> Result<String, String> {
        // Only Claude Code's own tools outside a read-only run, as at
        // launch: a read-only run stays in plan, and a process on
        // Telchar's tools keeps the mode Telchar runs it in.
        let settable = self.state.lock().unwrap().mode_settable;
        if !settable {
            return Err(
                "this Claude Code process doesn't take a permission mode (read-only, or Telchar's tools)"
                    .into(),
            );
        }
        let asked = self
            .process
            .request(json!({"subtype": "set_permission_mode", "mode": mode}));
        let answer = match tokio::time::timeout(MODE_WAIT, asked).await {
            Ok(r) => r?,
            Err(_) => {
                return Err(format!(
                    "Claude Code didn't answer within {} seconds",
                    MODE_WAIT.as_secs()
                ))
            }
        };
        let now = ["mode", "permission_mode", "permissionMode"]
            .iter()
            .find_map(|k| answer[*k].as_str())
            .filter(|m| valid_mode(m))
            .unwrap_or(mode)
            .to_string();
        self.state.lock().unwrap().mode = Some(now.clone());
        Ok(now)
    }

    pub async fn set_effort(&self, effort: Option<&str>) -> Result<(), String> {
        self.process
            .request(json!({"subtype": "apply_flag_settings", "settings": {"effortLevel": effort}}))
            .await
            .map(|_| ())
    }
}

/// How long stopping waits for Claude Code to drain and exit before
/// killing it.
const STOP_WAIT: std::time::Duration = std::time::Duration::from_secs(30);

/// How long a mode change waits for Claude Code's answer.
pub const MODE_WAIT: std::time::Duration = std::time::Duration::from_secs(10);

/// How long an interrupt waits for the turn to drain to its result.
const DRAIN_WAIT: std::time::Duration = std::time::Duration::from_secs(20);

#[cfg(test)]
#[path = "session_tests.rs"]
mod tests;
