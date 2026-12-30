//! `telchar serve`: a local HTTP API for driving sessions from other
//! programs (editors, scripts). It listens on loopback by default. Nothing
//! here talks to any hosted service.
//!
//! The API runs shell commands and edits files, so every request must carry
//! `Authorization: Bearer <token>`. Without `--token` the server uses the
//! token saved in the data dir's `serve-token` (owner-only), generating it
//! on first use, so local clients can read it from there. Because a web
//! page can reach loopback too, requests are also refused when their `Host`
//! is not this server (DNS rebinding), when they carry a foreign `Origin`
//! (cross-site requests), or when a body is not JSON. Sessions belong to the
//! server's directory; ids from other projects are not found.
//!
//! Routes (JSON in, JSON out; a turn streams Server-Sent Events):
//!
//! - `GET    /health`
//! - `GET    /sessions` · `POST /sessions {agent?, model?}`
//! - `GET    /sessions/{id}` (info and messages) · `DELETE /sessions/{id}`
//! - `POST   /sessions/{id}/messages {text, attachments?}` → SSE: text,
//!   reasoning, media, tool_start, tool_progress, tool_output, tool_end,
//!   child_start, child_text, child_reasoning, child_end, step_end, retry,
//!   compacted, todos, notice, permission, question, done. `attachments` are images or PDFs,
//!   each `{data: base64, mime?, name?}` or `{path}`; the bytes decide the
//!   type. A path is read as the `read` tool would, so it is asked about
//!   (`external_directory`, `read`) over the stream before the turn starts.
//! - `GET    /sessions/{id}/events` → SSE: every turn's events from now
//!   on, including the turns the server starts itself when a background
//!   command of an idle session finishes (their `done` has `resumed: true`)
//! - `POST   /sessions/{id}/abort`
//! - `POST   /sessions/{id}/permissions/{rid} {reply: once|always|reject, message?}`
//! - `POST   /sessions/{id}/questions/{qid} {answers: [[...]]}` or `{dismiss: true}`
//! - `POST   /sessions/{id}/undo` · `POST /sessions/{id}/redo`
//! - `GET    /events` → SSE: `filesystem.changed` (`{location, file,
//!   event: add|change|unlink}`) for the files watched below and the
//!   project's branch metadata (`.git/HEAD`)
//! - `POST   /fs/watch {path}` · `POST /fs/unwatch {path}`: watch one file
//!   of the directory for 24 hours (watching it again renews that), as
//!   OpenCode's `fs.watch`; 404 when it is not an existing file inside the
//!   directory, 503 when file watching is off
//! - `POST   /shell-daemon/handoff` → `{handoff}`, then the server exits,
//!   leaving its commands and terminals to the next server (started with
//!   the handoff in `TELCHAR_SHELLD_HANDOFF`) · `POST
//!   /shell-daemon/shutdown`: stop the daemon and all it runs
//! - terminals: `/pty`, `/pty/{pty}`, `/pty/{pty}/connect-token`, the
//!   `/pty/{pty}/connect` WebSocket and `/sessions/{id}/terminals`; see
//!   [`pty`]

use anyhow::Result;
use axum::extract::{DefaultBodyLimit, Path as UrlPath, Query, Request as HttpRequest, State};
use axum::http::{header, Method, StatusCode};
use axum::middleware::{self, Next};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use futures_util::Stream;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::convert::Infallible;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;
use telchar_core::config::Loaded;
use telchar_core::events::{JsonEvents, SharedChildren, Tee};
use telchar_core::permission::{Approvals, Asker, Auto, Reply, Request};
use telchar_core::question::{Answers, Prompt, Questioner};
use telchar_core::race::Race;
use telchar_core::remote::tap::{self as remote, Hub, Origin, Tap, TapSlot};
use telchar_core::session::{self, Options, Session};
use telchar_core::snapshot::Snapshots;
use telchar_core::store::Store;
use telchar_core::tool::shell::Jobs;
use telchar_core::watch;
use tokio::sync::{mpsc, oneshot};

#[cfg(unix)]
mod pty;

type Tx = mpsc::UnboundedSender<Value>;

enum Pending {
    Permission(oneshot::Sender<Reply>),
    Question(oneshot::Sender<Option<Vec<Vec<String>>>>),
}

/// How long an open permission request or question waits while no client
/// can see it (the turn's client went and no one follows the session),
/// before it is refused. A follower connecting meanwhile is shown it.
const UNSEEN_WAIT: Duration = if cfg!(test) {
    Duration::from_millis(1500)
} else {
    Duration::from_secs(30)
};

/// Clients following a session's events (`GET /sessions/{id}/events`),
/// kept across reloads.
type Watchers = Arc<Mutex<Vec<Tx>>>;

/// Routes a session's events, permission requests and questions to the
/// client streaming its current turn and to every watcher.
#[derive(Default)]
struct Prompter {
    events: Mutex<Option<Tx>>,
    watchers: Watchers,
    /// Open prompts by id, with the event that showed them (replayed to
    /// followers that connect while they are open).
    pending: Mutex<HashMap<String, (Pending, Value)>>,
    /// The subagents running in the current turn, innermost last.
    children: SharedChildren,
}

impl Prompter {
    /// The running subagent whose events these are, if any.
    fn child(&self) -> Option<String> {
        self.children.lock().unwrap().current()
    }
    fn set(&self, tx: Option<Tx>) {
        *self.events.lock().unwrap() = tx;
    }
    /// Send to the turn's client and the watchers; false when none got it.
    fn send(&self, v: Value) -> bool {
        let sent = self
            .events
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|tx| tx.send(v.clone()).is_ok());
        self.watch(v) || sent
    }
    /// Send to the watchers only (dropping those gone); false when none are left.
    fn watch(&self, v: Value) -> bool {
        let mut w = self.watchers.lock().unwrap();
        w.retain(|tx| tx.send(v.clone()).is_ok());
        !w.is_empty()
    }
    /// Drop every open prompt (each is then rejected or dismissed).
    fn clear(&self) {
        self.pending.lock().unwrap().clear();
    }
    /// An unguessable id, so a client can only answer prompts it was shown.
    fn id(&self, prefix: &str) -> String {
        format!("{prefix}_{}", telchar_core::paths::random_token(16))
    }
    /// Whether some client still receives this session's events.
    fn seen(&self) -> bool {
        self.events
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|tx| !tx.is_closed())
            || self
                .watchers
                .lock()
                .unwrap()
                .iter()
                .any(|tx| !tx.is_closed())
    }
    /// Show a prompt and wait (on a blocking thread) for its answer, or
    /// for `race` to be won elsewhere (a phone, remote access). A prompt
    /// a phone may answer isn't refused for being unseen here: it waits
    /// for `remote.prompt_timeout`, which the race carries out (C7).
    ///
    /// The client's answer settles the race. If Claude Code withdraws the
    /// prompt after it was answered, here or on a phone, but before the
    /// answer went (#238), every client gets `prompt_resolved` by
    /// `withdrawn` all the same.
    fn open<T: Clone>(
        &self,
        id: String,
        ev: Value,
        pending: Pending,
        rx: oneshot::Receiver<T>,
        race: Option<&Race<T>>,
    ) -> Shown<T> {
        let kind = ev["type"].clone();
        let shown = self.shown(id.clone(), ev, pending, rx, race);
        if let (Some(r), false) = (race, matches!(shown, Shown::Unseen)) {
            let client = self.events.lock().unwrap().clone();
            let watchers = self.watchers.clone();
            r.on_revoked(move |_| {
                let v = json!({"type": "prompt_resolved", "id": id, "kind": kind,
                    "by": telchar_core::race::WITHDRAWN});
                if let Some(tx) = client {
                    let _ = tx.send(v.clone());
                }
                watchers
                    .lock()
                    .unwrap()
                    .retain(|tx| tx.send(v.clone()).is_ok());
            });
        }
        shown
    }

    /// [`Prompter::open`], until it is answered or closed.
    fn shown<T: Clone>(
        &self,
        id: String,
        ev: Value,
        pending: Pending,
        mut rx: oneshot::Receiver<T>,
        race: Option<&Race<T>>,
    ) -> Shown<T> {
        {
            // Shown and recorded at once, so a follower connecting
            // meanwhile gets it exactly once (see `follow`).
            let mut open = self.pending.lock().unwrap();
            if !self.send(ev.clone()) && !race.is_some_and(|r| r.remote()) {
                return Shown::Unseen;
            }
            open.insert(id.clone(), (pending, ev.clone()));
        }
        // The client's answer settles the race, unless it was settled
        // first (Claude Code withdrew the prompt, #238): then it isn't the
        // answer, and the clients are told who settled it.
        let answered = |v: T| match race {
            Some(r) if !r.settle(v.clone(), telchar_core::race::Answerer::terminal()) => None,
            _ => Some(Shown::Answered(v)),
        };
        let resolved = |who: telchar_core::race::Answerer| {
            self.pending.lock().unwrap().remove(&id);
            // Its clients' late answers are 404 from now on. One its
            // asker withdrew (Claude Code, #203) says so.
            let by = if who.is_withdrawn() {
                telchar_core::race::WITHDRAWN
            } else {
                "device"
            };
            self.send(json!({"type": "prompt_resolved", "id": id,
                "kind": ev["type"], "by": by}));
            Shown::Elsewhere
        };
        let mut unseen = Duration::ZERO;
        let tick = Duration::from_millis(100);
        let patient = race.is_some_and(|r| r.remote());
        loop {
            match rx.try_recv() {
                Ok(v) => {
                    if let Some(shown) = answered(v) {
                        return shown;
                    }
                }
                Err(oneshot::error::TryRecvError::Closed) => return Shown::Dropped,
                Err(oneshot::error::TryRecvError::Empty) => {}
            }
            if let Some((_, who)) = race.and_then(|r| r.won()) {
                return resolved(who);
            }
            unseen = if self.seen() || patient {
                Duration::ZERO
            } else {
                unseen + tick
            };
            if unseen >= UNSEEN_WAIT {
                self.pending.lock().unwrap().remove(&id);
                // Answered just before it went: settled like any answer.
                return match rx.try_recv() {
                    Ok(v) => answered(v).unwrap_or_else(|| {
                        let who = race.and_then(|r| r.won()).map(|(_, w)| w);
                        resolved(who.unwrap_or_else(telchar_core::race::Answerer::terminal))
                    }),
                    Err(_) => Shown::Unseen,
                };
            }
            match race {
                // Woken at once when a phone answers.
                Some(r) => {
                    r.wait(tick);
                }
                None => std::thread::sleep(tick),
            }
        }
    }
    /// Add a follower, first showing it the open prompts.
    fn follow(&self, tx: Tx) {
        let open = self.pending.lock().unwrap();
        for (_, ev) in open.values() {
            let _ = tx.send(ev.clone());
        }
        self.watchers.lock().unwrap().push(tx);
    }
}

/// How an open prompt ended.
enum Shown<T> {
    Answered(T),
    /// No client got it, or none could see it for [`UNSEEN_WAIT`] (its
    /// client went without answering and no follower came).
    Unseen,
    /// Dropped unanswered (the turn was aborted).
    Dropped,
    /// Answered elsewhere first (a phone).
    Elsewhere,
}

impl Prompter {
    fn permission(&self, req: &Request, race: Option<&Race<Reply>>) -> Option<Reply> {
        let (tx, rx) = oneshot::channel();
        let id = self.id("perm");
        let mut ev = json!({"type": "permission", "id": id, "action": req.action, "resources": req.resources, "save": telchar_core::permission::always_saves(req), "title": req.title});
        // Asked by a subagent: prompts come in order with its events.
        if let Some(child) = self.child() {
            ev["session"] = json!(child);
        }
        match self.open(id, ev, Pending::Permission(tx), rx, race) {
            Shown::Answered(r) => Some(r),
            Shown::Unseen => Some(Reply::Reject(Some(
                telchar_core::permission::NO_CLIENT.into(),
            ))),
            Shown::Dropped => Some(Reply::Reject(None)),
            Shown::Elsewhere => None,
        }
    }

    fn question(&self, prompts: &[Prompt], race: Option<&Race<Answers>>) -> Option<Answers> {
        let (tx, rx) = oneshot::channel();
        let id = self.id("q");
        let ev = json!({"type": "question", "id": id, "prompts": prompts});
        match self.open(id, ev, Pending::Question(tx), rx, race) {
            Shown::Answered(a) => Some(a),
            Shown::Unseen | Shown::Dropped => Some(None),
            Shown::Elsewhere => None,
        }
    }
}

impl Asker for Prompter {
    fn ask(&self, req: &Request) -> Reply {
        self.permission(req, None).unwrap_or(Reply::Reject(None))
    }
    fn ask_racing(&self, req: &Request, _by: Option<&str>, race: &Race<Reply>) -> Option<Reply> {
        self.permission(req, Some(race))
    }
}

impl Questioner for Prompter {
    fn ask(&self, prompts: &[Prompt]) -> Option<Vec<Vec<String>>> {
        self.question(prompts, None).flatten()
    }
    fn ask_racing(&self, prompts: &[Prompt], race: &Race<Answers>) -> Option<Answers> {
        self.question(prompts, Some(race))
    }
}

/// A turn's sink: serve's events, as [`JsonEvents`] makes them, to the
/// turn's client and the watchers.
fn json_sink(p: Arc<Prompter>) -> JsonEvents<impl FnMut(Value) + Send> {
    let children = p.children.clone();
    JsonEvents::new(children, move |v| {
        p.send(v);
    })
}

/// A session held in memory. `session` is `None` while a turn runs.
struct Live {
    session: Option<Session>,
    task: Option<tokio::task::JoinHandle<()>>,
    /// Waits, while the session is idle, for one of its background
    /// commands to finish, to resume it (see [`wake`]).
    waiter: Option<tokio::task::JoinHandle<()>>,
    /// After an abort, how many finished background commands are not
    /// resumed for (see [`Session::idle_wake`]).
    held: Option<usize>,
    prompter: Arc<Prompter>,
    /// The "always" approvals given in this session, kept across reloads.
    approvals: Approvals,
    /// The agent and model it was made with, for a reload before anything
    /// was stored.
    selection: (String, String),
    /// Its background commands, given to every reload (abort, undo,
    /// redo), so they outlive the session a stopped turn dropped. Stopped
    /// by `DELETE` or an abort of the idle session.
    jobs: Jobs,
    /// Its events for the phones (remote access), and where its asker
    /// and questioner report theirs.
    tap: Tap,
    slot: TapSlot,
    /// A device's change of agent and model (C3), waiting for the running
    /// turn to end: `(agent, model spec)`.
    pending: Option<(String, String)>,
    /// The server it's in, to apply `pending` when a turn it started
    /// itself ends.
    server: std::sync::Weak<Server>,
}

/// How long an abort waits for the turn's task to stop. A tool parked in a
/// blocking call only notices the abort when that call returns.
const STOP_WAIT: Duration = Duration::from_secs(10);

pub struct Server {
    pub loaded: Loaded,
    pub cwd: PathBuf,
    pub db: PathBuf,
    pub auto: bool,
    pub token: String,
    pub mcp: Arc<telchar_core::mcp::Mcp>,
    /// `Host` values this server answers to (`None`: any, when bound to a
    /// wildcard address). Set when it starts listening.
    hosts: OnceLock<Option<Vec<String>>>,
    live: tokio::sync::Mutex<HashMap<String, Arc<tokio::sync::Mutex<Live>>>>,
    /// File watching, started when the server starts listening (or on
    /// first use).
    watching: OnceLock<Watching>,
    /// Terminals, stopped with the server.
    #[cfg(unix)]
    ptys: telchar_core::pty::Ptys,
    /// Tickets for opening a terminal's WebSocket.
    #[cfg(unix)]
    tickets: telchar_core::pty::ticket::Tickets,
    /// The shell daemon that runs this server's commands and terminals,
    /// so they survive a restart that hands it over; none when they live
    /// in this process.
    daemon: Option<Daemon>,
    /// The link to the remote-access gateway, made on first use.
    hub: OnceLock<Hub>,
    /// This server, for the hub's controller.
    me: std::sync::Weak<Server>,
}

/// A server's shell daemon client.
#[cfg(unix)]
pub type Daemon = Arc<telchar_core::daemon::Client>;
#[cfg(not(unix))]
pub type Daemon = ();

/// The server's file watches and where their changes go.
struct Watching {
    events: watch::Events,
    files: watch::file_watch::FileWatch,
    _location: watch::location::LocationWatcher,
    _ignore: watch::policy::Registration,
}

impl Watching {
    /// Watch `cwd`'s branch metadata (in the background) and be ready for
    /// file watches; `watcher.ignore` is the policy.
    fn start(cwd: &Path, ignore: Vec<String>) -> Watching {
        let watcher = watch::global();
        let events = watch::Events::new();
        let files = if watcher.enabled() {
            watch::file_watch::FileWatch::new(watcher.clone(), events.clone())
        } else {
            watch::file_watch::FileWatch::disabled()
        };
        let policy = watch::policy::Policy::new();
        let reg = policy.transform(move |e| e.add(&ignore));
        let vcs = watch::location::Vcs::detect(cwd);
        let location = watch::location::LocationWatcher::start(
            cwd,
            watcher,
            policy,
            events.clone(),
            watch::location::discover(cwd, vcs),
            None,
        );
        Watching {
            events,
            files,
            _location: location,
            _ignore: reg,
        }
    }
}

type St = Arc<Server>;

struct ApiError(StatusCode, String);

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.0, Json(json!({"error": self.1}))).into_response()
    }
}

impl From<anyhow::Error> for ApiError {
    fn from(e: anyhow::Error) -> Self {
        ApiError(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}"))
    }
}

fn not_found(id: &str) -> ApiError {
    ApiError(StatusCode::NOT_FOUND, format!("no session {id}"))
}

fn busy() -> ApiError {
    ApiError(
        StatusCode::CONFLICT,
        "a turn is running in this session; abort it or wait".into(),
    )
}

impl Server {
    #[cfg(test)]
    pub fn new(
        loaded: Loaded,
        cwd: PathBuf,
        db: PathBuf,
        auto: bool,
        token: String,
        mcp: Arc<telchar_core::mcp::Mcp>,
    ) -> Arc<Server> {
        let st = Server::with_daemon(loaded, cwd, db, auto, token, mcp, None);
        // Tests never reach the user's own gateway.
        let _ = st.hub.set(Hub::inert());
        st
    }

    /// A server whose commands and terminals run in `daemon` (none: in
    /// this process).
    pub fn with_daemon(
        loaded: Loaded,
        cwd: PathBuf,
        db: PathBuf,
        auto: bool,
        token: String,
        mcp: Arc<telchar_core::mcp::Mcp>,
        daemon: Option<Daemon>,
    ) -> Arc<Server> {
        #[cfg(unix)]
        let ptys = {
            let shell = telchar_core::shell_select::resolve(
                telchar_core::shell_select::Priority::Config,
                loaded.config.shell.as_deref(),
            );
            match &daemon {
                Some(d) => telchar_core::pty::Ptys::remote(d.clone(), cwd.clone(), shell),
                None => telchar_core::pty::Ptys::new(cwd.clone(), shell),
            }
        };
        Arc::new_cyclic(|me| Server {
            me: me.clone(),
            daemon,
            #[cfg(unix)]
            ptys,
            #[cfg(unix)]
            tickets: Default::default(),
            loaded,
            cwd,
            db,
            auto,
            token,
            mcp,
            hosts: OnceLock::new(),
            live: Default::default(),
            watching: OnceLock::new(),
            hub: OnceLock::new(),
        })
    }

    fn watching(&self) -> &Watching {
        self.watching
            .get_or_init(|| Watching::start(&self.cwd, self.loaded.config.watcher.ignore.clone()))
    }

    /// Whether a stored session belongs to this server's directory.
    fn ours(&self, info: &telchar_core::store::Info) -> bool {
        info.directory == self.cwd.display().to_string()
    }

    fn store(&self) -> Result<Store> {
        Store::open(&self.db)
    }

    fn make(
        &self,
        resume: Option<String>,
        agent: Option<String>,
        model: Option<String>,
    ) -> Result<Live> {
        let mut l = self.make_with(resume, agent, model, Watchers::default())?;
        self.attach(&mut l);
        Ok(l)
    }

    /// The remote-access hub: phones follow this server's sessions
    /// through it while remote access is on.
    fn hub(&self) -> &Hub {
        self.hub.get_or_init(|| {
            let h = Hub::start(remote::kind::SERVE);
            h.set_controller(Arc::new(Control(self.me.clone())));
            h
        })
    }

    /// Use `h` as the hub (tests: one connected to a test gateway).
    #[cfg(all(test, unix, feature = "remote"))]
    fn use_hub(&self, h: Hub) {
        h.set_controller(Arc::new(Control(self.me.clone())));
        let _ = self.hub.set(h);
    }

    /// Give `l` its session's tap (under the session's final id).
    fn attach(&self, l: &mut Live) {
        if let Some(s) = &l.session {
            l.tap = self.hub().tap(s);
            l.slot.set(l.tap.clone());
        }
    }

    fn make_with(
        &self,
        resume: Option<String>,
        agent: Option<String>,
        model: Option<String>,
        watchers: Watchers,
    ) -> Result<Live> {
        let prompter = Arc::new(Prompter {
            watchers,
            ..Default::default()
        });
        let slot = TapSlot::default();
        let (asker, questioner): (Arc<dyn Asker>, Option<Arc<dyn Questioner>>) = if self.auto {
            // What only a person may approve still goes to the client.
            (Arc::new(Auto::asking(slot.asker(prompter.clone()))), None)
        } else {
            (
                slot.asker(prompter.clone()),
                slot.questioner(Some(prompter.clone() as Arc<dyn Questioner>)),
            )
        };
        crate::serve_bifrost_fetch(&self.loaded.config);
        let mut s = Session::new(
            &self.loaded,
            self.cwd.clone(),
            Options {
                agent,
                model,
                resume,
                title: None,
                parent: None,
                id: None,
                questioner,
                mcp: Some(self.mcp.clone()),
            },
            asker,
            Some(self.store()?),
        )?;
        // A client on the events stream answers a background agent's prompt
        // between turns, within the usual wait (D109, Q2). Kept with the
        // jobs, so every reload has it.
        s.answer_claude_between_turns();
        #[cfg(unix)]
        if let Some(d) = &self.daemon {
            s.jobs()
                .use_daemon(d.clone(), self.cwd.display().to_string());
        }
        Ok(Live {
            jobs: s.jobs(),
            approvals: s.approvals(),
            selection: (s.agent.id.clone(), s.model_spec.clone()),
            session: Some(s),
            task: None,
            waiter: None,
            held: None,
            prompter,
            tap: Tap::default(),
            slot,
            pending: None,
            server: self.me.clone(),
        })
    }

    /// Rebuild `g`'s session `id` from the store, where every message of
    /// a stopped turn already is. One never stored starts empty under the
    /// same id and selection. "Always" approvals, watchers and background
    /// commands carry over (call [`wake`] after, to wait for the commands).
    fn reload(&self, g: &mut Live, id: &str) -> Result<()> {
        if let Some(w) = g.waiter.take() {
            w.abort();
        }
        let stored = self.store()?.get(id)?.is_some();
        let watchers = g.prompter.watchers.clone();
        let fresh = if stored {
            self.make_with(Some(id.to_string()), None, None, watchers)?
        } else {
            let (agent, model) = g.selection.clone();
            self.make_with(None, Some(agent), Some(model), watchers)?
        };
        let mut s = fresh.session.expect("a made session");
        s.set_id(id);
        s.share_approvals(g.approvals.clone());
        s.adopt_jobs(g.jobs.clone());
        g.selection = fresh.selection;
        g.session = Some(s);
        g.prompter = fresh.prompter;
        g.slot = fresh.slot;
        self.attach(g);
        Ok(())
    }

    /// The in-memory session, loading it from the store on first use.
    async fn live(&self, id: &str) -> Result<Arc<tokio::sync::Mutex<Live>>, ApiError> {
        let mut map = self.live.lock().await;
        if let Some(l) = map.get(id) {
            return Ok(l.clone());
        }
        if !self.store()?.get(id)?.is_some_and(|i| self.ours(&i)) {
            return Err(not_found(id));
        }
        let l = Arc::new(tokio::sync::Mutex::new(self.make(
            Some(id.to_string()),
            None,
            None,
        )?));
        map.insert(id.to_string(), l.clone());
        drop(map);
        // Commands a previous server ran for it in the daemon are its
        // background jobs again; wait for them as for any.
        // On a task of its own, so a request dropped meanwhile cannot leave
        // it half done; the session is locked until it is.
        #[cfg(unix)]
        if self.daemon.is_some() {
            let (l2, id) = (l.clone(), id.to_string());
            let mut g = l.clone().lock_owned().await;
            let _ = tokio::spawn(async move {
                if g.jobs.adopt(&id).await > 0 {
                    wake(&l2, &mut g);
                }
            })
            .await;
        }
        Ok(l)
    }

    /// After a handoff: load every session with commands in the daemon, so
    /// each takes them back and hears when they end.
    #[cfg(unix)]
    async fn recover(&self) {
        let Some(d) = self.daemon.clone() else { return };
        let dir = self.cwd.display().to_string();
        let ids = tokio::task::spawn_blocking(move || Jobs::daemon_sessions(&d, &dir))
            .await
            .unwrap_or_default();
        for id in ids {
            let _ = self.live(&id).await;
        }
    }
}

impl Server {
    /// Apply a device's change of agent and model waiting in `g` (C3),
    /// once its session is idle: the session is rebuilt with it, and the
    /// phones get `config`.
    fn apply_pending(&self, g: &mut Live) {
        if g.task.is_some() {
            return;
        }
        let Some(id) = g.session.as_ref().map(|s| s.id.clone()) else {
            return;
        };
        let Some((agent, model)) = g.pending.take() else {
            return;
        };
        if let Ok(db) = self.store() {
            if db.get(&id).ok().flatten().is_some() {
                let _ = db.set_selection(&id, &agent, &model);
            }
        }
        g.selection = (agent, model);
        if let Err(e) = self.reload(g, &id) {
            eprintln!("serve: could not apply the new selection to {id}: {e:#}");
        }
    }

    /// Undo session `id`'s latest turn (or redo the latest undo), held in
    /// `g`, and reload it: 409 while a turn runs, 400 without snapshots.
    fn undo_live(
        &self,
        live: &Arc<tokio::sync::Mutex<Live>>,
        g: &mut Live,
        id: &str,
        is_undo: bool,
    ) -> Result<Option<telchar_core::snapshot::Restored>, ApiError> {
        if g.session.is_none() {
            return Err(busy());
        }
        let root = telchar_core::config::project_root(&self.cwd);
        let snaps = Snapshots::for_project(&root).ok_or_else(|| {
            ApiError(
                StatusCode::BAD_REQUEST,
                "snapshots are not kept for this project".into(),
            )
        })?;
        let db = self.store()?;
        let changes = if is_undo {
            session::undo(&db, id, &snaps)?
        } else {
            session::redo(&db, id, &snaps)?
        };
        self.reload(g, id)?;
        if let Some(s) = &g.session {
            g.tap.history_changed(s);
        }
        // Undo restores files, not commands: the background ones keep running.
        wake(live, g);
        Ok(changes)
    }

    /// The selection a device sees (`GET /v1/sessions/{id}/config`).
    fn config_json(&self, g: &Live) -> Value {
        let (agent, model) = self.selected(g);
        let mut v = telchar_core::selection::choices(&self.loaded.config, &agent, &model);
        v["pending"] = match &g.pending {
            None => Value::Null,
            Some((a, m)) => {
                let (base, variant) = telchar_core::config::split_variant(m);
                json!({"agent": a, "model": base, "effort": variant})
            }
        };
        v
    }

    /// The agent and model `g`'s session runs on now.
    fn selected(&self, g: &Live) -> (String, String) {
        match &g.session {
            Some(s) => (s.agent.id.clone(), s.model_spec.clone()),
            None => g.tap.mirror().map_or_else(
                || g.selection.clone(),
                |m| {
                    let i = m.snapshot().info;
                    (i.agent, i.model)
                },
            ),
        }
    }

    /// A device's command on session `id` (Phase B): as this server's
    /// clients would, but a message's slash command runs too (C4), a
    /// config change waits for the turn (C3), and an abort of an idle
    /// session does nothing.
    async fn device_control(
        self: Arc<Self>,
        id: String,
        device: remote::Device,
        command: remote::Command,
        deadline: std::time::Instant,
    ) -> Result<Value, remote::Refusal> {
        use remote::{Command, Refusal};
        let late = || std::time::Instant::now() >= deadline;
        let closed = || {
            Refusal::new(
                409,
                "closed",
                "no process holds this session; open it on the machine first",
            )
        };
        let live = self
            .live
            .lock()
            .await
            .get(&id)
            .cloned()
            .ok_or_else(closed)?;
        match command {
            Command::Message {
                text,
                client_id,
                attachments,
                shared,
            } => {
                if !shared.is_empty() && text.trim_start().starts_with('/') {
                    return Err(Refusal::bad(
                        "shared files go with a prompt, not a slash command",
                    ));
                }
                // Photos go only where a prompt does, fitted as a client's
                // inline images are.
                let media =
                    remote::Photo::all_media(&attachments, &self.loaded.config.media.image)?;
                if !attachments.is_empty() && text.trim_start().starts_with('/') {
                    let all = telchar_core::command::all_with(&self.cwd, &self.loaded, &self.mcp);
                    remote::refuse_photos_for(&text, &all, &attachments)?;
                }
                let mut g = live.lock().await;
                if late() {
                    return Err(Refusal::late());
                }
                let s = g.session.take().ok_or_else(Refusal::busy)?;
                let turn = start_turn(
                    &self,
                    &live,
                    &mut g,
                    s,
                    Turn::Device {
                        prompt: remote::with_shared(&text, &shared),
                        text,
                        device: device.name,
                        client_id,
                        photos: attachments,
                        media,
                    },
                    None,
                );
                Ok(json!({ "turn": turn }))
            }
            Command::Abort if late() => Err(Refusal::late()),
            Command::Abort => abort_session(&self, &id, true)
                .await
                .map_err(|e| Refusal::new(e.0.as_u16(), "internal", e.1)),
            Command::GetConfig => Ok(self.config_json(&*live.lock().await)),
            // Permission modes (D113) are the terminal app's.
            Command::Config(change) if change.permission_mode.is_some() => {
                Err(Refusal::unsupported(telchar_core::selection::NO_MODES))
            }
            Command::Config(change) => {
                let mut g = live.lock().await;
                if late() {
                    return Err(Refusal::late());
                }
                let (agent, model) = g.pending.clone().unwrap_or_else(|| self.selected(&g));
                let next =
                    telchar_core::selection::apply(&self.loaded.config, &change, &agent, &model)
                        .map_err(|e| Refusal::bad(e.to_string()))?;
                g.pending = Some(next);
                self.apply_pending(&mut g);
                Ok(self.config_json(&g))
            }
            Command::Commands => Ok(telchar_core::command::listed(
                &telchar_core::command::all_with(&self.cwd, &self.loaded, &self.mcp),
            )),
            Command::Undo(undo) => {
                let mut g = live.lock().await;
                if late() {
                    return Err(Refusal::late());
                }
                let internal = |e: String| Refusal::new(500, "internal", e);
                let changes = self
                    .undo_live(&live, &mut g, &id, undo)
                    .map_err(|e| match e.0 {
                        StatusCode::CONFLICT => Refusal::busy(),
                        StatusCode::BAD_REQUEST => Refusal::no_snapshots(),
                        _ => internal(e.1),
                    })?;
                Ok(remote::undone(changes))
            }
            // The hub answers these itself: from the session's jobs, its
            // Claude Code's background agents, and its events.
            Command::Jobs
            | Command::JobOutput { .. }
            | Command::CancelJob(_)
            | Command::Background
            | Command::Agents
            | Command::StopAgent(_)
            | Command::ToolOutput { .. } => Err(Refusal::bad("not a command for the server")),
        }
    }
}

/// Devices' commands on this server's sessions (remote access).
struct Control(std::sync::Weak<Server>);

impl remote::Controller for Control {
    fn control(
        &self,
        session: &str,
        device: &remote::Device,
        command: remote::Command,
        deadline: std::time::Instant,
    ) -> remote::Controlled {
        let st = self.0.upgrade();
        let (session, device) = (session.to_string(), device.clone());
        Box::pin(async move {
            match st {
                Some(st) => st.device_control(session, device, command, deadline).await,
                None => Err(remote::Refusal::new(
                    503,
                    "unavailable",
                    "the server is stopping",
                )),
            }
        })
    }
}

/// Messages as a client shows them: without the ones the engine wrote
/// itself (system updates, output-limit nudges), as in the TUI and ACP
/// replay, except a background task's report (D109), kept with its heading
/// (`report` on its text) for the client to show in its place.
fn transcript(messages: &[telchar_ai::Message]) -> Vec<&telchar_ai::Message> {
    messages.iter().filter(|m| shown(m)).collect()
}

fn shown(m: &telchar_ai::Message) -> bool {
    !telchar_core::runner::is_engine(m) || telchar_core::runner::report_heading(m).is_some()
}

/// The record sequence number (a message's id, as `fork` takes it) of
/// each message [`transcript`] keeps.
fn transcript_seqs(messages: &[telchar_ai::Message], seqs: &[Option<i64>]) -> Vec<Option<i64>> {
    messages
        .iter()
        .zip(seqs)
        .filter(|(m, _)| shown(m))
        .map(|(_, s)| *s)
        .collect()
}

fn summary(s: &Session) -> Value {
    json!({"id": s.id, "title": s.title, "agent": s.agent.name, "model": s.model_spec, "usage": s.usage, "directory": s.cwd})
}

/// Requests larger than this are refused (413).
const MAX_BODY: usize = 8 << 20;

fn forbidden(why: &str) -> Response {
    ApiError(StatusCode::FORBIDDEN, why.into()).into_response()
}

/// The `Host` values a server bound to `addr` (as `--host host`) answers to,
/// or `None` for any when it listens on every interface.
fn allowed_hosts(host: &str, addr: SocketAddr) -> Option<Vec<String>> {
    let ip = addr.ip();
    if ip.is_unspecified() {
        return None;
    }
    let mut names: Vec<String> = if ip.is_loopback() {
        vec!["localhost".into(), "127.0.0.1".into(), "[::1]".into()]
    } else {
        let mut v = vec![host.to_ascii_lowercase()];
        v.push(match ip {
            std::net::IpAddr::V6(v6) => format!("[{v6}]"),
            v4 => v4.to_string(),
        });
        v
    };
    names.dedup();
    let port = addr.port();
    let mut out: Vec<String> = names.iter().map(|n| format!("{n}:{port}")).collect();
    if port == 80 {
        out.extend(names);
    }
    Some(out)
}

/// Refuse anything that might come from a web page rather than a local
/// client: a `Host` that isn't this server (DNS rebinding), an `Origin` that
/// isn't this server (cross-site requests), a missing or wrong bearer token,
/// or a body that isn't JSON (which browsers cannot send cross-site without
/// a preflight that this server never answers).
async fn guard(State(st): State<St>, req: HttpRequest, next: Next) -> Response {
    let h = req.headers();
    let text = |name: header::HeaderName| h.get(name).and_then(|v| v.to_str().ok());
    let Some(host) = text(header::HOST).map(str::to_ascii_lowercase) else {
        return forbidden("a Host header is required");
    };
    match st.hosts.get() {
        Some(Some(allowed)) if !allowed.contains(&host) => {
            return forbidden("this server does not answer to that Host")
        }
        Some(_) => {}
        None => return forbidden("the server is not listening yet"),
    }
    if let Some(origin) = h.get(header::ORIGIN) {
        let same = origin
            .to_str()
            .is_ok_and(|o| o.eq_ignore_ascii_case(&format!("http://{host}")));
        if !same {
            return forbidden("cross-origin requests are not allowed");
        }
    }
    let ok = text(header::AUTHORIZATION)
        .and_then(|v| v.strip_prefix("Bearer "))
        .is_some_and(|v| constant_eq(v.as_bytes(), st.token.as_bytes()));
    let mut req = req;
    if !ok {
        // A terminal's WebSocket may carry a ticket instead (a browser
        // cannot set the header): the exact ticket goes on the request, and
        // its handler must consume it before doing anything else.
        #[cfg(unix)]
        let refused = match pty::ticket_auth(&req) {
            Ok(t) => {
                req.extensions_mut().insert(t);
                None
            }
            Err(StatusCode::BAD_REQUEST) => Some(ApiError(
                StatusCode::BAD_REQUEST,
                "a connect takes one ticket".into(),
            )),
            Err(_) => Some(ApiError(
                StatusCode::UNAUTHORIZED,
                "missing or wrong bearer token".into(),
            )),
        };
        #[cfg(not(unix))]
        let refused = Some(ApiError(
            StatusCode::UNAUTHORIZED,
            "missing or wrong bearer token".into(),
        ));
        if let Some(e) = refused {
            return e.into_response();
        }
    }
    let h = req.headers();
    let text = |name: header::HeaderName| h.get(name).and_then(|v| v.to_str().ok());
    let has_body = h.contains_key(header::TRANSFER_ENCODING)
        || text(header::CONTENT_LENGTH).is_some_and(|l| l.trim() != "0");
    if has_body && !matches!(*req.method(), Method::GET | Method::HEAD) {
        let json = text(header::CONTENT_TYPE).is_some_and(|t| {
            t.split(';')
                .next()
                .is_some_and(|m| m.trim().eq_ignore_ascii_case("application/json"))
        });
        if !json {
            return ApiError(
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
                "request bodies must be application/json".into(),
            )
            .into_response();
        }
    }
    next.run(req).await
}

fn constant_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

pub fn router(st: St) -> Router {
    let routes = Router::new();
    #[cfg(unix)]
    let routes = routes.merge(pty::routes());
    routes
        .route("/health", get(health))
        .route("/sessions", get(list).post(create))
        .route("/sessions/{id}", get(show).delete(remove).patch(update))
        .route("/sessions/{id}/messages", post(message))
        .route("/sessions/{id}/events", get(events))
        .route("/sessions/{id}/abort", post(abort))
        .route("/sessions/{id}/permissions/{rid}", post(answer_permission))
        .route("/sessions/{id}/questions/{qid}", post(answer_question))
        .route(
            "/sessions/{id}/environment",
            get(environment).put(set_environment),
        )
        .route("/sessions/{id}/background", post(background))
        .route("/sessions/{id}/jobs", get(jobs))
        .route("/sessions/{id}/jobs/{jid}/cancel", post(cancel_job))
        .route("/sessions/{id}/fork", post(fork))
        .route("/sessions/{id}/shell", post(shell))
        .route("/sessions/{id}/undo", post(undo))
        .route("/sessions/{id}/redo", post(redo))
        .route("/shell-daemon/handoff", post(daemon_handoff))
        .route("/shell-daemon/shutdown", post(daemon_shutdown))
        .route("/permissions/saved", get(saved_list))
        .route(
            "/permissions/saved/{id}",
            axum::routing::patch(saved_edit).delete(saved_remove),
        )
        .route("/events", get(fs_events))
        .route("/fs/watch", post(fs_watch))
        .route("/fs/unwatch", post(fs_unwatch))
        .layer(DefaultBodyLimit::max(MAX_BODY))
        .layer(middleware::from_fn_with_state(st.clone(), guard))
        .with_state(st)
}

/// A graceful restart's first step (OpenCode's `persistentPty.handoff`
/// followed by its service stopping): prepare a handoff of the shell
/// daemon and answer `{handoff}`, then exit, leaving the daemon's commands
/// and terminals running for the next server, started with the handoff as
/// JSON in `TELCHAR_SHELLD_HANDOFF` within two minutes. `{handoff:
/// null}` (and no exit) when there is nothing to hand over.
async fn daemon_handoff(State(st): State<St>) -> Result<Json<Value>, ApiError> {
    #[cfg(unix)]
    if let Some(d) = st.daemon.clone() {
        let handoff = tokio::task::spawn_blocking(move || d.handoff())
            .await
            .map_err(|e| ApiError(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
            .map_err(|e| ApiError(StatusCode::SERVICE_UNAVAILABLE, e.message))?;
        if let Some(h) = handoff {
            // Stop the turns, so their leases are free for the next
            // server (a call waiting on a daemon command leaves it running),
            // and the commands that run in this process, which cannot be
            // handed over.
            let lives: Vec<_> = st
                .live
                .lock()
                .await
                .iter()
                .map(|(id, l)| (id.clone(), l.clone()))
                .collect();
            for (id, l) in lives {
                let mut g = l.lock().await;
                if let Some(w) = g.waiter.take() {
                    w.abort();
                }
                if let Some(mut t) = g.task.take() {
                    // An auto mode check waiting on its model blocks the
                    // task's thread: it ends at once (#482).
                    telchar_core::auto_mode::stop_checks(&id);
                    t.abort();
                    let _ = tokio::time::timeout(STOP_WAIT, &mut t).await;
                }
                g.jobs.reaper().kill_all();
            }
            tokio::spawn(async {
                tokio::time::sleep(Duration::from_millis(200)).await;
                telchar_ai::claude_agent::close_on_quit().await;
                telchar_core::providers::omlx_tunnel::stop_owned();
                std::process::exit(0);
            });
            return Ok(Json(json!({"handoff": h})));
        }
    }
    let _ = &st;
    Ok(Json(json!({"handoff": null})))
}

/// Stop the shell daemon and every command and terminal it runs.
async fn daemon_shutdown(State(st): State<St>) -> Result<StatusCode, ApiError> {
    #[cfg(unix)]
    if let Some(d) = st.daemon.clone() {
        tokio::task::spawn_blocking(move || d.shutdown())
            .await
            .map_err(|e| ApiError(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
            .map_err(|e| ApiError(StatusCode::SERVICE_UNAVAILABLE, e.message))?;
    }
    let _ = &st;
    Ok(StatusCode::NO_CONTENT)
}

async fn health(State(st): State<St>) -> Json<Value> {
    Json(
        json!({"ok": true, "version": env!("CARGO_PKG_VERSION"), "directory": st.cwd, "model": st.loaded.config.model, "auto": st.auto}),
    )
}

/// The sessions, each with `archived` (when it was, or null); with
/// `?archived=true` or `false`, only those that are or are not.
async fn list(
    State(st): State<St>,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Json<Value>, ApiError> {
    let archived = match q.get("archived").map(String::as_str) {
        None => None,
        Some("true") => Some(true),
        Some("false") => Some(false),
        Some(_) => {
            return Err(ApiError(
                StatusCode::BAD_REQUEST,
                "archived is true or false".into(),
            ))
        }
    };
    let db = st.store()?;
    // `?subpath=dir`: the sessions started in that folder of the project.
    let dir = match q.get("subpath") {
        Some(sub) => {
            let rel = std::path::Path::new(sub);
            if rel.is_absolute()
                || rel
                    .components()
                    .any(|c| !matches!(c, std::path::Component::Normal(_)))
            {
                return Err(ApiError(
                    StatusCode::BAD_REQUEST,
                    "subpath is a folder inside the project".into(),
                ));
            }
            st.loaded.root.join(rel)
        }
        None => st.cwd.clone(),
    };
    let mut list = db.list_archived(Some(&dir.display().to_string()), false, archived)?;
    // `?search=text`: titles containing it (see `store::title_matches`).
    if let Some(text) = q.get("search") {
        list.retain(|i| {
            i.title
                .as_deref()
                .is_some_and(|t| telchar_core::store::title_matches(t, text))
        });
    }
    let mut out = Vec::new();
    for i in list {
        let when = db.archived(&i.id)?;
        let mut v = json!(i);
        v["archived"] = json!(when);
        v["read"] = json!(db.read_state(&i.id)?);
        out.push(v);
    }
    Ok(Json(json!(out)))
}

/// Change a session (OpenCode's session update): `{archived}` archives it
/// or brings it back.
async fn update(
    State(st): State<St>,
    UrlPath(id): UrlPath<String>,
    Json(b): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    let db = st.store()?;
    if !db.get(&id)?.is_some_and(|i| st.ours(&i)) {
        return Err(not_found(&id));
    }
    // `{permissions: [rules]}`: the session's own rules, which only
    // restrict (an open session takes them at once).
    if !b["permissions"].is_null() {
        let rules: Vec<telchar_core::permission::Rule> =
            serde_json::from_value(b["permissions"].clone()).map_err(|e| {
                ApiError(
                    StatusCode::BAD_REQUEST,
                    format!("permissions are {{action, resource, effect}} rules: {e}"),
                )
            })?;
        let live = st.live.lock().await.get(&id).cloned();
        match live {
            Some(l) => {
                let mut g = l.lock().await;
                match g.session.as_mut() {
                    Some(s) => s.set_permissions(rules)?,
                    None => {
                        return Err(ApiError(
                            StatusCode::CONFLICT,
                            "the session is running a turn".into(),
                        ))
                    }
                }
            }
            None => db.set_permissions(&id, &rules)?,
        }
    }
    // `{viewed: idle}`: a viewer saw the session as of that idle time.
    match &b["viewed"] {
        Value::Null => {}
        v => match v.as_i64() {
            Some(idle) => db.view(&id, idle)?,
            None => {
                return Err(ApiError(
                    StatusCode::BAD_REQUEST,
                    "viewed is an idle time in milliseconds".into(),
                ))
            }
        },
    }
    match &b["archived"] {
        Value::Bool(true) => db.archive(&id)?,
        Value::Bool(false) => db.unarchive(&id)?,
        Value::Null => {}
        _ => {
            return Err(ApiError(
                StatusCode::BAD_REQUEST,
                "archived is true or false".into(),
            ))
        }
    }
    Ok(Json(
        json!({"id": id, "archived": db.archived(&id)?, "read": db.read_state(&id)?,
            "permissions": db.permissions(&id)?.unwrap_or_default()}),
    ))
}

impl Server {
    /// The session database's saved approvals, and this project's key.
    fn book(&self) -> Result<(telchar_core::approvals::Book, String), ApiError> {
        drop(self.store()?);
        let book = telchar_core::approvals::Book::open(&self.db)?;
        Ok((
            book,
            telchar_core::approvals::project_key(&self.loaded.root),
        ))
    }
}

/// `GET /permissions/saved[?all=true]`: the project's saved approvals (or
/// every project's).
async fn saved_list(
    State(st): State<St>,
    axum::extract::Query(q): axum::extract::Query<std::collections::HashMap<String, String>>,
) -> Result<Json<Value>, ApiError> {
    let (book, project) = st.book()?;
    let all = q.get("all").is_some_and(|v| v == "true" || v == "1");
    Ok(Json(json!(book.list(if all {
        None
    } else {
        Some(&project)
    })?)))
}

/// `PATCH /permissions/saved/{id}` with `{"resource"?, "action"?}`.
async fn saved_edit(
    State(st): State<St>,
    UrlPath(id): UrlPath<String>,
    Json(b): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    let (book, _) = st.book()?;
    use telchar_core::approvals::EditError;
    match book.update(&id, b["action"].as_str(), b["resource"].as_str())? {
        Ok(s) => Ok(Json(json!(s))),
        Err(e @ EditError::NotFound { .. }) => Err(ApiError(StatusCode::NOT_FOUND, e.to_string())),
        Err(e @ EditError::Conflict { .. }) => Err(ApiError(StatusCode::CONFLICT, e.to_string())),
    }
}

/// `DELETE /permissions/saved/{id}`.
async fn saved_remove(
    State(st): State<St>,
    UrlPath(id): UrlPath<String>,
) -> Result<Json<Value>, ApiError> {
    let (book, _) = st.book()?;
    if !book.remove(&id)? {
        return Err(ApiError(
            StatusCode::NOT_FOUND,
            format!("no saved approval {id}"),
        ));
    }
    Ok(Json(json!({"deleted": true})))
}

async fn create(State(st): State<St>, body: Option<Json<Value>>) -> Result<Json<Value>, ApiError> {
    let b = body.map(|b| b.0).unwrap_or_default();
    let s = |k: &str| b[k].as_str().map(str::to_string);
    let live = st
        .make(None, s("agent"), s("model"))
        .map_err(|e| ApiError(StatusCode::BAD_REQUEST, format!("{e:#}")))?;
    let out = summary(live.session.as_ref().unwrap());
    let id = live.session.as_ref().unwrap().id.clone();
    st.live
        .lock()
        .await
        .insert(id, Arc::new(tokio::sync::Mutex::new(live)));
    Ok(Json(out))
}

async fn show(State(st): State<St>, UrlPath(id): UrlPath<String>) -> Result<Json<Value>, ApiError> {
    let live = st.live(&id).await?;
    let g = live.lock().await;
    match &g.session {
        Some(s) => {
            let mut v = summary(s);
            v["messages"] = json!(transcript(&s.messages));
            v["seqs"] = json!(transcript_seqs(&s.messages, s.seqs()));
            v["todos"] = json!(s.todos);
            v["busy"] = json!(false);
            v["background"] = json!(s.background_running());
            if let Ok(db) = st.store() {
                v["read"] = json!(db.read_state(&id)?);
            }
            Ok(Json(v))
        }
        None => {
            let info = st.store()?.get(&id)?.ok_or_else(|| not_found(&id))?;
            Ok(Json(
                json!({"id": info.id, "title": info.title, "agent": info.agent, "model": info.model, "usage": info.usage, "messages": transcript(&st.store()?.history(&id)?), "busy": true}),
            ))
        }
    }
}

async fn remove(
    State(st): State<St>,
    UrlPath(id): UrlPath<String>,
) -> Result<Json<Value>, ApiError> {
    if !st.store()?.get(&id)?.is_some_and(|i| st.ours(&i)) {
        return Err(not_found(&id));
    }
    // Its terminals go with it.
    #[cfg(unix)]
    st.ptys.remove_session(&id);
    let gone = st.live.lock().await.remove(&id);
    if let Some(l) = gone {
        let mut g = l.lock().await;
        if let Some(w) = g.waiter.take() {
            w.abort();
        }
        if let Some(mut t) = g.task.take() {
            telchar_core::auto_mode::stop_checks(&id);
            t.abort();
            g.prompter.set(None);
            g.prompter.clear();
            // Let it stop before deleting, so it cannot write afterwards.
            let _ = tokio::time::timeout(STOP_WAIT, &mut t).await;
        }
        // Its background commands go with it; watchers' streams end.
        g.session.take();
        st.hub().release(&id);
        g.jobs.stop_all().await;
        g.prompter.watchers.lock().unwrap().clear();
    }
    let deleted = st.store()?.delete(&id)?;
    Ok(Json(json!({"deleted": deleted})))
}

async fn message(
    State(st): State<St>,
    UrlPath(id): UrlPath<String>,
    Json(b): Json<Value>,
) -> Result<Sse<impl Stream<Item = Result<Event, Infallible>>>, ApiError> {
    let attachments = attachments(&b, &st.loaded.config.media.image)?;
    let text = b["text"]
        .as_str()
        .map(str::to_string)
        .filter(|t| !t.trim().is_empty() || !attachments.is_empty())
        .ok_or_else(|| ApiError(StatusCode::BAD_REQUEST, "\"text\" is required".into()))?;
    let live = st.live(&id).await?;
    let mut g = live.lock().await;
    let s = g.session.take().ok_or_else(busy)?;
    let (tx, rx) = mpsc::unbounded_channel::<Value>();
    start_turn(
        &st,
        &live,
        &mut g,
        s,
        Turn::Client { text, attachments },
        Some(tx),
    );
    drop(g);
    Ok(sse(rx))
}

/// What a turn runs: a client's prompt (with its attachments), or a
/// device's message, which may be a slash command (C4).
enum Turn {
    Client {
        text: String,
        attachments: Vec<Attachment>,
    },
    Device {
        text: String,
        /// What the model is sent: the text, and where the files the
        /// device shared are (D105).
        prompt: String,
        device: String,
        client_id: Option<String>,
        /// The photos it brought, as the phones list them, and for the
        /// model.
        photos: Vec<remote::Photo>,
        media: Vec<telchar_ai::Media>,
    },
}

/// Start a turn on `s`, `g`'s session, taken from it; its events go to
/// `tx` (a client's stream) as well as the watchers and the phones. The
/// turn's id, as the phones see it.
fn start_turn(
    st: &St,
    live: &Arc<tokio::sync::Mutex<Live>>,
    g: &mut Live,
    mut s: Session,
    turn: Turn,
    tx: Option<Tx>,
) -> String {
    // The prompt reports any background command that finished meanwhile.
    if let Some(w) = g.waiter.take() {
        w.abort();
    }
    g.prompter.set(tx.clone());
    let (live2, prompter, tap, st2) = (live.clone(), g.prompter.clone(), g.tap.clone(), st.clone());
    // A local client's prompt is "terminal", this machine (S7); a
    // device's names it.
    let turn_id = match &turn {
        Turn::Client { text, .. } => tap.turn_start(&Origin::terminal(), Some(text)),
        Turn::Device {
            text,
            device,
            client_id,
            photos,
            ..
        } => tap.turn_start_with(
            &Origin::device(device),
            Some(text),
            client_id.as_deref(),
            photos,
        ),
    };
    match &turn {
        Turn::Client { text, .. } | Turn::Device { text, .. } => s.set_typed(text),
    }
    // A person's prompt, a local client's or a phone's, is a use of the
    // session (D105, D106).
    s.touch_bucket();
    g.task = Some(tokio::spawn(async move {
        let mut sink = Tee {
            first: json_sink(prompter.clone()),
            second: tap.sink(),
        };
        let r = match turn {
            Turn::Client { text, attachments } => {
                // Paths are checked now, so their permission requests
                // reach this stream.
                let mut media = Vec::new();
                let mut failed = None;
                for a in attachments {
                    match a {
                        Attachment::Media(m) => media.push(m),
                        Attachment::Path(p) => match s.attach_local(&p) {
                            Ok(Some(m)) => media.push(m),
                            Ok(None) => {
                                failed =
                                    Some(format!("attachment {p} is not an image, PDF or video"));
                                break;
                            }
                            Err(e) => {
                                failed = Some(format!("attachment {p}: {e}"));
                                break;
                            }
                        },
                    }
                }
                match failed {
                    Some(e) => Err(anyhow::anyhow!(e)),
                    None => s.prompt_attached(&text, media, &mut sink).await,
                }
            }
            Turn::Device {
                text,
                prompt,
                media,
                ..
            } => device_text(&st2, &mut s, &text, &prompt, media, &mut sink).await,
        };
        let error = r.err().map(|e| format!("{e:#}"));
        let mut done = json!({"type": "done", "error": error, "usage": s.usage, "title": s.title});
        // Stopped at a step limit someone set (D120): a client is never
        // asked to go on, since one that always says yes would make the
        // limit none.
        if error.is_none() && s.stopped_at_step_limit().is_some() {
            done["stopped"] = json!(crate::cli::STEP_LIMIT_STOP);
        }
        let mut g = live2.lock().await;
        tap.end(&s, error.as_deref());
        g.session = Some(s);
        g.task = None;
        prompter.set(None);
        prompter.watch(done.clone());
        st2.apply_pending(&mut g);
        wake(&live2, &mut g);
        idle_if_so(&g);
        drop(g);
        if let Some(tx) = tx {
            let _ = tx.send(done);
        }
    }));
    turn_id
}

/// A device's message (C4): a custom, MCP or native command, `/compact`,
/// or else an ordinary prompt. Serve's own routes are never run from one.
async fn device_text(
    st: &Server,
    s: &mut Session,
    text: &str,
    prompt: &str,
    media: Vec<telchar_ai::Media>,
    sink: &mut dyn session::Sink,
) -> Result<()> {
    use telchar_core::command::{self, Invoked};
    let all = if text.trim_start().starts_with('/') {
        command::all_with(&st.cwd, &st.loaded, &st.mcp)
    } else {
        Default::default()
    };
    match command::invoked(text, &all) {
        Some(Invoked::Command {
            name,
            args,
            command: c,
        }) if c.native => {
            let env = telchar_core::review::Env::new(
                &st.loaded,
                s.cwd.clone(),
                Some(s.model_spec.clone()),
                Some(st.db.clone()),
                Some(s.id.clone()),
                None,
            );
            let progress = |_: String| {};
            let (report, usage) =
                telchar_core::review::run_command(&name, &args, &env, &progress).await?;
            sink.text(&report);
            s.append_exchange(text, &report, &usage)
        }
        Some(Invoked::Command {
            args, command: c, ..
        }) => s.run_command(text, &c, &args, media, sink).await,
        Some(Invoked::Compact) => s.compact(sink).await,
        None => {
            let files = media
                .into_iter()
                .map(telchar_core::attachment::Attached::inline)
                .collect();
            s.prompt_attached(prompt, files, sink).await
        }
    }
}

fn sse(
    mut rx: mpsc::UnboundedReceiver<Value>,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let stream = async_stream::stream! {
        while let Some(v) = rx.recv().await {
            let kind = v["type"].as_str().unwrap_or("message").to_string();
            yield Ok(Event::default().event(kind).data(v.to_string()));
        }
    };
    Sse::new(stream).keep_alive(KeepAlive::default())
}

/// Follow a session: the events of every turn from now on, whoever started
/// it, as `POST /messages` streams them. The turns the server starts itself
/// (a background command finished while the session was idle) are only
/// seen here, and their permission requests and questions only reach
/// watchers. The stream stays open until the client goes or the session is
/// deleted.
async fn events(
    State(st): State<St>,
    UrlPath(id): UrlPath<String>,
) -> Result<Sse<impl Stream<Item = Result<Event, Infallible>>>, ApiError> {
    let live = st.live(&id).await?;
    let g = live.lock().await;
    let (tx, rx) = mpsc::unbounded_channel::<Value>();
    // A prompt shown before it connected (to a client since gone) can
    // still be answered from here.
    g.prompter.follow(tx);
    Ok(sse(rx))
}

/// `filesystem.changed` for the server's directory, from now on.
async fn fs_events(State(st): State<St>) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let mut rx = st.watching().events.subscribe();
    let stream = async_stream::stream! {
        loop {
            match rx.recv().await {
                Ok(c) => {
                    let mut v = json!(c);
                    v["type"] = json!("filesystem.changed");
                    yield Ok(Event::default().event("filesystem.changed").data(v.to_string()));
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                Err(_) => break,
            }
        }
    };
    Sse::new(stream).keep_alive(KeepAlive::default())
}

/// The absolute path of `{path}` in a watch request, and whether it is an
/// existing file inside the server's directory (the same confinement as
/// reading it).
fn watch_target(st: &Server, b: &Value) -> Result<(PathBuf, bool), ApiError> {
    let rel = b["path"]
        .as_str()
        .ok_or_else(|| ApiError(StatusCode::BAD_REQUEST, "path is required".into()))?;
    let file = watch::absolute(&st.cwd.join(rel));
    let inside = match (std::fs::canonicalize(&file), std::fs::canonicalize(&st.cwd)) {
        (Ok(f), Ok(root)) => f.starts_with(&root) && f.is_file(),
        _ => false,
    };
    let inside = inside && file.starts_with(&st.cwd);
    Ok((file, inside))
}

async fn fs_watch(State(st): State<St>, Json(b): Json<Value>) -> Result<Json<Value>, ApiError> {
    let (file, ok) = watch_target(&st, &b)?;
    if !ok {
        return Err(ApiError(
            StatusCode::NOT_FOUND,
            format!("File not found: {}", b["path"].as_str().unwrap_or_default()),
        ));
    }
    st.watching()
        .files
        .watch(&st.cwd, &file)
        .map_err(|e| ApiError(StatusCode::SERVICE_UNAVAILABLE, e.to_string()))?;
    Ok(Json(json!({"ok": true})))
}

async fn fs_unwatch(State(st): State<St>, Json(b): Json<Value>) -> Result<Json<Value>, ApiError> {
    let (file, _) = watch_target(&st, &b)?;
    st.watching().files.unwatch(&st.cwd, &file);
    Ok(Json(json!({"ok": true})))
}

/// `g`'s session is idle: if a background command of it finished, resume
/// it as a turn of its own (OpenCode wakes an idle session with the
/// command's notice); if one still runs, wait for it and come back here.
/// A prompt sent meanwhile cancels the wait and reports the command itself.
///
/// A resume that failed backs off before the next (see
/// [`Session::resume_due`]), and after an abort the commands that had
/// finished wait for the next prompt or for another one to finish ([`hold`]).
fn wake(live: &Arc<tokio::sync::Mutex<Live>>, g: &mut Live) {
    if let Some(w) = g.waiter.take() {
        w.abort();
    }
    let Some(s) = g.session.as_ref().filter(|_| g.task.is_none()) else {
        return;
    };
    let reaper = s.reaper();
    match s.idle_wake(&mut g.held) {
        session::IdleWake::Resume => resume(live, g),
        session::IdleWake::At(due) => wake_after(live, g, tokio::time::sleep_until(due.into())),
        session::IdleWake::Finish(seen) => {
            wake_after(live, g, async move { reaper.wait_more(seen).await })
        }
        session::IdleWake::Idle => {}
    }
}

/// Tell the phones the session is idle (C10), unless [`wake`] just
/// started a turn for it.
fn idle_if_so(g: &Live) {
    if g.task.is_none() && g.session.is_some() {
        g.tap.idle();
    }
}

/// Run [`wake`] again once `wait` is over (aborted when `g`'s waiter is).
fn wake_after(
    live: &Arc<tokio::sync::Mutex<Live>>,
    g: &mut Live,
    wait: impl std::future::Future<Output = ()> + Send + 'static,
) {
    let live = live.clone();
    g.waiter = Some(tokio::spawn(async move {
        wait.await;
        let mut g = live.lock().await;
        // This task: drop its handle without aborting it.
        g.waiter.take();
        wake(&live, &mut g);
    }));
}

/// The user aborted `g`'s turn: don't resume it for the background
/// commands already finished (they are reported with the next prompt, or
/// when another finishes), or an aborted resume would start over at once.
fn hold(g: &mut Live) {
    g.held = g.session.as_ref().map(|s| s.background_finished());
}

/// Run the turn that reports `g`'s finished background commands. Its
/// events go to the watchers; it is aborted like any turn.
fn resume(live: &Arc<tokio::sync::Mutex<Live>>, g: &mut Live) {
    let Some(mut s) = g.session.take() else {
        return;
    };
    let (live2, prompter, tap) = (live.clone(), g.prompter.clone(), g.tap.clone());
    tap.turn_start(&Origin::resumed(), None);
    g.task = Some(tokio::spawn(async move {
        let mut sink = Tee {
            first: json_sink(prompter.clone()),
            second: tap.sink(),
        };
        let r = s.resume_background(&mut sink).await;
        let error = r.err().map(|e| format!("{e:#}"));
        let mut done = json!({"type": "done", "resumed": true, "error": error, "usage": s.usage, "title": s.title});
        if error.is_none() && s.stopped_at_step_limit().is_some() {
            done["stopped"] = json!(crate::cli::STEP_LIMIT_STOP);
        }
        let mut g = live2.lock().await;
        tap.end_with(&s, error.as_deref(), json!({"resumed": true}));
        g.session = Some(s);
        g.task = None;
        prompter.watch(done);
        if let Some(st) = g.server.upgrade() {
            st.apply_pending(&mut g);
        }
        wake(&live2, &mut g);
        idle_if_so(&g);
    }));
}

/// A prompt attachment: inline media, or a path checked when the turn starts.
enum Attachment {
    Media(telchar_core::attachment::Attached),
    Path(String),
}

/// The `attachments` of a message body. Inline data must be an image or
/// PDF; images are fitted to the configured limits.
fn attachments(
    b: &Value,
    limits: &telchar_core::media::ImageLimits,
) -> Result<Vec<Attachment>, ApiError> {
    use telchar_core::media;
    let bad = |why: String| ApiError(StatusCode::BAD_REQUEST, why);
    let list = match &b["attachments"] {
        Value::Null => return Ok(vec![]),
        Value::Array(list) => list,
        _ => return Err(bad("\"attachments\" must be a list".into())),
    };
    let mut out = Vec::new();
    for (i, a) in list.iter().enumerate() {
        match (a["data"].as_str(), a["path"].as_str()) {
            (Some(data), None) => {
                let name = a["name"].as_str().unwrap_or("attachment").to_string();
                let bytes = media::unbase64(data.trim())
                    .ok_or_else(|| bad(format!("attachment {i}: \"data\" is not base64")))?;
                let mime = media::detect(&bytes)
                    .ok_or_else(|| bad(format!("attachment {i}: not an image, PDF or video")))?;
                let mut m = telchar_ai::Media::base64(mime, data.trim());
                if mime.starts_with("image/") {
                    match media::normalize(mime, data.trim(), limits) {
                        Ok(None) => {}
                        Ok(Some((mime, data))) => m = telchar_ai::Media::base64(mime, data),
                        Err(e) => return Err(bad(e.message(&name, limits))),
                    }
                }
                let m = match a["name"].as_str() {
                    Some(n) => m.named(n),
                    None => m,
                };
                out.push(Attachment::Media(telchar_core::attachment::Attached {
                    label: a["label"].as_str().map(str::to_string),
                    description: a["description"].as_str().map(str::to_string),
                    ..telchar_core::attachment::Attached::inline(m)
                }));
            }
            (None, Some(path)) if !path.trim().is_empty() => {
                out.push(Attachment::Path(path.to_string()))
            }
            _ => {
                return Err(bad(format!(
                    "attachment {i}: give one of \"data\" (base64) or \"path\""
                )))
            }
        }
    }
    Ok(out)
}

async fn abort(
    State(st): State<St>,
    UrlPath(id): UrlPath<String>,
) -> Result<Json<Value>, ApiError> {
    abort_session(&st, &id, false).await.map(Json)
}

/// Stop session `id`'s turn. A client's abort of an idle session stops
/// its background commands; a device's (`device`) does nothing then.
async fn abort_session(st: &St, id: &str, device: bool) -> Result<Value, ApiError> {
    let id = id.to_string();
    let live = st.live(&id).await?;
    let mut g = live.lock().await;
    let Some(mut t) = g.task.take() else {
        if device {
            return Ok(json!({"aborted": false}));
        }
        // Idle: stop its background commands (and the wait to resume for
        // them); reloading drops the stopped ones unreported.
        let waiting = g.waiter.take().inspect(|w| w.abort()).is_some();
        let running = g.session.as_ref().map_or(0, |s| s.background_running());
        if waiting || running > 0 {
            g.jobs.stop_all().await;
            // A fresh registry: the stopped ones are dropped unreported.
            // The session's environment stays.
            let environment = g.jobs.environment();
            g.jobs = Jobs::default();
            g.jobs.set_environment(environment);
            st.reload(&mut g, &id)?;
            return Ok(json!({"aborted": false, "background_stopped": running}));
        }
        return Ok(json!({"aborted": false}));
    };
    // An auto mode check waiting on its model blocks the task's thread,
    // so the abort can't land until it ends: it ends at once (#482).
    telchar_core::auto_mode::stop_checks(&id);
    t.abort();
    // The user interrupted the turn: the session goes idle as interrupted.
    if let Ok(db) = st.store() {
        if db.get(&id).ok().flatten().is_some() {
            let _ = db.set_idle(&id, "interrupted");
        }
    }
    // Unblocks a tool waiting on a prompt (it is declined), and any later
    // prompt is refused at once; the abort lands at the task's next await.
    let events = g.prompter.events.lock().unwrap().take();
    g.prompter.clear();
    // Until the task stops it can still record a result. Reloading first
    // would leave the call unanswered in the reloaded session, which the
    // next prompt then answers a second time. The task cannot finish
    // normally meanwhile: it needs this lock to hand the session back.
    let stopped = tokio::time::timeout(STOP_WAIT, &mut t).await.is_ok();
    if let Some(tx) = events {
        let _ = tx.send(json!({"type": "done", "error": "aborted"}));
    }
    g.prompter
        .watch(json!({"type": "done", "error": "aborted"}));
    g.tap.end_stopped("aborted");
    if !stopped {
        // Still inside a blocking call: reload when it returns. The
        // session stays busy until then.
        let (st, live, id) = (st.clone(), live.clone(), id.clone());
        tokio::spawn(async move {
            let _ = t.await;
            let mut g = live.lock().await;
            if g.session.is_none() && g.task.is_none() {
                match st.reload(&mut g, &id) {
                    Ok(()) => {
                        hold(&mut g);
                        st.apply_pending(&mut g);
                        wake(&live, &mut g);
                        idle_if_so(&g);
                    }
                    Err(e) => eprintln!("serve: could not reload session {id}: {e:#}"),
                }
            }
        });
        return Ok(json!({"aborted": true, "stopping": true}));
    }
    if let Err(e) = st.reload(&mut g, &id) {
        // Not left busy forever: the next request loads it afresh.
        drop(g);
        st.live.lock().await.remove(&id);
        return Err(e.into());
    }
    // Its background commands survive the abort (as in OpenCode): wait
    // for them again. An abort of the idle session stops them.
    hold(&mut g);
    st.apply_pending(&mut g);
    wake(&live, &mut g);
    idle_if_so(&g);
    Ok(json!({"aborted": true}))
}

/// The environment the session's shell commands run in, when one was set.
async fn environment(
    State(st): State<St>,
    UrlPath(id): UrlPath<String>,
) -> Result<Json<Value>, ApiError> {
    let live = st.live(&id).await?;
    let g = live.lock().await;
    Ok(Json(json!({"variables": g.jobs.environment()})))
}

/// Replace the environment the session's shell commands run in, as
/// OpenCode's `PUT /api/session/:id/environment` does: `{"variables":
/// {...}}` replaces this server's own for its commands; `null` goes back
/// to it.
async fn set_environment(
    State(st): State<St>,
    UrlPath(id): UrlPath<String>,
    Json(b): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    let variables = match b.get("variables") {
        None | Some(Value::Null) => None,
        Some(v) => Some(
            serde_json::from_value::<std::collections::BTreeMap<String, String>>(v.clone())
                .map_err(|_| {
                    ApiError(
                        StatusCode::BAD_REQUEST,
                        "variables must map names to strings".into(),
                    )
                })?,
        ),
    };
    let live = st.live(&id).await?;
    let g = live.lock().await;
    g.jobs.set_environment(variables);
    Ok(Json(json!({"variables": g.jobs.environment()})))
}

/// Move the running turn's foreground commands to the background (OpenCode's
/// `POST /api/session/:id/background`); the model is told and carries on.
async fn background(
    State(st): State<St>,
    UrlPath(id): UrlPath<String>,
) -> Result<Json<Value>, ApiError> {
    let live = st.live(&id).await?;
    let g = live.lock().await;
    let moved: Vec<Value> = g
        .jobs
        .background_all()
        .iter()
        .map(|r| json!({"id": r.id, "type": "shell", "title": r.command}))
        .collect();
    Ok(Json(json!({"backgrounded": moved})))
}

/// The session's running commands, foreground and background.
async fn jobs(State(st): State<St>, UrlPath(id): UrlPath<String>) -> Result<Json<Value>, ApiError> {
    let live = st.live(&id).await?;
    let g = live.lock().await;
    let mut data: Vec<Value> = g
        .jobs
        .foreground()
        .iter()
        .map(|r| json!({"id": r.id, "command": r.command, "pid": r.pid, "background": false}))
        .collect();
    data.extend(g.jobs.running_jobs().iter().map(|j| {
        json!({"id": j.id, "command": j.command, "pid": j.pid, "background": true, "output": j.file})
    }));
    Ok(Json(json!({"data": data})))
}

/// Stop one running command (OpenCode's job cancel). Cancelling one that
/// already finished does nothing.
async fn cancel_job(
    State(st): State<St>,
    UrlPath((id, jid)): UrlPath<(String, String)>,
) -> Result<Json<Value>, ApiError> {
    let live = st.live(&id).await?;
    let g = live.lock().await;
    Ok(Json(json!({"cancelled": g.jobs.cancel(&jid)})))
}

async fn answer_permission(
    State(st): State<St>,
    UrlPath((id, rid)): UrlPath<(String, String)>,
    Json(b): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    let reply = match b["reply"].as_str() {
        Some("once") => Reply::Once(None),
        Some("always") => Reply::Always(None),
        Some("reject") => Reply::Reject(b["message"].as_str().map(str::to_string)),
        _ => {
            return Err(ApiError(
                StatusCode::BAD_REQUEST,
                "reply must be once, always or reject".into(),
            ))
        }
    };
    let live = st.live(&id).await?;
    let p = live.lock().await.prompter.clone();
    let pending = p.pending.lock().unwrap().remove(&rid);
    match pending {
        Some((Pending::Permission(tx), _)) => {
            let _ = tx.send(reply);
            Ok(Json(json!({"ok": true})))
        }
        _ => Err(ApiError(
            StatusCode::NOT_FOUND,
            format!("no open permission request {rid}"),
        )),
    }
}

async fn answer_question(
    State(st): State<St>,
    UrlPath((id, qid)): UrlPath<(String, String)>,
    Json(b): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    let answers: Option<Vec<Vec<String>>> = if b["dismiss"].as_bool() == Some(true) {
        None
    } else {
        Some(serde_json::from_value(b["answers"].clone()).map_err(|_| {
            ApiError(
                StatusCode::BAD_REQUEST,
                "answers must be a list of lists of strings".into(),
            )
        })?)
    };
    let live = st.live(&id).await?;
    let p = live.lock().await.prompter.clone();
    let pending = p.pending.lock().unwrap().remove(&qid);
    match pending {
        Some((Pending::Question(tx), _)) => {
            let _ = tx.send(answers);
            Ok(Json(json!({"ok": true})))
        }
        _ => Err(ApiError(
            StatusCode::NOT_FOUND,
            format!("no open question {qid}"),
        )),
    }
}

/// Fork a session (OpenCode's `session.fork`): a new session with its
/// history through the latest message, or up to the one numbered `before`.
async fn fork(
    State(st): State<St>,
    UrlPath(id): UrlPath<String>,
    body: Option<Json<Value>>,
) -> Result<Json<Value>, ApiError> {
    if !st.store()?.get(&id)?.is_some_and(|i| st.ours(&i)) {
        return Err(not_found(&id));
    }
    let b = body.map(|b| b.0).unwrap_or_default();
    let before = match &b["before"] {
        Value::Null => None,
        v => Some(v.as_i64().ok_or_else(|| {
            ApiError(
                StatusCode::BAD_REQUEST,
                "before must be a message number".into(),
            )
        })?),
    };
    let to = session::new_id();
    let info = st.store()?.fork_at(&id, &to, before).map_err(|e| {
        if e.is::<telchar_core::fork::Empty>() {
            ApiError(StatusCode::BAD_REQUEST, format!("{e:#}"))
        } else if e.is::<telchar_core::fork::MessageNotFound>() {
            ApiError(StatusCode::NOT_FOUND, format!("{e:#}"))
        } else {
            e.into()
        }
    })?;
    let origin = st.store()?.fork_origin(&info.id)?;
    Ok(Json(
        json!({"id": info.id, "title": info.title, "agent": info.agent, "model": info.model, "usage": info.usage, "directory": info.directory, "fork": origin}),
    ))
}

/// Run a shell command as the user (OpenCode's `session.shell`): no
/// permission check and no model call; its output joins the session for the
/// model's next step. Answers once it ends. The session is busy meanwhile,
/// and an abort leaves the command running, to be recorded when it ends.
async fn shell(
    State(st): State<St>,
    UrlPath(id): UrlPath<String>,
    Json(b): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    let command = b["command"]
        .as_str()
        .map(str::to_string)
        .filter(|c| !c.trim().is_empty())
        .ok_or_else(|| ApiError(StatusCode::BAD_REQUEST, "\"command\" is required".into()))?;
    let live = st.live(&id).await?;
    let mut g = live.lock().await;
    let mut s = g.session.take().ok_or_else(busy)?;
    if let Some(w) = g.waiter.take() {
        w.abort();
    }
    let (tx, rx) = tokio::sync::oneshot::channel();
    let live2 = live.clone();
    g.task = Some(tokio::spawn(async move {
        let r = s.shell(&command).await;
        let mut g = live2.lock().await;
        g.session = Some(s);
        g.task = None;
        wake(&live2, &mut g);
        drop(g);
        let _ = tx.send(r);
    }));
    drop(g);
    let ran = rx
        .await
        .map_err(|_| ApiError(StatusCode::CONFLICT, "aborted".into()))?
        .map_err(|e| ApiError(StatusCode::BAD_REQUEST, format!("{e:#}")))?;
    Ok(Json(json!({
        "id": ran.id,
        "command": ran.command,
        "state": ran.state.as_str(),
        "exit": ran.exit,
        "output": ran.output,
        "truncated": ran.truncated,
    })))
}

async fn undo(st: State<St>, id: UrlPath<String>) -> Result<Json<Value>, ApiError> {
    undo_redo(st, id, true).await
}

async fn redo(st: State<St>, id: UrlPath<String>) -> Result<Json<Value>, ApiError> {
    undo_redo(st, id, false).await
}

async fn undo_redo(
    State(st): State<St>,
    UrlPath(id): UrlPath<String>,
    is_undo: bool,
) -> Result<Json<Value>, ApiError> {
    let live = st.live(&id).await?;
    let mut g = live.lock().await;
    let changes = st.undo_live(&live, &mut g, &id, is_undo)?;
    let note = changes.as_ref().and_then(|c| c.note());
    let files = changes.map(|c| c.changes.into_iter().map(|c| c.path).collect::<Vec<_>>());
    let mut out = json!({ "files": files });
    if let Some(n) = note {
        out["note"] = json!(n);
    }
    Ok(Json(out))
}

/// Where the generated token is kept for local clients to read.
pub fn token_path() -> PathBuf {
    telchar_core::paths::data_dir().join("serve-token")
}

/// The token saved at `path`, or a new random one saved there (0600). The
/// boolean is true when it was just created.
pub fn load_or_create_token(path: &Path) -> Result<(String, bool)> {
    if let Ok(t) = std::fs::read_to_string(path) {
        let t = t.trim();
        if t.len() >= 32 {
            telchar_core::paths::tighten(path)?;
            return Ok((t.to_string(), false));
        }
    }
    let t = telchar_core::paths::random_token(32);
    telchar_core::paths::write_private(path, format!("{t}\n").as_bytes())
        .map_err(|e| anyhow::anyhow!("writing {}: {e}", path.display()))?;
    Ok((t, true))
}

pub async fn run(st: St, host: &str, port: u16) -> Result<()> {
    // Expired session buckets go, now and once a day (D105, D106).
    telchar_core::session_bucket::housekeeping(telchar_core::session_bucket::Buckets::here());
    telchar_core::automation::spawn_scheduler(&st.loaded);
    let listener = tokio::net::TcpListener::bind((host, port)).await?;
    eprintln!(
        "telchar serving {} on http://{} (bearer token required)",
        st.cwd.display(),
        listener.local_addr()?,
    );
    serve_on(st, listener, host).await
}

/// Serve on an already bound listener; `host` is what it was bound as.
pub async fn serve_on(st: St, listener: tokio::net::TcpListener, host: &str) -> Result<()> {
    let _ = st.hosts.set(allowed_hosts(host, listener.local_addr()?));
    // Cheap: the branch watch finds its target in the background.
    st.watching();
    // Take back what a previous server handed over (never starts a daemon).
    #[cfg(unix)]
    {
        let st = st.clone();
        tokio::spawn(async move { st.recover().await });
    }
    axum::serve(listener, router(st)).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::StreamExt;
    use telchar_core::session::Sink;

    // D109: a background task's report Telchar recorded stays in the
    // session's messages, with its heading for the client to show; text
    // the user typed in the same shape is theirs.
    #[test]
    fn a_recorded_report_is_kept_with_its_heading() {
        use telchar_ai::claude_agent::report::{message, Report};
        let r = Report {
            task_id: "a1".into(),
            description: "Review the parser".into(),
            kind: "local_agent".into(),
            status: "completed".into(),
            ..Default::default()
        };
        let report = message(std::slice::from_ref(&r));
        let typed = telchar_ai::Message::user(r.text());
        let nudge = telchar_ai::Message::user(telchar_core::runner::NO_REPLY_NUDGE);
        let all = vec![typed.clone(), report.clone(), nudge];
        let shown = transcript(&all);
        assert_eq!(shown, vec![&typed, &report]);
        let v = serde_json::to_value(shown[1]).unwrap();
        assert_eq!(
            v["parts"][0]["data"]["report"], "background agent \"Review the parser\" finished",
            "{v}"
        );
        assert_eq!(
            transcript_seqs(&all, &[Some(1), Some(2), Some(3)]),
            vec![Some(1), Some(2)]
        );
    }

    // #203: a prompt Claude Code withdrew is closed for every client with
    // `prompt_resolved` by `withdrawn`, and taken off the open ones, so a
    // late answer is 404; one a phone answered still says `device`.
    #[test]
    fn a_withdrawn_prompt_is_resolved_as_withdrawn() {
        use telchar_core::race::Answerer;
        let p = Arc::new(Prompter::default());
        let (tx, mut rx) = mpsc::unbounded_channel();
        p.follow(tx);
        for (by, want) in [
            (Answerer::withdrawn("Claude Code"), "withdrawn"),
            (Answerer::device("Phone"), "device"),
        ] {
            let race: Race<Reply> = Race::new(false);
            let asking = {
                let (p, race) = (p.clone(), race.clone());
                std::thread::spawn(move || {
                    Asker::ask_racing(
                        &*p,
                        &Request {
                            action: "shell".into(),
                            resources: vec!["ls".into()],
                            save: vec![],
                            title: "ls".into(),
                            access: None,
                        },
                        None,
                        &race,
                    )
                })
            };
            let shown = loop {
                if let Ok(v) = rx.try_recv() {
                    break v;
                }
                std::thread::sleep(Duration::from_millis(5));
            };
            assert_eq!(shown["type"], "permission");
            assert!(race.settle(Reply::Reject(None), by));
            assert_eq!(asking.join().unwrap(), None);
            let resolved = rx.try_recv().unwrap();
            assert_eq!(resolved["type"], "prompt_resolved");
            assert_eq!(resolved["id"], shown["id"]);
            assert_eq!(resolved["by"], want);
            assert!(p.pending.lock().unwrap().is_empty(), "late answers are 404");
        }
    }

    // #488: a client is shown what an answer saves, narrowed as the
    // terminal narrows it: for a file directly in the home folder (a fake
    // one), that file, never the whole home folder the request's raw
    // `save` names.
    #[test]
    fn a_client_is_shown_the_narrowed_save() {
        let home = tempfile::tempdir().unwrap();
        let home = home.path().canonicalize().unwrap();
        let file = home.join(".zshrc").display().to_string();
        let p = Arc::new(Prompter::default());
        let (tx, mut rx) = mpsc::unbounded_channel();
        p.follow(tx);
        let race: Race<Reply> = Race::new(false);
        let asking = {
            let (p, race, home, file) = (p.clone(), race.clone(), home.clone(), file.clone());
            std::thread::spawn(move || {
                telchar_core::permission::with_test_home(&home, || {
                    Asker::ask_racing(
                        &*p,
                        &Request {
                            action: "external_directory".into(),
                            resources: vec![file],
                            save: vec![format!("{}/*", home.display())],
                            title: format!("Access outside the project: {}", home.display()),
                            access: Some(telchar_core::permission::Access::Read),
                        },
                        None,
                        &race,
                    )
                })
            })
        };
        let shown = loop {
            if let Ok(v) = rx.try_recv() {
                break v;
            }
            std::thread::sleep(Duration::from_millis(5));
        };
        assert_eq!(shown["type"], "permission");
        assert_eq!(shown["save"], json!([file]), "{shown}");
        assert!(race.settle(
            Reply::Reject(None),
            telchar_core::race::Answerer::withdrawn("test")
        ));
        assert_eq!(asking.join().unwrap(), None);
    }

    // #238: a client's answer that reached the prompt after Claude Code
    // withdrew it isn't the answer: every client is told it was withdrawn.
    // One that comes first settles the race, and a withdrawal before it is
    // sent takes it back: every client is told then.
    #[test]
    fn a_client_answer_the_withdrawal_beat_is_resolved_as_withdrawn() {
        use telchar_core::race::Answerer;
        let p = Arc::new(Prompter::default());
        let (tx, mut rx) = mpsc::unbounded_channel();
        p.follow(tx);
        let race: Race<Reply> = Race::new(false);
        assert!(race.settle(Reply::Reject(None), Answerer::withdrawn("Claude Code")));
        let (answer, answered) = oneshot::channel();
        answer.send(Reply::Once(None)).unwrap();
        let (unused, _) = oneshot::channel();
        let shown = p.open(
            "perm_1".into(),
            json!({"type": "permission", "id": "perm_1"}),
            Pending::Permission(unused),
            answered,
            Some(&race),
        );
        assert!(matches!(shown, Shown::Elsewhere));
        assert_eq!(rx.try_recv().unwrap()["type"], "permission");
        let resolved = rx.try_recv().unwrap();
        assert_eq!(resolved["type"], "prompt_resolved");
        assert_eq!(resolved["id"], "perm_1");
        assert_eq!(resolved["by"], "withdrawn");
        assert!(p.pending.lock().unwrap().is_empty());

        let race: Race<Reply> = Race::new(false);
        let (answer, answered) = oneshot::channel();
        answer.send(Reply::Session(None)).unwrap();
        let (unused, _) = oneshot::channel();
        let shown = p.open(
            "perm_2".into(),
            json!({"type": "permission", "id": "perm_2"}),
            Pending::Permission(unused),
            answered,
            Some(&race),
        );
        assert!(matches!(shown, Shown::Answered(Reply::Session(None))));
        assert_eq!(
            race.won(),
            Some((Reply::Session(None), Answerer::terminal()))
        );
        assert_eq!(rx.try_recv().unwrap()["type"], "permission");
        assert!(rx.try_recv().is_err(), "answered: nothing more yet");
        assert!(race.revoke(Answerer::withdrawn("Claude Code")));
        let resolved = rx.try_recv().unwrap();
        assert_eq!(resolved["type"], "prompt_resolved");
        assert_eq!(resolved["id"], "perm_2");
        assert_eq!(resolved["kind"], "permission");
        assert_eq!(resolved["by"], "withdrawn");
    }

    // Generated media is announced by its metadata only; clients read the
    // bytes from the session's messages.
    #[test]
    fn media_events_carry_metadata_not_bytes() {
        let p = Arc::new(Prompter::default());
        let (tx, mut rx) = mpsc::unbounded_channel();
        p.follow(tx);
        let mut sink = json_sink(p);
        let png = telchar_ai::Media::base64("image/png", "iVBORw0KGgo=").named("cat.png");
        sink.media(&png);
        let ev = rx.try_recv().unwrap();
        assert_eq!(
            ev,
            json!({"type": "media", "mime": "image/png", "name": "cat.png", "size": 8})
        );
        let mut url = telchar_ai::Media::base64("image/jpeg", "");
        url.source = telchar_ai::Source::Url("https://example.com/a.jpg".into());
        sink.media(&url);
        assert_eq!(
            rx.try_recv().unwrap(),
            json!({"type": "media", "mime": "image/jpeg", "name": null, "url": "https://example.com/a.jpg"})
        );
    }

    // Nested subagents: events name the innermost one running, and the
    // parent's again once they end.
    #[test]
    fn child_events_name_the_innermost_subagent() {
        let p = Arc::new(Prompter::default());
        let (tx, mut rx) = mpsc::unbounded_channel();
        p.follow(tx);
        let mut sink = json_sink(p);
        let child = |id: &str, parent: &str, depth| session::ChildSession {
            id: id.into(),
            parent_id: parent.into(),
            depth,
            title: format!("t-{id}"),
        };
        sink.tool_start("t1", "subagent", &json!({"agent": "general"}));
        sink.child_start(&child("c1", "top", 1));
        sink.tool_start("t2", "general › subagent", &json!({"agent": "explore"}));
        sink.child_start(&child("c2", "c1", 2));
        sink.child_text("deep");
        sink.child_end("c2", "completed", None);
        sink.tool_end("t2", "general › subagent", "ok", false);
        sink.child_end("c1", "failed", Some("boom"));
        sink.tool_end("t1", "subagent", "failed", true);
        let evs: Vec<Value> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
        let s = |i: usize| evs[i].get("session").cloned().unwrap_or(Value::Null);
        assert_eq!(evs[1]["tool"], "t1");
        assert_eq!(evs[1]["agent"], "general");
        assert_eq!(
            (s(2), &evs[3]["tool"], &evs[3]["agent"]),
            (json!("c1"), &json!("t2"), &json!("explore"))
        );
        assert_eq!(
            (s(3), &evs[3]["parent"], &evs[3]["depth"]),
            (json!("c2"), &json!("c1"), &json!(2))
        );
        assert_eq!((s(4), &evs[4]["delta"]), (json!("c2"), &json!("deep")));
        assert_eq!(s(6), json!("c1"), "{:?}", evs[6]);
        assert_eq!(
            evs[7],
            json!({"type": "child_end", "session": "c1", "status": "failed", "error": "boom"})
        );
        assert_eq!(s(8), Value::Null, "the parent's own call");
    }

    /// An OpenAI-compatible model: asks to run `echo served`, then reports the result.
    async fn fake_model() -> String {
        async fn chat(Json(b): Json<Value>) -> Response {
            let last = b["messages"].as_array().unwrap().last().unwrap().clone();
            let chunks: Vec<Value> = if last["content"].is_array() {
                // A prompt with attachments: say what came, run nothing.
                let parts = last["content"].clone();
                vec![
                    json!({"choices": [{"delta": {"content": format!("got: {parts}")}, "finish_reason": "stop"}], "usage": {"prompt_tokens": 3, "completion_tokens": 2}}),
                ]
            } else if b.get("tools").is_none() {
                vec![
                    json!({"choices": [{"delta": {"content": "A title"}, "finish_reason": "stop"}]}),
                ]
            } else if last["role"] == "tool" {
                vec![
                    json!({"choices": [{"delta": {"content": format!("done: {}", last["content"].as_str().unwrap_or(""))}, "finish_reason": "stop"}], "usage": {"prompt_tokens": 3, "completion_tokens": 2}}),
                ]
            } else {
                vec![
                    json!({"choices": [{"delta": {"tool_calls": [{"index": 0, "id": "c1", "type": "function", "function": {"name": "shell", "arguments": "{\"command\": \"echo served\", \"description\": \"echo\"}"}}]}, "finish_reason": "tool_calls"}], "usage": {"prompt_tokens": 3, "completion_tokens": 2}}),
                ]
            };
            let mut body = String::new();
            for c in chunks {
                body.push_str(&format!("data: {c}\n\n"));
            }
            body.push_str("data: [DONE]\n\n");
            ([("content-type", "text/event-stream")], body).into_response()
        }
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(l, Router::new().route("/v1/chat/completions", post(chat)))
                .await
                .unwrap()
        });
        format!("http://{addr}/v1")
    }

    const TOKEN: &str = "test-token";

    /// A client that sends the test token on every request.
    fn client() -> reqwest::Client {
        let mut h = reqwest::header::HeaderMap::new();
        h.insert("authorization", format!("Bearer {TOKEN}").parse().unwrap());
        reqwest::Client::builder()
            .default_headers(h)
            .build()
            .unwrap()
    }

    async fn start(dir: &std::path::Path, token: &str) -> String {
        start_with(dir, token, json!([])).await
    }

    /// A server whose config adds `permissions` to asking for shell commands.
    async fn start_with(dir: &std::path::Path, token: &str, permissions: Value) -> String {
        let base = fake_model().await;
        let mut rules = vec![json!({"action": "shell", "resource": "*", "effect": "ask"})];
        rules.extend(permissions.as_array().cloned().unwrap_or_default());
        let config = serde_json::from_value(json!({
            "model": "fake/m",
            "snapshots": false,
            "providers": {"fake": {"protocol": "openai-chat", "settings": {"baseURL": base, "apiKey": "x"}}},
            "permissions": rules
        }))
        .unwrap();
        let loaded = Loaded {
            config,
            files: vec![],
            root: dir.to_path_buf(),
            ..Default::default()
        };
        let st = Server::new(
            loaded,
            dir.to_path_buf(),
            dir.join("sessions.db"),
            false,
            token.to_string(),
            telchar_core::mcp::Mcp::empty(),
        );
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        tokio::spawn(async move { serve_on(st, l, "127.0.0.1").await.unwrap() });
        format!("http://{addr}")
    }

    /// Send a message and follow its event stream, answering permission requests.
    async fn turn(
        c: &reqwest::Client,
        base: &str,
        id: &str,
        text: &str,
        reply: Value,
    ) -> Vec<Value> {
        turn_with(c, base, id, json!({"text": text}), reply).await
    }

    /// `turn` with a whole message body.
    async fn turn_with(
        c: &reqwest::Client,
        base: &str,
        id: &str,
        body: Value,
        reply: Value,
    ) -> Vec<Value> {
        let resp = c
            .post(format!("{base}/sessions/{id}/messages"))
            .json(&body)
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), 200);
        let mut stream = resp.bytes_stream();
        let (mut buf, mut events) = (String::new(), Vec::new());
        while let Some(chunk) = stream.next().await {
            buf.push_str(&String::from_utf8_lossy(&chunk.unwrap()));
            while let Some(i) = buf.find("\n\n") {
                let block: String = buf.drain(..i + 2).collect();
                let Some(data) = block.lines().find_map(|l| l.strip_prefix("data: ")) else {
                    continue;
                };
                let v: Value = serde_json::from_str(data).unwrap();
                if v["type"] == "permission" {
                    let rid = v["id"].as_str().unwrap();
                    assert!(
                        rid.starts_with("perm_") && rid.len() == 5 + 32,
                        "ids are random: {rid}"
                    );
                    let r = c
                        .post(format!(
                            "{base}/sessions/{id}/permissions/{}",
                            v["id"].as_str().unwrap()
                        ))
                        .json(&reply)
                        .send()
                        .await
                        .unwrap();
                    assert_eq!(r.status(), 200);
                }
                events.push(v);
            }
        }
        events
    }

    /// A phone follows a serve-owned session end to end: the gateway on
    /// loopback iroh with relays off, a fake device key, and serve's hub
    /// on the gateway's control socket. The prompt shows as sent, its
    /// permission request and answer come with the same id, the session
    /// goes idle, and a snapshot afterwards (from serve's store) shows
    /// what the phone saw live.
    #[cfg(all(unix, feature = "remote"))]
    #[tokio::test(flavor = "multi_thread")]
    async fn a_phone_watches_a_serve_session() {
        use telchar_core::remote::{client, gateway, phone, settings::Relay, store, tap};
        let wait = Duration::from_secs(20);
        let tmp = tempfile::tempdir_in("/tmp").unwrap();
        let dir = tmp.path().canonicalize().unwrap();
        std::fs::create_dir_all(dir.join("p")).unwrap();
        let mut o = gateway::Options::new(dir.join("run"), Relay::None);
        o.key = dir.join("remote-key");
        o.db = dir.join("remote.db");
        o.sessions_db = Some(dir.join("p/sessions.db"));
        o.config_dir = None;
        o.loopback = true;
        o.idle = Duration::from_secs(3600);
        let (tx, rx) = tokio::sync::oneshot::channel();
        let gw = tokio::spawn(gateway::serve(o, Some(tx)));
        let ready = tokio::time::timeout(wait, rx).await.unwrap().unwrap();
        // serve, with its hub on this gateway.
        let base = fake_model().await;
        let config = serde_json::from_value(json!({
            "model": "fake/m",
            "snapshots": false,
            "providers": {"fake": {"protocol": "openai-chat", "settings": {"baseURL": base, "apiKey": "x"}}},
            "permissions": [{"action": "shell", "resource": "*", "effect": "ask"}]
        }))
        .unwrap();
        let p = dir.join("p");
        let st = Server::with_daemon(
            Loaded {
                config,
                files: vec![],
                root: p.clone(),
                ..Default::default()
            },
            p.clone(),
            p.join("sessions.db"),
            false,
            TOKEN.to_string(),
            telchar_core::mcp::Mcp::empty(),
            None,
        );
        let hub = Hub::connect_to(
            tap::kind::SERVE,
            dir.join("run"),
            tap::Limits {
                merge_window: Duration::ZERO,
                ..Default::default()
            },
            Duration::from_millis(20),
        );
        st.use_hub(hub.clone());
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = format!("http://{}", l.local_addr().unwrap());
        tokio::spawn(serve_on(st, l, "127.0.0.1"));
        let c = client();
        let id = c
            .post(format!("{addr}/sessions"))
            .send()
            .await
            .unwrap()
            .json::<Value>()
            .await
            .unwrap()["id"]
            .as_str()
            .unwrap()
            .to_string();
        assert!(hub.sync().await);
        // A phone with a grant on it.
        let ph = phone::Phone::new().await.unwrap();
        store::Store::open(&dir.join("remote.db"))
            .unwrap()
            .pair(&ph.id(), "Phone", "ios", None, None, Some(&id))
            .unwrap();
        let conn = ph
            .connect(
                &ready.node_id,
                &ready.addrs,
                telchar_core::remote::REMOTE_ALPN,
            )
            .await
            .unwrap();
        let list = phone::request(&conn, "GET", "/v1/sessions", &[], b"")
            .await
            .unwrap();
        assert_eq!(list.body[0]["id"], id.as_str());
        assert_eq!(list.body[0]["owner"], "serve");
        let snap = phone::request(&conn, "GET", &format!("/v1/sessions/{id}"), &[], b"")
            .await
            .unwrap();
        let mut live = client::Transcript::default();
        let plan = live.load(&snap.body);
        let mut ev = phone::events(
            &conn,
            &format!("/v1/sessions/{id}/events"),
            plan.cursor.map(|c| c.id()).as_deref(),
        )
        .await
        .unwrap();
        // The turn, through serve's own API.
        let text = "say it\twith  spaces ✓";
        let own = turn(&c, &addr, &id, text, json!({"reply": "once"})).await;
        assert_eq!(own.last().unwrap()["type"], "done");
        let mut seen = vec![];
        loop {
            let (sse_id, data) = tokio::time::timeout(wait, ev.event())
                .await
                .unwrap()
                .unwrap();
            assert!(matches!(
                live.deliver(sse_id.as_deref(), &data),
                client::Verdict::Apply(_)
            ));
            seen.push(data.clone());
            if data["type"] == "session_status" {
                break;
            }
        }
        let kinds: Vec<&str> = seen.iter().map(|e| e["type"].as_str().unwrap()).collect();
        assert_eq!(kinds[..2], ["turn_start", "user_message"]);
        assert_eq!(seen[0]["origin"], json!({"kind": "terminal", "name": ""}));
        assert_eq!(seen[1]["text"], text, "S25: as sent");
        let perm = seen.iter().find(|e| e["type"] == "permission").unwrap();
        let resolved = seen
            .iter()
            .find(|e| e["type"] == "prompt_resolved")
            .unwrap();
        assert_eq!(resolved["id"], perm["id"]);
        assert_eq!(resolved["reply"], "once");
        let done = seen.iter().find(|e| e["type"] == "done").unwrap();
        assert!(done["error"].is_null());
        assert_eq!(seen.last().unwrap()["busy"], json!(false));
        for e in &seen {
            assert_eq!(e["session"], id.as_str());
            assert_eq!(e["epoch"], hub.epoch());
        }
        // A snapshot now has the turn from serve's store.
        let snap = phone::request(&conn, "GET", &format!("/v1/sessions/{id}"), &[], b"")
            .await
            .unwrap();
        assert_eq!(snap.body["busy"], json!(false));
        assert!(snap.body["turn"].is_null());
        let mut later = client::Transcript::default();
        later.load(&snap.body);
        let no_cards = |t: &client::Transcript| -> Vec<Value> {
            t.items
                .iter()
                .filter(|i| i["kind"] != "permission")
                .cloned()
                .collect()
        };
        assert_eq!(no_cards(&later), no_cards(&live));
        assert_eq!(later.items[0]["text"], text);
        assert_eq!(
            later.cursor, live.cursor,
            "the snapshot's cursor is where the phone is"
        );
        drop(hub);
        let _ = ready.stop.send(true);
        tokio::time::timeout(wait, gw)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
    }

    /// Control (Phase B) of a serve-owned session from a phone: a
    /// message answers 202 with the turn's id and runs as the device's,
    /// its permission request is answered on the phone, the session goes
    /// idle (C10); the agent changes at once while idle (C3); an abort of
    /// a turn waiting on a prompt ends it as aborted, then idle; an
    /// idle abort does nothing; the commands include /compact.
    #[cfg(all(unix, feature = "remote"))]
    #[tokio::test(flavor = "multi_thread")]
    async fn a_phone_drives_a_serve_session() {
        use telchar_core::remote::{gateway, phone, settings::Relay, store, tap};
        let wait = Duration::from_secs(20);
        let tmp = tempfile::tempdir_in("/tmp").unwrap();
        let dir = tmp.path().canonicalize().unwrap();
        std::fs::create_dir_all(dir.join("p")).unwrap();
        let mut o = gateway::Options::new(dir.join("run"), Relay::None);
        o.key = dir.join("remote-key");
        o.db = dir.join("remote.db");
        o.sessions_db = Some(dir.join("p/sessions.db"));
        o.config_dir = None;
        o.loopback = true;
        o.idle = Duration::from_secs(3600);
        let (tx, rx) = tokio::sync::oneshot::channel();
        let gw = tokio::spawn(gateway::serve(o, Some(tx)));
        let ready = tokio::time::timeout(wait, rx).await.unwrap().unwrap();
        let base = fake_model().await;
        let config = serde_json::from_value(json!({
            "model": "fake/m",
            "snapshots": false,
            "providers": {"fake": {"protocol": "openai-chat", "settings": {"baseURL": base, "apiKey": "x"}}},
            "permissions": [{"action": "shell", "resource": "*", "effect": "ask"}]
        }))
        .unwrap();
        let p = dir.join("p");
        let st = Server::with_daemon(
            Loaded {
                config,
                files: vec![],
                root: p.clone(),
                ..Default::default()
            },
            p.clone(),
            p.join("sessions.db"),
            false,
            TOKEN.to_string(),
            telchar_core::mcp::Mcp::empty(),
            None,
        );
        let hub = Hub::connect_to(
            tap::kind::SERVE,
            dir.join("run"),
            tap::Limits {
                merge_window: Duration::ZERO,
                ..Default::default()
            },
            Duration::from_millis(20),
        );
        st.use_hub(hub.clone());
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = format!("http://{}", l.local_addr().unwrap());
        tokio::spawn(serve_on(st, l, "127.0.0.1"));
        let c = client();
        let id = c
            .post(format!("{addr}/sessions"))
            .send()
            .await
            .unwrap()
            .json::<Value>()
            .await
            .unwrap()["id"]
            .as_str()
            .unwrap()
            .to_string();
        assert!(hub.sync().await);
        let ph = phone::Phone::new().await.unwrap();
        store::Store::open(&dir.join("remote.db"))
            .unwrap()
            .pair(&ph.id(), "Phone", "ios", None, None, Some(&id))
            .unwrap();
        let conn = ph
            .connect(
                &ready.node_id,
                &ready.addrs,
                telchar_core::remote::REMOTE_ALPN,
            )
            .await
            .unwrap();
        let req = |m: &'static str, path: String, body: Value| {
            let conn = conn.clone();
            async move {
                let b = if body.is_null() {
                    vec![]
                } else {
                    serde_json::to_vec(&body).unwrap()
                };
                tokio::time::timeout(wait, phone::request(&conn, m, &path, &[], &b))
                    .await
                    .unwrap()
                    .unwrap()
            }
        };
        // The gateway tells serve the phone has control (C7).
        let deadline = tokio::time::Instant::now() + wait;
        while !hub.controlled(&id) {
            assert!(tokio::time::Instant::now() < deadline);
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let mut ev = phone::events(
            &conn,
            &format!("/v1/sessions/{id}/events"),
            Some(&format!("{}:0", hub.epoch())),
        )
        .await
        .unwrap();
        async fn next_of(ev: &mut phone::Events, t: &str) -> Value {
            loop {
                let (_, v) = tokio::time::timeout(Duration::from_secs(20), ev.event())
                    .await
                    .unwrap_or_else(|_| panic!("no {t} in time"))
                    .unwrap();
                if v["type"] == t {
                    return v;
                }
            }
        }
        let r = req(
            "POST",
            format!("/v1/sessions/{id}/messages"),
            json!({"text": "run it"}),
        )
        .await;
        assert_eq!(r.status, 202, "{:?}", r.body);
        let start = next_of(&mut ev, "turn_start").await;
        assert_eq!(start["turn"], r.body["turn"]);
        assert_eq!(start["origin"], json!({"kind": "device", "name": "Phone"}));
        let perm = next_of(&mut ev, "permission").await;
        assert_eq!(perm["origin"]["kind"], "device");
        // Busy meanwhile.
        let busy = req(
            "POST",
            format!("/v1/sessions/{id}/messages"),
            json!({"text": "x"}),
        )
        .await;
        assert_eq!(busy.status, 409);
        let r = req(
            "POST",
            format!(
                "/v1/sessions/{id}/permissions/{}",
                perm["id"].as_str().unwrap()
            ),
            json!({"reply": "once"}),
        )
        .await;
        assert_eq!(r.status, 200, "{:?}", r.body);
        let resolved = next_of(&mut ev, "prompt_resolved").await;
        assert_eq!(resolved["by"], json!({"kind": "device", "name": "Phone"}));
        let done = next_of(&mut ev, "done").await;
        assert!(done["error"].is_null(), "{done}");
        next_of(&mut ev, "session_status").await;
        // The agent, at once while idle.
        let cfg = req("GET", format!("/v1/sessions/{id}/config"), Value::Null).await;
        assert_eq!(cfg.body["agent"], "build", "{:?}", cfg.body);
        assert!(cfg.body["pending"].is_null());
        let bad = req(
            "PUT",
            format!("/v1/sessions/{id}/config"),
            json!({"model": "nope/none"}),
        )
        .await;
        assert_eq!(bad.status, 400, "{:?}", bad.body);
        let r = req(
            "PUT",
            format!("/v1/sessions/{id}/config"),
            json!({"agent": "plan"}),
        )
        .await;
        assert_eq!(r.status, 200, "{:?}", r.body);
        assert_eq!(r.body["agent"], "plan");
        assert_eq!(next_of(&mut ev, "config").await["agent"], "plan");
        let cmds = req("GET", format!("/v1/sessions/{id}/commands"), Value::Null).await;
        assert!(cmds
            .body
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["name"] == "compact"));
        // Idle: an abort does nothing.
        let r = req("POST", format!("/v1/sessions/{id}/abort"), Value::Null).await;
        assert_eq!(r.body, json!({"aborted": false}));
        // An abort of a turn waiting on its prompt (back on build; once
        // didn't approve the command for the session, so it asks again).
        let r = req(
            "PUT",
            format!("/v1/sessions/{id}/config"),
            json!({"agent": "build"}),
        )
        .await;
        assert_eq!(r.status, 200);
        let shown = |snap: &Value| -> Vec<String> {
            snap["messages"]
                .as_array()
                .unwrap()
                .iter()
                .filter_map(|m| m["text"].as_str().map(str::to_string))
                .collect()
        };
        let before = req("GET", format!("/v1/sessions/{id}"), Value::Null).await;
        let r = req(
            "POST",
            format!("/v1/sessions/{id}/messages"),
            json!({"text": "run it again"}),
        )
        .await;
        assert_eq!(r.status, 202, "{:?}", r.body);
        let p2 = next_of(&mut ev, "permission").await;
        let r = req("POST", format!("/v1/sessions/{id}/abort"), Value::Null).await;
        assert_eq!(r.body["aborted"], true, "{:?}", r.body);
        assert_eq!(next_of(&mut ev, "done").await["error"], "aborted");
        next_of(&mut ev, "session_status").await;
        // The stopped turn is in the snapshot, as the store has it: a
        // phone opening the session now doesn't lose it.
        let after = req("GET", format!("/v1/sessions/{id}"), Value::Null).await;
        assert!(
            after.body["messages"].as_array().unwrap().len()
                > before.body["messages"].as_array().unwrap().len(),
            "{:?}",
            after.body
        );
        assert_eq!(
            shown(&after.body).last().map(String::as_str),
            Some("run it again")
        );
        assert!(after.body["turn"].is_null());
        let late = req(
            "POST",
            format!(
                "/v1/sessions/{id}/permissions/{}",
                p2["id"].as_str().unwrap()
            ),
            json!({"reply": "once"}),
        )
        .await;
        assert_eq!(late.status, 404);
        // D51: a photo uploaded, then sent with a message, reaches the
        // model as an image after the text; /compact takes none (400,
        // and the photo waits to be sent again).
        let png = telchar_core::media::unbase64(PIXEL).unwrap();
        let up = {
            let conn = conn.clone();
            tokio::time::timeout(
                wait,
                phone::request(
                    &conn,
                    "POST",
                    &format!("/v1/sessions/{id}/attachments?name=dot.png"),
                    &[],
                    &png,
                ),
            )
            .await
            .unwrap()
            .unwrap()
        };
        assert_eq!(up.status, 200, "{:?}", up.body);
        let att = json!([{"id": up.body["id"]}]);
        let r = req(
            "POST",
            format!("/v1/sessions/{id}/messages"),
            json!({"text": "/compact", "attachments": att}),
        )
        .await;
        assert_eq!(r.status, 400, "{:?}", r.body);
        let r = req(
            "POST",
            format!("/v1/sessions/{id}/messages"),
            json!({"text": "look at this", "attachments": att}),
        )
        .await;
        assert_eq!(r.status, 202, "{:?}", r.body);
        let said = next_of(&mut ev, "user_message").await;
        assert_eq!(
            said["attachments"],
            json!([{"id": up.body["id"], "type": "image/png", "bytes": png.len(), "name": "dot.png", "width": 1, "height": 1}])
        );
        let mut got = String::new();
        loop {
            let v = next_of(&mut ev, "text").await;
            got.push_str(v["delta"].as_str().unwrap_or(""));
            if got.contains("image_url") {
                break;
            }
        }
        assert!(got.contains("look at this"), "{got}");
        assert!(
            got.contains(&format!("data:image/png;base64,{PIXEL}")),
            "{got}"
        );
        next_of(&mut ev, "session_status").await;
        // D52: without snapshots there's nothing to undo; the session's
        // commands come from its own jobs, through the hub.
        let r = req("POST", format!("/v1/sessions/{id}/undo"), Value::Null).await;
        assert_eq!(r.status, 200, "{:?}", r.body);
        assert_eq!(r.body, json!({"done": false, "files": []}));
        let r = req("GET", format!("/v1/sessions/{id}/jobs"), Value::Null).await;
        assert_eq!((r.status, r.body.clone()), (200, json!([])));
        let r = req("POST", format!("/v1/sessions/{id}/background"), Value::Null).await;
        assert_eq!(r.body, json!({"backgrounded": []}));
        // D61: a photo without text. The model gets the image alone (no
        // text block, none made up), the stream's user_message has "", and
        // the stored message has the image and no text part; with
        // ?media=meta the snapshot describes it, and its ref fetches it.
        let up = {
            let conn = conn.clone();
            tokio::time::timeout(
                wait,
                phone::request(
                    &conn,
                    "POST",
                    &format!("/v1/sessions/{id}/attachments?name=dot.png"),
                    &[],
                    &png,
                ),
            )
            .await
            .unwrap()
            .unwrap()
        };
        assert_eq!(up.status, 200, "{:?}", up.body);
        let r = req(
            "POST",
            format!("/v1/sessions/{id}/messages"),
            json!({"attachments": [{"id": up.body["id"]}], "client_id": "c9"}),
        )
        .await;
        assert_eq!(r.status, 202, "{:?}", r.body);
        let said = next_of(&mut ev, "user_message").await;
        assert_eq!(
            (said["text"].clone(), said["client_id"].clone()),
            (json!(""), json!("c9"))
        );
        let mut got = String::new();
        while !got.contains(']') {
            let v = next_of(&mut ev, "text").await;
            got.push_str(v["delta"].as_str().unwrap_or(""));
        }
        let sent: Value = serde_json::from_str(got.trim_start_matches("got: ")).unwrap();
        assert_eq!(
            sent,
            json!([{"type": "image_url", "image_url": {"url": format!("data:image/png;base64,{PIXEL}")}}]),
            "the image alone"
        );
        next_of(&mut ev, "session_status").await;
        let snap = req("GET", format!("/v1/sessions/{id}?media=meta"), Value::Null).await;
        let msgs = snap.body["messages"].as_array().unwrap();
        let last = msgs.iter().rev().find(|m| m["role"] == "user").unwrap();
        assert_eq!(last["text"], "");
        assert_eq!(last["parts"].as_array().unwrap().len(), 1, "{last}");
        let d = &last["parts"][0]["data"];
        assert_eq!(
            (d["type"].clone(), d["name"].clone(), d["width"].clone()),
            (json!("image/png"), json!("dot.png"), json!(1))
        );
        // (The model's echo of what it got, in its reply, has the URL.)
        assert!(!snap.body.to_string().contains("\"base64\":"), "no data");
        let fetched = tokio::time::timeout(
            wait,
            phone::fetch(
                &conn,
                &format!("/v1/sessions/{id}/media/{}", d["ref"].as_str().unwrap()),
            ),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!((fetched.status, fetched.body), (200, png.clone()));
        drop(hub);
        let _ = ready.stop.send(true);
        tokio::time::timeout(wait, gw)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_turn_with_an_approved_and_a_rejected_command() {
        let dir = tempfile::tempdir().unwrap();
        let base = start(dir.path(), TOKEN).await;
        let c = client();
        assert_eq!(
            c.get(format!("{base}/health"))
                .send()
                .await
                .unwrap()
                .json::<Value>()
                .await
                .unwrap()["ok"],
            true
        );

        let s: Value = c
            .post(format!("{base}/sessions"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let id = s["id"].as_str().unwrap().to_string();
        assert_eq!(s["model"], "fake/m");

        let ev = turn(&c, &base, &id, "run it", json!({"reply": "once"})).await;
        let kinds: Vec<&str> = ev.iter().map(|e| e["type"].as_str().unwrap()).collect();
        assert!(
            kinds.contains(&"permission") && kinds.contains(&"tool_start"),
            "{kinds:?}"
        );
        let end = ev.iter().find(|e| e["type"] == "tool_end").unwrap();
        assert_eq!(end["error"], false);
        assert!(end["output"].as_str().unwrap().contains("served"));
        assert!(ev
            .iter()
            .any(|e| e["type"] == "text" && e["delta"].as_str().unwrap().starts_with("done:")));
        assert_eq!(ev.last().unwrap()["type"], "done");
        assert!(ev.last().unwrap()["error"].is_null());

        let ev = turn(
            &c,
            &base,
            &id,
            "again",
            json!({"reply": "reject", "message": "not now"}),
        )
        .await;
        let end = ev.iter().find(|e| e["type"] == "tool_end").unwrap();
        assert_eq!(end["error"], true);
        assert!(end["output"].as_str().unwrap().contains("not now"), "{end}");

        let shown: Value = c
            .get(format!("{base}/sessions/{id}"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(shown["busy"], false);
        assert_eq!(
            shown["messages"].as_array().unwrap().len(),
            8,
            "two turns of user, call, result, answer"
        );
        let listed: Value = c
            .get(format!("{base}/sessions"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert!(listed
            .as_array()
            .unwrap()
            .iter()
            .any(|i| i["id"] == id.as_str()));

        let bad = c
            .post(format!("{base}/sessions/{id}/permissions/perm_1"))
            .json(&json!({"reply": "once"}))
            .send()
            .await
            .unwrap();
        assert_eq!(bad.status(), 404);
        let missing = c
            .get(format!("{base}/sessions/ses_nope"))
            .send()
            .await
            .unwrap();
        assert_eq!(missing.status(), 404);

        let del: Value = c
            .delete(format!("{base}/sessions/{id}"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(del["deleted"], true);
        assert_eq!(
            c.get(format!("{base}/sessions/{id}"))
                .send()
                .await
                .unwrap()
                .status(),
            404
        );
    }

    /// The next `data:` event of an SSE stream.
    async fn next_event(
        stream: &mut (impl futures_util::Stream<Item = reqwest::Result<axum::body::Bytes>> + Unpin),
        buf: &mut String,
    ) -> Option<Value> {
        loop {
            if let Some(i) = buf.find("\n\n") {
                let block: String = buf.drain(..i + 2).collect();
                match block.lines().find_map(|l| l.strip_prefix("data: ")) {
                    Some(data) => return Some(serde_json::from_str(data).unwrap()),
                    None => continue,
                }
            }
            let chunk = tokio::time::timeout(Duration::from_secs(30), stream.next())
                .await
                .expect("timed out waiting for an event")?;
            buf.push_str(&String::from_utf8_lossy(&chunk.unwrap()));
        }
    }

    /// Start a turn and read its stream up to the permission request, then
    /// drop the stream (the client went without answering).
    async fn ask_and_leave(c: &reqwest::Client, base: &str, id: &str) -> Value {
        let resp = c
            .post(format!("{base}/sessions/{id}/messages"))
            .json(&json!({"text": "run it"}))
            .send()
            .await
            .unwrap();
        let (mut stream, mut buf) = (resp.bytes_stream(), String::new());
        loop {
            let v = next_event(&mut stream, &mut buf).await.unwrap();
            if v["type"] == "permission" {
                return v;
            }
        }
    }

    /// Fixed: a permission request shown to a client that went (or one
    /// asked before a follower connected) was never shown again, so the
    /// turn waited forever. A follower connecting while it is open is
    /// shown it, and can answer it.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_follower_is_shown_the_open_permission_request() {
        let dir = tempfile::tempdir().unwrap();
        let base = start(dir.path(), TOKEN).await;
        let c = client();
        let id = new_session(&c, &base).await;
        let asked = ask_and_leave(&c, &base, &id).await;
        let resp = c
            .get(format!("{base}/sessions/{id}/events"))
            .send()
            .await
            .unwrap();
        let (mut stream, mut buf) = (resp.bytes_stream(), String::new());
        let shown = next_event(&mut stream, &mut buf).await.unwrap();
        assert_eq!(shown, asked);
        let r = c
            .post(format!(
                "{base}/sessions/{id}/permissions/{}",
                asked["id"].as_str().unwrap()
            ))
            .json(&json!({"reply": "once"}))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 200);
        let mut seen = vec![];
        loop {
            let v = next_event(&mut stream, &mut buf).await.unwrap();
            if v["type"] == "done" {
                assert!(v["error"].is_null(), "{v}");
                break;
            }
            seen.push(v);
        }
        let end = seen.iter().find(|e| e["type"] == "tool_end").unwrap();
        assert_eq!(end["error"], false, "{seen:?}");
        assert!(
            seen.iter().all(|e| e["type"] != "permission"),
            "shown once: {seen:?}"
        );
    }

    /// Fixed: with its client gone and no follower, a permission request
    /// kept the turn (and the session) busy until an abort. It is refused
    /// once no client could see it for a while.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_unseen_permission_request_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let base = start(dir.path(), TOKEN).await;
        let c = client();
        let id = new_session(&c, &base).await;
        ask_and_leave(&c, &base, &id).await;
        let shown = tokio::time::timeout(Duration::from_secs(40), async {
            loop {
                let shown: Value = c
                    .get(format!("{base}/sessions/{id}"))
                    .send()
                    .await
                    .unwrap()
                    .json()
                    .await
                    .unwrap();
                if shown["busy"] == false {
                    return shown;
                }
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
        })
        .await
        .expect("the turn still waits for an answer");
        let text = shown["messages"].to_string();
        assert!(
            text.contains("No client is connected to approve this."),
            "{text}"
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn busy_sessions_and_aborts() {
        let dir = tempfile::tempdir().unwrap();
        let base = start(dir.path(), TOKEN).await;
        let c = client();
        let id = c
            .post(format!("{base}/sessions"))
            .send()
            .await
            .unwrap()
            .json::<Value>()
            .await
            .unwrap()["id"]
            .as_str()
            .unwrap()
            .to_string();
        // Start a turn and leave its permission request unanswered.
        let resp = c
            .post(format!("{base}/sessions/{id}/messages"))
            .json(&json!({"text": "run it"}))
            .send()
            .await
            .unwrap();
        let mut stream = resp.bytes_stream();
        let mut seen = String::new();
        while !seen.contains("event: permission") {
            seen.push_str(&String::from_utf8_lossy(
                &stream.next().await.unwrap().unwrap(),
            ));
        }
        let again = c
            .post(format!("{base}/sessions/{id}/messages"))
            .json(&json!({"text": "x"}))
            .send()
            .await
            .unwrap();
        assert_eq!(again.status(), 409);
        let a: Value = c
            .post(format!("{base}/sessions/{id}/abort"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(a["aborted"], true);
        let mut rest = String::new();
        while let Some(Ok(ch)) = stream.next().await {
            rest.push_str(&String::from_utf8_lossy(&ch));
        }
        assert!(rest.contains("\"error\":\"aborted\""), "{rest}");
        let shown: Value = c
            .get(format!("{base}/sessions/{id}"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(shown["busy"], false, "the session is usable again");
        assert_eq!(
            shown["messages"][0]["parts"][0]["data"], "run it",
            "reloaded from the store"
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn saved_approvals_are_listed_edited_and_removed() {
        let dir = tempfile::tempdir().unwrap();
        let base = start(dir.path(), "t").await;
        let book = telchar_core::approvals::Book::open(&dir.path().join("sessions.db")).unwrap();
        let project = telchar_core::approvals::project_key(dir.path());
        let added = book
            .add(&project, "shell", &["git status *".into(), "ls *".into()])
            .unwrap();
        book.add("other-project", "read", &["x".into()]).unwrap();
        let c = reqwest::Client::new();
        let list = |all: bool| {
            let c = c.clone();
            let url = format!(
                "{base}/permissions/saved{}",
                if all { "?all=true" } else { "" }
            );
            async move {
                c.get(url)
                    .bearer_auth("t")
                    .send()
                    .await
                    .unwrap()
                    .json::<Value>()
                    .await
                    .unwrap()
            }
        };
        let mine = list(false).await;
        assert_eq!(mine.as_array().unwrap().len(), 2, "{mine}");
        assert_eq!(mine[0]["resource"], "git status *");
        assert_eq!(list(true).await.as_array().unwrap().len(), 3);
        let url = format!("{base}/permissions/saved/{}", added[0].id);
        let edited: Value = c
            .patch(&url)
            .bearer_auth("t")
            .json(&json!({"resource": "git diff *"}))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(edited["resource"], "git diff *");
        let conflict = c
            .patch(&url)
            .bearer_auth("t")
            .json(&json!({"resource": "ls *"}))
            .send()
            .await
            .unwrap();
        assert_eq!(conflict.status(), 409);
        let gone = c.delete(&url).bearer_auth("t").send().await.unwrap();
        assert_eq!(gone.status(), 200);
        let again = c.delete(&url).bearer_auth("t").send().await.unwrap();
        assert_eq!(again.status(), 404);
        assert_eq!(list(false).await.as_array().unwrap().len(), 1);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn bearer_token() {
        let dir = tempfile::tempdir().unwrap();
        let base = start(dir.path(), "s3cret").await;
        let c = reqwest::Client::new();
        for path in ["/health", "/sessions"] {
            assert_eq!(
                c.get(format!("{base}{path}"))
                    .send()
                    .await
                    .unwrap()
                    .status(),
                401,
                "no token on {path}"
            );
        }
        assert_eq!(
            c.post(format!("{base}/sessions"))
                .send()
                .await
                .unwrap()
                .status(),
            401,
            "a bodyless POST needs the token too"
        );
        assert_eq!(
            c.get(format!("{base}/health"))
                .bearer_auth("wrong")
                .send()
                .await
                .unwrap()
                .status(),
            401
        );
        assert_eq!(
            c.get(format!("{base}/health"))
                .bearer_auth("s3cret")
                .send()
                .await
                .unwrap()
                .status(),
            200
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn token_from_the_saved_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("data/serve-token");
        let (t, new) = load_or_create_token(&path).unwrap();
        assert!(new && t.len() == 64, "{t}");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
        let (again, new) = load_or_create_token(&path).unwrap();
        assert!(!new);
        assert_eq!(again, t, "later servers reuse the saved token");

        let base = start(dir.path(), &t).await;
        let saved = std::fs::read_to_string(&path).unwrap();
        let r = reqwest::Client::new()
            .get(format!("{base}/health"))
            .bearer_auth(saved.trim())
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 200);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn web_pages_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let base = start(dir.path(), TOKEN).await;
        let port = base.rsplit(':').next().unwrap().to_string();
        let c = client();

        // DNS rebinding: the page's own name in Host, even with the token.
        let r = c
            .post(format!("{base}/sessions"))
            .header("host", format!("attacker.example:{port}"))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 403);
        let r = c
            .get(format!("{base}/sessions"))
            .header("host", "127.0.0.1")
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 403, "the port must match");
        for ok in [
            format!("localhost:{port}"),
            format!("127.0.0.1:{port}"),
            format!("[::1]:{port}"),
        ] {
            let r = c
                .get(format!("{base}/health"))
                .header("host", &ok)
                .send()
                .await
                .unwrap();
            assert_eq!(r.status(), 200, "{ok}");
        }

        // Cross-site requests carry a foreign Origin.
        for origin in [
            format!("http://attacker.example:{port}"),
            "null".to_string(),
            format!("http://localhost:{port}"),
        ] {
            let r = c
                .post(format!("{base}/sessions"))
                .header("origin", &origin)
                .send()
                .await
                .unwrap();
            assert_eq!(r.status(), 403, "{origin}");
        }
        let r = c
            .get(format!("{base}/health"))
            .header("origin", format!("http://127.0.0.1:{port}"))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 200, "the server's own origin is fine");

        // Simple (preflight-free) bodies are not JSON.
        let r = c
            .post(format!("{base}/sessions"))
            .header("content-type", "text/plain")
            .body("{}")
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 415);
        let r = c
            .post(format!("{base}/sessions"))
            .header("content-type", "application/json; charset=utf-8")
            .body("{}")
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 200);
    }

    #[test]
    fn hosts_follow_the_bound_address() {
        let lo: SocketAddr = "127.0.0.1:4096".parse().unwrap();
        let h = allowed_hosts("127.0.0.1", lo).unwrap();
        assert!(h.contains(&"localhost:4096".to_string()));
        assert!(!h.iter().any(|x| x.contains("example")));
        let lan: SocketAddr = "192.168.1.5:4096".parse().unwrap();
        let h = allowed_hosts("box.lan", lan).unwrap();
        assert_eq!(h, ["box.lan:4096", "192.168.1.5:4096"]);
        assert!(allowed_hosts("0.0.0.0", "0.0.0.0:4096".parse().unwrap()).is_none());
        assert!(allowed_hosts("::", "[::]:80".parse().unwrap()).is_none());
        let h = allowed_hosts("localhost", "[::1]:80".parse().unwrap()).unwrap();
        assert!(h.contains(&"localhost".to_string()) && h.contains(&"[::1]:80".to_string()));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn large_bodies_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let base = start(dir.path(), TOKEN).await;
        let c = client();
        let id = c
            .post(format!("{base}/sessions"))
            .send()
            .await
            .unwrap()
            .json::<Value>()
            .await
            .unwrap()["id"]
            .as_str()
            .unwrap()
            .to_string();
        let r = c
            .post(format!("{base}/sessions/{id}/messages"))
            .json(&json!({"text": "x".repeat(MAX_BODY + 1)}))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 413);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn sessions_of_other_projects_are_not_found() {
        let dir = tempfile::tempdir().unwrap();
        let base = start(dir.path(), TOKEN).await;
        let db = Store::open(&dir.path().join("sessions.db")).unwrap();
        db.create(&telchar_core::store::Info {
            id: "ses_elsewhere".into(),
            directory: "/some/other/project".into(),
            title: None,
            agent: "build".into(),
            model: "fake/m".into(),
            parent_id: None,
            created: 1,
            updated: 1,
            usage: telchar_ai::Usage::default(),
        })
        .unwrap();
        let c = client();
        let id = "ses_elsewhere";
        assert_eq!(
            c.get(format!("{base}/sessions/{id}"))
                .send()
                .await
                .unwrap()
                .status(),
            404
        );
        for route in ["abort", "undo", "redo"] {
            let r = c
                .post(format!("{base}/sessions/{id}/{route}"))
                .send()
                .await
                .unwrap();
            assert_eq!(r.status(), 404, "{route}");
        }
        let r = c
            .post(format!("{base}/sessions/{id}/messages"))
            .json(&json!({"text": "hi"}))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 404);
        let r = c
            .delete(format!("{base}/sessions/{id}"))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 404);
        assert!(db.get(id).unwrap().is_some(), "not deleted");
    }

    const PIXEL: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";

    /// The session environment, the jobs list, backgrounding and cancelling,
    /// and the shell ID a running command reports.
    #[tokio::test(flavor = "multi_thread")]
    async fn session_environment_and_jobs() {
        let dir = tempfile::tempdir().unwrap();
        let base = start(dir.path(), TOKEN).await;
        let c = client();
        let id = new_session(&c, &base).await;
        let url = |p: &str| format!("{base}/sessions/{id}/{p}");
        let get = |u: String| {
            let c = c.clone();
            async move {
                c.get(u)
                    .send()
                    .await
                    .unwrap()
                    .json::<Value>()
                    .await
                    .unwrap()
            }
        };
        assert_eq!(get(url("environment")).await, json!({"variables": null}));
        let r = c
            .put(url("environment"))
            .json(&json!({"variables": {"TOOLCHAIN": "session"}}))
            .send()
            .await
            .unwrap();
        assert_eq!(
            r.json::<Value>().await.unwrap(),
            json!({"variables": {"TOOLCHAIN": "session"}})
        );
        assert_eq!(
            get(url("environment")).await,
            json!({"variables": {"TOOLCHAIN": "session"}})
        );
        let r = c
            .put(url("environment"))
            .json(&json!({"variables": {"N": 1}}))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 400);
        assert_eq!(get(url("jobs")).await, json!({"data": []}));
        let r: Value = c
            .post(url("background"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(r, json!({"backgrounded": []}));
        let r: Value = c
            .post(url("jobs/shell_9/cancel"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(r, json!({"cancelled": false}));

        let ev = turn(&c, &base, &id, "go", json!({"reply": "once"})).await;
        let progress: Vec<&Value> = ev.iter().filter(|e| e["type"] == "tool_progress").collect();
        assert_eq!(progress.len(), 1, "{ev:?}");
        assert_eq!(progress[0]["metadata"], json!({"shellID": "shell_1"}));
        // Unknown sessions are not found.
        let r = c
            .get(format!("{base}/sessions/nope/jobs"))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 404);
    }

    async fn new_session(c: &reqwest::Client, base: &str) -> String {
        let s: Value = c
            .post(format!("{base}/sessions"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        s["id"].as_str().unwrap().to_string()
    }

    fn said(ev: &[Value]) -> String {
        ev.iter()
            .filter(|e| e["type"] == "text")
            .filter_map(|e| e["delta"].as_str())
            .collect()
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn attachments_inline_and_by_path() {
        use base64::Engine;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let png = base64::engine::general_purpose::STANDARD
            .decode(PIXEL)
            .unwrap();
        std::fs::write(root.join("shot.png"), &png).unwrap();
        std::fs::write(root.join("notes.txt"), "text").unwrap();
        std::fs::write(root.join("secret.png"), &png).unwrap();
        // Outside the project (and the temp dir, which is allowed).
        let far = concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml");
        let base = start_with(
            &root,
            TOKEN,
            json!([
                {"action": "read", "resource": "*.png", "effect": "ask"},
                {"action": "external_directory", "resource": "*", "effect": "ask"},
                {"action": "read", "resource": "secret*", "effect": "deny"}
            ]),
        )
        .await;
        let c = client();
        let id = new_session(&c, &base).await;
        let url = format!("data:image/png;base64,{PIXEL}");

        // Inline data needs no permission.
        let ev = turn_with(
            &c,
            &base,
            &id,
            json!({"text": "look", "attachments": [{"mime": "image/png", "data": PIXEL, "name": "a.png"}]}),
            json!({"reply": "reject"}),
        )
        .await;
        assert!(!ev.iter().any(|e| e["type"] == "permission"), "{ev:?}");
        assert!(said(&ev).contains(&url), "{ev:?}");
        assert!(ev.last().unwrap()["error"].is_null());

        // A path is asked about as `read` would ask; a refusal stops the turn.
        let ev = turn_with(
            &c,
            &base,
            &id,
            json!({"text": "look", "attachments": [{"path": "shot.png"}]}),
            json!({"reply": "reject"}),
        )
        .await;
        let asked = ev.iter().find(|e| e["type"] == "permission").unwrap();
        assert_eq!(asked["action"], "read");
        assert_eq!(asked["resources"], json!(["shot.png"]));
        let done = ev.last().unwrap();
        assert!(
            done["error"]
                .as_str()
                .unwrap()
                .contains("attachment shot.png"),
            "{done}"
        );
        assert!(!ev.iter().any(|e| e["type"] == "text"));

        // Approved, it reaches the model.
        let ev = turn_with(
            &c,
            &base,
            &id,
            json!({"text": "look", "attachments": [{"path": "shot.png"}]}),
            json!({"reply": "once"}),
        )
        .await;
        assert!(said(&ev).contains(&url), "{ev:?}");

        // A denied path is refused without asking.
        let ev = turn_with(
            &c,
            &base,
            &id,
            json!({"text": "look", "attachments": [{"path": "secret.png"}]}),
            json!({"reply": "once"}),
        )
        .await;
        assert!(!ev.iter().any(|e| e["type"] == "permission"), "{ev:?}");
        assert!(ev.last().unwrap()["error"]
            .as_str()
            .unwrap()
            .contains("attachment secret.png"));

        // Outside the project, external_directory is asked first.
        let ev = turn_with(
            &c,
            &base,
            &id,
            json!({"text": "look", "attachments": [{"path": far}]}),
            json!({"reply": "reject"}),
        )
        .await;
        let asked: Vec<&Value> = ev.iter().filter(|e| e["type"] == "permission").collect();
        assert_eq!(asked.len(), 1, "{ev:?}");
        assert_eq!(asked[0]["action"], "external_directory");
        assert!(ev.last().unwrap()["error"]
            .as_str()
            .unwrap()
            .contains("attachment"));

        // Text files are not attachments; bad bodies are refused up front.
        let ev = turn_with(
            &c,
            &base,
            &id,
            json!({"text": "look", "attachments": [{"path": "notes.txt"}]}),
            json!({"reply": "once"}),
        )
        .await;
        assert!(ev.last().unwrap()["error"]
            .as_str()
            .unwrap()
            .contains("not an image, PDF or video"));
        for body in [
            json!({"text": "x", "attachments": [{"data": "bm90IGFuIGltYWdl"}]}),
            json!({"text": "x", "attachments": [{"data": "%%%"}]}),
            json!({"text": "x", "attachments": [{}]}),
            json!({"text": "x", "attachments": "shot.png"}),
        ] {
            let r = c
                .post(format!("{base}/sessions/{id}/messages"))
                .json(&body)
                .send()
                .await
                .unwrap();
            assert_eq!(r.status(), 400, "{body}");
        }
    }
}
