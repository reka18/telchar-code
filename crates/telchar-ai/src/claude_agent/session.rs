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

use super::probe::{version_error, Probe};
use super::process::{Guard, Handler, Process, Spawn};
use super::query::Launch;
use super::tasks::{self, Table, Task};
use super::tools;
use crate::ToolSpec;
use serde_json::{json, Value};
use std::collections::VecDeque;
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
}

impl Default for Board {
    fn default() -> Self {
        Board {
            tasks: Mutex::default(),
            turn_open: AtomicBool::new(false),
            own_turn: AtomicBool::new(false),
            changed: watch::channel(0).0,
        }
    }
}

impl Board {
    fn bump(&self) {
        self.changed.send_modify(|g| *g = g.wrapping_add(1));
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
    pub fn background_agent(&self, id: &str) -> Option<String> {
        self.tasks.lock().unwrap().background_agent(id)
    }

    /// Telchar's turn is open: begun, and its result not yet read.
    pub fn turn_open(&self) -> bool {
        self.turn_open.load(Ordering::SeqCst)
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
/// - A Claude-started turn that folds Telchar's user message in stamps it
///   from then on: the rest of it answers Telchar's turn.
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

/// The view of Telchar's turn [`Router::route`] needs.
#[derive(Debug, Clone, Default)]
pub(crate) struct Open {
    pub uuid: Option<String>,
    pub bound: bool,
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
        let stamp = m["user_message_uuid"].as_str().filter(|s| !s.is_empty());
        if stamp.is_some() {
            self.stamps = true;
        }
        let is_result = m["type"] == "result" && top(m);
        if self.own {
            // Telchar's user message folded into it: the rest is Telchar's.
            if let (Some(o), Some(s)) = (open, stamp) {
                if o.uuid.as_deref() == Some(s) {
                    o.bound = true;
                    self.end_own();
                    return Dest::Turn;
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
        match stamp {
            Some(s) if o.uuid.as_deref() == Some(s) => {
                o.bound = true;
                Dest::Turn
            }
            Some(_) if o.uuid.is_some() && opens(m) => self.foreign(is_result),
            None if self.stamps && o.uuid.is_some() && opens(m) => self.foreign(is_result),
            _ => Dest::Turn,
        }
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
    ended: bool,
    failure: Option<String>,
    initialized: bool,
    persisted: bool,
    stopping: bool,
    /// The start-up answer said the hooks it carried were registered.
    hooks_applied: bool,
}

impl State {
    fn turn_open(&self) -> bool {
        self.turn.as_ref().is_some_and(|t| !t.finished)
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

/// Take one message into the state: the task table, then the turn it
/// belongs to.
fn take(s: &mut State, board: &Board, m: Value) {
    let kind = m["type"].as_str().unwrap_or_default().to_string();
    if kind == "assistant" || kind == "result" {
        s.persisted = true;
    }
    let mut changed = board.tasks.lock().unwrap().apply(&m).is_some();
    let open_turn = s.turn.as_mut().filter(|t| !t.finished);
    let mut view = open_turn.as_ref().map(|t| Open {
        uuid: t.uuid.clone(),
        bound: t.bound,
    });
    let was_own = s.router.own;
    let dest = s.router.route(&m, view.as_mut());
    if let (Some(t), Some(v)) = (open_turn, view) {
        t.bound = v.bound;
        if dest == Dest::Turn {
            t.messages.push_back(m);
            if kind == "result" {
                t.finished = true;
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
        let state = Arc::new(Mutex::new(State::default()));
        let wake = Arc::new(Notify::new());
        let (ready_tx, ready) = watch::channel(None);
        {
            let process = process.clone();
            let state = state.clone();
            let init = launch.initialize();
            tokio::spawn(async move {
                let r = process.request(init).await.and_then(|init| {
                    if init["hooks_applied"] == true {
                        state.lock().unwrap().hooks_applied = true;
                    }
                    let probe = Probe::from_init(&init);
                    if let Some(e) = version_error(probe.version.as_deref()) {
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
                s.failure = exit.error();
                if let Some(t) = s.turn.as_mut() {
                    t.finished = true;
                }
                // Nothing the process ran outlives it.
                s.router.own = false;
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
    /// itself has ended.
    pub async fn begin(&self, content: Vec<Value>, uuid: &str) -> Result<(), String> {
        loop {
            self.own_turn_over().await;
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
            s.turn = Some(Turn {
                uuid: (!uuid.is_empty()).then(|| uuid.to_string()),
                ..Turn::default()
            });
            self.board.turn_open.store(true, Ordering::SeqCst);
            break;
        }
        self.board.bump();
        self.process.send(&Self::user(content, uuid, false)).await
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
        self.drained().await;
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

    pub async fn set_model(&self, model: &str) -> Result<(), String> {
        self.process
            .request(json!({"subtype": "set_model", "model": model}))
            .await
            .map(|_| ())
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

#[cfg(test)]
#[path = "session_tests.rs"]
mod tests;
