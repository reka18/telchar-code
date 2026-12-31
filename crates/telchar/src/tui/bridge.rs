//! The channel between a running session (on its own task) and the UI.
//! The session's sink, permission asker and questioner all turn into
//! messages; prompts carry a reply channel the UI answers on.

use ratatui::crossterm::event::KeyEvent;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use telchar_ai::{FinishReason, Usage};
use telchar_core::permission::{Asker, Reply, Request};
use telchar_core::question::{Prompt, Questioner};
use telchar_core::race::Race;
use telchar_core::session::{Session, Sink};
use telchar_core::tool::todo::Todo;
use tokio::sync::{mpsc::UnboundedSender, oneshot};

pub type Answers = Option<Vec<Vec<String>>>;

pub enum Ev {
    Key(KeyEvent),
    /// A diff viewer load finished.
    Diff(Box<super::diff_view::Response>),
    /// An answer for the open menu.
    Browse(Box<super::browser::Response>),
    Paste(String),
    /// A wheel notch at a cell (`up`, or down).
    Wheel {
        col: u16,
        row: u16,
        up: bool,
    },
    Resize,
    /// The terminal gained (`true`) or lost the focus.
    Focus(bool),
    /// The terminal went away (`SIGHUP`): close as on exit.
    Hangup,
    /// The project's files, listed in the background for `@` completion.
    Files(Vec<String>),
    /// The local servers were asked for their models (the model picker
    /// refreshes its list).
    LocalModels,
    /// A local server was asked for its models because the user chose it
    /// (see `connect_local`).
    Connected(super::local_host::Connected),
    /// Looking for an oMLX cluster's head found a route, or what it needs
    /// (see `cluster_host`).
    ClusterRoute(
        Box<
            Result<
                telchar_core::providers::omlx_cluster::Route,
                telchar_core::providers::omlx_cluster::Needs,
            >,
        >,
    ),
    /// A model swap's output line or result (see `swap`).
    Swap(super::swap::Progress),
    Text(String),
    Reasoning(String),
    /// A tool call started streaming its arguments.
    ToolInput {
        id: String,
        name: String,
    },
    /// Its arguments finished: the id of the call they formed, or `None`
    /// when the call was dropped.
    ToolInputEnd {
        id: String,
        call: Option<String>,
    },
    ToolStart {
        id: String,
        name: String,
        detail: String,
        /// The change an edit or write is about to make.
        diff: Option<super::diff::Diff>,
    },
    ToolEnd {
        id: String,
        name: String,
        output: String,
        error: bool,
    },
    /// An `execute` call's nested tool calls so far.
    ToolCalls {
        id: String,
        calls: Vec<super::group::Call>,
    },
    /// Output a running command printed since the last report.
    ToolOutput {
        id: String,
        delta: String,
    },
    /// Labels of the images and files a call returned, before its end.
    ToolMedia {
        id: String,
        labels: Vec<String>,
    },
    /// The label of an image (or other file) the model generated.
    Media(String),
    /// Instruction files a step's reads brought in.
    Instructions(Vec<PathBuf>),
    /// A subagent session started (`agent` is the one its call named).
    /// Until its `ChildEnd`, tool calls are its own (or its subagents').
    ChildStart {
        id: String,
        title: String,
        agent: String,
    },
    /// The subagent ended: `completed`, `interrupted` or `failed`.
    ChildEnd {
        id: String,
        status: String,
        error: Option<String>,
    },
    /// Text the running subagent wrote.
    ChildText(String),
    Todos(Vec<Todo>),
    /// An item of the session's bucket was created, updated or removed
    /// (D106), right after the call that did it.
    Artifact(Box<telchar_core::artifact::Change>),
    /// A notice from anywhere: one that comes while a reply streams is
    /// drawn after the reply (#293).
    Notice(String),
    /// A notice from the session's own stream, in order with its text: a
    /// retry, or a request sent again (#293). What streams after it is a
    /// new attempt, so it ends the reply that was streaming.
    StreamNotice(String),
    /// What the provider is busy with apart from the answer (D119), or
    /// `None` once it's over.
    Status(Option<String>),
    /// A request waiting for the provider (D130), or `None` once anything
    /// comes: passing, beside the reply, never an entry of its own.
    Waiting(Option<String>),
    /// The context's size after Claude Code compacted it (D119): the
    /// gauge only, as the history didn't change.
    ContextSize(u64),
    Compacted(u64, u64),
    StepEnd(Usage),
    Permission(Request, oneshot::Sender<Reply>),
    /// A permission prompt whose answer carries no text (a tailbus ask):
    /// no comment is offered (D112).
    Uncommented(Request, oneshot::Sender<Reply>),
    /// The step limit ask (D120): "Keep going?", Yes or No, with no
    /// comment; Esc stops the turn.
    StepLimit(Request, oneshot::Sender<Reply>),
    /// A permission prompt that says who is asking: another session that
    /// started the turn, or a headless agent serving this session's
    /// request (D101).
    PermissionBy(Request, String, oneshot::Sender<Reply>),
    /// A permission prompt Claude Code asks, relayed by Telchar (D96),
    /// with who's asking when another session is: the dialog says what
    /// "always" (or "for this session") saves and where (D108).
    Relayed(Request, Option<String>, oneshot::Sender<Reply>),
    Question(Vec<Prompt>, oneshot::Sender<Answers>),
    /// Leave, confirmed (D93).
    Leave(super::leave::Leave),
    /// Stop a background agent of `session`, confirmed (D109).
    StopAgent {
        session: String,
        id: String,
        description: String,
    },
    /// A change that restarts Claude Code, confirmed (D109, Q6).
    Restart(Box<super::agents_host::Restart>),
    /// Claude Code answered a permission mode change asked before the
    /// mode switched (D113): the mode now in effect, its reason for
    /// refusing, or `None` with no process.
    ModeAsked {
        session: String,
        mode: telchar_core::permission_mode::Mode,
        result: Option<Result<telchar_core::permission_mode::Mode, String>>,
    },
    /// Claude Code answered a permission mode change made here first
    /// (D113, #419): `mode` was set in session `session`'s tab from
    /// `before`, as its `seq`th change, and `result` is the mode now in effect, its reason for
    /// refusing (or not answering in time), or `None` with no process.
    ModeSet {
        session: String,
        mode: telchar_core::permission_mode::Mode,
        seq: u64,
        before: telchar_core::permission_mode::Mode,
        result: Option<Result<telchar_core::permission_mode::Mode, String>>,
    },
    /// Close the tab of `session`, confirmed (D109, Q3).
    CloseTab(String),
    /// Leave session `from` for another in the same tab, confirmed (D109,
    /// Q3, #219).
    LeaveSession {
        from: String,
        away: super::leave::Away,
    },
    /// A left-button press, drag or release (D95).
    Select {
        kind: super::select::Press,
        col: u16,
        row: u16,
    },
    /// `/upgrade`'s release check came back: the latest version, or why
    /// it couldn't be found.
    UpgradeChecked(crate::upgrade::Method, Result<String, String>),
    /// An MCP server's OAuth login ended.
    McpSignedIn {
        server: String,
        result: Result<(), String>,
    },
    /// A sign-in picker login's progress or end, with the number the
    /// runner gave that login (a cancelled one's late word is dropped).
    Login(u64, super::login_view::LoginEv),
    /// A whole form to answer (an MCP server's elicitation).
    Form(
        telchar_core::form::Info,
        oneshot::Sender<Option<telchar_core::form::Answer>>,
    ),
    /// The turn ended; the session comes back to the UI.
    Done {
        result: Result<(), String>,
        session: Box<Session>,
    },
    /// An interrupted turn that outlasted the wait for it has now stopped.
    Stopped,
    /// The sender of tailbus request (id) cancelled it: sent to the tab
    /// whose turn serves it, which stops that turn (#510).
    TailbusCalledOff(String),
    /// The sender of local bus request (id) cancelled it: sent to the tab
    /// whose turn serves it, which stops that turn (#512).
    BusCalledOff(String),
    /// A move of the bus member to session `target` ended (#512).
    BusMoved {
        target: String,
        result: Result<(), String>,
    },
    /// A background command of the idle session finished (or none runs any more).
    Background,
    /// An event of the session in this tab (see `tabs_host`).
    Tab(u64, Box<Ev>),
    /// A message from another session on the local bus.
    Bus(Box<telchar_core::bus::Message>),
    /// A message from another agent over tailbus (D91).
    Tailbus(Box<telchar_core::tailbus_peer::Incoming>),
    /// A tailbus request was refused and answered: the session comes back.
    TailbusRefused(Box<telchar_core::session::Session>),
    /// The limit on turns from other agents (D125) has room again: the
    /// messages waiting for it may start.
    RelayedRoom,
    /// The next message from another agent may start: sent on the UI's
    /// own channel from a tab not shown, since such a turn starts only in
    /// the tab shown (D125, #512).
    RelayedNext,
    /// The turn of the closed tab of this session has stopped (#512).
    TabTornDown(String),
    /// A paired device's command for one of this UI's sessions (remote
    /// access).
    Remote(Box<super::remote_host::Request>),
    /// The open prompt was answered elsewhere first (`by`: the device's
    /// name; empty when nobody answered in time), and for a permission
    /// ask how (`allowed once`), for its record (D112).
    PromptClosed {
        by: String,
        answer: Option<&'static str>,
    },
    /// The asker of prompt `id` (its [`Ev::Tagged`] id), open or held
    /// here, withdrew it (`by`: who, Claude Code cancelling its request,
    /// #203).
    PromptWithdrawn {
        id: u64,
        by: String,
    },
    /// A prompt answered here (or elsewhere) was withdrawn by whoever
    /// asked (`by`) before the answer was sent (#238): it was not sent,
    /// and the UI says so, even after it showed as answered.
    AnswerWithdrawn {
        by: String,
    },
    /// A prompt answered here (or elsewhere) whose answer never reached
    /// whoever asked (`by`): it had stopped, and writing the answer to it
    /// failed (#245). The UI says so, as for [`Ev::AnswerWithdrawn`].
    AnswerLost {
        by: String,
    },
    /// A prompt answered here had been answered elsewhere a moment
    /// before (`by`: the device; empty when nobody answered in time):
    /// that answer stands, and the UI says so.
    AnswerBeaten {
        by: String,
    },
    /// The permission answer given here stands: it went to whoever asked
    /// (no phone's came first, nobody withdrew the prompt). What it
    /// switches (D113's "allow all edits during this session") applies
    /// now.
    AnswerStood,
    /// "Stay" on the question before an agent switch restarts Claude
    /// Code: the switch, and the mode it would have taken, are dropped.
    SwitchStayed,
    /// A prompt event, with the id its asker may withdraw it by.
    Tagged(u64, Box<Ev>),
    /// A prompt event whose ask runs a countdown (a paused auto mode's,
    /// D113).
    Counting(telchar_core::permission::Countdown, Box<Ev>),
    /// A permission ask whose request may be allowed for the session as
    /// written (#453, [`telchar_core::relayed::grants::offers_itself`]):
    /// it offers "Yes, for this session" for the identical request.
    AsWritten(Box<Ev>),
    /// This UI's place on the bus changed.
    BusStatus(telchar_core::bus::Joined),
    /// A `/context-import` read finished.
    Context(Box<super::context_host::Loaded>),
}

impl Ev {
    /// The event a [`Ev::Tagged`] one carries; any other is itself.
    pub fn untagged(&self) -> &Ev {
        match self {
            Ev::Tagged(_, ev) | Ev::Counting(_, ev) | Ev::AsWritten(ev) => ev.untagged(),
            ev => ev,
        }
    }
}

pub struct ChanSink {
    pub tx: UnboundedSender<Ev>,
    /// The session's directory, for reading files an edit is about to change.
    pub cwd: PathBuf,
    /// The agent the latest `subagent` call named, for its `child_start`.
    agent: String,
}

impl ChanSink {
    pub fn new(tx: UnboundedSender<Ev>, cwd: PathBuf) -> Self {
        ChanSink {
            tx,
            cwd,
            agent: String::new(),
        }
    }
}

impl Sink for ChanSink {
    fn text(&mut self, delta: &str) {
        let _ = self.tx.send(Ev::Text(delta.to_string()));
    }
    fn reasoning(&mut self, delta: &str) {
        let _ = self.tx.send(Ev::Reasoning(delta.to_string()));
    }
    fn tool_input(&mut self, id: &str, name: &str) {
        let _ = self.tx.send(Ev::ToolInput {
            id: id.to_string(),
            name: name.to_string(),
        });
    }
    fn tool_input_end(&mut self, id: &str, call: Option<&str>) {
        let _ = self.tx.send(Ev::ToolInputEnd {
            id: id.to_string(),
            call: call.map(str::to_string),
        });
    }
    fn tool_start(&mut self, id: &str, name: &str, input: &serde_json::Value) {
        if name.rsplit(" › ").next() == Some("subagent") {
            if let Some(a) = input.get("agent").and_then(|a| a.as_str()) {
                self.agent = a.to_string();
            }
        }
        let _ = self.tx.send(Ev::ToolStart {
            id: id.to_string(),
            name: name.to_string(),
            detail: crate::render::describe(name, input),
            diff: super::diff::for_tool(name, input, &self.cwd),
        });
    }
    fn tool_end(&mut self, id: &str, name: &str, output: &str, is_error: bool) {
        let _ = self.tx.send(Ev::ToolEnd {
            id: id.to_string(),
            name: name.to_string(),
            output: output.to_string(),
            error: is_error,
        });
    }
    fn tool_progress(&mut self, id: &str, metadata: &serde_json::Value) {
        if let Some(calls) = super::group::nested_calls(metadata) {
            let _ = self.tx.send(Ev::ToolCalls {
                id: id.to_string(),
                calls,
            });
        }
    }
    fn tool_output(&mut self, id: &str, delta: &str) {
        let _ = self.tx.send(Ev::ToolOutput {
            id: id.to_string(),
            delta: delta.to_string(),
        });
    }
    fn tool_media(&mut self, id: &str, media: &[telchar_ai::Media]) {
        let _ = self.tx.send(Ev::ToolMedia {
            id: id.to_string(),
            labels: media.iter().map(super::app::media_label).collect(),
        });
    }
    fn instructions(&mut self, paths: &[PathBuf]) {
        let _ = self.tx.send(Ev::Instructions(paths.to_vec()));
    }
    fn media(&mut self, media: &telchar_ai::Media) {
        let _ = self.tx.send(Ev::Media(super::app::media_label(media)));
    }
    fn step_end(&mut self, _reason: &FinishReason, usage: &Usage) {
        let _ = self.tx.send(Ev::StepEnd(*usage));
    }
    fn retry(&mut self, attempt: u32, error: &str, wait: Duration) {
        let _ = self.tx.send(Ev::StreamNotice(format!(
            "retry {attempt} in {:.1}s: {error}",
            wait.as_secs_f32()
        )));
    }
    fn compacted(&mut self, before: u64, after: u64) {
        let _ = self.tx.send(Ev::Compacted(before, after));
    }
    fn todos(&mut self, todos: &[Todo]) {
        let _ = self.tx.send(Ev::Todos(todos.to_vec()));
    }
    fn notice(&mut self, message: &str) {
        let _ = self.tx.send(Ev::StreamNotice(message.to_string()));
    }
    fn status(&mut self, status: Option<&str>) {
        let _ = self.tx.send(Ev::Status(status.map(str::to_string)));
    }
    fn waiting(&mut self, note: Option<&str>) {
        let _ = self.tx.send(Ev::Waiting(note.map(str::to_string)));
    }
    fn context(&mut self, tokens: u64) {
        let _ = self.tx.send(Ev::ContextSize(tokens));
    }
    fn artifact(&mut self, change: &telchar_core::artifact::Change) {
        let _ = self.tx.send(Ev::Artifact(Box::new(change.clone())));
    }
    fn child_start(&mut self, child: &telchar_core::session::ChildSession) {
        let _ = self.tx.send(Ev::ChildStart {
            id: child.id.clone(),
            title: child.title.clone(),
            agent: std::mem::take(&mut self.agent),
        });
    }
    fn child_end(&mut self, id: &str, status: &str, error: Option<&str>) {
        let _ = self.tx.send(Ev::ChildEnd {
            id: id.to_string(),
            status: status.to_string(),
            error: error.map(str::to_string),
        });
    }
    fn child_text(&mut self, delta: &str) {
        let _ = self.tx.send(Ev::ChildText(delta.to_string()));
    }
}

/// A turn's sink: the UI's, and the phones' (remote access) through `tap`.
pub fn turn_sink(
    tx: UnboundedSender<Ev>,
    cwd: PathBuf,
    tap: &telchar_core::remote::tap::Tap,
) -> impl Sink {
    telchar_core::events::Tee {
        first: ChanSink::new(tx, cwd),
        second: tap.sink(),
    }
}

/// Answers permission requests and questions through the UI. Called on a
/// blocking section of the session task, so it may wait. While the UI stops
/// a turn (`stopping`), open and new prompts are refused at once, so the
/// task reaches the await where its abort lands.
pub struct ChanPrompter {
    tx: UnboundedSender<Ev>,
    stopping: AtomicBool,
    /// The next prompt's id (see [`Ev::Tagged`]).
    next: std::sync::atomic::AtomicU64,
}

/// How often a waiting prompt checks whether its turn is being stopped.
const POLL: Duration = Duration::from_millis(20);

impl ChanPrompter {
    pub fn new(tx: UnboundedSender<Ev>) -> Self {
        ChanPrompter {
            tx,
            stopping: AtomicBool::new(false),
            next: std::sync::atomic::AtomicU64::new(1),
        }
    }

    pub fn set_stopping(&self, on: bool) {
        self.stopping.store(on, Ordering::SeqCst);
    }

    /// The answer on `rx`, or `None` once the turn is being stopped (or
    /// the UI dropped the prompt).
    fn wait<T>(&self, rx: oneshot::Receiver<T>) -> Option<T> {
        match self.wait_racing::<T, ()>(rx, None, ()) {
            Waited::Answer(v) => Some(v),
            _ => None,
        }
    }

    /// [`ChanPrompter::wait`], or until `race` is won elsewhere (a phone).
    /// A stop (or the UI dropping the prompt) is this UI's answer `stop`,
    /// settled in `race` like any other ([`stopped`]).
    fn wait_racing<T, R: Clone>(
        &self,
        mut rx: oneshot::Receiver<T>,
        race: Option<&Race<R>>,
        stop: R,
    ) -> Waited<T> {
        loop {
            if self.stopping.load(Ordering::SeqCst) {
                return stopped(race, stop);
            }
            match rx.try_recv() {
                Ok(v) => return Waited::Answer(v),
                Err(oneshot::error::TryRecvError::Closed) => return stopped(race, stop),
                Err(oneshot::error::TryRecvError::Empty) => {}
            }
            match race {
                Some(r) => {
                    if let Some((_, by)) = r.wait(POLL) {
                        return Waited::ended_by(by);
                    }
                }
                None => std::thread::sleep(POLL),
            }
        }
    }

    /// The prompt was answered elsewhere: its receiver is gone (dropped
    /// by now), so the UI closes it.
    fn closed(&self, by: String, answer: Option<&'static str>) {
        let _ = self.tx.send(Ev::PromptClosed { by, answer });
    }

    /// Settle `race` with this UI's answer `value`. One that whoever
    /// asked withdrew first (Claude Code, #238) is not sent, and the UI
    /// says so; one a phone answered first keeps the phone's answer, and
    /// the UI says that (`None` either way).
    fn claim<T: Clone>(&self, race: &Race<T>, value: T) -> Option<T> {
        if race.settle(value.clone(), telchar_core::race::Answerer::terminal()) {
            return Some(value);
        }
        let (_, by) = race.won()?;
        let _ = self.tx.send(if by.is_withdrawn() {
            Ev::AnswerWithdrawn { by: by.name }
        } else {
            Ev::AnswerBeaten {
                by: if by.kind == "timeout" {
                    String::new()
                } else {
                    by.name
                },
            }
        });
        None
    }

    /// Once the prompt ended, whichever answer stands (this UI's, a
    /// phone's, a timeout's): if whoever asked takes it back before it is
    /// sent (Claude Code withdrawing the prompt, #238), the UI says the
    /// prompt was withdrawn; if it never reached whoever asked (#245),
    /// that it was lost. A prompt withdrawn outright never is.
    fn tell_if_revoked<T: Clone>(&self, race: &Race<T>) {
        let tx = self.tx.clone();
        race.on_revoked(move |by| {
            let by_name = by.name.clone();
            let _ = tx.send(if by.is_lost() {
                Ev::AnswerLost { by: by_name }
            } else {
                Ev::AnswerWithdrawn { by: by_name }
            });
        });
    }

    /// Say an answer here stood, and pass it on.
    fn stood(&self, answer: Option<Reply>) -> Option<Reply> {
        if answer.is_some() {
            let _ = self.tx.send(Ev::AnswerStood);
        }
        answer
    }

    /// A new prompt id, for an event its asker may withdraw.
    fn tag(&self) -> u64 {
        self.next.fetch_add(1, Ordering::SeqCst)
    }

    /// Prompt `id`'s asker withdrew it: its receiver is gone, so the UI
    /// closes it, shown or held.
    fn withdrawn(&self, id: u64, by: String) {
        let _ = self.tx.send(Ev::PromptWithdrawn { id, by });
    }
}

/// How a wait on `race` ends when the turn stops or the UI drops the
/// prompt: the stop settles the race as this UI's answer `stop` (a
/// decline), under the race's lock, as any answer given here would. So a
/// withdrawal that came first wins and says so (#238, #249), and one that
/// comes after takes the decline back (`AnswerWithdrawn`) rather than
/// winning a race the asker already left with a decline (#251).
fn stopped<T, R: Clone>(race: Option<&Race<R>>, stop: R) -> Waited<T> {
    let Some(r) = race else {
        return Waited::Stopped;
    };
    if r.settle(stop, telchar_core::race::Answerer::terminal()) {
        return Waited::Stopped;
    }
    match r.won() {
        Some((_, by)) => Waited::ended_by(by),
        None => Waited::Stopped,
    }
}

/// How a prompt's wait ended.
enum Waited<T> {
    Answer(T),
    Stopped,
    /// Won elsewhere, by this device (empty: nobody, in time).
    Elsewhere(String),
    /// Withdrawn by whoever asked (named).
    Withdrawn(String),
}

impl<T> Waited<T> {
    /// How a wait ends once its race was won by `by`.
    fn ended_by(by: telchar_core::race::Answerer) -> Waited<T> {
        if by.is_withdrawn() {
            Waited::Withdrawn(by.name)
        } else {
            Waited::Elsewhere(if by.kind == "timeout" {
                String::new()
            } else {
                by.name
            })
        }
    }
}

/// The event showing `req`, as asked by `by` when given: a Claude Code
/// prompt when Telchar's relay asks it on this thread.
fn permission_ev(req: &Request, by: Option<&str>, tx: oneshot::Sender<Reply>) -> Ev {
    // A paused auto mode's ask counts down (D113).
    if let Some(c) = telchar_core::permission::countdown() {
        return Ev::Counting(c, Box::new(plain_permission_ev(req, by, tx)));
    }
    plain_permission_ev(req, by, tx)
}

/// [`permission_ev`] without a countdown.
fn plain_permission_ev(req: &Request, by: Option<&str>, tx: oneshot::Sender<Reply>) -> Ev {
    // Only the session's own loop asks it (D120).
    if telchar_core::permission::step_limit_asked() {
        return Ev::StepLimit(req.clone(), tx);
    }
    if telchar_core::permission::relayed() {
        return Ev::Relayed(req.clone(), by.map(str::to_string), tx);
    }
    let ev = match by {
        Some(b) => Ev::PermissionBy(req.clone(), b.to_string(), tx),
        None => Ev::Permission(req.clone(), tx),
    };
    // Known only here, on the asking thread (#453).
    if telchar_core::relayed::grants::offers_itself(req) {
        Ev::AsWritten(Box::new(ev))
    } else {
        ev
    }
}

impl ChanPrompter {
    /// `r`, a permission ask's end; when the turn is being stopped (Esc
    /// or an abort sets `stopping` before refusing what is open), the
    /// step limit ask's refusal is a stop, not No (D120).
    fn ended<T>(&self, r: T) -> T {
        if self.stopping.load(Ordering::SeqCst) {
            telchar_core::permission::stop_at_step_limit();
        }
        r
    }

    fn ask_racing_inner(
        &self,
        req: &Request,
        by: Option<&str>,
        race: &Race<Reply>,
    ) -> Option<Reply> {
        let (tx, rx) = oneshot::channel();
        let id = self.tag();
        let ev = Ev::Tagged(id, Box::new(permission_ev(req, by, tx)));
        if self.stopping.load(Ordering::SeqCst) || self.tx.send(ev).is_err() {
            // Refused unshown: a decline, unless the race was won first.
            return race
                .settle(
                    Reply::Reject(None),
                    telchar_core::race::Answerer::terminal(),
                )
                .then_some(Reply::Reject(None));
        }
        let r = match self.wait_racing(rx, Some(race), Reply::Reject(None)) {
            Waited::Answer(r) => {
                let won = self.claim(race, r);
                self.stood(won)
            }
            Waited::Stopped => Some(Reply::Reject(None)),
            Waited::Elsewhere(by) => {
                let how = race.won().map(|(r, _)| super::ask::answered(&r));
                self.closed(by, how);
                None
            }
            Waited::Withdrawn(by) => {
                self.withdrawn(id, by);
                None
            }
        };
        self.tell_if_revoked(race);
        r
    }
}

impl Asker for ChanPrompter {
    fn ask(&self, req: &Request) -> Reply {
        let (tx, rx) = oneshot::channel();
        if self.stopping.load(Ordering::SeqCst)
            || self.tx.send(permission_ev(req, None, tx)).is_err()
        {
            return self.ended(Reply::Reject(None));
        }
        self.ended(self.stood(self.wait(rx)).unwrap_or(Reply::Reject(None)))
    }

    fn ask_for(&self, req: &Request, by: &str) -> Reply {
        let (tx, rx) = oneshot::channel();
        if self.stopping.load(Ordering::SeqCst)
            || self.tx.send(permission_ev(req, Some(by), tx)).is_err()
        {
            return self.ended(Reply::Reject(None));
        }
        self.ended(self.stood(self.wait(rx)).unwrap_or(Reply::Reject(None)))
    }

    fn ask_racing(&self, req: &Request, by: Option<&str>, race: &Race<Reply>) -> Option<Reply> {
        self.ended(self.ask_racing_inner(req, by, race))
    }
}

impl Questioner for ChanPrompter {
    fn ask(&self, prompts: &[Prompt]) -> Answers {
        let (tx, rx) = oneshot::channel();
        if self.stopping.load(Ordering::SeqCst)
            || self.tx.send(Ev::Question(prompts.to_vec(), tx)).is_err()
        {
            return None;
        }
        self.wait(rx).flatten()
    }

    fn ask_racing(&self, prompts: &[Prompt], race: &Race<Answers>) -> Option<Answers> {
        let (tx, rx) = oneshot::channel();
        let id = self.tag();
        let ev = Ev::Tagged(id, Box::new(Ev::Question(prompts.to_vec(), tx)));
        if self.stopping.load(Ordering::SeqCst) || self.tx.send(ev).is_err() {
            // Refused unshown: dismissed, unless the race was won first.
            return race
                .settle(None, telchar_core::race::Answerer::terminal())
                .then_some(None);
        }
        let a = match self.wait_racing(rx, Some(race), None) {
            Waited::Answer(a) => self.claim(race, a),
            Waited::Stopped => Some(None),
            Waited::Elsewhere(by) => {
                self.closed(by, None);
                None
            }
            Waited::Withdrawn(by) => {
                self.withdrawn(id, by);
                None
            }
        };
        self.tell_if_revoked(race);
        a
    }

    fn ask_form(
        &self,
        form: &telchar_core::form::Info,
    ) -> Option<Option<telchar_core::form::Answer>> {
        let (tx, rx) = oneshot::channel();
        if self.stopping.load(Ordering::SeqCst) || self.tx.send(Ev::Form(form.clone(), tx)).is_err()
        {
            return Some(None);
        }
        Some(self.wait(rx).flatten())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    /// The next event, its tag taken off.
    /// The next event that isn't an earlier answer standing.
    fn recv(rx: &mut tokio::sync::mpsc::UnboundedReceiver<Ev>) -> Option<Ev> {
        loop {
            match rx.blocking_recv()? {
                Ev::AnswerStood => continue,
                Ev::Tagged(_, ev) => return Some(*ev),
                ev => return Some(ev),
            }
        }
    }

    fn req() -> Request {
        Request {
            action: "shell".into(),
            resources: vec!["rm x".into()],
            save: vec![],
            title: String::new(),
            access: None,
        }
    }

    #[test]
    fn a_stop_at_the_step_limit_ask_is_not_a_no() {
        // D120: Esc (or an abort) sets `stopping`, then refuses the open
        // ask. The step limit ask tells its session that was a stop, so no
        // summary step is sent; a No it answered is a No.
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let p = Arc::new(ChanPrompter::new(tx));
        let ask = |p: Arc<ChanPrompter>| {
            std::thread::spawn(move || {
                let marked = telchar_core::permission::asking_step_limit();
                let r = Asker::ask(&*p, &telchar_core::permission::step_limit_request(5));
                (r, marked.stopped())
            })
        };
        let asking = ask(p.clone());
        let Some(Ev::StepLimit(_, reply)) = recv(&mut rx) else {
            panic!("no step limit ask");
        };
        reply.send(Reply::Reject(None)).unwrap();
        let (r, stopped) = asking.join().unwrap();
        assert!(matches!(r, Reply::Reject(None)));
        assert!(!stopped, "a No is no stop");

        let asking = ask(p.clone());
        let Some(Ev::StepLimit(_, reply)) = recv(&mut rx) else {
            panic!("no step limit ask");
        };
        p.set_stopping(true);
        let _ = reply.send(Reply::Reject(None));
        let (r, stopped) = asking.join().unwrap();
        assert!(matches!(r, Reply::Reject(None)));
        assert!(stopped, "a stop while asking is a stop");
        // Nothing outside the step limit ask is marked.
        let marked = std::thread::spawn({
            let p = p.clone();
            move || {
                let _ = Asker::ask(&*p, &req());
                let m = telchar_core::permission::asking_step_limit();
                m.stopped()
            }
        });
        assert!(!marked.join().unwrap());
        p.set_stopping(false);
    }

    /// #453: an ask its asking site marked as allowed as written for the
    /// session reaches the UI marked so, known only on the asking thread;
    /// unmarked, or relayed from Claude Code, it isn't.
    #[test]
    fn a_marked_ask_reaches_the_ui_marked() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let p = Arc::new(ChanPrompter::new(tx));
        for (marked, relayed, want) in [
            (true, false, true),
            (false, false, false),
            (true, true, false),
        ] {
            let asking = {
                let p = p.clone();
                std::thread::spawn(move || {
                    let _mark = telchar_core::permission::exact_session_grant(marked);
                    let _relay = relayed.then(telchar_core::permission::relaying);
                    Asker::ask(&*p, &req())
                })
            };
            let ev = recv(&mut rx).expect("a prompt");
            let (is_marked, reply) = match ev {
                Ev::AsWritten(ev) => match *ev {
                    Ev::Permission(_, reply) => (true, reply),
                    _ => panic!("not a permission ask"),
                },
                Ev::Permission(_, reply) | Ev::Relayed(_, _, reply) => (false, reply),
                _ => panic!("not a permission ask"),
            };
            assert_eq!(is_marked, want, "marked {marked}, relayed {relayed}");
            reply.send(Reply::Once(None)).unwrap();
            assert_eq!(asking.join().unwrap(), Reply::Once(None));
        }
    }

    #[test]
    fn stopping_refuses_waiting_and_new_prompts() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let p = Arc::new(ChanPrompter::new(tx));
        let asking = {
            let p = p.clone();
            std::thread::spawn(move || Asker::ask(&*p, &req()))
        };
        // The prompt reaches the UI; its reply channel stays open (as when
        // it is still queued behind the key that stops the turn).
        let Some(Ev::Permission(_, reply)) = recv(&mut rx) else {
            panic!("no permission prompt");
        };
        p.set_stopping(true);
        assert!(matches!(asking.join().unwrap(), Reply::Reject(None)));
        assert!(matches!(Asker::ask(&*p, &req()), Reply::Reject(None)));
        assert!(Questioner::ask(&*p, &[]).is_none());
        assert!(rx.try_recv().is_err(), "nothing more was shown");
        drop(reply);
        // Answered as usual once the stop is over.
        p.set_stopping(false);
        let asking = {
            let p = p.clone();
            std::thread::spawn(move || Asker::ask(&*p, &req()))
        };
        let Some(Ev::Permission(_, reply)) = recv(&mut rx) else {
            panic!("no permission prompt");
        };
        reply.send(Reply::Once(None)).unwrap();
        assert!(matches!(asking.join().unwrap(), Reply::Once(None)));
    }

    // Who is asking travels with the prompt (D101): another session that
    // started the turn, or a headless agent asking about this session's
    // request; a prompt of the session's own says nobody.
    #[test]
    fn a_prompt_says_who_asks() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let p = Arc::new(ChanPrompter::new(tx));
        let asking = {
            let p = p.clone();
            std::thread::spawn(move || Asker::ask_for(&*p, &req(), "api (headless agent)"))
        };
        let Some(Ev::PermissionBy(_, by, reply)) = recv(&mut rx) else {
            panic!("no prompt saying who asks");
        };
        assert_eq!(by, "api (headless agent)");
        reply.send(Reply::Session(None)).unwrap();
        assert!(matches!(asking.join().unwrap(), Reply::Session(None)));
        let race: Race<Reply> = Race::new(false);
        let asking = {
            let (p, race) = (p.clone(), race.clone());
            std::thread::spawn(move || Asker::ask_racing(&*p, &req(), Some("worker"), &race))
        };
        let Some(Ev::PermissionBy(_, by, reply)) = recv(&mut rx) else {
            panic!("no prompt saying who asks");
        };
        assert_eq!(by, "worker");
        reply.send(Reply::Once(None)).unwrap();
        assert_eq!(asking.join().unwrap(), Some(Reply::Once(None)));
        let asking = {
            let p = p.clone();
            std::thread::spawn(move || Asker::ask(&*p, &req()))
        };
        let Some(Ev::Permission(_, reply)) = recv(&mut rx) else {
            panic!("a prompt of its own names nobody");
        };
        reply.send(Reply::Once(None)).unwrap();
        asking.join().unwrap();
    }

    // A phone answering first: the asker stops asking, its receiver is
    // gone, and the UI is told to close the prompt.
    #[test]
    fn a_prompt_won_elsewhere_stops_asking() {
        use telchar_core::race::Answerer;
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let p = Arc::new(ChanPrompter::new(tx));
        let race: Race<Reply> = Race::new(true);
        let asking = {
            let (p, race) = (p.clone(), race.clone());
            std::thread::spawn(move || Asker::ask_racing(&*p, &req(), None, &race))
        };
        let Some(Ev::Permission(_, reply)) = recv(&mut rx) else {
            panic!("no permission prompt");
        };
        assert!(race.settle(Reply::Session(None), Answerer::device("Phone")));
        assert_eq!(asking.join().unwrap(), None);
        let Some(Ev::PromptClosed { by, .. }) = recv(&mut rx) else {
            panic!("not closed");
        };
        assert_eq!(by, "Phone");
        assert!(reply.is_closed());
        // The terminal answering first is its own answer.
        let race: Race<Reply> = Race::new(true);
        let asking = {
            let (p, race) = (p.clone(), race.clone());
            std::thread::spawn(move || Asker::ask_racing(&*p, &req(), None, &race))
        };
        let Some(Ev::Permission(_, reply)) = recv(&mut rx) else {
            panic!("no permission prompt");
        };
        reply.send(Reply::Once(None)).unwrap();
        assert_eq!(asking.join().unwrap(), Some(Reply::Once(None)));
    }

    // #203: a prompt Claude Code withdrew stops asking, and the UI is told
    // it was withdrawn (not answered on a phone), for a question too.
    #[test]
    fn a_withdrawn_prompt_stops_asking_and_says_so() {
        use telchar_core::race::Answerer;
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let p = Arc::new(ChanPrompter::new(tx));
        let race: Race<Reply> = Race::new(false);
        let asking = {
            let (p, race) = (p.clone(), race.clone());
            std::thread::spawn(move || Asker::ask_racing(&*p, &req(), None, &race))
        };
        let Some(Ev::Permission(_, reply)) = recv(&mut rx) else {
            panic!("no permission prompt");
        };
        assert!(race.settle(Reply::Reject(None), Answerer::withdrawn("Claude Code")));
        assert_eq!(asking.join().unwrap(), None);
        let Some(Ev::PromptWithdrawn { by, .. }) = recv(&mut rx) else {
            panic!("not withdrawn");
        };
        assert_eq!(by, "Claude Code");
        assert!(reply.is_closed());
        // A late answer goes nowhere.
        assert!(reply.send(Reply::Once(None)).is_err());

        let race: Race<Answers> = Race::new(false);
        let asking = {
            let (p, race) = (p.clone(), race.clone());
            std::thread::spawn(move || Questioner::ask_racing(&*p, &[], &race))
        };
        let Some(Ev::Question(_, reply)) = recv(&mut rx) else {
            panic!("no question");
        };
        assert!(race.settle(None, Answerer::withdrawn("Claude Code")));
        assert_eq!(asking.join().unwrap(), None);
        assert!(matches!(recv(&mut rx), Some(Ev::PromptWithdrawn { .. })));
        assert!(reply.is_closed());
    }

    // #238: the UI's answer settles the race. One Claude Code's withdrawal
    // beat goes nowhere and the UI says so; one a phone beat keeps the
    // phone's, and the UI says that; one that wins is the answer.
    #[test]
    fn an_answer_the_withdrawal_beat_is_not_sent_and_says_so() {
        use telchar_core::race::Answerer;
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let p = ChanPrompter::new(tx);
        let race: Race<Reply> = Race::new(false);
        assert!(race.settle(Reply::Reject(None), Answerer::withdrawn("Claude Code")));
        assert_eq!(p.claim(&race, Reply::Once(None)), None);
        let Ok(Ev::AnswerWithdrawn { by }) = rx.try_recv() else {
            panic!("not told");
        };
        assert_eq!(by, "Claude Code");

        let race: Race<Answers> = Race::new(true);
        assert!(race.settle(None, Answerer::device("Phone")));
        assert_eq!(p.claim(&race, Some(vec![vec!["a".into()]])), None);
        let Ok(Ev::AnswerBeaten { by }) = rx.try_recv() else {
            panic!("not told");
        };
        assert_eq!(by, "Phone");

        let race: Race<Reply> = Race::new(false);
        assert_eq!(
            p.claim(&race, Reply::Session(None)),
            Some(Reply::Session(None))
        );
        assert_eq!(
            race.won(),
            Some((Reply::Session(None), Answerer::terminal()))
        );
        assert!(rx.try_recv().is_err());
    }

    // #238: a prompt answered here, then withdrawn by Claude Code before
    // the answer went: the asker had handed its answer back, and the UI
    // is told afterwards that it was withdrawn. A prompt withdrawn while
    // it showed says so once, not twice.
    #[test]
    fn an_answer_taken_back_after_it_was_given_says_withdrawn() {
        use telchar_core::race::Answerer;
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let p = Arc::new(ChanPrompter::new(tx));
        let race: Race<Reply> = Race::new(false);
        let asking = {
            let (p, race) = (p.clone(), race.clone());
            std::thread::spawn(move || Asker::ask_racing(&*p, &req(), None, &race))
        };
        let Some(Ev::Permission(_, reply)) = recv(&mut rx) else {
            panic!("no permission prompt");
        };
        reply.send(Reply::Once(None)).unwrap();
        assert_eq!(asking.join().unwrap(), Some(Reply::Once(None)));
        assert!(matches!(rx.try_recv(), Ok(Ev::AnswerStood)));
        assert!(rx.try_recv().is_err(), "answered, nothing to say yet");
        assert!(race.revoke(Answerer::withdrawn("Claude Code")));
        let Ok(Ev::AnswerWithdrawn { by }) = rx.try_recv() else {
            panic!("not told");
        };
        assert_eq!(by, "Claude Code");

        let race: Race<Reply> = Race::new(false);
        let asking = {
            let (p, race) = (p.clone(), race.clone());
            std::thread::spawn(move || Asker::ask_racing(&*p, &req(), None, &race))
        };
        // Held while the prompt shows: dropping it here would close the
        // prompt before the withdrawal, a stop that rightly wins (#249).
        let Some(Ev::Permission(_, _reply)) = recv(&mut rx) else {
            panic!("no permission prompt");
        };
        assert!(race.settle(Reply::Reject(None), Answerer::withdrawn("Claude Code")));
        assert_eq!(asking.join().unwrap(), None);
        assert!(matches!(recv(&mut rx), Some(Ev::PromptWithdrawn { .. })));
        assert!(!race.revoke(Answerer::withdrawn("Claude Code")));
        assert!(rx.try_recv().is_err(), "said once");
    }

    // #245: an answer given here that never reached Claude Code (writing
    // it failed as Claude Code exited) is taken back as lost: the UI says
    // so, in its own words, once.
    #[test]
    fn an_answer_lost_on_its_way_says_so() {
        use telchar_core::race::Answerer;
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let p = Arc::new(ChanPrompter::new(tx));
        let race: Race<Reply> = Race::new(false);
        let asking = {
            let (p, race) = (p.clone(), race.clone());
            std::thread::spawn(move || Asker::ask_racing(&*p, &req(), None, &race))
        };
        let Some(Ev::Permission(_, reply)) = recv(&mut rx) else {
            panic!("no permission prompt");
        };
        reply.send(Reply::Once(None)).unwrap();
        assert_eq!(asking.join().unwrap(), Some(Reply::Once(None)));
        assert!(matches!(rx.try_recv(), Ok(Ev::AnswerStood)));
        assert!(race.revoke(Answerer::lost("Claude Code")));
        let Ok(Ev::AnswerLost { by }) = rx.try_recv() else {
            panic!("not told it was lost");
        };
        assert_eq!(by, "Claude Code");
        assert!(!race.revoke(Answerer::withdrawn("Claude Code")));
        assert!(rx.try_recv().is_err(), "said once");
    }

    // #249: a withdrawal settled before the asker waits still wins, and
    // says so, even when the prompt closes or the turn stops before the
    // asker looks at the race. A stop with the race not won is a stop.
    #[test]
    fn a_withdrawal_before_the_asker_waits_always_wins() {
        use telchar_core::race::Answerer;
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let p = ChanPrompter::new(tx);

        // Withdrawn before it is even asked: shown, then closed at once.
        let race: Race<Reply> = Race::new(false);
        assert!(race.settle(Reply::Reject(None), Answerer::withdrawn("Claude Code")));
        assert_eq!(Asker::ask_racing(&p, &req(), None, &race), None);
        assert!(matches!(recv(&mut rx), Some(Ev::Permission(..))));
        let Some(Ev::PromptWithdrawn { by, .. }) = recv(&mut rx) else {
            panic!("not withdrawn");
        };
        assert_eq!(by, "Claude Code");
        assert!(rx.try_recv().is_err(), "said once");

        // Withdrawn, then the prompt closed before the asker looked.
        let race: Race<Reply> = Race::new(false);
        assert!(race.settle(Reply::Reject(None), Answerer::withdrawn("Claude Code")));
        let (reply, waiting) = oneshot::channel::<Reply>();
        drop(reply);
        assert!(matches!(
            p.wait_racing(waiting, Some(&race), Reply::Reject(None)),
            Waited::Withdrawn(by) if by == "Claude Code"
        ));

        // Withdrawn, then the turn stopping before the asker looked.
        let (_reply, waiting) = oneshot::channel::<Reply>();
        p.set_stopping(true);
        assert!(matches!(
            p.wait_racing(waiting, Some(&race), Reply::Reject(None)),
            Waited::Withdrawn(by) if by == "Claude Code"
        ));
        p.set_stopping(false);

        // Won on a phone, then the prompt closed: the phone's answer.
        let race: Race<Reply> = Race::new(true);
        assert!(race.settle(Reply::Once(None), Answerer::device("Phone")));
        let (reply, waiting) = oneshot::channel::<Reply>();
        drop(reply);
        assert!(matches!(
            p.wait_racing(waiting, Some(&race), Reply::Reject(None)),
            Waited::Elsewhere(by) if by == "Phone"
        ));

        // Not won: closing the prompt is still a stop, this UI's decline,
        // which wins the race (#251).
        let race: Race<Reply> = Race::new(false);
        let (reply, waiting) = oneshot::channel::<Reply>();
        drop(reply);
        assert!(matches!(
            p.wait_racing(waiting, Some(&race), Reply::Reject(None)),
            Waited::Stopped
        ));
        assert_eq!(
            race.won(),
            Some((Reply::Reject(None), Answerer::terminal()))
        );
    }

    // #249, for a question: withdrawn before the asker waits is `None`,
    // said once; not won first, closing it is this UI's dismissal, which wins
    // the race (`Some(None)`).
    #[test]
    fn a_question_withdrawn_before_the_asker_waits_always_wins() {
        use telchar_core::race::Answerer;
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let p = Arc::new(ChanPrompter::new(tx));

        let race: Race<Answers> = Race::new(false);
        assert!(race.settle(None, Answerer::withdrawn("Claude Code")));
        assert_eq!(Questioner::ask_racing(&*p, &[], &race), None);
        assert!(matches!(recv(&mut rx), Some(Ev::Question(..))));
        let Some(Ev::PromptWithdrawn { by, .. }) = recv(&mut rx) else {
            panic!("not withdrawn");
        };
        assert_eq!(by, "Claude Code");
        assert!(rx.try_recv().is_err(), "said once");

        // Not won first: closing the question is this UI's dismissal,
        // which wins the race, however the asker's polling falls.
        let race: Race<Answers> = Race::new(false);
        let asking = {
            let (p, race) = (p.clone(), race.clone());
            std::thread::spawn(move || Questioner::ask_racing(&*p, &[], &race))
        };
        let Some(Ev::Question(_, reply)) = recv(&mut rx) else {
            panic!("no question");
        };
        drop(reply);
        assert_eq!(asking.join().unwrap(), Some(None));
        assert_eq!(race.won(), Some((None, Answerer::terminal())));
        assert!(rx.try_recv().is_err(), "nothing said");
    }

    /// Claude Code withdrawing a prompt, as its relay does: the withdrawal
    /// wins an open race, and takes back an answer that won it (#238).
    fn withdraw<T: Clone>(race: &Race<T>, value: T) -> bool {
        use telchar_core::race::Answerer;
        let by = Answerer::withdrawn("Claude Code");
        if race.settle(value, by.clone()) {
            return true;
        }
        race.revoke(by);
        false
    }

    // #251: a withdrawal that lands just after the asker saw its prompt
    // closed (or the turn stopping) and left with a decline. Joining the
    // asker first puts the withdrawal after everything the asker did, the
    // far end of that window. The decline it left with is the race's
    // winner, so the withdrawal takes it back and the UI says so; it never
    // wins a race the asker already answered.
    #[test]
    fn a_withdrawal_just_after_a_stop_takes_the_decline_back() {
        use telchar_core::race::Answerer;
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let p = Arc::new(ChanPrompter::new(tx));
        for stop in [false, true] {
            let race: Race<Reply> = Race::new(false);
            let asking = {
                let (p, race) = (p.clone(), race.clone());
                std::thread::spawn(move || Asker::ask_racing(&*p, &req(), None, &race))
            };
            let Some(Ev::Permission(_, reply)) = recv(&mut rx) else {
                panic!("no permission prompt");
            };
            if stop {
                p.set_stopping(true);
            } else {
                drop(reply);
            }
            assert_eq!(asking.join().unwrap(), Some(Reply::Reject(None)));
            p.set_stopping(false);
            assert_eq!(
                race.won(),
                Some((Reply::Reject(None), Answerer::terminal())),
                "stop {stop}: the decline won"
            );
            assert!(
                !withdraw(&race, Reply::Reject(None)),
                "stop {stop}: a withdrawal after the decline can't win"
            );
            let Ok(Ev::AnswerWithdrawn { by }) = rx.try_recv() else {
                panic!("stop {stop}: not told it was withdrawn");
            };
            assert_eq!(by, "Claude Code");
            assert!(rx.try_recv().is_err(), "stop {stop}: said once");
        }

        // A question closed, then withdrawn.
        let race: Race<Answers> = Race::new(false);
        let asking = {
            let (p, race) = (p.clone(), race.clone());
            std::thread::spawn(move || Questioner::ask_racing(&*p, &[], &race))
        };
        let Some(Ev::Question(_, reply)) = recv(&mut rx) else {
            panic!("no question");
        };
        drop(reply);
        assert_eq!(asking.join().unwrap(), Some(None));
        assert!(!withdraw(&race, None), "a withdrawal after can't win");
        assert!(matches!(rx.try_recv(), Ok(Ev::AnswerWithdrawn { .. })));

        // Refused unshown while stopping: the decline wins the same way,
        // and a withdrawal that came first wins instead (no decline).
        p.set_stopping(true);
        let race: Race<Reply> = Race::new(false);
        assert_eq!(
            Asker::ask_racing(&*p, &req(), None, &race),
            Some(Reply::Reject(None))
        );
        assert!(!withdraw(&race, Reply::Reject(None)));
        let race: Race<Reply> = Race::new(false);
        assert!(withdraw(&race, Reply::Reject(None)));
        assert_eq!(Asker::ask_racing(&*p, &req(), None, &race), None);
        let race: Race<Answers> = Race::new(false);
        assert!(withdraw(&race, None));
        assert_eq!(Questioner::ask_racing(&*p, &[], &race), None);
        p.set_stopping(false);
    }
}
