//! What an owning process (the TUI, `telchar serve`, ACP) runs so phones
//! can follow its sessions (I9, A8): one [`Hub`] per process, a [`Tap`] per
//! session it holds.
//!
//! The hub registers the process's sessions with the gateway over its
//! control socket (the registration's token, and both ends' uid checked)
//! and sends each session's events, as [`super::mirror`] numbers and keeps
//! them. The gateway asks it for snapshots and resumes, and fans its
//! events out to the devices granted each session. It connects only while
//! `remote.enabled` is on and a gateway is running, and tries again every
//! few seconds, so a gateway started later (by `/mobile`) or restarted
//! gets the sessions again; nothing is lost meanwhile, since the mirrors
//! keep their events.
//!
//! A tap tees the owner's own sink with [`crate::events::JsonEvents`]
//! ([`Tap::sink`]), and [`TapSlot`] wraps its asker and questioner so
//! permission requests and questions, and their answers, are events too.
//! Without the `remote` feature, or before the hub connects, every tap
//! works the same but nothing leaves the process.

use super::mirror::Mirror;
pub use super::mirror::{Info, Limits, Origin};
use crate::events::{JsonEvents, SharedChildren};
use crate::permission::{Asker, Reply, Request};
use crate::question::{Answers, Prompt, Questioner};
use crate::race::{Answerer, Race};
use crate::session::Session;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

/// A paired device acting on a session (remote access, Phase B): its id
/// and the name it paired with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Device {
    pub id: String,
    pub name: String,
}

/// What a device asks the process holding a session to do (see
/// `docs/remote-protocol.md`, "Control"). Prompt answers never reach the
/// owner: the hub settles them itself ([`Hub::answer`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    /// Send a message or a slash command (C1, C4), with the photos the
    /// device uploaded for it: start a turn with [`Tap::turn_start_with`]
    /// and [`Origin::device`], and answer `{"turn": <its id>}` at once, or
    /// refuse with `busy` (or 400 when a command that takes no images has
    /// some).
    Message {
        text: String,
        client_id: Option<String>,
        attachments: Vec<Photo>,
        /// Files the device shared that the message names (D105): the
        /// model's prompt is [`with_shared`] of the text, so the agent is
        /// told where each is.
        shared: Vec<SharedFile>,
    },
    /// Stop the running turn: `{"aborted": bool}`.
    Abort,
    /// The agent, model and effort, and the choices
    /// ([`crate::selection::choices`] with `pending`).
    GetConfig,
    /// Change them, at the end of the running turn or now (C3); answers
    /// as [`Command::GetConfig`].
    Config(crate::selection::Change),
    /// The slash commands a device may run ([`crate::command::listed`]).
    Commands,
    /// Undo the latest turn, as `/undo` (`true`), or redo the latest undo
    /// (`false`): `{"done", "files"}`, refused `busy` while a turn runs,
    /// `no_snapshots` without snapshots, `unsupported` where the owner
    /// can't.
    Undo(bool),
    /// The session's commands (the hub answers these itself, from the
    /// session's [`crate::tool::shell::Jobs`]).
    Jobs,
    /// Up to [`JOB_PAGE`] bytes of background command `id`'s output from
    /// `offset`.
    JobOutput { id: String, offset: u64 },
    /// Stop command `id`.
    CancelJob(String),
    /// Move the running turn's commands to the background.
    Background,
    /// Claude Code's background agents running in the session (D109; the
    /// hub answers it itself, from the registry).
    Agents,
    /// Stop background agent `id` (D109).
    StopAgent(String),
    /// Up to [`JOB_PAGE`] bytes, from `offset`, of what call `id` of the
    /// running turn has put out (D63): a subagent's call with `child` its
    /// session. The hub answers it itself, from the session's
    /// [`Mirror`]; 404 when the running turn has no such call.
    ToolOutput {
        id: String,
        child: Option<String>,
        offset: u64,
    },
}

/// The most of a command's output one `jobs/{jid}/output` page has.
pub const JOB_PAGE: usize = 64 * 1024;

impl Command {
    /// Whether the hub answers it itself, from Claude Code's background
    /// agents (D109), with no owner involved.
    pub fn is_agents(&self) -> bool {
        matches!(self, Command::Agents | Command::StopAgent(_))
    }

    /// Whether the hub answers it itself, from the session's jobs, with
    /// no owner involved.
    pub fn is_jobs(&self) -> bool {
        matches!(
            self,
            Command::Jobs | Command::JobOutput { .. } | Command::CancelJob(_) | Command::Background
        )
    }
}

/// Refusals the undo and redo routes give.
impl Refusal {
    /// 409 `no_snapshots`.
    pub fn no_snapshots() -> Refusal {
        Refusal::new(
            409,
            "no_snapshots",
            "this project keeps no file snapshots, so there's nothing to undo",
        )
    }
    /// 409 `unsupported`.
    pub fn unsupported(message: impl Into<String>) -> Refusal {
        Refusal::new(409, "unsupported", message)
    }
}

/// The answer to an undo or redo: whether one was done, the files it
/// restored and, when not all went as asked, a `note` saying what didn't
/// (left out otherwise, so an older app reads the answer as before).
pub fn undone(changes: Option<crate::snapshot::Restored>) -> Value {
    match changes {
        Some(r) => {
            let note = r.note();
            let files: Vec<String> = r.changes.into_iter().map(|c| c.path).collect();
            let mut v = json!({"done": true, "files": files});
            if let Some(n) = note {
                v["note"] = json!(n);
            }
            v
        }
        None => json!({"done": false, "files": []}),
    }
}

/// A photo a device sent with a message, as the gateway read it back: a
/// JPEG or PNG it checked and cleaned of its metadata (see
/// `remote::photo`), at most 5 MiB.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Photo {
    pub id: String,
    /// `image/jpeg` or `image/png`.
    pub mime: String,
    pub name: String,
    pub width: u32,
    pub height: u32,
    /// Its size, in bytes.
    pub bytes: usize,
    /// Its bytes, base64.
    pub data: String,
}

impl Photo {
    /// What a `user_message` lists: everything but the data.
    pub fn info(&self) -> Value {
        json!({"id": self.id, "type": self.mime, "bytes": self.bytes, "name": self.name,
               "width": self.width, "height": self.height})
    }

    /// How a transcript on the machine shows it: `[Photo IMG_0042.jpg,
    /// 4032×3024]`.
    pub fn shown(&self) -> String {
        format!("[Photo {}, {}×{}]", self.name, self.width, self.height)
    }

    /// The photo for the model, fitted to `limits` as a pasted image is;
    /// a refusal says why it can't be.
    pub fn media(&self, limits: &crate::media::ImageLimits) -> Result<telchar_ai::Media, Refusal> {
        if !matches!(self.mime.as_str(), "image/jpeg" | "image/png") {
            return Err(Refusal::bad("only JPEG and PNG photos are taken"));
        }
        let (mime, data) = match crate::media::normalize(&self.mime, &self.data, limits) {
            Ok(None) => (self.mime.clone(), self.data.clone()),
            Ok(Some(fit)) => fit,
            Err(e) => return Err(Refusal::bad(e.message(&self.name, limits))),
        };
        Ok(telchar_ai::Media::base64(mime, data).named(&self.name))
    }

    /// Every photo of `photos` for the model, or the first refusal.
    pub fn all_media(
        photos: &[Photo],
        limits: &crate::media::ImageLimits,
    ) -> Result<Vec<telchar_ai::Media>, Refusal> {
        photos.iter().map(|p| p.media(limits)).collect()
    }

    fn json(&self) -> Value {
        let mut v = self.info();
        v["data"] = json!(self.data);
        v
    }

    fn from_json(v: &Value) -> Option<Photo> {
        let s = |k: &str| v[k].as_str().map(str::to_string);
        Some(Photo {
            id: s("id")?,
            mime: s("type")?,
            name: s("name").unwrap_or_default(),
            width: v["width"].as_u64()? as u32,
            height: v["height"].as_u64()? as u32,
            bytes: v["bytes"].as_u64()? as usize,
            data: s("data")?,
        })
    }
}

/// A file a device shared with the session (D105), in its shared folder,
/// that a message names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SharedFile {
    pub id: String,
    pub name: String,
    /// Where it is: in the session's shared folder.
    pub path: String,
    pub bytes: u64,
}

impl SharedFile {
    pub fn json(&self) -> Value {
        json!({"id": self.id, "name": self.name, "path": self.path, "bytes": self.bytes})
    }

    fn from_json(v: &Value) -> Option<SharedFile> {
        Some(SharedFile {
            id: v["id"].as_str()?.to_string(),
            name: v["name"].as_str()?.to_string(),
            path: v["path"].as_str()?.to_string(),
            bytes: v["bytes"].as_u64()?,
        })
    }
}

/// A device's message for the model: its text, then a note for each file
/// it shared, saying where the file is, so the agent reads it without
/// asking (its own session's shared folder is readable, never writable).
/// The text alone when nothing was shared.
pub fn with_shared(text: &str, shared: &[SharedFile]) -> String {
    if shared.is_empty() {
        return text.to_string();
    }
    let mut out = text.to_string();
    if !out.is_empty() {
        out.push_str("\n\n");
    }
    let files: Vec<String> = shared
        .iter()
        .map(|f| format!("- {} ({} bytes): {}", f.name, thousands(f.bytes), f.path))
        .collect();
    out.push_str(&format!(
        "[The user shared {} from their phone, in this session's shared folder. Read {} there; to change one, copy it into the project first, since the shared folder can't be written.\n{}]",
        if shared.len() == 1 { "a file" } else { "files" },
        if shared.len() == 1 { "it" } else { "them" },
        files.join("\n")
    ));
    out
}

/// `n` with thousands separators: `48,211,340`.
fn thousands(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// What a command a device's message runs can't take: photos sent with
/// `/compact` or a native command (only a prompt carries images).
pub fn refuse_photos_for(
    text: &str,
    all: &std::collections::BTreeMap<String, crate::command::Command>,
    photos: &[Photo],
) -> Result<(), Refusal> {
    use crate::command::Invoked;
    if photos.is_empty() {
        return Ok(());
    }
    match crate::command::invoked(text, all) {
        Some(Invoked::Compact) => Err(Refusal::bad("/compact takes no photos")),
        Some(Invoked::Command { name, command, .. }) if command.native => {
            Err(Refusal::bad(format!("/{name} takes no photos")))
        }
        _ => Ok(()),
    }
}

/// A device's request refused: the status and error code it answers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusal {
    pub status: u16,
    pub code: &'static str,
    pub message: String,
}

impl Refusal {
    pub fn new(status: u16, code: &'static str, message: impl Into<String>) -> Refusal {
        Refusal {
            status,
            code,
            message: message.into(),
        }
    }
    /// 409 `busy`.
    pub fn busy() -> Refusal {
        Refusal::new(
            409,
            "busy",
            "a turn is running in this session; wait for it to end, or abort it",
        )
    }
    /// 400 `bad_request`.
    pub fn bad(message: impl Into<String>) -> Refusal {
        Refusal::new(400, "bad_request", message)
    }
    /// 404 `not_found`.
    pub fn not_found(message: impl Into<String>) -> Refusal {
        Refusal::new(404, "not_found", message)
    }
    /// 503 `unavailable`: the command came after its deadline, and
    /// nothing was done.
    pub fn late() -> Refusal {
        Refusal::new(
            503,
            "unavailable",
            "the process holding this session didn't take the request in time; nothing was done",
        )
    }
}

/// What a [`Controller`] answers.
pub type Controlled = Pin<Box<dyn Future<Output = Result<Value, Refusal>> + Send>>;

/// The owning process's side of control: the TUI, `telchar serve` and
/// ACP each run a device's [`Command`]s on the session they hold, as
/// their own UI or client would.
///
/// `deadline` makes a refusal definite: a command picked up at or after
/// it must not be acted on, only refused with [`Refusal::late`]. The
/// gateway waits past it for the answer, so the phone's 503 then means
/// nothing happened.
pub trait Controller: Send + Sync {
    fn control(
        &self,
        session: &str,
        device: &Device,
        command: Command,
        deadline: std::time::Instant,
    ) -> Controlled;
}

/// How long a device's command may take to reach the process holding the
/// session and be acted on, from when the gateway sends it; one that
/// arrives later is refused, never run.
pub const CONTROL_DEADLINE: Duration = Duration::from_secs(10);

/// A device's answer to an open prompt.
#[derive(Debug, Clone, PartialEq)]
pub enum Answer {
    Permission(Reply),
    Question(Answers),
}

/// An open prompt a device may answer, by its id.
enum Open {
    Permission {
        session: String,
        race: Race<Reply>,
        /// The replies of the options its event offered (#464): a device
        /// may answer only with one of them. They follow what the
        /// terminal offers: "always" only for a prompt Claude Code asks
        /// in the session's own turn (D108), once or reject for a plan
        /// (D112) and for the step limit ask (D120).
        offered: Vec<&'static str>,
        /// The step limit ask (D120): no comment with either answer.
        step_limit: bool,
    },
    Question {
        session: String,
        race: Race<Answers>,
        count: usize,
    },
}

/// The sessions some device has control of, as the gateway last said.
#[derive(Debug, Clone, Default)]
struct ControlGrants {
    sessions: HashSet<String>,
}

/// Whether a gateway at version `theirs` is older than this owner's
/// `ours`, so the owner doesn't register with it.
#[cfg_attr(not(all(unix, feature = "remote")), allow(dead_code))]
fn gateway_too_old(ours: &str, theirs: &str) -> bool {
    crate::bus::protocol::newer(ours, theirs)
}

/// The kinds of owner, as `GET /v1/sessions` names them.
pub mod kind {
    pub const TUI: &str = "tui";
    pub const SERVE: &str = "serve";
    pub const ACP: &str = "acp";
    /// A UI the host runs as a background session (D92).
    pub const BACKGROUND: &str = "background";
}

/// Where a hub's notices for the user go.
pub type Notices = Arc<dyn Fn(String) + Send + Sync>;

/// A process's link to the gateway. Cheap to clone; an inert one (the
/// default) gives inert taps.
#[derive(Clone, Default)]
pub struct Hub(Option<Arc<HubInner>>);

struct HubInner {
    epoch: String,
    limits: Limits,
    mirrors: Mutex<HashMap<String, Arc<Mirror>>>,
    /// The prompts open in this process's sessions, by id.
    prompts: Mutex<HashMap<String, Open>>,
    controller: Mutex<Option<Arc<dyn Controller>>>,
    grants: Mutex<ControlGrants>,
    /// `remote.prompt_timeout` (C7); `None` waits for ever.
    prompt_timeout: Mutex<Option<Duration>>,
    /// Each session's commands, as its owner last gave them: weak, so the
    /// hub never keeps a session the front end let go (its commands, and
    /// its Claude Code process and background agents: #257, D109).
    jobs: Mutex<HashMap<String, crate::tool::shell::WeakJobs>>,
    /// Where Claude Code's background agents are read from (D109): the
    /// global registry unless a test sets another.
    agent_source: Mutex<Option<Arc<dyn AgentSource>>>,
    /// The watch over each held Claude Code session's background agents,
    /// which sends their events and count (D109).
    agent_watches: Mutex<HashMap<String, tokio::task::JoinHandle<()>>>,
    /// At most one `agent_progress` per agent this often
    /// ([`AGENT_PROGRESS_EVERY`]; tests shorten it).
    agent_every: Mutex<Duration>,
    #[cfg(all(unix, feature = "remote"))]
    link: link::Link,
    /// Where the hub's notices for the user go (the TUI's transcript).
    notices: Mutex<Option<Notices>>,
}

impl Hub {
    /// A hub that does nothing.
    pub fn inert() -> Hub {
        Hub(None)
    }

    /// The hub for an owner of `kind` ([`kind`]): it connects to the
    /// gateway whenever `remote.enabled` is on and one is running. Needs a
    /// tokio runtime; without one, or without the `remote` feature, inert.
    pub fn start(kind: &'static str) -> Hub {
        #[cfg(all(unix, feature = "remote"))]
        {
            if tokio::runtime::Handle::try_current().is_err() {
                return Hub::inert();
            }
            let inner = Arc::new(HubInner::new(Limits::default(), kind));
            if let Ok(s) = super::settings::load() {
                *inner.prompt_timeout.lock().unwrap() = s.prompt_timeout;
            }
            link::spawn(&inner, link::Target::Configured);
            Hub(Some(inner))
        }
        #[cfg(not(all(unix, feature = "remote")))]
        {
            let _ = kind;
            Hub::inert()
        }
    }

    /// A hub that connects to the gateway in `dir` regardless of the
    /// settings, trying again every `poll` (tests).
    #[cfg(all(unix, feature = "remote"))]
    pub fn connect_to(
        kind: &'static str,
        dir: std::path::PathBuf,
        limits: Limits,
        poll: std::time::Duration,
    ) -> Hub {
        let inner = Arc::new(HubInner::new(limits, kind));
        link::spawn(&inner, link::Target::Dir(dir, poll));
        Hub(Some(inner))
    }

    pub fn is_on(&self) -> bool {
        self.0.is_some()
    }

    /// This process's epoch (empty for an inert hub).
    pub fn epoch(&self) -> &str {
        self.0.as_ref().map_or("", |h| h.epoch.as_str())
    }

    /// The tap for session `s`, made the first time; an existing one gets
    /// its title, agent and model brought up to date.
    pub fn tap(&self, s: &Session) -> Tap {
        let info = info_of(s);
        let t = self.tap_for(&s.id, info.clone(), s.stored_seq());
        self.set_jobs(&s.id, s.jobs());
        if s.model.provider.protocol == telchar_ai::Protocol::ClaudeAgent {
            self.watch_agents(&s.id);
        }
        t.config(&info.agent, &info.model, info.effort.as_deref());
        if let Some(m) = s.permission_mode() {
            t.permission_mode(m.wire());
        }
        t.title(info.title);
        // Whether it's in this process's store, for its release (#448).
        t.stored(s.stored());
        // A session rebuilt after a stopped turn (an abort, a cancel, an
        // interrupt) has that turn in the store: snapshots cover it now.
        t.settled(s.stored_seq());
        t
    }

    /// The tap for session `id`, made with `info` and `history_seq` the
    /// first time.
    pub fn tap_for(&self, id: &str, info: Info, history_seq: i64) -> Tap {
        let Some(h) = &self.0 else {
            return Tap::default();
        };
        let mut map = h.mirrors.lock().unwrap();
        map.retain(|_, m| !m.is_released());
        let m = map
            .entry(id.to_string())
            .or_insert_with(|| {
                let m = Arc::new(Mirror::new(
                    id,
                    &h.epoch,
                    info,
                    history_seq,
                    h.limits.clone(),
                ));
                #[cfg(all(unix, feature = "remote"))]
                m.connect(h.link.outlet());
                m
            })
            .clone();
        Tap(Some(Arc::new(TapInner {
            mirror: m,
            children: SharedChildren::default(),
            hub: Arc::downgrade(h),
            calls: Mutex::new(Vec::new()),
        })))
    }

    /// Session `id`'s commands, for devices to list, read, stop and move
    /// to the background ([`Command::is_jobs`]); [`Hub::tap`] sets them.
    pub fn set_jobs(&self, id: &str, jobs: crate::tool::shell::Jobs) {
        if let Some(h) = &self.0 {
            let mut all = h.jobs.lock().unwrap();
            all.retain(|_, j| !j.is_gone());
            all.insert(id.to_string(), jobs.downgrade());
        }
    }

    /// Read Claude Code's background agents from `source` instead of the
    /// global registry (tests).
    pub fn set_agent_source(&self, source: Arc<dyn AgentSource>) {
        if let Some(h) = &self.0 {
            *h.agent_source.lock().unwrap() = Some(source);
        }
    }

    /// Send at most one `agent_progress` per agent every `every` (tests).
    pub fn set_agent_progress_every(&self, every: Duration) {
        if let Some(h) = &self.0 {
            *h.agent_every.lock().unwrap() = every;
        }
    }

    /// Send session `id`'s background agents' events and count to the
    /// phones while this process holds it (D109): `agent_started`,
    /// `agent_progress` (at most every [`AGENT_PROGRESS_EVERY`] per
    /// agent) and `agent_ended`. Once per session; it ends when the
    /// session is let go.
    pub fn watch_agents(&self, id: &str) {
        let Some(h) = &self.0 else {
            return;
        };
        let Ok(rt) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let mut watches = h.agent_watches.lock().unwrap();
        watches.retain(|_, t| !t.is_finished());
        if watches.contains_key(id) {
            return;
        }
        let Some(mirror) = h.mirror(id) else {
            return;
        };
        let source = h.agent_source();
        let every = *h.agent_every.lock().unwrap();
        let sid = id.to_string();
        watches.insert(
            id.to_string(),
            rt.spawn(async move { agent_watch(source, sid, mirror, every).await }),
        );
    }

    /// Run devices' [`Command`]s on this process's sessions with `c`.
    /// Where to show the hub's notices for the user: that the gateway
    /// stopped and couldn't be started again, say (D85).
    pub fn on_notice(&self, f: Notices) {
        if let Some(h) = &self.0 {
            *h.notices.lock().unwrap() = Some(f);
        }
    }

    pub fn set_controller(&self, c: Arc<dyn Controller>) {
        if let Some(h) = &self.0 {
            *h.controller.lock().unwrap() = Some(c);
        }
    }

    /// How long a prompt in a session a device has control of waits
    /// (C7); `None` for ever. Read from `remote.prompt_timeout` when the
    /// hub starts.
    pub fn set_prompt_timeout(&self, t: Option<Duration>) {
        if let Some(h) = &self.0 {
            *h.prompt_timeout.lock().unwrap() = t;
        }
    }

    /// A device's answer to prompt `id` of `session` (C2, S9, E3): the
    /// first answer wins. 404 when it isn't open in that session (it was
    /// answered, timed out, or is another session's), 400 when the
    /// answers don't fit the question.
    pub fn answer(
        &self,
        session: &str,
        id: &str,
        answer: Answer,
        by: &Device,
    ) -> Result<(), Refusal> {
        self.answer_before(session, id, answer, by, None)
    }

    /// [`Hub::answer`], refused (503, and the prompt stays open) once
    /// `deadline` has passed.
    pub fn answer_before(
        &self,
        session: &str,
        id: &str,
        answer: Answer,
        by: &Device,
        deadline: Option<std::time::Instant>,
    ) -> Result<(), Refusal> {
        match &self.0 {
            Some(h) => h.answer(session, id, answer, by, deadline),
            None => Err(Refusal::not_found("that prompt isn't open in this session")),
        }
    }

    /// Run a device's `command` on `session` with this process's
    /// [`Controller`], as the hub does for the gateway (tests call it
    /// directly). 409 `closed` when this process doesn't hold it.
    pub async fn run_control(
        &self,
        session: &str,
        device: &Device,
        command: Command,
    ) -> Result<Value, Refusal> {
        let Some(h) = &self.0 else {
            return Err(Refusal::new(409, "closed", "remote access is off here"));
        };
        if h.mirror(session).is_none() {
            return Err(Refusal::new(
                409,
                "closed",
                "no process holds this session; open it on the machine first",
            ));
        }
        if command.is_agents() {
            return agents_answer(h.agent_source().as_ref(), session, &command).await;
        }
        if let Some(r) = h.own_answer(session, &command) {
            return r;
        }
        let c = h.controller.lock().unwrap().clone();
        match c {
            Some(c) => {
                c.control(
                    session,
                    device,
                    command,
                    std::time::Instant::now() + CONTROL_DEADLINE,
                )
                .await
            }
            None => Err(Refusal::new(
                503,
                "unavailable",
                "the process holding this session doesn't take control from devices",
            )),
        }
    }

    /// Whether some device has control of `session`, as the gateway says.
    pub fn controlled(&self, session: &str) -> bool {
        self.0.as_ref().is_some_and(|h| h.controlled(session))
    }

    /// This process no longer holds session `id` (closed, deleted, or the
    /// UI moved to another): the gateway shows it as closed.
    pub fn release(&self, id: &str) {
        if let Some(h) = &self.0 {
            if let Some(t) = h.agent_watches.lock().unwrap().remove(id) {
                t.abort();
            }
            if let Some(m) = h.mirrors.lock().unwrap().remove(id) {
                m.release();
            }
        }
    }

    /// Wait (up to 10 s) until the hub is connected and the gateway has
    /// handled everything sent so far. For tests; false on a timeout.
    #[cfg(all(unix, feature = "remote"))]
    pub async fn sync(&self) -> bool {
        match &self.0 {
            Some(h) => h.link.sync().await,
            None => false,
        }
    }
}

#[cfg_attr(not(all(unix, feature = "remote")), allow(dead_code))]
impl HubInner {
    fn new(limits: Limits, kind: &'static str) -> HubInner {
        let _ = kind;
        HubInner {
            epoch: super::mirror::new_epoch(),
            limits,
            mirrors: Mutex::new(HashMap::new()),
            prompts: Mutex::new(HashMap::new()),
            controller: Mutex::new(None),
            grants: Mutex::new(ControlGrants::default()),
            prompt_timeout: Mutex::new(Some(super::settings::PROMPT_TIMEOUT)),
            jobs: Mutex::new(HashMap::new()),
            agent_source: Mutex::new(None),
            agent_watches: Mutex::new(HashMap::new()),
            agent_every: Mutex::new(AGENT_PROGRESS_EVERY),
            #[cfg(all(unix, feature = "remote"))]
            link: link::Link::new(kind),
            notices: Mutex::new(None),
        }
    }

    /// Tell the user `message`, where the owner shows notices.
    #[cfg_attr(not(all(unix, feature = "remote")), allow(dead_code))]
    fn notice(&self, message: &str) {
        let f = self.notices.lock().unwrap().clone();
        if let Some(f) = f {
            f(message.to_string());
        }
    }

    fn agent_source(&self) -> Arc<dyn AgentSource> {
        self.agent_source
            .lock()
            .unwrap()
            .clone()
            .unwrap_or_else(|| Arc::new(Global))
    }

    /// A device's command on `session`'s jobs, answered here.
    fn jobs_command(&self, session: &str, command: &Command) -> Result<Value, Refusal> {
        let jobs = self
            .jobs
            .lock()
            .unwrap()
            .get(session)
            .and_then(|j| j.upgrade())
            .unwrap_or_default();
        jobs_answer(&jobs, command)
    }

    /// The answer to a command the hub answers itself, with no owner
    /// involved: the session's jobs, and a running call's output from its
    /// events. `None` for a command that's the owner's.
    fn own_answer(&self, session: &str, command: &Command) -> Option<Result<Value, Refusal>> {
        if command.is_jobs() {
            return Some(self.jobs_command(session, command));
        }
        let Command::ToolOutput { id, child, offset } = command else {
            return None;
        };
        let out = self
            .mirror(session)
            .and_then(|m| m.call_output(id, child.as_deref()));
        Some(match out {
            Some(o) => Ok(text_page(&o.text, o.gone, *offset, o.running, o.error)),
            None => Err(Refusal::not_found("the running turn has no such call")),
        })
    }

    fn mirror(&self, id: &str) -> Option<Arc<Mirror>> {
        self.mirrors.lock().unwrap().get(id).cloned()
    }

    fn controlled(&self, session: &str) -> bool {
        self.grants.lock().unwrap().sessions.contains(session)
    }

    fn answer(
        &self,
        session: &str,
        id: &str,
        answer: Answer,
        by: &Device,
        deadline: Option<std::time::Instant>,
    ) -> Result<(), Refusal> {
        let gone = || Refusal::not_found("that prompt isn't open in this session");
        let prompts = self.prompts.lock().unwrap();
        // Checked under the lock the answer is settled under: an answer
        // refused as late can never win afterwards.
        if deadline.is_some_and(|d| std::time::Instant::now() >= d) {
            return Err(Refusal::late());
        }
        let won = match (prompts.get(id), answer) {
            (
                Some(Open::Permission {
                    session: s,
                    race,
                    offered,
                    step_limit,
                }),
                Answer::Permission(r),
            ) if s == session => {
                // Already answered elsewhere: as for a prompt no longer
                // open, whatever this answer is.
                if race.is_won() {
                    return Err(gone());
                }
                // Only an option the prompt offered (#464): any other
                // reply is refused, and the prompt stays open.
                if !offered.contains(&reply_name(&r)) {
                    return Err(Refusal::bad(
                        "this prompt doesn't offer that answer; choose one of the answers it shows",
                    ));
                }
                // The step limit ask (D120) has nowhere for a comment to
                // go (Yes adds nothing to the history, No runs the fixed
                // summary step).
                if *step_limit && matches!(&r, Reply::Once(Some(_)) | Reply::Reject(Some(_))) {
                    return Err(Refusal::bad(
                        "the step limit ask takes no comment or message",
                    ));
                }
                // An approval's comment (D112, `ask_comment`) is said as the
                // device's user's, as another session's is on the bus.
                // A device with no name is still not "the user".
                let name = if by.name.trim().is_empty() {
                    "a paired device"
                } else {
                    by.name.as_str()
                };
                let said = |c: Option<String>| c.map(|c| crate::permission::peer_comment(name, &c));
                let r = match r {
                    Reply::Once(c) => Reply::Once(said(c)),
                    Reply::Session(c) => Reply::Session(said(c)),
                    Reply::Always(c) => Reply::Always(said(c)),
                    Reply::Reject(m) => Reply::Reject(m),
                };
                race.settle(r, Answerer::device(&by.name))
            }
            (
                Some(Open::Question {
                    session: s,
                    race,
                    count,
                }),
                Answer::Question(a),
            ) if s == session => {
                if a.as_ref().is_some_and(|a| a.len() != *count) {
                    return Err(Refusal::bad(format!(
                        "answers needs one list per prompt: {count}"
                    )));
                }
                race.settle(a, Answerer::device(&by.name))
            }
            _ => false,
        };
        won.then_some(()).ok_or_else(gone)
    }
}

impl Command {
    /// On the owner line, as the gateway sends it.
    pub fn json(&self) -> Value {
        match self {
            Command::Message {
                text,
                client_id,
                attachments,
                shared,
            } => {
                let a: Vec<Value> = attachments.iter().map(Photo::json).collect();
                let mut v = json!({"kind": "message", "text": text, "client_id": client_id, "attachments": a});
                if !shared.is_empty() {
                    v["shared"] = shared.iter().map(SharedFile::json).collect();
                }
                v
            }
            Command::Abort => json!({"kind": "abort"}),
            Command::GetConfig => json!({"kind": "get_config"}),
            Command::Config(c) => {
                let mut v = json!({"kind": "config", "agent": c.agent, "model": c.model, "effort": c.effort});
                if let Some(m) = &c.permission_mode {
                    v["permission_mode"] = json!(m);
                }
                v
            }
            Command::Commands => json!({"kind": "commands"}),
            Command::Undo(undo) => json!({"kind": if *undo { "undo" } else { "redo" }}),
            Command::Jobs => json!({"kind": "jobs"}),
            Command::JobOutput { id, offset } => {
                json!({"kind": "job_output", "id": id, "offset": offset})
            }
            Command::CancelJob(id) => json!({"kind": "cancel_job", "id": id}),
            Command::Background => json!({"kind": "background"}),
            Command::Agents => json!({"kind": "agents"}),
            Command::StopAgent(id) => json!({"kind": "stop_agent", "id": id}),
            Command::ToolOutput { id, child, offset } => {
                json!({"kind": "tool_output", "id": id, "child": child, "offset": offset})
            }
        }
    }

    pub fn from_json(v: &Value) -> Option<Command> {
        let s = |k: &str| v[k].as_str().map(str::to_string);
        Some(match v["kind"].as_str()? {
            "message" => Command::Message {
                text: s("text")?,
                client_id: s("client_id"),
                attachments: match &v["attachments"] {
                    Value::Null => vec![],
                    a => a
                        .as_array()?
                        .iter()
                        .map(Photo::from_json)
                        .collect::<Option<Vec<_>>>()?,
                },
                shared: match &v["shared"] {
                    Value::Null => vec![],
                    a => a
                        .as_array()?
                        .iter()
                        .map(SharedFile::from_json)
                        .collect::<Option<Vec<_>>>()?,
                },
            },
            "abort" => Command::Abort,
            "get_config" => Command::GetConfig,
            "config" => Command::Config(crate::selection::Change {
                agent: s("agent"),
                model: s("model"),
                effort: s("effort"),
                permission_mode: s("permission_mode"),
            }),
            "commands" => Command::Commands,
            "undo" => Command::Undo(true),
            "redo" => Command::Undo(false),
            "jobs" => Command::Jobs,
            "job_output" => Command::JobOutput {
                id: s("id")?,
                offset: v["offset"].as_u64()?,
            },
            "cancel_job" => Command::CancelJob(s("id")?),
            "background" => Command::Background,
            "agents" => Command::Agents,
            "stop_agent" => Command::StopAgent(s("id")?),
            "tool_output" => Command::ToolOutput {
                id: s("id")?,
                child: s("child"),
                offset: v["offset"].as_u64()?,
            },
            _ => return None,
        })
    }
}

impl Answer {
    pub fn json(&self) -> Value {
        match self {
            Answer::Permission(r) => {
                let message = match r {
                    Reply::Reject(m) => m.clone(),
                    _ => None,
                };
                let mut v =
                    json!({"kind": "permission", "reply": reply_name(r), "message": message});
                // An approval's comment (D112, `ask_comment`).
                if let Some(c) = r.comment().filter(|_| r.allows()) {
                    v["comment"] = json!(c);
                }
                v
            }
            Answer::Question(a) => json!({"kind": "question", "answers": a}),
        }
    }

    pub fn from_json(v: &Value) -> Option<Answer> {
        match v["kind"].as_str()? {
            "permission" => Some(Answer::Permission({
                let comment = v["comment"].as_str().map(|c| {
                    crate::permission::capped(c, crate::permission::MAX_COMMENT).to_string()
                });
                match v["reply"].as_str()? {
                    "once" => Reply::Once(comment),
                    "session" => Reply::Session(comment),
                    "always" => Reply::Always(comment),
                    "reject" => Reply::Reject(v["message"].as_str().map(str::to_string)),
                    _ => return None,
                }
            })),
            "question" => Some(Answer::Question(
                serde_json::from_value(v["answers"].clone()).ok()?,
            )),
            _ => None,
        }
    }
}

/// A command's exit code, when it exited of itself.
fn exit_of(e: &crate::tool::shell::Ending) -> Option<i32> {
    match e {
        crate::tool::shell::Ending::Exited(c) => Some(*c),
        _ => None,
    }
}

/// Where Claude Code's background agents are read from and stopped
/// (D109): the global registry, or a test's.
pub trait AgentSource: Send + Sync {
    /// Every task `session`'s Claude Code process ran, oldest first.
    fn tasks(&self, session: &str) -> Vec<telchar_ai::claude_agent::tasks::Task>;
    /// Bumped whenever what `session`'s Claude Code runs changes.
    fn changes(&self, session: &str) -> tokio::sync::watch::Receiver<u64>;
    /// Stop background agent `id` of `session`, noted as a device's stop.
    fn stop<'a>(
        &'a self,
        session: &'a str,
        id: &'a str,
    ) -> Pin<
        Box<
            dyn Future<Output = Result<telchar_ai::claude_agent::registry::AgentStop, String>>
                + Send
                + 'a,
        >,
    >;
}

/// The global registry, as an [`AgentSource`].
struct Global;

impl AgentSource for Global {
    fn tasks(&self, session: &str) -> Vec<telchar_ai::claude_agent::tasks::Task> {
        crate::claude_agents::tasks(session)
    }
    fn changes(&self, session: &str) -> tokio::sync::watch::Receiver<u64> {
        crate::claude_agents::changes(session)
    }
    fn stop<'a>(
        &'a self,
        session: &'a str,
        id: &'a str,
    ) -> Pin<
        Box<
            dyn Future<Output = Result<telchar_ai::claude_agent::registry::AgentStop, String>>
                + Send
                + 'a,
        >,
    > {
        Box::pin(crate::claude_agents::stop(
            session,
            id,
            telchar_ai::claude_agent::registry::STOPPED_REMOTE,
        ))
    }
}

/// At most one `agent_progress` per agent this often (D109).
pub const AGENT_PROGRESS_EVERY: Duration = Duration::from_secs(10);

/// Whether `t` is a background agent or workflow (running or not): what
/// the phone lists and may stop.
fn is_background_agent(t: &telchar_ai::claude_agent::tasks::Task) -> bool {
    t.background && telchar_ai::claude_agent::tasks::HOLDING_KINDS.contains(&t.kind.as_str())
}

/// A background agent as `GET /v1/sessions/{id}/agents` lists it.
pub fn agent_json(t: &telchar_ai::claude_agent::tasks::Task) -> Value {
    json!({
        "id": t.id,
        "description": t.description,
        "type": t.subagent_type.clone().unwrap_or_else(|| t.kind.clone()),
        "started": t.started,
        "tokens": t.tokens,
        "tool_uses": t.tool_uses,
        "last_tool": t.last_tool,
        "summary": t.summary,
    })
}

/// The `agent_started` event of `t`: `id`, `description`, `agent_type`
/// and `started`.
fn agent_started(t: &telchar_ai::claude_agent::tasks::Task) -> Value {
    let mut ev = agent_json(t);
    for k in ["tokens", "tool_uses", "last_tool", "summary"] {
        ev.as_object_mut().map(|o| o.remove(k));
    }
    ev["agent_type"] = ev["type"].take();
    ev["type"] = json!("agent_started");
    ev
}

/// The `agent_progress` event of `t`: `id`, `tokens`, `tool_uses`,
/// `last_tool` and `summary`.
fn agent_progress(t: &telchar_ai::claude_agent::tasks::Task) -> Value {
    json!({"type": "agent_progress", "id": t.id, "tokens": t.tokens,
           "tool_uses": t.tool_uses, "last_tool": t.last_tool, "summary": t.summary})
}

/// The `agent_ended` event of `t`, whose end the watch saw (`gone`: its
/// process stopped before it said how it ended).
fn agent_ended(id: &str, t: Option<&telchar_ai::claude_agent::tasks::Task>) -> Value {
    let status = t
        .and_then(|t| t.status.clone())
        .unwrap_or_else(|| "stopped".into());
    let summary = t.and_then(|t| t.why.clone().or_else(|| t.summary.clone()));
    json!({"type": "agent_ended", "id": id, "status": status, "summary": summary})
}

/// What progress an agent showed last, to send only what changed.
#[derive(PartialEq, Clone)]
struct Shown {
    tokens: u64,
    tool_uses: u64,
    last_tool: Option<String>,
    summary: Option<String>,
}

impl Shown {
    fn of(t: &telchar_ai::claude_agent::tasks::Task) -> Shown {
        Shown {
            tokens: t.tokens,
            tool_uses: t.tool_uses,
            last_tool: t.last_tool.clone(),
            summary: t.summary.clone(),
        }
    }
}

/// The background agents' events of `session` into `mirror`, and their
/// count, until the session is let go.
async fn agent_watch(
    source: Arc<dyn AgentSource>,
    session: String,
    mirror: Arc<Mirror>,
    every: Duration,
) {
    use std::time::Instant;
    let mut changed = source.changes(&session);
    // Running agents: what was last sent and when.
    let mut running: HashMap<String, (Shown, Instant)> = HashMap::new();
    // Progress held back by the rate limit, to send when it allows.
    let mut held: HashSet<String> = HashSet::new();
    // Agents already ended, so one that started and ended between two
    // looks is still told (and one ended before the watch began isn't).
    let mut seen: HashSet<String> = HashSet::new();
    let mut first = true;
    loop {
        changed.mark_unchanged();
        if mirror.is_released() {
            return;
        }
        let tasks: Vec<_> = source
            .tasks(&session)
            .into_iter()
            .filter(is_background_agent)
            .collect();
        let now = Instant::now();
        seen.retain(|id| tasks.iter().any(|t| &t.id == id));
        for t in tasks.iter().filter(|t| !t.running) {
            if seen.insert(t.id.clone()) && !first && !running.contains_key(&t.id) {
                mirror.push(agent_started(t));
                mirror.push(agent_ended(&t.id, Some(t)));
            }
        }
        first = false;
        for t in tasks.iter().filter(|t| t.running) {
            seen.remove(&t.id);
            match running.get_mut(&t.id) {
                None => {
                    mirror.push(agent_started(t));
                    running.insert(t.id.clone(), (Shown::of(t), now));
                }
                Some((shown, at)) => {
                    let s = Shown::of(t);
                    if s == *shown {
                        continue;
                    }
                    if now.duration_since(*at) >= every {
                        mirror.push(agent_progress(t));
                        *shown = s;
                        *at = now;
                        held.remove(&t.id);
                    } else {
                        held.insert(t.id.clone());
                    }
                }
            }
        }
        let ended: Vec<String> = running
            .keys()
            .filter(|id| !tasks.iter().any(|t| t.running && &t.id == *id))
            .cloned()
            .collect();
        for id in ended {
            running.remove(&id);
            held.remove(&id);
            mirror.push(agent_ended(&id, tasks.iter().find(|t| t.id == id)));
        }
        mirror.set_agents(running.len());
        // Held progress goes once the limit allows; else wait for a change.
        let next = held
            .iter()
            .filter_map(|id| running.get(id))
            .map(|(_, at)| *at + every)
            .min();
        match next {
            Some(when) => {
                tokio::select! {
                    r = changed.changed() => if r.is_err() { return },
                    _ = tokio::time::sleep_until(when.into()) => {}
                }
            }
            None => {
                if changed.changed().await.is_err() {
                    return;
                }
            }
        }
    }
}

/// The answer to a device's [`Command::is_agents`] command on `session`.
pub async fn agents_answer(
    source: &dyn AgentSource,
    session: &str,
    command: &Command,
) -> Result<Value, Refusal> {
    use telchar_ai::claude_agent::registry::AgentStop;
    match command {
        Command::Agents => Ok(Value::Array(
            source
                .tasks(session)
                .iter()
                .filter(|t| t.running && is_background_agent(t))
                .map(agent_json)
                .collect(),
        )),
        Command::StopAgent(id) => match source.stop(session, id).await {
            Ok(AgentStop::Stopped) => Ok(json!({"stopped": true})),
            Ok(AgentStop::Ended) => Ok(json!({"stopped": false})),
            Ok(AgentStop::Unknown) => Err(Refusal::not_found(
                "no such background agent in this session",
            )),
            Err(e) => Err(Refusal::new(409, "unavailable", e)),
        },
        _ => Err(Refusal::bad("not an agents command")),
    }
}

/// The answer to a device's [`Command::is_jobs`] command on `jobs`.
pub fn jobs_answer(jobs: &crate::tool::shell::Jobs, command: &Command) -> Result<Value, Refusal> {
    let no_job = || Refusal::not_found("no such background command in this session");
    match command {
        Command::Jobs => {
            let mut out: Vec<Value> = jobs
                .foreground()
                .iter()
                .map(|r| {
                    json!({"id": r.id, "command": r.command, "pid": r.pid,
                                "background": false, "running": true})
                })
                .collect();
            let mut bg = jobs.running_jobs();
            bg.extend(jobs.finished());
            for j in bg {
                let mut v = json!({"id": j.id, "command": j.command, "pid": j.pid,
                                   "background": true, "running": j.ending.is_none()});
                if let Some(e) = &j.ending {
                    v["exit"] = json!(exit_of(e));
                }
                out.push(v);
            }
            Ok(Value::Array(out))
        }
        Command::JobOutput { id, offset } => {
            let j = jobs.job(id).ok_or_else(no_job)?;
            let (output, next, more) = read_page(&j.file, *offset).map_err(|_| no_job())?;
            Ok(
                json!({"output": output, "offset": offset, "next": next, "more": more,
                      "running": j.ending.is_none()}),
            )
        }
        Command::CancelJob(id) => {
            if jobs.job(id).is_none() && !jobs.foreground().iter().any(|r| &r.id == id) {
                return Err(no_job());
            }
            Ok(json!({"cancelled": jobs.cancel(id)}))
        }
        Command::Background => {
            let moved: Vec<Value> = jobs
                .background_all()
                .iter()
                .map(|r| json!({"id": r.id, "command": r.command}))
                .collect();
            Ok(json!({"backgrounded": moved}))
        }
        _ => Err(Refusal::bad("not a jobs command")),
    }
}

/// One page of a call's output (D63): up to [`JOB_PAGE`] bytes of `text`
/// from byte `offset`, at whole UTF-8 characters, as the tool output route
/// answers. `gone` bytes came before `text` and are no longer kept, so
/// offsets count from before them, and the page's `offset` says where its
/// text really starts: at the next whole character, and never before
/// what's kept.
pub fn text_page(
    text: &str,
    gone: usize,
    offset: u64,
    running: bool,
    error: Option<bool>,
) -> Value {
    let total = (gone + text.len()) as u64;
    let mut at = (offset.min(total) as usize).max(gone) - gone;
    while !text.is_char_boundary(at) {
        at += 1;
    }
    let mut end = (at + JOB_PAGE).min(text.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    json!({"output": &text[at..end], "offset": gone + at, "next": gone + end,
           "more": end < text.len(), "running": running, "error": error})
}

/// Up to [`JOB_PAGE`] bytes of `file` from `offset`, cut back to a whole
/// UTF-8 character (invalid bytes shown as U+FFFD): the text, the offset
/// after it, and whether the file has more.
fn read_page(file: &std::path::Path, offset: u64) -> std::io::Result<(String, u64, bool)> {
    use std::io::{Read, Seek, SeekFrom};
    use std::os::unix::fs::OpenOptionsExt;
    let mut f = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK)
        .open(file)?;
    let len = f.metadata()?.len();
    if !f.metadata()?.is_file() {
        return Err(std::io::Error::other("not a file"));
    }
    let at = offset.min(len);
    f.seek(SeekFrom::Start(at))?;
    let mut buf = Vec::new();
    f.by_ref().take(JOB_PAGE as u64).read_to_end(&mut buf)?;
    if buf.len() == JOB_PAGE {
        // A character the page splits starts the next page instead.
        buf.truncate(whole_chars(&buf));
    }
    let end = buf.len();
    let next = at + end as u64;
    let text = String::from_utf8_lossy(&buf).into_owned();
    Ok((text, next, next < len))
}

/// The length of `b` without a UTF-8 character cut off at its end.
fn whole_chars(b: &[u8]) -> usize {
    for back in 1..=3.min(b.len()) {
        let i = b.len() - back;
        let lead = b[i];
        if lead & 0xc0 == 0x80 {
            continue;
        }
        let width = match lead {
            0xf0..=0xf7 => 4,
            0xe0..=0xef => 3,
            0xc0..=0xdf => 2,
            _ => 1,
        };
        return if i + width > b.len() { i } else { b.len() };
    }
    b.len()
}

/// A session's title, agent, model and directory, as a list shows them.
pub fn info_of(s: &Session) -> Info {
    Info {
        title: s.title.clone(),
        agent: s.agent.id.clone(),
        model: s.model_spec.clone(),
        directory: s.cwd.display().to_string(),
        effort: None,
    }
}

/// One session's events for the phones. Cheap to clone; the default does
/// nothing.
#[derive(Clone, Default)]
pub struct Tap(Option<Arc<TapInner>>);

struct TapInner {
    mirror: Arc<Mirror>,
    /// The subagents running, shared by [`Tap::sink`] and the prompts.
    children: SharedChildren,
    hub: Weak<HubInner>,
    /// The edit, write and patch calls running, as `(id, name, input)`,
    /// for a permission request's diff (C6).
    calls: Mutex<Vec<(String, String, Value)>>,
}

/// The tools whose permission requests carry a diff.
fn edits(name: &str) -> bool {
    matches!(
        name.rsplit(" › ").next().unwrap_or(name),
        "edit" | "write" | "patch" | "apply_patch"
    )
}

impl Tap {
    pub fn is_on(&self) -> bool {
        self.0.is_some()
    }

    /// One event, in serve's JSON ([`crate::events`]).
    pub fn push(&self, ev: Value) {
        if let Some(t) = &self.0 {
            let id = ev["id"].as_str();
            match (ev["type"].as_str(), id) {
                (Some("tool_start"), Some(id)) if edits(ev["name"].as_str().unwrap_or("")) => {
                    let mut c = t.calls.lock().unwrap();
                    c.retain(|(i, _, _)| i != id);
                    // A few at once at most; never grows without bound.
                    if c.len() >= 16 {
                        c.remove(0);
                    }
                    c.push((
                        id.to_string(),
                        ev["name"].as_str().unwrap_or("").to_string(),
                        ev["input"].clone(),
                    ));
                }
                (Some("tool_end"), Some(id)) => t.calls.lock().unwrap().retain(|(i, _, _)| i != id),
                _ => {}
            }
            t.mirror.push(ev);
        }
    }

    /// The diff for permission request `req` (C6): an `edit` request's,
    /// from the running edit, write or patch call it's for.
    fn diff_for(&self, req: &Request) -> Option<(String, bool)> {
        let t = self.0.as_ref()?;
        if req.action != "edit" {
            return None;
        }
        let cwd = std::path::PathBuf::from(t.mirror.directory());
        let calls = t.calls.lock().unwrap().clone();
        let for_it = |input: &Value| {
            let path = input["path"].as_str().map(|p| cwd.join(p));
            let text = input["patchText"].as_str().unwrap_or("");
            req.resources.iter().any(|r| {
                let r = std::path::Path::new(r);
                let r = if r.is_absolute() {
                    r.to_path_buf()
                } else {
                    cwd.join(r)
                };
                path.as_ref() == Some(&r)
                    || r.strip_prefix(&cwd).is_ok_and(|rel| {
                        !rel.as_os_str().is_empty() && text.contains(&*rel.to_string_lossy())
                    })
            })
        };
        let call = calls
            .iter()
            .rev()
            .find(|(_, _, input)| for_it(input))
            .or_else(|| (calls.len() == 1).then(|| &calls[0]))?;
        let d = super::diff::for_call(&call.1, &call.2, &cwd)?;
        Some(super::diff::cap(d, super::diff::MAX))
    }

    /// Whether some device has control of this session (C7).
    pub fn controlled(&self) -> bool {
        self.0.as_ref().is_some_and(|t| {
            t.hub
                .upgrade()
                .is_some_and(|h| h.controlled(t.mirror.session()))
        })
    }

    /// How long a prompt here waits for an answer from anywhere: `None`
    /// for ever, or when no device has control (its asker decides).
    fn prompt_timeout(&self) -> Option<Duration> {
        let t = self.0.as_ref()?;
        let h = t.hub.upgrade()?;
        if !h.controlled(t.mirror.session()) {
            return None;
        }
        let d = *h.prompt_timeout.lock().unwrap();
        d
    }

    /// Open prompt `id` for devices to answer, until the guard drops.
    fn open(&self, id: &str, open: Open) -> Option<OpenGuard> {
        let t = self.0.as_ref()?;
        let h = t.hub.upgrade()?;
        h.prompts.lock().unwrap().insert(id.to_string(), open);
        Some(OpenGuard {
            hub: h,
            id: id.to_string(),
        })
    }

    /// This session's id ("" for an inert tap).
    pub fn session(&self) -> &str {
        self.0.as_ref().map_or("", |t| t.mirror.session())
    }

    /// A sink that sends this session's events; tee it with the owner's
    /// own ([`crate::events::Tee`]).
    pub fn sink(&self) -> JsonEvents<impl FnMut(Value) + Send> {
        let me = self.clone();
        let children = self
            .0
            .as_ref()
            .map(|t| t.children.clone())
            .unwrap_or_default();
        JsonEvents::new(children, move |v| me.push(v))
    }

    /// The running subagent, for a prompt it asks.
    fn child(&self) -> Option<String> {
        self.0
            .as_ref()
            .and_then(|t| t.children.lock().unwrap().current())
    }

    /// A turn starts (`turn_start`), with the prompt's text when it has
    /// one (`user_message`, exactly as typed or sent). Its id ("" for an
    /// inert tap).
    pub fn turn_start(&self, origin: &Origin, text: Option<&str>) -> String {
        self.turn_start_with(origin, text, None, &[])
    }

    /// [`Tap::turn_start`] for a device's message, with the `client_id` it
    /// was sent with (S26) and its photos (listed without their data).
    pub fn turn_start_with(
        &self,
        origin: &Origin,
        text: Option<&str>,
        client_id: Option<&str>,
        photos: &[Photo],
    ) -> String {
        match &self.0 {
            Some(t) => {
                *t.children.lock().unwrap() = Default::default();
                t.calls.lock().unwrap().clear();
                let a: Vec<Value> = photos.iter().map(Photo::info).collect();
                // A turn stores its session (#448): from now on its release
                // never says it wasn't saved, whatever happens to the turn.
                t.mirror.stored(true);
                t.mirror.turn_start_with(origin, text, client_id, a)
            }
            None => String::new(),
        }
    }

    /// The turn ended with `s` given back: `done`, and the history the
    /// store has for it now.
    pub fn end(&self, s: &Session, error: Option<&str>) {
        self.end_with(s, error, json!({}));
    }

    /// [`Tap::end`] with more fields for `done` (serve's `resumed`).
    pub fn end_with(&self, s: &Session, error: Option<&str>, extra: Value) {
        if let Some(t) = &self.0 {
            let mut extra = extra;
            extra["usage"] = json!(s.usage);
            extra["title"] = json!(s.title);
            t.mirror.done(error, extra, s.stored_seq(), s.title.clone());
        }
    }

    /// The turn ended without its session back (it was stopped): `done`
    /// with `error`, history as it was. Nothing when it had ended.
    pub fn end_stopped(&self, error: &str) {
        if let Some(t) = &self.0 {
            if t.mirror.turn_running() {
                let seq = t.mirror.snapshot().history_seq;
                t.mirror.done(Some(error), json!({}), seq, None);
            }
        }
    }

    /// The store holds the session up to record `history_seq`, and no
    /// turn runs: snapshots cover that much (a stopped turn's `done`
    /// couldn't say, as its session hadn't come back yet).
    pub fn settled(&self, history_seq: i64) {
        if let Some(t) = &self.0 {
            t.mirror.settled(history_seq);
        }
    }

    /// The session really is idle (C10).
    pub fn idle(&self) {
        if let Some(t) = &self.0 {
            t.mirror.idle();
        }
    }

    pub fn config(&self, agent: &str, model: &str, effort: Option<&str>) {
        if let Some(t) = &self.0 {
            t.mirror.config(agent, model, effort);
        }
    }

    /// The session's permission mode (D113), by its `session_status` name.
    pub fn permission_mode(&self, mode: &str) {
        if let Some(t) = &self.0 {
            t.mirror.permission_mode(mode);
        }
    }

    pub fn title(&self, title: Option<String>) {
        if let Some(t) = &self.0 {
            t.mirror.title(title);
        }
    }

    /// Whether the session is in this process's session store (#448):
    /// kept current, so its release says whether it was ever saved.
    pub fn stored(&self, stored: bool) {
        if let Some(t) = &self.0 {
            t.mirror.stored(stored);
        }
    }

    /// The history changed outside a turn (an undo, a redo, a reload):
    /// clients reload it.
    pub fn history_changed(&self, s: &Session) {
        if let Some(t) = &self.0 {
            t.mirror.history_changed(s.stored_seq());
        }
    }

    /// Prompts waiting for a turn (`queued`): how many, and the next one's
    /// text.
    pub fn queued(&self, count: usize, next: Option<&str>) {
        self.push(json!({"type": "queued", "count": count, "next": next}));
    }

    /// The process lets the session go: the phones see it closed. A tap
    /// made for it later starts afresh.
    pub fn release(&self) {
        if let Some(t) = &self.0 {
            t.mirror.release();
        }
    }

    /// The mirror behind it (tests).
    pub fn mirror(&self) -> Option<Arc<Mirror>> {
        self.0.as_ref().map(|t| t.mirror.clone())
    }
}

/// Which session's tap an asker or questioner reports to: one per UI tab
/// or per session, set as the session it serves changes.
#[derive(Clone, Default)]
pub struct TapSlot(Arc<Mutex<Tap>>);

impl TapSlot {
    pub fn set(&self, tap: Tap) {
        *self.0.lock().unwrap() = tap;
    }

    pub fn get(&self) -> Tap {
        self.0.lock().unwrap().clone()
    }

    /// `inner`, with its requests and their answers sent as `permission`
    /// and `prompt_resolved` events.
    pub fn asker(&self, inner: Arc<dyn Asker>) -> Arc<dyn Asker> {
        Arc::new(SlotAsker {
            inner,
            slot: self.clone(),
        })
    }

    /// `inner`, with its questions and their answers sent as `question`
    /// and `prompt_resolved` events.
    pub fn questioner(&self, inner: Option<Arc<dyn Questioner>>) -> Option<Arc<dyn Questioner>> {
        inner.map(|inner| {
            Arc::new(SlotQuestioner {
                inner,
                slot: self.clone(),
            }) as Arc<dyn Questioner>
        })
    }
}

fn reply_name(r: &Reply) -> &'static str {
    match r {
        Reply::Once(_) => "once",
        Reply::Always(_) => "always",
        Reply::Session(_) => "session",
        Reply::Reject(_) => "reject",
    }
}

/// A prompt event, naming the subagent that asked it (the mirror moves
/// `session` to `child`). Its answer names the same one, even when the
/// subagent has ended by then.
fn of_child(mut ev: Value, child: &Option<String>) -> Value {
    if let Some(c) = child {
        ev["session"] = json!(c);
    }
    ev
}

fn answerer_json(a: &Answerer) -> Value {
    // An answer lost on its way to whoever asked (#245) wasn't used, as a
    // withdrawn one isn't: said as `withdrawn`, which every app knows.
    let kind = if a.is_lost() {
        crate::race::WITHDRAWN
    } else {
        a.kind
    };
    json!({"kind": kind, "name": a.name})
}

/// Takes an open prompt off the hub when it's resolved.
struct OpenGuard {
    hub: Arc<HubInner>,
    id: String,
}

impl Drop for OpenGuard {
    fn drop(&mut self) {
        self.hub.prompts.lock().unwrap().remove(&self.id);
    }
}

/// Settle `race` with `value` from nobody once `timeout` passes without
/// an answer (C7). Every prompt's race is settled when it ends, so the
/// thread never outlives it.
fn time_out<T: Clone + Send + 'static>(race: &Race<T>, timeout: Option<Duration>, value: T) {
    let Some(d) = timeout else { return };
    let race = race.clone();
    std::thread::spawn(move || {
        if race.wait(d).is_none() {
            race.settle(value, Answerer::timeout());
        }
    });
}

/// The answer a raced prompt ended with, and who gave it: this process's
/// own (`mine`, `None` when it stopped asking because the race was won),
/// unless another came first.
fn resolve<T: Clone>(race: &Race<T>, mine: Option<T>, none: T) -> (T, Answerer) {
    match mine {
        Some(v) => {
            if race.settle(v.clone(), Answerer::terminal()) {
                (v, Answerer::terminal())
            } else {
                race.won().unwrap_or((v, Answerer::terminal()))
            }
        }
        None => race.won().unwrap_or((none, Answerer::terminal())),
    }
}

/// Once prompt `id` was resolved, whichever answer stands (the
/// terminal's, a phone's, a timeout's): if whoever asked takes it back
/// before it is used (Claude Code withdrew the prompt a moment after the
/// answer, #238), the phones get `prompt_resolved` by `withdrawn` again,
/// with `reply` as for any withdrawn prompt. A prompt withdrawn outright
/// never is.
fn tell_if_revoked<T: Clone>(
    race: &Race<T>,
    tap: &Tap,
    id: &str,
    kind: &'static str,
    reply: Value,
    child: &Option<String>,
) {
    let (tap, id, child) = (tap.clone(), id.to_string(), child.clone());
    race.on_revoked(move |by| {
        tap.push(of_child(
            json!({"type": "prompt_resolved", "id": id, "kind": kind,
            "reply": reply, "by": answerer_json(by)}),
            &child,
        ));
    });
}

struct SlotAsker {
    inner: Arc<dyn Asker>,
    slot: TapSlot,
}

impl SlotAsker {
    /// Show `req` here and to the phones; the first answer wins (S9).
    /// With `outer`, a race of the caller's own: `None` when it was won
    /// first.
    fn asked(&self, req: &Request, by: Option<&str>, outer: Option<&Race<Reply>>) -> Option<Reply> {
        let tap = self.slot.get();
        if !tap.is_on() {
            return match (outer, by) {
                (Some(o), _) => self.inner.ask_racing(req, by, o),
                (None, Some(b)) => Some(self.inner.ask_for(req, b)),
                (None, None) => Some(self.inner.ask(req)),
            };
        }
        let id = format!("perm_{}", crate::paths::random_token(16));
        let child = tap.child();
        // Part of the caller's race when it has one: an answer here and
        // one there (Claude Code withdrawing the prompt) are decided under
        // one lock, so only one ever wins (#238).
        let race: Race<Reply> = match outer {
            Some(o) => Race::under(o, tap.controlled()),
            None => Race::new(tap.controlled()),
        };
        // A phone may answer "always" only to a prompt Claude Code asks in
        // this session's own turn, with a rule to save (D108); never to
        // Telchar's own prompts, nor in a turn another session started.
        let relayed = crate::permission::relayed();
        // A plan to approve offers nothing to remember (D112).
        let plan = crate::permission::plan_of(req, relayed).is_some();
        // Nor does the step limit ask (D120).
        let step_limit = crate::permission::step_limit_asked();
        let always = relayed && by.is_none() && !req.save.is_empty() && !plan;
        // When the phone can only answer "for this session", a Claude Code
        // prompt's lines say each rule is for this session. What is shown is
        // what an answer saves, narrowed as the terminal narrows it.
        let save = if plan {
            Vec::new()
        } else if relayed && by.is_some() {
            telchar_ai::claude_agent::relay::for_session(&crate::permission::always_saves(req))
        } else {
            crate::permission::always_saves(req)
        };
        // The options a phone may answer, as the terminal words them, each
        // with its reply (D112): the app never has to guess, and the hub
        // takes no other reply (#464).
        let options = if step_limit {
            crate::permission::step_limit_options(req)
        } else {
            crate::permission::phone_options(req, relayed, by.is_some(), always)
        };
        let offered: Vec<&'static str> = options.iter().map(|(_, reply)| *reply).collect();
        let offers_always = offered.contains(&"always");
        let open = tap.open(
            &id,
            Open::Permission {
                session: tap.session().to_string(),
                race: race.clone(),
                offered,
                step_limit,
            },
        );
        let mut ev = json!({"type": "permission", "id": id, "action": req.action,
            "resources": req.resources, "title": req.title, "save": save});
        if offers_always {
            ev["always"] = json!(true);
        }
        let options: Vec<Value> = options
            .into_iter()
            .map(|(label, reply)| json!({"label": label, "reply": reply}))
            .collect();
        ev["options"] = json!(options);
        if let Some((d, cut)) = tap.diff_for(req) {
            ev["diff"] = json!(d);
            if cut {
                ev["diff_truncated"] = json!(true);
            }
        }
        tap.push(of_child(ev, &child));
        let timeout = tap.prompt_timeout();
        time_out(&race, timeout, Reply::Reject(timeout.map(timeout_reason)));
        let mine = self.inner.ask_racing(req, by, &race);
        let (r, who) = resolve(&race, mine, Reply::Reject(None));
        drop(open);
        tap.push(of_child(
            json!({"type": "prompt_resolved", "id": id, "kind": "permission",
            "reply": reply_name(&r), "by": answerer_json(&who)}),
            &child,
        ));
        tell_if_revoked(&race, &tap, &id, "permission", json!("reject"), &child);
        // Won by the caller's own answer (withdrawn), not here.
        if race.inherited() {
            return None;
        }
        Some(r)
    }
}

impl Asker for SlotAsker {
    fn ask(&self, req: &Request) -> Reply {
        self.asked(req, None, None).unwrap_or(Reply::Reject(None))
    }
    fn ask_for(&self, req: &Request, by: &str) -> Reply {
        self.asked(req, Some(by), None)
            .unwrap_or(Reply::Reject(None))
    }
    fn ask_racing(&self, req: &Request, by: Option<&str>, race: &Race<Reply>) -> Option<Reply> {
        self.asked(req, by, Some(race))
    }
}

struct SlotQuestioner {
    inner: Arc<dyn Questioner>,
    slot: TapSlot,
}

impl SlotQuestioner {
    /// As [`SlotAsker::asked`], for questions.
    fn asked(&self, prompts: &[Prompt], outer: Option<&Race<Answers>>) -> Option<Answers> {
        let tap = self.slot.get();
        if !tap.is_on() {
            return match outer {
                Some(o) => self.inner.ask_racing(prompts, o),
                None => Some(self.inner.ask(prompts)),
            };
        }
        let id = format!("q_{}", crate::paths::random_token(16));
        let child = tap.child();
        let race: Race<Answers> = match outer {
            Some(o) => Race::under(o, tap.controlled()),
            None => Race::new(tap.controlled()),
        };
        let open = tap.open(
            &id,
            Open::Question {
                session: tap.session().to_string(),
                race: race.clone(),
                count: prompts.len(),
            },
        );
        tap.push(of_child(
            json!({"type": "question", "id": id, "prompts": prompts}),
            &child,
        ));
        time_out(&race, tap.prompt_timeout(), None);
        let mine = self.inner.ask_racing(prompts, &race);
        let (a, who) = resolve(&race, mine, None);
        drop(open);
        tap.push(of_child(
            json!({"type": "prompt_resolved", "id": id, "kind": "question",
            "reply": a, "by": answerer_json(&who)}),
            &child,
        ));
        tell_if_revoked(&race, &tap, &id, "question", Value::Null, &child);
        // Won by the caller's own answer (withdrawn), not here.
        if race.inherited() {
            return None;
        }
        Some(a)
    }
}

impl Questioner for SlotQuestioner {
    fn ask(&self, prompts: &[Prompt]) -> Option<Vec<Vec<String>>> {
        self.asked(prompts, None).flatten()
    }
    fn ask_racing(&self, prompts: &[Prompt], race: &Race<Answers>) -> Option<Answers> {
        self.asked(prompts, Some(race))
    }
    fn ask_form(&self, form: &crate::form::Info) -> Option<Option<crate::form::Answer>> {
        self.inner.ask_form(form)
    }
}

/// A control line's deadline (`deadline_ms`, ms since the Unix epoch,
/// on this machine's clock), as an [`std::time::Instant`]; the default
/// deadline from now when it has none.
#[cfg_attr(not(all(unix, feature = "remote")), allow(dead_code))]
fn deadline_of(v: &Value) -> std::time::Instant {
    let now = std::time::Instant::now();
    match v["deadline_ms"].as_i64() {
        Some(at) => {
            let left = at - super::mirror::now_ms();
            now + Duration::from_millis(left.max(0) as u64)
        }
        None => now + CONTROL_DEADLINE,
    }
}

/// `d` for people: `30 minutes`, `1 hour 30 minutes`, `90 seconds` is
/// `1 minute 30 seconds`, under a second in milliseconds.
pub fn human_duration(d: Duration) -> String {
    let unit = |n: u64, one: &str| {
        if n == 1 {
            format!("1 {one}")
        } else {
            format!("{n} {one}s")
        }
    };
    if d < Duration::from_secs(1) {
        return unit(d.as_millis() as u64, "millisecond");
    }
    let s = d.as_secs();
    let (days, h, m, sec) = (s / 86_400, s / 3600 % 24, s / 60 % 60, s % 60);
    let parts: Vec<String> = [(days, "day"), (h, "hour"), (m, "minute"), (sec, "second")]
        .iter()
        .filter(|(n, _)| *n > 0)
        .map(|(n, u)| unit(*n, u))
        .collect();
    parts.join(" ")
}

/// What the model is told when nobody answered a permission request in
/// `d` (`remote.prompt_timeout`, C7): `Nobody answered within 30 minutes.`
pub fn timeout_reason(d: Duration) -> String {
    format!(
        "{}{}.",
        crate::permission::NOBODY_ANSWERED_WITHIN,
        human_duration(d)
    )
}

/// The hub's connection to the gateway.
#[cfg(all(unix, feature = "remote"))]
mod link {
    use super::super::control::{self, Frame, Request};
    use super::super::mirror::{Out, Outlet};
    use super::{gateway_too_old, Answer, Command, Device, HubInner, Refusal};
    use serde_json::{json, Value};
    use std::collections::HashMap;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{Arc, Mutex, Weak};
    use std::time::{Duration, Instant};
    use tokio::io::AsyncWriteExt;
    use tokio::sync::{mpsc, oneshot, watch};

    use super::super::watchdog::{should_start, Watchdog};

    pub enum Target {
        /// The gateway `remote.*` settings and the runtime folder name,
        /// while `remote.enabled` is on.
        Configured,
        /// This folder's, always; trying again this often (tests).
        Dir(PathBuf, Duration),
    }

    pub struct Link {
        kind: &'static str,
        tx: Mutex<Option<mpsc::UnboundedSender<String>>>,
        synced: Mutex<HashMap<u64, oneshot::Sender<()>>>,
        next: AtomicU64,
        connected: watch::Sender<bool>,
    }

    impl Link {
        pub fn new(kind: &'static str) -> Link {
            Link {
                kind,
                tx: Mutex::new(None),
                synced: Mutex::new(HashMap::new()),
                next: AtomicU64::new(1),
                connected: watch::channel(false).0,
            }
        }

        /// Where mirrors send to while connected.
        pub fn outlet(&self) -> Option<Outlet> {
            let tx = self.tx.lock().unwrap().clone()?;
            Some(outlet(tx))
        }

        pub async fn sync(&self) -> bool {
            let mut c = self.connected.subscribe();
            let wait = async {
                loop {
                    if *c.borrow_and_update() {
                        let (otx, orx) = oneshot::channel();
                        let n = self.next.fetch_add(1, Ordering::Relaxed);
                        self.synced.lock().unwrap().insert(n, otx);
                        let sent =
                            self.tx.lock().unwrap().as_ref().is_some_and(|t| {
                                t.send(line(json!({"op": "sync", "req": n}))).is_ok()
                            });
                        if sent && orx.await.is_ok() {
                            return;
                        }
                    }
                    if c.changed().await.is_err() {
                        std::future::pending::<()>().await;
                    }
                }
            };
            tokio::time::timeout(Duration::from_secs(10), wait)
                .await
                .is_ok()
        }
    }

    fn line(v: Value) -> String {
        let mut s = v.to_string();
        s.push('\n');
        s
    }

    /// What a mirror's [`Out`] is on the wire.
    pub fn out_line(session: &str, out: Out) -> String {
        line(match out {
            Out::Hold { info, busy } => {
                json!({"op": "hold", "session": session, "info": info, "busy": busy})
            }
            Out::Info { info, busy } => {
                json!({"op": "info", "session": session, "info": info, "busy": busy})
            }
            Out::Event(e) => json!({"op": "event", "session": session, "event": e}),
            Out::Release { stored } => match stored {
                Some(b) => json!({"op": "release", "session": session, "stored": b}),
                None => json!({"op": "release", "session": session}),
            },
        })
    }

    fn outlet(tx: mpsc::UnboundedSender<String>) -> Outlet {
        Arc::new(move |session: &str, out: Out| {
            let _ = tx.send(out_line(session, out));
        })
    }

    pub fn spawn(inner: &Arc<HubInner>, target: Target) {
        let weak = Arc::downgrade(inner);
        let ticker = weak.clone();
        tokio::spawn(async move {
            // Held deltas go out when their time is up.
            let mut t = tokio::time::interval(Duration::from_millis(25));
            loop {
                t.tick().await;
                let Some(h) = ticker.upgrade() else { return };
                let now = Instant::now();
                let ms: Vec<_> = h.mirrors.lock().unwrap().values().cloned().collect();
                for m in ms {
                    m.flush_due(now);
                }
            }
        });
        tokio::spawn(async move {
            let mut dog = Watchdog::new();
            // Whether this process said the gateway was stopped on purpose.
            let mut told = false;
            // Whether the last try to connect failed.
            let mut failing = false;
            loop {
                let (dir, poll) = match &target {
                    Target::Dir(d, p) => (Some(d.clone()), *p),
                    Target::Configured => (configured(), Duration::from_secs(2)),
                };
                if let Some(dir) = dir {
                    let Some(h) = weak.upgrade() else { return };
                    let mut connected = h.link.connected.subscribe();
                    connected.mark_unchanged();
                    drop(h);
                    let failed = run(&weak, &dir).await.is_err();
                    // It was connected and that ended, or a gateway that
                    // left its files behind stopped answering: check at
                    // once (once, not on every failed try after).
                    if connected.has_changed().unwrap_or(false) || (failed && !failing) {
                        dog.lost();
                    }
                    failing = failed;
                } else {
                    failing = false;
                }
                if matches!(target, Target::Configured) {
                    keep_alive(&weak, &mut dog, &mut told).await;
                }
                if weak.upgrade().is_none() {
                    return;
                }
                tokio::time::sleep(poll).await;
            }
        });
    }

    /// Bring the gateway back when it's gone (D85), as [`Watchdog`] times
    /// it. A start that fails is said once, through the hub's notice, until
    /// the gateway runs again.
    async fn keep_alive(weak: &Weak<HubInner>, dog: &mut Watchdog, told: &mut bool) {
        if !dog.due(Instant::now(), std::time::SystemTime::now()) {
            return;
        }
        dog.checked(Instant::now());
        match revive().await {
            Ok(Revived::Running) => dog.running(),
            Ok(Revived::Started) => {
                // Said only after a failure was: otherwise it's quiet.
                if dog.failures() > 0 {
                    if let Some(h) = weak.upgrade() {
                        h.notice("Remote access: the gateway is running again.");
                    }
                }
                dog.running();
            }
            Ok(Revived::Left) => {}
            // Once per process: stopped on purpose, with phones paired.
            Ok(Revived::Stopped(devices)) => {
                if !*told {
                    *told = true;
                    if let (Some(h), Some(n)) = (
                        weak.upgrade(),
                        control::not_running_notice(true, true, devices),
                    ) {
                        h.notice(&n);
                    }
                }
            }
            Err(e) => {
                dog.failed(Instant::now());
                if dog.failures() == 1 {
                    if let Some(h) = weak.upgrade() {
                        h.notice(&format!(
                            "Remote access: the gateway stopped and couldn't be started again ({e}). Your paired phones can't reach this machine until it runs: run /mobile, or `telchar remote start`."
                        ));
                    }
                }
            }
        }
    }

    /// What a check of the gateway found.
    #[derive(Debug, PartialEq, Eq)]
    enum Revived {
        /// It was running.
        Running,
        /// It was gone, and this session started it.
        Started,
        /// It isn't running, and shouldn't be started from here: remote
        /// access is off, nothing is paired, or this isn't the `telchar`
        /// program.
        Left,
        /// It was stopped on purpose (`telchar remote stop`) with remote
        /// access on and this many devices paired.
        Stopped(usize),
    }

    /// Check the gateway and start it if it's gone and should run.
    async fn revive() -> Result<Revived, String> {
        let Ok(dir) = super::super::dir_path() else {
            return Ok(Revived::Left);
        };
        let running = control::status(&dir).await.is_some();
        if running {
            return Ok(Revived::Running);
        }
        let enabled = super::super::settings::load().is_ok_and(|s| s.enabled);
        let stopped = dir.join(super::super::STOPPED).exists();
        let launch = replacing_launch();
        // remote.db is read only when it could matter, and never created.
        let devices = if enabled && launch.is_some() {
            paired()
        } else {
            0
        };
        if stopped && enabled && devices > 0 {
            return Ok(Revived::Stopped(devices));
        }
        if !should_start(enabled, devices, stopped, running, launch.is_some()) {
            return Ok(Revived::Left);
        }
        let dir = super::super::dir().map_err(|e| e.to_string())?;
        let launch = launch.expect("checked");
        control::ensure(&dir, &launch)
            .await
            .map(|_| Revived::Started)
            .map_err(|e| e.to_string())
    }

    /// How many devices are paired and not revoked, without creating
    /// `remote.db`.
    fn paired() -> usize {
        let p = super::super::db_path();
        if !p.exists() {
            return 0;
        }
        super::super::store::Store::open_unpruned(&p)
            .and_then(|s| s.devices(false))
            .map(|d| d.iter().filter(|d| d.revoked.is_none()).count())
            .unwrap_or(0)
    }

    /// This Telchar's version, which an owner's gateway must be at least.
    const OURS: &str = env!("CARGO_PKG_VERSION");

    /// How to start a gateway that replaces an older one: this program,
    /// when it's `telchar` (never a test binary or another embedder).
    fn replacing_launch() -> Option<control::Launch> {
        let program = std::env::current_exe().ok()?;
        (program.file_stem()? == "telchar").then(|| control::Launch {
            program,
            version: OURS.to_string(),
            log: Some(super::super::gwlog::default_path()),
            replace_age: control::replace_age(),
        })
    }

    /// The gateway's folder, when remote access is on and one runs there.
    fn configured() -> Option<PathBuf> {
        let dir = super::super::dir_path().ok()?;
        if !dir.join(super::super::REGISTRATION).exists() {
            return None;
        }
        super::super::settings::load()
            .ok()
            .filter(|s| s.enabled)
            .map(|_| dir)
    }

    /// One connection, until it ends. An older gateway (one left running
    /// from before an upgrade, with the old wire names or grants, D79,
    /// D81) is never registered with: this Telchar replaces it when it's
    /// the `telchar` program, and otherwise waits for an opt-in to.
    async fn run(weak: &Weak<HubInner>, dir: &std::path::Path) -> std::io::Result<()> {
        let kind = weak.upgrade().map(|h| h.link.kind).unwrap_or("");
        let theirs = control::read_registration(dir)?.version;
        if gateway_too_old(OURS, &theirs) {
            if let Some(launch) = replacing_launch() {
                control::ensure(dir, &launch).await?;
            }
            if gateway_too_old(OURS, &control::read_registration(dir)?.version) {
                return Err(std::io::Error::other(format!(
                    "the gateway is Telchar {theirs}, older than this one ({OURS}): not registering"
                )));
            }
        }
        let mut conn = control::connect(
            dir,
            Request::Owner {
                kind: kind.to_string(),
                pid: std::process::id(),
            },
        )
        .await?;
        if gateway_too_old(OURS, &conn.registration.version) {
            return Err(std::io::Error::other("an older gateway took over"));
        }
        match tokio::time::timeout(Duration::from_secs(10), conn.next()).await {
            Ok(Ok(Some(Frame::Ok))) => {}
            _ => return Err(std::io::Error::other("the gateway refused the owner")),
        }
        let (tx, mut rx) = mpsc::unbounded_channel::<String>();
        let mut writer = conn.writer;
        let writing = tokio::spawn(async move {
            while let Some(l) = rx.recv().await {
                if writer.write_all(l.as_bytes()).await.is_err() {
                    break;
                }
            }
        });
        {
            let Some(h) = weak.upgrade() else {
                return Ok(());
            };
            // Under the mirrors' lock, so a tap made meanwhile is either
            // connected here or finds the outlet set.
            let map = h.mirrors.lock().unwrap();
            *h.link.tx.lock().unwrap() = Some(tx.clone());
            let out = outlet(tx.clone());
            for m in map.values() {
                m.connect(Some(out.clone()));
            }
            drop(map);
            h.link.connected.send_replace(true);
        }
        let mut reader = conn.reader;
        loop {
            // A device's message carries its photos: up to 3 of 5 MiB.
            let l = match control::read_line_max(&mut reader, control::MAX_OWNER_LINE).await {
                Ok(Some(l)) => l,
                _ => break,
            };
            let Ok(v) = serde_json::from_str::<Value>(&l) else {
                continue;
            };
            let Some(h) = weak.upgrade() else { break };
            handle(&h, &tx, &v);
        }
        writing.abort();
        if let Some(h) = weak.upgrade() {
            let map = h.mirrors.lock().unwrap();
            *h.link.tx.lock().unwrap() = None;
            for m in map.values() {
                m.connect(None);
            }
            drop(map);
            h.link.connected.send_replace(false);
            h.link.synced.lock().unwrap().clear();
        }
        Ok(())
    }

    /// One request from the gateway.
    pub(super) fn handle(h: &HubInner, tx: &mpsc::UnboundedSender<String>, v: &Value) {
        let req = v["req"].clone();
        let session = v["session"].as_str().unwrap_or("");
        match v["op"].as_str().unwrap_or("") {
            "control_grants" => {
                let mut g = h.grants.lock().unwrap();
                // `all` is ignored (D81): there's no all-sessions grant,
                // whatever an older gateway says.
                g.sessions = v["sessions"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|s| s.as_str().map(str::to_string))
                    .collect();
            }
            "control" => control(h, tx, req, session, v),
            // Artifact events the gateway noticed (D106): only those.
            "artifacts" => {
                if let Some(m) = h.mirror(session) {
                    for e in v["events"].as_array().into_iter().flatten() {
                        if e["type"] == "artifact" && e["artifact"].is_object() {
                            m.push(e.clone());
                        }
                    }
                }
            }
            "synced" => {
                if let Some(t) = v["req"]
                    .as_u64()
                    .and_then(|n| h.link.synced.lock().unwrap().remove(&n))
                {
                    let _ = t.send(());
                }
            }
            "snapshot" => {
                let body = match h.mirror(session) {
                    Some(m) => {
                        let s = m.snapshot();
                        let mut info = s.info.json();
                        info["agents"] = json!(s.agents);
                        if let Some(m) = &s.permission_mode {
                            info["permission_mode"] = json!(m);
                        }
                        json!({"op": "snapshot", "req": req, "snapshot": {
                            "epoch": s.epoch, "events_seq": s.events_seq, "turn": s.turn,
                            "busy": s.busy, "history_seq": s.history_seq, "info": info}})
                    }
                    None => json!({"op": "snapshot", "req": req, "error": "not held"}),
                };
                let _ = tx.send(line(body));
            }
            "subscribe" => {
                let cursor = v["cursor"].as_str().and_then(|c| {
                    let (e, s) = c.rsplit_once(':')?;
                    Some((e.to_string(), s.parse::<u64>().ok()?))
                });
                match h.mirror(session) {
                    Some(m) => {
                        m.subscribe_then(cursor.as_ref().map(|(e, s)| (e.as_str(), *s)), |r| {
                            let _ = tx.send(line(json!({"op": "replay", "req": req,
                                "reset": r.reset, "events": r.events, "resend": r.resend})));
                        })
                    }
                    None => {
                        let _ = tx.send(line(
                            json!({"op": "replay", "req": req, "error": "not held"}),
                        ));
                    }
                }
            }
            _ => {}
        }
    }

    /// The answer to a control request: `status` and `body`, or the
    /// refusal's `status` and `error`.
    fn controlled(req: &Value, r: Result<Value, Refusal>, status: u16) -> String {
        line(match r {
            Ok(body) => json!({"op": "controlled", "req": req, "status": status, "body": body}),
            Err(e) => json!({"op": "controlled", "req": req, "status": e.status,
                "error": {"code": e.code, "message": e.message}}),
        })
    }

    /// A device's control request (Phase B): a prompt answer is settled
    /// here; anything else goes to the process's [`super::Controller`].
    fn control(
        h: &HubInner,
        tx: &mpsc::UnboundedSender<String>,
        req: Value,
        session: &str,
        v: &Value,
    ) {
        let device = Device {
            id: v["device"]["id"].as_str().unwrap_or("").to_string(),
            name: v["device"]["name"].as_str().unwrap_or("").to_string(),
        };
        let send = |r: Result<Value, Refusal>, status: u16| {
            let _ = tx.send(controlled(&req, r, status));
        };
        let deadline = super::deadline_of(v);
        if Instant::now() >= deadline {
            return send(Err(Refusal::late()), 200);
        }
        if h.mirror(session).is_none() {
            return send(
                Err(Refusal::new(
                    409,
                    "closed",
                    "no process holds this session; open it on the machine first",
                )),
                200,
            );
        }
        if let Some(a) = v.get("answer").filter(|a| !a.is_null()) {
            let r = match Answer::from_json(a) {
                Some(a) => h.answer(
                    session,
                    v["id"].as_str().unwrap_or(""),
                    a,
                    &device,
                    Some(deadline),
                ),
                None => Err(Refusal::bad("a bad answer")),
            };
            return send(r.map(|()| json!({"ok": true})), 200);
        }
        let Some(cmd) = Command::from_json(&v["command"]) else {
            return send(Err(Refusal::bad("an unknown command")), 200);
        };
        // Claude Code's background agents (D109): answered here, from the
        // registry, with no owner involved.
        if cmd.is_agents() {
            let (tx, session, source) = (tx.clone(), session.to_string(), h.agent_source());
            tokio::spawn(async move {
                let r = super::agents_answer(source.as_ref(), &session, &cmd).await;
                let _ = tx.send(controlled(&req, r, 200));
            });
            return;
        }
        if let Some(r) = h.own_answer(session, &cmd) {
            return send(r, 200);
        }
        let Some(c) = h.controller.lock().unwrap().clone() else {
            return send(
                Err(Refusal::new(
                    503,
                    "unavailable",
                    "the process holding this session doesn't take control from devices",
                )),
                200,
            );
        };
        let status = if matches!(cmd, Command::Message { .. }) {
            202
        } else {
            200
        };
        let (tx, session) = (tx.clone(), session.to_string());
        tokio::spawn(async move {
            let r = c.control(&session, &device, cmd, deadline).await;
            let _ = tx.send(controlled(&req, r, status));
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::permission::Fixed;

    fn on() -> Hub {
        Hub(Some(Arc::new(HubInner::new(
            Limits {
                merge_window: std::time::Duration::ZERO,
                ..Default::default()
            },
            kind::TUI,
        ))))
    }

    /// An undo's answer carries the note only when something wasn't
    /// restored, so an older app's reading of it is unchanged.
    #[test]
    fn an_undo_answer_has_a_note_only_when_not_all_was_restored() {
        use crate::snapshot::{Change, Restored};
        let clean = Restored {
            changes: vec![Change {
                status: 'M',
                path: "a.rs".into(),
            }],
            ..Default::default()
        };
        assert_eq!(
            undone(Some(clean.clone())),
            json!({"done": true, "files": ["a.rs"]})
        );
        let partial = Restored {
            failed: vec![("b.rs".into(), "Permission denied".into())],
            ..clean
        };
        let v = undone(Some(partial));
        assert_eq!(v["files"], json!(["a.rs"]));
        let note = v["note"].as_str().unwrap();
        assert!(
            note.contains("Restored 1 file; couldn't restore 1: b.rs"),
            "{note}"
        );
        assert_eq!(undone(None), json!({"done": false, "files": []}));
    }

    /// D81: `all` in a gateway's `control_grants` grants nothing, whatever
    /// an older gateway sends; only the sessions named are controlled.
    #[cfg(all(unix, feature = "remote"))]
    #[test]
    fn control_grants_all_grants_nothing() {
        let hub = on();
        let h = hub.0.as_ref().unwrap();
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        link::handle(
            h,
            &tx,
            &json!({"op": "control_grants", "all": true, "sessions": []}),
        );
        assert!(!hub.controlled("ses_1"));
        assert!(!hub.controlled("*"));
        link::handle(
            h,
            &tx,
            &json!({"op": "control_grants", "all": true, "sessions": ["ses_2"]}),
        );
        assert!(!hub.controlled("ses_1"));
        assert!(hub.controlled("ses_2"));
    }

    /// An owner registers only with a gateway at least its own version.
    #[test]
    fn an_older_gateway_is_too_old() {
        assert!(gateway_too_old("1.0.0", "0.8.0"));
        assert!(gateway_too_old("1.0.1", "1.0.0"));
        assert!(gateway_too_old("1.0.0", "garbage"));
        assert!(!gateway_too_old("1.0.0", "1.0.0"));
        assert!(!gateway_too_old("1.0.0", "1.2.0"));
        assert!(!gateway_too_old("0.8.0", "1.0.0-rc.1"));
    }

    #[test]
    fn an_inert_hub_gives_inert_taps() {
        let t = Hub::inert().tap_for("ses_1", Info::default(), 0);
        assert!(!t.is_on());
        t.push(json!({"type": "text", "delta": "x"}));
        t.idle();
    }

    #[test]
    fn prompts_and_their_answers_are_events() {
        let hub = on();
        let tap = hub.tap_for("ses_1", Info::default(), 0);
        let slot = TapSlot::default();
        slot.set(tap.clone());
        let asker = slot.asker(Arc::new(Fixed(Reply::Session(None))));
        tap.turn_start(&Origin::terminal(), Some("x"));
        let req = Request {
            action: "edit".into(),
            resources: vec!["a.rs".into()],
            save: vec![],
            title: "Edit a.rs".into(),
            access: None,
        };
        assert_eq!(asker.ask(&req), Reply::Session(None));
        let r = tap.mirror().unwrap().subscribe(Some((hub.epoch(), 0)));
        let p = &r.events[2];
        assert_eq!(p["type"], "permission");
        assert_eq!(p["title"], "Edit a.rs");
        assert_eq!(p["resources"], json!(["a.rs"]));
        let done = &r.events[3];
        assert_eq!(done["type"], "prompt_resolved");
        assert_eq!(done["id"], p["id"], "S15: the same id");
        assert_eq!(done["reply"], "session");
        assert_eq!(done["kind"], "permission");
        // The same session gets the same mirror; release lets it go.
        let again = hub.tap_for("ses_1", Info::default(), 0);
        assert!(Arc::ptr_eq(
            &again.mirror().unwrap(),
            &tap.mirror().unwrap()
        ));
        hub.release("ses_1");
        let fresh = hub.tap_for("ses_1", Info::default(), 0);
        assert!(!Arc::ptr_eq(
            &fresh.mirror().unwrap(),
            &tap.mirror().unwrap()
        ));
    }

    /// #453: a phone answering a session's prompt for a request "always"
    /// saves nothing for, but its asking site marked as fully decided by
    /// its text, is offered "Yes, for this session" for the request itself
    /// (answered "session"); its answer covers the identical request for
    /// the rest of the session, and not a different one.
    #[test]
    fn a_phones_session_answer_covers_the_identical_request() {
        /// The terminal's side: never answers, and stops once the phone
        /// has (bounded wait).
        struct Terminal(Mutex<usize>);
        impl Asker for Terminal {
            fn ask(&self, _: &Request) -> Reply {
                unreachable!("asked racing")
            }
            fn ask_racing(
                &self,
                _: &Request,
                _: Option<&str>,
                race: &Race<Reply>,
            ) -> Option<Reply> {
                *self.0.lock().unwrap() += 1;
                race.wait(std::time::Duration::from_secs(10));
                None
            }
        }
        let hub = on();
        let tap = hub.tap_for("ses_aw", Info::default(), 0);
        let slot = TapSlot::default();
        slot.set(tap.clone());
        let terminal = Arc::new(Terminal(Mutex::new(0)));
        let gate = crate::permission::Gate::new(vec![], slot.asker(terminal.clone()));
        tap.turn_start(&Origin::terminal(), Some("x"));
        let cmd = "HOME=/w CDPATH=/w cd sub && make docs";
        let req = |cmd: &str| Request {
            action: "external_directory".into(),
            resources: vec![cmd.into()],
            save: vec![],
            title: format!("$ {cmd}"),
            access: Some(crate::permission::Access::Write),
        };
        // The phone: answers the next prompt with its "for this session"
        // option when it has one (yes otherwise: no other reply is taken,
        // #464), and says what it was offered.
        let phone = |n: usize| {
            let (hub, tap) = (hub.clone(), tap.clone());
            std::thread::spawn(move || {
                for _ in 0..1000 {
                    let evs = tap
                        .mirror()
                        .unwrap()
                        .subscribe(Some((hub.epoch(), 0)))
                        .events;
                    let asks: Vec<_> = evs.iter().filter(|e| e["type"] == "permission").collect();
                    if asks.len() == n {
                        let p = asks[n - 1].clone();
                        let session = p["options"]
                            .as_array()
                            .unwrap()
                            .iter()
                            .find(|o| o["reply"] == "session")
                            .cloned();
                        let reply = match session {
                            Some(_) => Reply::Session(None),
                            None => Reply::Once(None),
                        };
                        hub.answer(
                            "ses_aw",
                            p["id"].as_str().unwrap(),
                            Answer::Permission(reply),
                            &Device {
                                id: "d".into(),
                                name: "Phone".into(),
                            },
                        )
                        .unwrap();
                        return session;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                panic!("the prompt never reached the phone");
            })
        };
        let answering = phone(1);
        {
            let _mark = crate::permission::exact_session_grant(true);
            gate.assert(&req(cmd)).unwrap();
        }
        let offered = answering.join().unwrap().expect("offered for this session");
        assert_eq!(
            offered["label"],
            format!("Yes, for this session: external_directory: {cmd}")
        );
        {
            let _mark = crate::permission::exact_session_grant(true);
            gate.assert(&req(cmd)).unwrap();
        }
        assert_eq!(*terminal.0.lock().unwrap(), 1, "not asked again");
        // A different command is asked.
        let other = cmd.replace("docs", "all");
        let answering = phone(2);
        {
            let _mark = crate::permission::exact_session_grant(true);
            gate.assert(&req(&other)).unwrap();
        }
        answering.join().unwrap();
        assert_eq!(*terminal.0.lock().unwrap(), 2);
        // Unmarked, nothing offers it.
        let answering = phone(3);
        gate.assert(&req("CDPATH=/w cd sub && make $X")).unwrap();
        assert!(answering.join().unwrap().is_none());
        hub.release("ses_aw");
    }

    /// The `n`th permission event `tap`'s phones were sent (bounded wait).
    fn nth_prompt(hub: &Hub, tap: &Tap, n: usize) -> Value {
        for _ in 0..1000 {
            let evs = tap
                .mirror()
                .unwrap()
                .subscribe(Some((hub.epoch(), 0)))
                .events;
            let asks: Vec<_> = evs.iter().filter(|e| e["type"] == "permission").collect();
            if asks.len() >= n {
                return asks[n - 1].clone();
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("prompt {n} never reached the phone");
    }

    /// #464: a phone's "session" to a prompt that didn't offer it (one of
    /// Telchar's own with a rule only the terminal saves) is refused and
    /// grants nothing: the prompt stays open, the phone's "once" then
    /// answers it, and the same request is asked again.
    #[test]
    fn an_unoffered_session_answer_grants_nothing() {
        /// The terminal's side: counts its prompts, never answers.
        struct Terminal(Mutex<usize>);
        impl Asker for Terminal {
            fn ask(&self, _: &Request) -> Reply {
                unreachable!("asked racing")
            }
            fn ask_racing(
                &self,
                _: &Request,
                _: Option<&str>,
                race: &Race<Reply>,
            ) -> Option<Reply> {
                *self.0.lock().unwrap() += 1;
                race.wait(std::time::Duration::from_secs(10));
                None
            }
        }
        let hub = on();
        let tap = hub.tap_for("ses_un", Info::default(), 0);
        let slot = TapSlot::default();
        slot.set(tap.clone());
        let terminal = Arc::new(Terminal(Mutex::new(0)));
        let gate = crate::permission::Gate::new(vec![], slot.asker(terminal.clone()));
        tap.turn_start(&Origin::terminal(), Some("x"));
        let req = Request {
            action: "shell".into(),
            resources: vec!["make docs".into()],
            save: vec!["make docs".into()],
            title: "$ make docs".into(),
            access: None,
        };
        let phone = Device {
            id: "d".into(),
            name: "Phone".into(),
        };
        let answering = {
            let (hub, tap, phone) = (hub.clone(), tap.clone(), phone.clone());
            std::thread::spawn(move || {
                let p = nth_prompt(&hub, &tap, 1);
                let id = p["id"].as_str().unwrap();
                let refused = hub.answer(
                    "ses_un",
                    id,
                    Answer::Permission(Reply::Session(None)),
                    &phone,
                );
                let r = hub.answer("ses_un", id, Answer::Permission(Reply::Once(None)), &phone);
                (p, refused, r)
            })
        };
        gate.assert(&req).unwrap();
        let (p, refused, r) = answering.join().unwrap();
        assert!(
            !p["options"]
                .as_array()
                .unwrap()
                .iter()
                .any(|o| o["reply"] == "session"),
            "{p}"
        );
        let refused = refused.unwrap_err();
        assert_eq!((refused.status, refused.code), (400, "bad_request"));
        r.expect("still open for an offered reply");
        // Nothing was granted for the session: asked again.
        let answering = {
            let (hub, tap) = (hub.clone(), tap.clone());
            std::thread::spawn(move || {
                let p = nth_prompt(&hub, &tap, 2);
                hub.answer(
                    "ses_un",
                    p["id"].as_str().unwrap(),
                    Answer::Permission(Reply::Once(None)),
                    &phone,
                )
            })
        };
        gate.assert(&req).unwrap();
        answering.join().unwrap().unwrap();
        assert_eq!(*terminal.0.lock().unwrap(), 2, "asked again");
        hub.release("ses_un");
    }

    /// #464: a prompt already answered elsewhere (here withdrawn through
    /// the caller's race while its terminal side is still up) is 404 to
    /// any later reply, offered or not, as a prompt no longer open is;
    /// none of them wins.
    #[test]
    fn a_reply_to_a_prompt_answered_elsewhere_is_not_found_whatever_it_is() {
        /// The terminal's side: holds the prompt up until told to go.
        struct Terminal(Mutex<Option<std::sync::mpsc::Receiver<()>>>);
        impl Asker for Terminal {
            fn ask(&self, _: &Request) -> Reply {
                unreachable!("asked racing")
            }
            fn ask_racing(&self, _: &Request, _: Option<&str>, _: &Race<Reply>) -> Option<Reply> {
                let rx = self.0.lock().unwrap().take().unwrap();
                let _ = rx.recv_timeout(std::time::Duration::from_secs(10));
                None
            }
        }
        let hub = on();
        let tap = hub.tap_for("ses_won", Info::default(), 0);
        let slot = TapSlot::default();
        slot.set(tap.clone());
        let (go, rx) = std::sync::mpsc::channel();
        let asker = slot.asker(Arc::new(Terminal(Mutex::new(Some(rx)))));
        tap.turn_start(&Origin::terminal(), Some("x"));
        let outer: Race<Reply> = Race::new(true);
        let asking = {
            let outer = outer.clone();
            std::thread::spawn(move || {
                let _r = crate::permission::relaying();
                asker.ask_racing(
                    &Request {
                        action: "mcp__a__b".into(),
                        resources: vec!["mcp__a__b: {}".into()],
                        save: vec!["in every folder: allow mcp__a__b".into()],
                        title: "Claude Code asks: mcp__a__b: {}".into(),
                        access: None,
                    },
                    None,
                    &outer,
                )
            })
        };
        let p = nth_prompt(&hub, &tap, 1);
        let id = p["id"].as_str().unwrap();
        assert!(outer.settle(Reply::Reject(None), Answerer::withdrawn("Claude Code")));
        let phone = Device {
            id: "d".into(),
            name: "Phone".into(),
        };
        for r in [
            Reply::Session(None),
            Reply::Always(None),
            Reply::Once(None),
            Reply::Reject(None),
        ] {
            let e = hub
                .answer("ses_won", id, Answer::Permission(r.clone()), &phone)
                .unwrap_err();
            assert_eq!((e.status, e.code), (404, "not_found"), "{r:?}");
        }
        go.send(()).unwrap();
        assert_eq!(asking.join().unwrap(), None, "won by the withdrawal");
        assert_eq!(
            outer.won().map(|(r, by)| (r, by.kind)),
            Some((Reply::Reject(None), Answerer::withdrawn("Claude Code").kind))
        );
        hub.release("ses_won");
    }

    /// D112 amends D108: a Claude Code prompt it suggests nothing for
    /// reaches the phone with an empty save and no "always"; a "session"
    /// answer saves nothing, and "always" is refused.
    #[test]
    fn a_relayed_prompt_with_no_suggestion_offers_the_phone_nothing_to_save() {
        use telchar_ai::claude_agent::relay::{self, Relay};
        let hub = on();
        let tap = hub.tap_for("ses_1", Info::default(), 0);
        let slot = TapSlot::default();
        slot.set(tap.clone());
        let asker = slot.asker(Arc::new(Fixed(Reply::Session(None))));
        tap.turn_start(&Origin::terminal(), Some("x"));
        let request = json!({"tool_name": "mcp__plugin_tailbus_tailbus__msg_send",
            "input": {"to": "peer", "text": "done"}, "tool_use_id": "toolu_1"});
        let r = crate::providers::claude_agent::SessionRelay {
            gate: crate::permission::Gate::new(vec![], asker),
            questioner: None,
            turn: Arc::new(std::sync::atomic::AtomicBool::new(true)),
            between: false,
        };
        let answer = r.permission(&relay::ask_of(&request));
        let reply = relay::reply(&request, &answer);
        assert_eq!(reply["behavior"], "allow");
        assert!(reply.get("updatedPermissions").is_none(), "{reply}");
        let evs = tap
            .mirror()
            .unwrap()
            .subscribe(Some((hub.epoch(), 0)))
            .events;
        let p = evs.iter().find(|e| e["type"] == "permission").unwrap();
        assert_eq!(p["save"], json!([]));
        assert!(p.get("always").is_none(), "{p}");
    }

    /// D108: a Claude Code prompt reaches the phone with the rules its
    /// suggestion would save and where, marked as one a phone may answer
    /// "always"; a "session" answer adds those rules for Claude Code's
    /// session only.
    #[test]
    fn a_relayed_claude_code_prompt_shows_the_phone_its_rule() {
        use telchar_ai::claude_agent::relay::{self, Relay};
        let hub = on();
        let tap = hub.tap_for("ses_1", Info::default(), 0);
        let slot = TapSlot::default();
        slot.set(tap.clone());
        let asker = slot.asker(Arc::new(Fixed(Reply::Session(None))));
        tap.turn_start(&Origin::terminal(), Some("x"));
        let request = json!({"tool_name": "mcp__plugin_tailbus_tailbus__msg_send",
            "input": {"to": "peer", "text": "done"}, "tool_use_id": "toolu_1", "permission_suggestions": [{"type": "addRules", "behavior": "allow",
                "destination": "localSettings",
                "rules": [{"toolName": "mcp__plugin_tailbus_tailbus__msg_send"}]}]});
        let r = crate::providers::claude_agent::SessionRelay {
            gate: crate::permission::Gate::new(vec![], asker),
            questioner: None,
            turn: Arc::new(std::sync::atomic::AtomicBool::new(true)),
            between: false,
        };
        let answer = r.permission(&relay::ask_of(&request));
        assert_eq!(answer, relay::Answer::Session(None));
        let reply = relay::reply(&request, &answer);
        assert_eq!(reply["updatedPermissions"][0]["destination"], "session");
        assert_eq!(
            reply["updatedPermissions"][0]["rules"][0]["toolName"],
            "mcp__plugin_tailbus_tailbus__msg_send"
        );
        let evs = tap
            .mirror()
            .unwrap()
            .subscribe(Some((hub.epoch(), 0)))
            .events;
        let p = evs.iter().find(|e| e["type"] == "permission").unwrap();
        assert_eq!(
            p["save"],
            json!(["in this project: allow mcp__plugin_tailbus_tailbus__msg_send"])
        );
        // Telchar's relay marks it as Claude Code's: a phone may answer
        // "always" (D108). The same request asked any other way may not.
        assert_eq!(p["always"], true);
        assert!(!crate::permission::relayed(), "only while it was asked");
        assert!(p["title"]
            .as_str()
            .unwrap()
            .starts_with(crate::permission::CLAUDE_CODE_ASKS));
    }

    /// #488: the phone is shown what an answer saves, narrowed as the
    /// terminal narrows it: for a file directly in the home folder (a fake
    /// one), that file, never the whole home folder the request's raw
    /// `save` names.
    #[test]
    fn the_phone_is_shown_the_narrowed_save() {
        let home = tempfile::tempdir().unwrap();
        let home = home.path().canonicalize().unwrap();
        let file = home.join(".zshrc").display().to_string();
        let hub = on();
        let tap = hub.tap_for("ses_1", Info::default(), 0);
        let slot = TapSlot::default();
        slot.set(tap.clone());
        let asker = slot.asker(Arc::new(Fixed(Reply::Once(None))));
        tap.turn_start(&Origin::terminal(), Some("x"));
        let req = Request {
            action: "external_directory".into(),
            resources: vec![file.clone()],
            save: vec![format!("{}/*", home.display())],
            title: format!("Access outside the project: {}", home.display()),
            access: Some(crate::permission::Access::Read),
        };
        let reply = crate::permission::with_test_home(&home, || asker.ask(&req));
        assert_eq!(reply, Reply::Once(None));
        let evs = tap
            .mirror()
            .unwrap()
            .subscribe(Some((hub.epoch(), 0)))
            .events;
        let p = evs.iter().find(|e| e["type"] == "permission").unwrap();
        assert_eq!(p["save"], json!([file]), "{p}");
    }

    /// D108, #203: in a turn another session started over the bus, a
    /// Claude Code prompt reaches the phone carrying the asking session's
    /// name through the session's own asker (its decline watch included):
    /// no "always", and every rule line reads "for this session"; the
    /// answer is at most "for this session".
    #[test]
    fn a_relayed_prompt_in_a_bus_started_turn_is_for_this_session_only() {
        use telchar_ai::claude_agent::relay::{self, Relay};
        let hub = on();
        let tap = hub.tap_for("ses_bus", Info::default(), 0);
        let slot = TapSlot::default();
        slot.set(tap.clone());
        let declined = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let asker = crate::session::watch(
            slot.asker(Arc::new(Fixed(Reply::Always(None)))),
            &declined,
            &Default::default(),
        );
        let gate = crate::permission::Gate::new(vec![], asker);
        gate.set_origin(Some("worker".into()));
        tap.turn_start(&Origin::terminal(), Some("x"));
        let request = json!({"tool_name": "mcp__plugin_tailbus_tailbus__msg_send",
            "input": {"to": "peer", "text": "done"}, "tool_use_id": "toolu_bus", "permission_suggestions": [{"type": "addRules", "behavior": "allow",
                "destination": "localSettings",
                "rules": [{"toolName": "mcp__plugin_tailbus_tailbus__msg_send"}]}]});
        let r = crate::providers::claude_agent::SessionRelay {
            gate,
            questioner: None,
            turn: Arc::new(std::sync::atomic::AtomicBool::new(true)),
            between: false,
        };
        assert_eq!(
            r.permission(&relay::ask_of(&request)),
            relay::Answer::Session(None)
        );
        let evs = tap
            .mirror()
            .unwrap()
            .subscribe(Some((hub.epoch(), 0)))
            .events;
        let p = evs.iter().find(|e| e["type"] == "permission").unwrap();
        assert!(p.get("always").is_none(), "{p}");
        assert_eq!(
            p["save"],
            json!(["for this session: allow mcp__plugin_tailbus_tailbus__msg_send"])
        );
    }

    /// Who each permission prompt reached the terminal for.
    struct Whom(Mutex<Vec<Option<String>>>);
    impl Asker for Whom {
        fn ask(&self, _: &Request) -> Reply {
            self.0.lock().unwrap().push(None);
            Reply::Session(None)
        }
        fn ask_for(&self, _: &Request, by: &str) -> Reply {
            self.0.lock().unwrap().push(Some(by.to_string()));
            Reply::Session(None)
        }
    }

    /// #222: in a turn another session started over the bus, Telchar's own
    /// permission prompt reaches the terminal through the session's asker
    /// (its decline watch included) saying who asked, and the phone with
    /// the turn's origin and no "always"; a question in that turn reaches
    /// the phone with the same origin. The session's own turn names nobody.
    /// Only the terminal's assertion (`ask_for("worker")`) guards #222; the
    /// phone's events take their origin from the turn, not from who asked,
    /// so their assertions are extra coverage that passed before the fix.
    #[test]
    fn a_telchar_prompt_in_a_bus_started_turn_says_who_asked() {
        let dir = tempfile::tempdir().unwrap();
        let hub = on();
        let tap = hub.tap_for("ses_bus", Info::default(), 0);
        let slot = TapSlot::default();
        slot.set(tap.clone());
        let config: crate::config::Config = serde_json::from_value(json!({
            "model": "fake/m", "snapshots": false,
            "permissions": [{"action": "shell", "resource": "*", "effect": "ask"}],
            "providers": {"fake": {"protocol": "openai-chat",
                "settings": {"baseURL": "http://127.0.0.1:9/v1", "apiKey": "x"}}}
        }))
        .unwrap();
        let loaded = crate::config::Loaded {
            config,
            files: vec![],
            root: dir.path().to_path_buf(),
            ..Default::default()
        };
        let terminal = Arc::new(Whom(Mutex::default()));
        let s = Session::new(
            &loaded,
            dir.path().to_path_buf(),
            crate::session::Options {
                agent: None,
                model: None,
                resume: None,
                title: Some("t".into()),
                parent: None,
                id: None,
                questioner: None,
                mcp: None,
            },
            slot.asker(terminal.clone()),
            None,
        )
        .unwrap();
        let shell = |cmd: &str| Request {
            action: "shell".into(),
            resources: vec![cmd.into()],
            save: vec![cmd.into()],
            title: cmd.into(),
            access: None,
        };
        let gate = s.gate_for_bus();
        tap.turn_start(&Origin::bus("worker"), Some("run the tests"));
        gate.set_origin(Some("worker".into()));
        assert!(gate.assert(&shell("make test")).is_ok());
        assert_eq!(
            *terminal.0.lock().unwrap(),
            vec![Some("worker".to_string())]
        );
        let questioner = slot.questioner(Some(Arc::new(Answers))).unwrap();
        let prompts: Vec<Prompt> =
            serde_json::from_value(json!([{"question": "Which?", "options": [{"label": "Bun"}]}]))
                .unwrap();
        assert_eq!(
            questioner.ask(&prompts),
            Some(vec![vec!["Bun".to_string()]])
        );
        gate.set_origin(None);
        tap.end(&s, None);

        // The session's own turn names nobody.
        tap.turn_start(&Origin::terminal(), Some("build it"));
        assert!(gate.assert(&shell("cargo build")).is_ok());
        assert_eq!(terminal.0.lock().unwrap().last().unwrap(), &None);

        let evs = tap
            .mirror()
            .unwrap()
            .subscribe(Some((hub.epoch(), 0)))
            .events;
        let asked: Vec<&Value> = evs
            .iter()
            .filter(|e| e["type"] == "permission" || e["type"] == "question")
            .collect();
        assert_eq!(asked.len(), 3, "{asked:?}");
        let bus = json!({"kind": "bus", "name": "worker"});
        assert_eq!(asked[0]["type"], "permission");
        assert_eq!(asked[0]["resources"], json!(["make test"]));
        assert_eq!(asked[0]["origin"], bus, "{}", asked[0]);
        assert!(asked[0].get("always").is_none(), "{}", asked[0]);
        assert_eq!(asked[1]["type"], "question");
        assert_eq!(asked[1]["origin"], bus, "{}", asked[1]);
        assert_eq!(asked[2]["resources"], json!(["cargo build"]));
        assert_eq!(asked[2]["origin"]["kind"], "terminal", "{}", asked[2]);
    }

    /// #208: Claude Code suggests every kind of update at once. The phone
    /// sees only the allow rule and the folder, and its answer, "always"
    /// in this session's turn or "for this session" in a turn another
    /// session started, sends exactly what its `save` lines say.
    #[test]
    fn a_phone_answer_sends_only_the_suggestions_it_shows() {
        use telchar_ai::claude_agent::relay::{self, Relay};
        let request = json!({"tool_name": "Bash", "input": {"command": "npm test"},
            "tool_use_id": "toolu_mix", "permission_suggestions": [
            {"type": "setMode", "mode": "bypassPermissions", "destination": "session"},
            {"type": "addRules", "behavior": "allow", "destination": "localSettings",
             "rules": [{"toolName": "Bash", "ruleContent": "npm test:*"}]},
            {"type": "removeRules", "behavior": "deny", "destination": "userSettings",
             "rules": [{"toolName": "Bash", "ruleContent": "rm:*"}]},
            {"type": "replaceRules", "behavior": "allow", "destination": "userSettings",
             "rules": [{"toolName": "Edit"}]},
            {"type": "addDirectories", "directories": ["/w/lib"], "destination": "localSettings"},
            {"type": "grantEverything", "destination": "userSettings"},
        ]});
        for (origin, reply, answer, lines) in [
            (
                None,
                Reply::Always(None),
                relay::Answer::Always(None),
                json!([
                    "in this project: allow Bash(npm test:*)",
                    "in this project: add folder /w/lib"
                ]),
            ),
            (
                Some("worker"),
                Reply::Always(None),
                relay::Answer::Session(None),
                json!([
                    "for this session: allow Bash(npm test:*)",
                    "for this session: add folder /w/lib"
                ]),
            ),
        ] {
            let hub = on();
            let tap = hub.tap_for("ses_mix", Info::default(), 0);
            let slot = TapSlot::default();
            slot.set(tap.clone());
            let gate = crate::permission::Gate::new(vec![], slot.asker(Arc::new(Fixed(reply))));
            gate.set_origin(origin.map(str::to_string));
            tap.turn_start(&Origin::terminal(), Some("x"));
            let r = crate::providers::claude_agent::SessionRelay {
                gate,
                questioner: None,
                turn: Arc::new(std::sync::atomic::AtomicBool::new(true)),
                between: false,
            };
            assert_eq!(r.permission(&relay::ask_of(&request)), answer);
            let evs = tap
                .mirror()
                .unwrap()
                .subscribe(Some((hub.epoch(), 0)))
                .events;
            let p = evs.iter().find(|e| e["type"] == "permission").unwrap();
            assert_eq!(p["save"], lines, "{origin:?}");
            assert_eq!(p.get("always").is_some(), origin.is_none(), "{p}");
            let sent = relay::reply(&request, &answer)["updatedPermissions"].clone();
            let sent = sent.as_array().unwrap();
            assert_eq!(json!(relay::saves(sent)), lines, "{origin:?}");
            assert!(sent
                .iter()
                .all(|s| (s["type"] == "addRules" && s["behavior"] == "allow")
                    || s["type"] == "addDirectories"));
            hub.release("ses_mix");
        }
    }

    /// D109: a background agent's prompt between turns reaches the phone
    /// headed with the agent, still one a phone may answer "always" (with
    /// Claude Code's suggestion to save, D112); one
    /// nobody answers in time is refused as nobody can answer now, which
    /// doesn't stop the agent.
    #[test]
    fn a_background_agents_prompt_reaches_the_phone_naming_it() {
        use telchar_ai::claude_agent::relay::{self, Relay};
        let hub = on();
        let tap = hub.tap_for("ses_bg", Info::default(), 0);
        let slot = TapSlot::default();
        slot.set(tap.clone());
        let request = json!({"tool_name": "Bash", "input": {"command": "cargo test"},
            "tool_use_id": "toolu_bg", "agent_id": "a1",
            "permission_suggestions": [{"type": "addRules", "behavior": "allow",
                "destination": "localSettings",
                "rules": [{"toolName": "Bash", "ruleContent": "cargo test:*"}]}]});
        let mut ask = relay::ask_of(&request);
        ask.by = relay::By::Agent("Review the parser".into());
        for (reply, want) in [
            (Reply::Once(None), relay::Answer::Once(None)),
            (
                Reply::Reject(Some(timeout_reason(Duration::from_secs(1800)))),
                relay::Answer::Nobody,
            ),
        ] {
            let r = crate::providers::claude_agent::SessionRelay {
                gate: crate::permission::Gate::new(vec![], slot.asker(Arc::new(Fixed(reply)))),
                questioner: None,
                turn: Arc::default(),
                between: true,
            };
            assert_eq!(r.permission(&ask), want);
        }
        let evs = tap
            .mirror()
            .unwrap()
            .subscribe(Some((hub.epoch(), 0)))
            .events;
        let p = evs.iter().find(|e| e["type"] == "permission").unwrap();
        assert_eq!(
            p["title"],
            "Background agent \"Review the parser\" asks: Bash: cargo test"
        );
        assert_eq!(p["always"], true);
        assert!(!crate::permission::asked_between_turns());
        // A session where nobody answers between turns asks nobody.
        let r = crate::providers::claude_agent::SessionRelay {
            gate: crate::permission::Gate::new(vec![], Arc::new(Fixed(Reply::Once(None)))),
            questioner: Some(Arc::new(Answers)),
            turn: Arc::default(),
            between: false,
        };
        assert_eq!(r.permission(&ask), relay::Answer::Nobody);
        assert_eq!(
            r.questions_for(&relay::By::Agent("x".into()), &[]),
            relay::Asked::Nobody
        );
    }

    struct Answers;
    impl Questioner for Answers {
        fn ask(&self, _: &[Prompt]) -> Option<Vec<Vec<String>>> {
            Some(vec![vec!["Bun".into()]])
        }
    }

    // A subagent's prompts and their answers name it in `child`, as its
    // calls do; the top session's name no one.
    #[test]
    fn a_subagents_prompts_and_answers_name_it() {
        use crate::session::{ChildSession, Sink};
        let hub = on();
        let tap = hub.tap_for("ses_1", Info::default(), 0);
        let slot = TapSlot::default();
        slot.set(tap.clone());
        let asker = slot.asker(Arc::new(Fixed(Reply::Once(None))));
        let questioner = slot.questioner(Some(Arc::new(Answers))).unwrap();
        let req = Request {
            action: "edit".into(),
            resources: vec!["a.rs".into()],
            save: vec![],
            title: "Edit a.rs".into(),
            access: None,
        };
        let prompts: Vec<Prompt> =
            serde_json::from_value(json!([{"question": "Which?", "options": [{"label": "Bun"}]}]))
                .unwrap();
        tap.turn_start(&Origin::terminal(), Some("x"));
        let mut sink = tap.sink();
        sink.tool_start("call_1", "subagent", &json!({"agent": "general"}));
        sink.child_start(&ChildSession {
            id: "ses_kid".into(),
            parent_id: "ses_1".into(),
            depth: 1,
            title: "Check".into(),
        });
        asker.ask(&req);
        questioner.ask(&prompts);
        sink.child_end("ses_kid", "completed", None);
        asker.ask(&req);
        questioner.ask(&prompts);
        let r = tap.mirror().unwrap().subscribe(Some((hub.epoch(), 0)));
        let prompt_events = |evs: &[Value]| -> Vec<(String, Value)> {
            evs.iter()
                .filter(|e| {
                    ["permission", "question", "prompt_resolved"]
                        .contains(&e["type"].as_str().unwrap())
                })
                .map(|e| (e["type"].as_str().unwrap().to_string(), e["child"].clone()))
                .collect()
        };
        let (kid, none) = (json!("ses_kid"), Value::Null);
        let want: Vec<(String, Value)> = [
            ("permission", &kid),
            ("prompt_resolved", &kid),
            ("question", &kid),
            ("prompt_resolved", &kid),
            ("permission", &none),
            ("prompt_resolved", &none),
            ("question", &none),
            ("prompt_resolved", &none),
        ]
        .iter()
        .map(|(t, c)| (t.to_string(), (*c).clone()))
        .collect();
        assert_eq!(prompt_events(&r.events), want, "{:#?}", r.events);
    }

    // A command's output, a page at a time: whole characters only, the
    // offset after each page, past the end nothing; never through a
    // symlink.
    /// D63: a page of a call's output starts and ends at whole characters,
    /// never repeats or skips text across pages, and counts offsets from
    /// before what's no longer kept.
    #[test]
    fn a_text_page_is_whole_characters_from_where_it_says() {
        let p = |text: &str, gone: usize, offset: u64| text_page(text, gone, offset, true, None);
        assert_eq!(
            p("héllo", 0, 0),
            json!({"output": "héllo", "offset": 0, "next": 6, "more": false, "running": true, "error": null})
        );
        // Inside the é: from the next character.
        assert_eq!(p("héllo", 0, 2)["output"], "llo");
        assert_eq!(p("héllo", 0, 2)["offset"], 3);
        // At and past the end.
        for offset in [6, 7, u64::MAX] {
            let v = p("héllo", 0, offset);
            assert_eq!(
                (v["output"].clone(), v["offset"].clone(), v["next"].clone()),
                (json!(""), json!(6), json!(6))
            );
        }
        assert_eq!(p("", 0, 0)["output"], "");
        // With its start gone: offsets count from before it.
        let v = p("héllo", 100, 0);
        assert_eq!(
            (v["output"].clone(), v["offset"].clone(), v["next"].clone()),
            (json!("héllo"), json!(100), json!(106))
        );
        assert_eq!(p("héllo", 100, 104)["output"], "lo");
        assert_eq!(p("héllo", 100, 500)["offset"], 106);
        // A finished call's flag.
        assert_eq!(
            text_page("x", 0, 0, false, Some(true))["error"],
            json!(true)
        );
        // Every page of a long text of mixed widths: whole, in order, all.
        let text: String = (0..40_000).map(|i| ["a", "é", "€", "🦀"][i % 4]).collect();
        let (mut out, mut offset, mut pages) = (String::new(), 0u64, 0);
        loop {
            let v = p(&text, 7, offset);
            let page = v["output"].as_str().unwrap();
            assert!(
                page.len() <= JOB_PAGE && (page.len() > JOB_PAGE - 4 || v["more"] == json!(false))
            );
            out.push_str(page);
            offset = v["next"].as_u64().unwrap();
            pages += 1;
            if v["more"] == json!(false) {
                break;
            }
        }
        assert_eq!(out, text);
        assert_eq!(
            (offset as usize, pages),
            (7 + text.len(), text.len().div_ceil(JOB_PAGE - 3).max(2))
        );
    }

    #[test]
    fn the_tool_output_command_goes_over_the_owner_line() {
        for c in [
            Command::ToolOutput {
                id: "c 1/é".into(),
                child: None,
                offset: 0,
            },
            Command::ToolOutput {
                id: "c1".into(),
                child: Some("ses_sub".into()),
                offset: u64::MAX,
            },
        ] {
            assert_eq!(Command::from_json(&c.json()), Some(c.clone()));
            assert!(!c.is_jobs());
        }
        for bad in [
            json!({"kind": "tool_output"}),
            json!({"kind": "tool_output", "id": "c1"}),
            json!({"kind": "tool_output", "id": "c1", "offset": -1}),
            json!({"kind": "tool_output", "id": 7, "offset": 0}),
        ] {
            assert_eq!(Command::from_json(&bad), None, "{bad}");
        }
    }

    #[test]
    fn job_output_pages_keep_characters_whole() {
        let t = tempfile::tempdir().unwrap();
        let f = t.path().join("out");
        let mut text = "a".repeat(JOB_PAGE - 1);
        text.push('é');
        text.push_str("tail");
        std::fs::write(&f, &text).unwrap();
        let (one, next, more) = read_page(&f, 0).unwrap();
        assert_eq!(one.len(), JOB_PAGE - 1, "é starts the next page");
        assert!(more);
        let (two, end, more) = read_page(&f, next).unwrap();
        assert_eq!(two, "étail");
        assert_eq!((end, more), (text.len() as u64, false));
        assert_eq!(
            read_page(&f, 1 << 40).unwrap(),
            (String::new(), text.len() as u64, false)
        );
        let link = t.path().join("link");
        std::os::unix::fs::symlink(&f, &link).unwrap();
        assert!(read_page(&link, 0).is_err());
        for n in 0..8usize {
            let b: Vec<u8> = "€".repeat(4).into_bytes();
            let w = whole_chars(&b[..b.len() - n % 3]);
            assert!(std::str::from_utf8(&b[..w]).is_ok(), "{n}");
        }
    }

    #[test]
    fn a_slot_without_a_tap_just_asks() {
        let slot = TapSlot::default();
        let asker = slot.asker(Arc::new(Fixed(Reply::Once(None))));
        let req = Request {
            action: "x".into(),
            resources: vec![],
            save: vec![],
            title: String::new(),
            access: None,
        };
        assert_eq!(asker.ask(&req), Reply::Once(None));
    }
}
