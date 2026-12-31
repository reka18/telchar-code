//! A headless agent's asks over the local bus (D101): a permission request
//! or a question goes to the session whose request the agent is serving,
//! whose user answers it with their usual permission prompt or question
//! carousel (on a phone too, for a background session).
//!
//! - The agent sends an `ask` ([`Kind::Ask`]) with `reply_to` the request.
//!   The broker sends it to the request's sender, and refuses one about a
//!   request this member wasn't sent or already answered.
//! - The sender answers once with an `answer` ([`Kind::Answer`],
//!   `reply_to` the ask). The agent may instead withdraw the ask, with an
//!   `answer` of its own carrying `withdrawn`, when it stops waiting.
//! - The agent waits until the answer comes, the sender cancels (a
//!   question dismissed, or the whole request called off with a `cancel`),
//!   the sender leaves the bus, the agent shuts down, or [`ask_timeout`]
//!   passes. Anything but an answer refuses, and the model is told why.
//! - A permission allowed "for this session" (or "always") is the
//!   sender's grant: it covers that sender's later requests only, never
//!   another session's ([`Asks`] keeps them by the sender's session).
//!
//! Bodies are JSON: [`AskBody`] and [`AnswerBody`].

use super::{Bus, Kind, Message, SessionKind};
use crate::permission::{Access, Asker, Reply, Request};
use crate::question::{Answers, Prompt, Questioner};
use crate::race::{Answerer, Race};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// How often a waiting ask checks that the sender is still on the bus.
const POLL: Duration = Duration::from_secs(1);
/// Checks in a row the sender must be missing from to count as gone (a
/// reconnect takes a moment).
const GONE_AFTER: u32 = 2;
/// How long "wait for ever" waits.
const FOREVER: Duration = Duration::from_secs(365 * 24 * 60 * 60);

/// What an ask asks.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum AskBody {
    /// A permission request, as the agent's gate would show it.
    Permission {
        action: String,
        #[serde(default)]
        resources: Vec<String>,
        title: String,
        /// `read` or `write`, for a request about paths outside the
        /// agent's project.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        access: Option<String>,
        /// What allowing it for the session allows, one line each, for
        /// the sender's prompt to show (D108). Nothing is saved by the
        /// sender: the answer is at most "for this session", kept by the
        /// agent.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        save: Vec<String>,
        /// Claude Code asks it, relayed by the agent's Telchar (D96): the
        /// sender's dialog shows its rules for this session (D108).
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        claude: bool,
    },
    /// Questions, as the `question` tool asks them.
    Question { prompts: Vec<Prompt> },
}

impl AskBody {
    /// The ask for `req`, within the bus's limit: a title too long for it
    /// (a plan to approve, D112) is cut to fit, and says so.
    pub fn permission(req: &Request) -> AskBody {
        let mut body = AskBody::Permission {
            action: req.action.clone(),
            resources: req.resources.clone(),
            title: req.title.clone(),
            access: req.access.map(|a| a.as_str().to_string()),
            save: session_saves(req),
            claude: crate::permission::relayed(),
        };
        let size = |b: &AskBody| serde_json::to_string(b).map_or(0, |t| t.len());
        // Room for the request around it.
        let max = crate::bus::protocol::MAX_BODY - 1024;
        for _ in 0..8 {
            let over = size(&body).saturating_sub(max);
            if over == 0 {
                break;
            }
            if let AskBody::Permission { title, .. } = &mut body {
                let keep = title.len().saturating_sub(over + TITLE_CUT.len() + 64);
                let kept = crate::permission::capped(title, keep).to_string();
                *title = format!("{kept}{TITLE_CUT}");
            }
        }
        body
    }
}

/// What allowing `req` for the session allows, for the sender's prompt:
/// the rules "always" would save, or, when it saves none, the request
/// itself when the agent's grant covers it as written (#450,
/// [`crate::relayed::grants::offers_itself`]), else nothing (so the
/// prompt offers no "for this session"). Within what a shown ask keeps
/// ([`SHOWN_SAVES`] lines of [`SHOWN_SAVE_CHARS`]), so a long command
/// can't push the ask over the bus's limit.
fn session_saves(req: &Request) -> Vec<String> {
    let mut saves = crate::permission::always_saves(req);
    if crate::relayed::grants::offers_itself(req) {
        saves = req.resources.clone();
    }
    saves
        .into_iter()
        .take(SHOWN_SAVES)
        .map(shown_save)
        .collect()
}

/// A `save` line as a shown ask keeps it: cut to [`SHOWN_SAVE_CHARS`].
fn shown_save(l: String) -> String {
    match l.char_indices().nth(SHOWN_SAVE_CHARS) {
        Some((at, _)) => format!("{}…", &l[..at]),
        None => l,
    }
}

/// What ends a title cut to fit the bus.
const TITLE_CUT: &str = "\n\n[cut to fit the bus: the rest is in the asking session]";

/// The most `save` lines a shown ask keeps, and the longest line.
const SHOWN_SAVES: usize = 16;
const SHOWN_SAVE_CHARS: usize = 500;

/// An answer to an ask: one of its fields is set.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct AnswerBody {
    /// A permission's: `once`, `session` or `reject`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply: Option<String>,
    /// What the user said with a `reject`, for the model, or with a
    /// `once` or `session` (a comment on the approval, D112).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// A question's: one list of answers per prompt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answers: Option<Vec<Vec<String>>>,
    /// The sender's user cancelled it (dismissed the questions), or the
    /// sender couldn't show it: why.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cancelled: Option<String>,
    /// From the agent: it stopped waiting, and why.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub withdrawn: Option<String>,
    /// From the agent, after the session's answer: that answer wasn't
    /// used, and why (Claude Code withdrew the prompt the ask relays
    /// before the answer reached it, #245). The one message an ask may
    /// get after its answer; an older broker refuses it, and an older
    /// session ignores it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revoked: Option<String>,
}

impl AnswerBody {
    /// The answer for a permission prompt's `reply`. "Always" is for the
    /// session: an answer from another session is never saved as a rule.
    /// A comment given with an approval (D112) goes as its `message`.
    pub fn of_reply(reply: &Reply) -> AnswerBody {
        let said = reply.comment().map(str::to_string);
        match reply {
            Reply::Once(_) => AnswerBody {
                reply: Some("once".into()),
                message: said,
                ..Default::default()
            },
            Reply::Always(_) | Reply::Session(_) => AnswerBody {
                reply: Some("session".into()),
                message: said,
                ..Default::default()
            },
            Reply::Reject(m) => AnswerBody {
                reply: Some("reject".into()),
                message: m.clone().filter(|m| !m.trim().is_empty()),
                ..Default::default()
            },
        }
    }

    /// What the person said with an approval (D112): the `message` of a
    /// once or session answer, when it says anything.
    fn comment(&self) -> Option<String> {
        self.message
            .as_deref()
            .map(str::trim)
            .filter(|m| !m.is_empty())
            .map(str::to_string)
    }

    pub fn cancelled(why: &str) -> AnswerBody {
        AnswerBody {
            cancelled: Some(why.to_string()),
            ..Default::default()
        }
    }

    /// What the agent's gate gets for this answer from `name`.
    pub fn to_reply(&self, name: &str) -> Reply {
        if let Some(why) = &self.cancelled {
            return Reply::Reject(Some(format!(
                "{name} cancelled this request for permission ({why}), so it's refused. {CARRY_ON}"
            )));
        }
        // An approval's comment is the other user's: said as theirs.
        let said = self
            .comment()
            .map(|c| crate::permission::peer_comment(name, &c));
        match self.reply.as_deref() {
            Some("once") => Reply::Once(said),
            Some("session") | Some("always") => Reply::Session(said),
            Some("reject") => Reply::Reject(Some(match &self.message {
                Some(m) => format!(
                    "{name}'s user declined this: {}",
                    crate::permission::capped(m, crate::permission::MAX_COMMENT)
                ),
                None => format!("{name}'s user declined this. {CARRY_ON}"),
            })),
            _ => Reply::Reject(Some(format!(
                "{name} sent an answer Telchar couldn't read, so it's refused. {CARRY_ON}"
            ))),
        }
    }
}

const CARRY_ON: &str = "Carry on without it, or say in your answer what couldn't be done and why.";

/// How long an ask waits for its answer: `remote.prompt_timeout` in the
/// agent's global config (30 minutes unless set; `None`, for ever, with
/// `0`), as a prompt a phone may answer waits.
pub fn ask_timeout() -> Option<Duration> {
    crate::remote::settings::load_from(&crate::paths::config_dir())
        .map(|s| s.prompt_timeout)
        .unwrap_or(Some(crate::remote::settings::PROMPT_TIMEOUT))
}

/// The request a turn serves: whom its asks go to.
#[derive(Debug, Clone)]
struct Turn {
    request: String,
    session: String,
    name: String,
}

/// Requests their senders called off: shared with every transport, keyed
/// by it ([`crate::relayed::Cancels`]).
pub use crate::relayed::Cancels;

/// Whether a secret's guard covers a request: the agent's gate answers.
pub use crate::relayed::grants::Guarded;

/// The agent's side: its gate's [`Asker`] and its [`Questioner`], asking
/// the sender of the request being served. Needs a Tokio runtime.
pub struct Asks {
    bus: Mutex<Option<Bus>>,
    turn: Mutex<Option<Turn>>,
    timeout: Option<Duration>,
    /// The agent's shutdown signal, and what the request a waiting ask
    /// belongs to is answered with then.
    stop: Mutex<Option<(tokio::sync::watch::Receiver<bool>, String)>>,
    handle: tokio::runtime::Handle,
    /// What an ask gets in a turn no request started.
    nobody: String,
    cancels: Arc<Cancels>,
    /// Approvals "for this session", by the session that gave them: one
    /// set for the agent, shared by every request's asks ([`Asks::child`]).
    /// An answer taken back (#238, #245) grants nothing, as a withdrawn
    /// answer on the local route saves nothing.
    grants: Arc<crate::relayed::Grants>,
    guarded: Mutex<Option<Guarded>>,
}

impl Asks {
    /// Asks that wait up to `timeout` (`None`: until answered, cancelled
    /// or the sender leaves). `nobody` is what one gets in a turn no
    /// request started. Call inside a Tokio runtime.
    pub fn new(timeout: Option<Duration>, nobody: &str) -> Arc<Asks> {
        Arc::new(Asks {
            bus: Mutex::new(None),
            turn: Mutex::new(None),
            timeout,
            stop: Mutex::new(None),
            handle: tokio::runtime::Handle::current(),
            nobody: nobody.to_string(),
            cancels: Arc::default(),
            grants: crate::relayed::Grants::new(),
            guarded: Mutex::new(None),
        })
    }

    /// Asks for one request running beside others (D110, stage 3): the
    /// same bus, shutdown, wait and called-off requests, and the same
    /// grants by sender, but a turn of its own, so each request's asks go
    /// to its own sender, and its own session's guard. Make it after
    /// [`Asks::set_bus`] and [`Asks::set_stop`].
    pub fn child(&self) -> Arc<Asks> {
        Arc::new(Asks {
            bus: Mutex::new(self.bus.lock().unwrap().clone()),
            turn: Mutex::new(None),
            timeout: self.timeout,
            stop: Mutex::new(self.stop.lock().unwrap().clone()),
            handle: self.handle.clone(),
            nobody: self.nobody.clone(),
            cancels: self.cancels.clone(),
            grants: self.grants.clone(),
            guarded: Mutex::new(None),
        })
    }

    /// The request whose sender this one's asks go to, if a turn serves
    /// one.
    pub fn serving(&self) -> Option<String> {
        self.turn
            .lock()
            .unwrap()
            .as_ref()
            .map(|t| t.request.clone())
    }

    /// The requests called off: a `cancel` the agent gets goes here, and
    /// an ask waiting for that request's sender stops (withdrawn).
    pub fn cancels(&self) -> Arc<Cancels> {
        self.cancels.clone()
    }

    /// What says a secret's guard covers a request (the agent's gate's
    /// secret guards): such a request is asked each time, its approval
    /// allowed once only. Until it is set, every request is asked (#454).
    pub fn set_guarded(&self, g: Guarded) {
        *self.guarded.lock().unwrap() = Some(g);
    }

    /// Whether `session` granted `req` for the session already, and no
    /// secret's guard covers it.
    fn granted(&self, session: &str, req: &Request) -> bool {
        let guarded = self.guarded.lock().unwrap();
        let guard = crate::relayed::grants::or_closed(&guarded);
        self.grants.covers(session, req, &guard)
    }

    /// Keep `session`'s grant of `req` for its later requests, given by
    /// the answer that settled `race`: if that answer is taken back, so
    /// is the grant. Nothing is kept when a secret's guard covers it.
    fn grant(&self, session: &str, req: &Request, race: Option<&Race<Reply>>) {
        let guarded = self.guarded.lock().unwrap();
        self.grants.grant(
            session,
            req,
            race,
            &crate::relayed::grants::or_closed(&guarded),
        );
    }

    pub fn set_bus(&self, b: Bus) {
        *self.bus.lock().unwrap() = Some(b);
    }

    /// Stop waiting once `rx` turns true, the agent shutting down: the
    /// ask's request is answered with `answer` first, then the ask is
    /// withdrawn. Answered here, before the turn can go on without the
    /// permission and end with an answer of its own, the sender always
    /// hears the request was cut short by the shutdown.
    pub fn set_stop(&self, rx: tokio::sync::watch::Receiver<bool>, answer: &str) {
        *self.stop.lock().unwrap() = Some((rx, answer.to_string()));
    }

    /// The turn that follows serves `m`: asks go to its sender when it's a
    /// request from a foreground session, and are refused otherwise.
    pub fn begin(&self, m: &Message) {
        let foreground = matches!(
            m.from_kind,
            Some(SessionKind::Interactive | SessionKind::Background)
        );
        *self.turn.lock().unwrap() = (m.kind == Kind::Request && foreground).then(|| Turn {
            request: m.id.clone(),
            session: m.from.clone(),
            name: m.from_name.clone(),
        });
    }

    /// The turn ended.
    pub fn end(&self) {
        *self.turn.lock().unwrap() = None;
    }

    /// Ask the sender, and wait for its answer; why not, when there's
    /// none. Called on a blocking section of the session task. With
    /// `gone`, the ask is withdrawn once it says why (the prompt was
    /// settled elsewhere: Claude Code withdrew it, #203): `Ok(None)` then,
    /// and the sender's prompt closes.
    fn exchange(&self, body: AskBody, gone: Option<Gone>) -> Result<Option<Exchanged>, String> {
        let turn = self.turn.lock().unwrap().clone();
        let bus = self.bus.lock().unwrap().clone();
        let (Some(turn), Some(bus)) = (turn, bus) else {
            return Err(self.nobody.clone());
        };
        let stop = self.stop.lock().unwrap().clone();
        let timeout = self.timeout;
        let (tx, rx) = std::sync::mpsc::channel();
        let name = turn.name.clone();
        let cancels = self.cancels.clone();
        self.handle.spawn(async move {
            let _ = tx.send(converse(&bus, &turn, &body, timeout, stop, &cancels, gone).await);
        });
        rx.recv()
            .unwrap_or_else(|_| Err(format!("Asking {name} stopped. {CARRY_ON}")))
            .map(|a| {
                a.map(|(answer, ask)| Exchanged {
                    answer,
                    name,
                    ask,
                    bus: self.bus.lock().unwrap().clone(),
                    handle: self.handle.clone(),
                })
            })
    }
}

/// An answer the sender gave to an ask: what it said, who it is, and the
/// ask, to take the answer back by if it isn't used.
pub(super) struct Exchanged {
    pub(super) answer: AnswerBody,
    pub(super) name: String,
    pub(super) ask: String,
    pub(super) bus: Option<Bus>,
    pub(super) handle: tokio::runtime::Handle,
}

impl Exchanged {
    /// Settle `race` with `value`, this answer, as the gate's own: one a
    /// withdrawal beat isn't used, and the sender is told so now (`None`);
    /// one taken back after it won (Claude Code withdrew the prompt
    /// before the answer reached it, #238, or it never could, #245) is
    /// told when that happens. Its prompt there says so (#245).
    pub(super) fn claim<T: Clone>(&self, race: &Race<T>, value: T) -> Option<T> {
        if !race.settle(value.clone(), Answerer::terminal()) {
            if let Some((_, by)) = race.won() {
                self.revoke(&gone_why(&by));
            }
            return None;
        }
        let (bus, ask, handle) = (self.bus.clone(), self.ask.clone(), self.handle.clone());
        race.on_revoked(move |by| {
            if let Some(bus) = bus {
                let why = gone_why(by);
                // Not awaited: one the agent's shutdown cuts off is lost,
                // and the sender's prompt just says nothing more.
                handle.spawn(async move { revoke(&bus, &ask, &why).await });
            }
        });
        Some(value)
    }

    /// Tell the sender this answer wasn't used, and why.
    fn revoke(&self, why: &str) {
        if let Some(bus) = self.bus.clone() {
            let (ask, why) = (self.ask.clone(), why.to_string());
            // Not awaited, as above: lost if the agent shuts down first.
            self.handle
                .spawn(async move { revoke(&bus, &ask, &why).await });
        }
    }
}

/// Says why an ask is no longer needed, once it isn't: its prompt was
/// settled elsewhere.
type Gone = Box<dyn Fn() -> Option<String> + Send + Sync>;

/// How often an ask checks [`Gone`].
const GONE_POLL: Duration = Duration::from_millis(50);

/// Why a prompt settled by `by` withdraws the ask for it (or takes its
/// answer back).
fn gone_why(by: &Answerer) -> String {
    if by.is_withdrawn() {
        format!("{} withdrew it", by.name)
    } else if by.is_lost() {
        format!("{}{LOST_WHY}", by.name)
    } else {
        "it was answered elsewhere".to_string()
    }
}

/// How the reason of an answer taken back because it never reached
/// Claude Code ends (#245): the sender's prompt says it was lost.
const LOST_WHY: &str = " stopped before the answer reached it";

/// A [`Gone`] for `race`: once anyone settled it.
fn gone_for<T: Clone + Send + 'static>(race: &Race<T>) -> Gone {
    let race = race.clone();
    Box::new(move || race.won().map(|(_, by)| gone_why(&by)))
}

/// Send the ask and wait for its answer, with the ask's id; `Ok(None)`
/// when `gone` withdrew it first.
async fn converse(
    bus: &Bus,
    turn: &Turn,
    body: &AskBody,
    timeout: Option<Duration>,
    stop: Option<(tokio::sync::watch::Receiver<bool>, String)>,
    cancels: &Cancels,
    gone: Option<Gone>,
) -> Result<Option<(AnswerBody, String)>, String> {
    let name = &turn.name;
    let (mut stop, stop_answer) = match stop {
        Some((rx, a)) => (Some(rx), a),
        None => (None, String::new()),
    };
    let shutting_down =
        format!("The agent is shutting down, so this is refused before {name} answered.");
    if stop.as_ref().is_some_and(|rx| *rx.borrow()) {
        answer_request(bus, turn, &stop_answer).await;
        return Err(shutting_down);
    }
    let called_off = || format!("{name} called off its request, so this is refused.");
    if cancels.is_cancelled(&super::Transport, &turn.request) {
        return Err(called_off());
    }
    let gone_now = || gone.as_ref().and_then(|g| g());
    if gone_now().is_some() {
        return Ok(None);
    }
    let text = serde_json::to_string(body).map_err(|e| e.to_string())?;
    let sent = bus
        .send("", Kind::Ask, &text, Some(&turn.request), 0)
        .await
        .map_err(|e| format!("Couldn't ask {name}: {e}. {CARRY_ON}"))?;
    let Some(id) = sent
        .first()
        .and_then(|v| v["id"].as_str())
        .map(str::to_string)
    else {
        return Err(format!(
            "Couldn't ask {name}: the bus took no ask. {CARRY_ON}"
        ));
    };
    // One wait for the whole time, so the answer can't slip past it.
    let wait = bus.wait(timeout.unwrap_or(FOREVER), Some(&id));
    tokio::pin!(wait);
    let stopping = async {
        match stop.as_mut() {
            Some(rx) => {
                let _ = rx.wait_for(|s| *s).await;
            }
            None => std::future::pending::<()>().await,
        }
    };
    tokio::pin!(stopping);
    let mut tick = tokio::time::interval(POLL);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    tick.tick().await;
    let mut settled = tokio::time::interval(GONE_POLL);
    settled.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let watching = gone.is_some();
    let mut missing = 0;
    loop {
        tokio::select! {
            m = &mut wait => {
                return match m {
                    Some(m) => serde_json::from_str::<AnswerBody>(&m.body).map(|a| Some((a, id.clone()))).map_err(|_| {
                        format!("{name} sent an answer Telchar couldn't read, so it's refused. {CARRY_ON}")
                    }),
                    None => {
                        let t = crate::remote::tap::human_duration(timeout.unwrap_or(FOREVER));
                        withdraw(bus, &id, &format!("{NOBODY_ANSWERED}{t}")).await;
                        Err(format!(
                            "Nobody in {name} answered within {t}, so it's refused. {CARRY_ON}"
                        ))
                    }
                };
            }
            _ = cancels.wait(&super::Transport, &turn.request) => {
                withdraw(bus, &id, "the request was called off").await;
                return Err(called_off());
            }
            _ = settled.tick(), if watching => {
                if let Some(why) = gone_now() {
                    // Answered meanwhile: the broker refuses the
                    // withdrawal, so the answer is taken back instead,
                    // and the sender's prompt says so (#245).
                    take_back(bus, &id, &why).await;
                    return Ok(None);
                }
            }
            _ = &mut stopping => {
                answer_request(bus, turn, &stop_answer).await;
                withdraw(bus, &id, "the agent is shutting down").await;
                return Err(shutting_down);
            }
            _ = tick.tick() => {
                match bus.peers().await {
                    Ok(peers) if !peers.iter().any(|p| p.session == turn.session) => {
                        missing += 1;
                        if missing >= GONE_AFTER {
                            withdraw(bus, &id, "the session that sent the request left the bus").await;
                            return Err(format!(
                                "{name}, which sent the request, left the bus before answering, so it's refused. {CARRY_ON}"
                            ));
                        }
                    }
                    Ok(_) => missing = 0,
                    Err(_) => {}
                }
            }
        }
    }
}

/// Answer the request `turn` serves with `text` (the broker takes it, or
/// refuses it when it's answered already), before this returns.
async fn answer_request(bus: &Bus, turn: &Turn, text: &str) {
    if text.is_empty() {
        return;
    }
    let _ = bus
        .send("", Kind::Response, text, Some(&turn.request), 0)
        .await;
}

/// How the reason of an ask withdrawn for want of an answer in time
/// starts: the sender's prompt says nobody answered in time.
const NOBODY_ANSWERED: &str = "nobody answered within ";

/// Tell the session asked that ask `id` is no longer waited on; false
/// when the broker refused it (answered already).
async fn withdraw(bus: &Bus, id: &str, why: &str) -> bool {
    let body = AnswerBody {
        withdrawn: Some(why.to_string()),
        ..Default::default()
    };
    let text = serde_json::to_string(&body).unwrap_or_default();
    bus.send("", Kind::Answer, &text, Some(id), 0).await.is_ok()
}

/// Withdraw ask `id`, or, when the broker refuses that because the
/// session asked has answered meanwhile, take that answer back, so its
/// prompt says so (#245).
pub(super) async fn take_back(bus: &Bus, id: &str, why: &str) {
    if !withdraw(bus, id, why).await {
        revoke(bus, id, why).await;
    }
}

/// Tell the session asked that its answer to ask `id` wasn't used, and
/// why (#245). The broker takes it once, after that session's answer.
async fn revoke(bus: &Bus, id: &str, why: &str) {
    let body = AnswerBody {
        revoked: Some(why.to_string()),
        ..Default::default()
    };
    let text = serde_json::to_string(&body).unwrap_or_default();
    let _ = bus.send("", Kind::Answer, &text, Some(id), 0).await;
}

impl Asks {
    /// Ask the sender about `req`, until `gone` withdraws it (`None`).
    /// With `race`, the sender's answer settles it ([`Exchanged::claim`]).
    fn permission(
        &self,
        req: &Request,
        gone: Option<Gone>,
        race: Option<&Race<Reply>>,
    ) -> Option<Reply> {
        let sender = self
            .turn
            .lock()
            .unwrap()
            .as_ref()
            .map(|t| t.session.clone());
        // This sender allowed it for the session before: no need to ask.
        if let Some(s) = &sender {
            if self.granted(s, req) {
                return Some(Reply::Once(None));
            }
        }
        Some(match self.exchange(AskBody::permission(req), gone) {
            Ok(Some(x)) => {
                let reply = x.answer.to_reply(&x.name);
                let reply = match race {
                    Some(r) => x.claim(r, reply)?,
                    None => reply,
                };
                match reply {
                    // Kept here, for this sender, not in the agent's session.
                    Reply::Session(c) | Reply::Always(c) => {
                        if let Some(s) = &sender {
                            self.grant(s, req, race);
                        }
                        Reply::Once(c)
                    }
                    r => r,
                }
            }
            Ok(None) => return None,
            Err(why) => Reply::Reject(Some(why)),
        })
    }

    /// Ask the sender `prompts`, until `gone` withdraws them (`None`).
    /// With `race`, the sender's answer settles it ([`Exchanged::claim`]).
    fn questions(
        &self,
        prompts: &[Prompt],
        gone: Option<Gone>,
        race: Option<&Race<Answers>>,
    ) -> Option<Answers> {
        let body = AskBody::Question {
            prompts: prompts.to_vec(),
        };
        match self.exchange(body, gone) {
            Ok(Some(x)) => match race {
                Some(r) => x.claim(r, x.answer.answers.clone()),
                None => Some(x.answer.answers),
            },
            Ok(None) => None,
            Err(_) => Some(None),
        }
    }
}

impl Asker for Asks {
    fn ask(&self, req: &Request) -> Reply {
        self.permission(req, None, None)
            .unwrap_or(Reply::Reject(None))
    }

    /// A prompt settled elsewhere first (Claude Code withdrew it, #203)
    /// withdraws the ask, closing the sender's prompt; one settled after
    /// the sender answered takes the answer back, which its prompt says
    /// (#245).
    fn ask_racing(&self, req: &Request, _by: Option<&str>, race: &Race<Reply>) -> Option<Reply> {
        self.permission(req, Some(gone_for(race)), Some(race))
    }
}

impl Questioner for Asks {
    fn ask(&self, prompts: &[Prompt]) -> Option<Vec<Vec<String>>> {
        self.questions(prompts, None, None).flatten()
    }

    fn ask_racing(&self, prompts: &[Prompt], race: &Race<Answers>) -> Option<Answers> {
        self.questions(prompts, Some(gone_for(race)), Some(race))
    }
}

/// The local bus's asks beside another transport's (D126): this route
/// serves a turn for a local bus request.
impl crate::relayed::asks::Route for Asks {
    fn serving(&self) -> bool {
        self.turn.lock().unwrap().is_some()
    }
}

/// Answer ask `m` with "cancelled", for a session that can't show it.
pub async fn decline(bus: &Bus, m: &Message, why: &str) {
    let text = serde_json::to_string(&AnswerBody::cancelled(why)).unwrap_or_default();
    let _ = bus.send("", Kind::Answer, &text, Some(&m.id), 0).await;
    let _ = bus.ack(&m.id).await;
}

/// A prompt open for an ask, closed when it's withdrawn.
#[derive(Clone)]
enum Open {
    Permission(Race<Reply>),
    Question(Race<Answers>),
}

/// One ask counted in [`Asked::open`] while it lives (#512).
struct Live(Arc<Asked>);

impl Live {
    fn new(a: Arc<Asked>) -> Live {
        a.live.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Live(a)
    }
}

impl Drop for Live {
    fn drop(&mut self) {
        self.0
            .live
            .fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    }
}

/// The asked session's side: shows asks it gets with its own asker and
/// questioner (and so on a phone with control of it), and sends the
/// answers back.
#[derive(Default)]
pub struct Asked {
    open: Mutex<HashMap<String, Open>>,
    /// Asks from the moment they're taken to show until their answer has
    /// gone: a UI doesn't move its member off the session asked meanwhile
    /// (#512).
    live: std::sync::atomic::AtomicUsize,
    /// Asks answered here lately, newest last, so the agent can still
    /// take an answer back ([`Asked::revoke`], #245).
    given: Mutex<std::collections::VecDeque<(String, Open)>>,
}

/// How many answered asks [`Asked`] keeps for [`Asked::revoke`]: an answer
/// is taken back within moments of reaching the agent, if at all.
const GIVEN: usize = 32;

/// What ask `m` asks, as the asked session's user is shown it: the
/// request, titled with who asks, or the questions with who asks in the
/// first one's header.
pub fn shown(m: &Message) -> Option<AskBody> {
    shown_for(m, None)
}

/// [`shown`], saying which work the request is: `about`, such as a tab's
/// name, when it isn't the one in front of the person (#512).
pub fn shown_for(m: &Message, about: Option<&str>) -> Option<AskBody> {
    let body: AskBody = serde_json::from_str(&m.body).ok()?;
    let request = match about {
        Some(a) => format!("the request of {a}"),
        None => "your request".to_string(),
    };
    Some(match body {
        AskBody::Permission {
            action,
            resources,
            title,
            access,
            save,
            claude,
        } => AskBody::Permission {
            claude,
            save: save.into_iter().take(SHOWN_SAVES).map(shown_save).collect(),
            title: format!(
                "{} (asked by {}, working on {request})",
                if title.is_empty() { &action } else { &title },
                m.from_name
            ),
            action,
            resources,
            access,
        },
        AskBody::Question { mut prompts } => {
            if prompts.is_empty() {
                return None;
            }
            for p in prompts.iter_mut() {
                p.question = match about {
                    Some(a) => format!(
                        "{} (asked by {}, working on the request of {a})",
                        p.question, m.from_name
                    ),
                    None => format!("{} (asked by {})", p.question, m.from_name),
                };
            }
            AskBody::Question { prompts }
        }
    })
}

/// Who an ask from `m` is shown as asking: its sender, said to be a
/// headless agent when it is.
pub fn asker_name(m: &Message) -> String {
    match m.from_kind {
        Some(SessionKind::Headless) => format!("{} (headless agent)", m.from_name),
        _ => m.from_name.clone(),
    }
}

impl Asked {
    pub fn new() -> Arc<Asked> {
        Arc::new(Asked::default())
    }

    /// Show ask `m` with `asker` (or `questioner`) on a thread of its own,
    /// and send the answer back over `bus`. Call inside a Tokio runtime.
    pub fn show(
        self: &Arc<Self>,
        bus: Bus,
        m: Message,
        asker: Arc<dyn Asker>,
        questioner: Option<Arc<dyn Questioner>>,
    ) {
        self.show_for(bus, m, asker, questioner, None);
    }

    /// [`Asked::show`], the prompt saying which work the request is
    /// (`about`, [`shown_for`]), so an answer from the terminal or a phone
    /// is about the right one (#512).
    pub fn show_for(
        self: &Arc<Self>,
        bus: Bus,
        m: Message,
        asker: Arc<dyn Asker>,
        questioner: Option<Arc<dyn Questioner>>,
        about: Option<&str>,
    ) {
        let handle = tokio::runtime::Handle::current();
        // Counted before anything else, so the UI holds its member on the
        // session asked from now until the answer has gone, however that
        // ends (#512).
        let live = Live::new(self.clone());
        let Some(body) = shown_for(&m, about) else {
            handle.spawn(async move {
                decline(&bus, &m, "this Telchar couldn't read the ask").await;
                drop(live);
            });
            return;
        };
        let me = self.clone();
        std::thread::spawn(move || {
            let _live = live;
            let by = asker_name(&m);
            let answer = match body {
                AskBody::Permission {
                    action,
                    resources,
                    title,
                    access,
                    save,
                    claude,
                } => {
                    let req = Request {
                        action,
                        resources,
                        // Shown, never saved here: the answer is the
                        // agent's, and at most "for this session".
                        save,
                        title,
                        access: match access.as_deref() {
                            Some("read") => Some(Access::Read),
                            Some("write") => Some(Access::Write),
                            _ => None,
                        },
                    };
                    let race: Race<Reply> = Race::new(false);
                    me.open
                        .lock()
                        .unwrap()
                        .insert(m.id.clone(), Open::Permission(race.clone()));
                    // A Claude Code prompt shows as one, for this session
                    // only: `by` keeps "always" off (D24, D108).
                    let _claude = claude.then(crate::permission::relaying);
                    // Settled with the answer that goes back (an asker
                    // that answers through the race did so already), so
                    // the agent can take it back (#245).
                    asker.ask_racing(&req, Some(&by), &race).map(|r| {
                        race.settle(r.clone(), Answerer::terminal());
                        AnswerBody::of_reply(&r)
                    })
                }
                AskBody::Question { prompts } => match questioner {
                    None => Some(AnswerBody::cancelled("nobody here can answer questions")),
                    Some(q) => {
                        let race: Race<Answers> = Race::new(false);
                        me.open
                            .lock()
                            .unwrap()
                            .insert(m.id.clone(), Open::Question(race.clone()));
                        q.ask_racing(&prompts, &race)
                            .inspect(|a| {
                                race.settle(a.clone(), Answerer::terminal());
                            })
                            .map(|a| match a {
                                Some(a) => AnswerBody {
                                    answers: Some(a),
                                    ..Default::default()
                                },
                                None => AnswerBody::cancelled("the questions were dismissed"),
                            })
                    }
                },
            };
            let open = me.open.lock().unwrap().remove(&m.id);
            // Kept while the answer may still be taken back (#245).
            if let (Some(o), Some(_)) = (open, &answer) {
                let mut given = me.given.lock().unwrap();
                given.push_back((m.id.clone(), o));
                while given.len() > GIVEN {
                    given.pop_front();
                }
            }
            handle.block_on(async {
                // None: withdrawn while it was shown, so nothing to send.
                if let Some(a) = answer {
                    let text = serde_json::to_string(&a).unwrap_or_default();
                    let _ = bus.send("", Kind::Answer, &text, Some(&m.id), 0).await;
                }
                let _ = bus.ack(&m.id).await;
            });
        });
    }

    /// `m`, an answer this session got, withdraws an ask shown here: its
    /// prompt closes. The reason, when it was one.
    pub fn withdraw(&self, m: &Message) -> Option<String> {
        let a: AnswerBody = serde_json::from_str(&m.body).ok()?;
        let why = a.withdrawn?;
        let id = m.reply_to.as_deref()?;
        // Nobody answered in time: said as a timeout. Anything else (the
        // agent stopping, the sender leaving, Claude Code withdrawing the
        // prompt) was withdrawn by the agent that asked, which the prompt
        // says (a phone gets `prompt_resolved` by `withdrawn`); why is the
        // caller's to say.
        let by = if why.starts_with(NOBODY_ANSWERED) {
            Answerer::timeout()
        } else {
            Answerer::withdrawn(&m.from_name)
        };
        match self.open.lock().unwrap().get(id) {
            Some(Open::Permission(r)) => {
                r.settle(Reply::Reject(None), by);
            }
            Some(Open::Question(r)) => {
                r.settle(None, by);
            }
            None => {}
        }
        Some(why)
    }

    /// `m`, an answer this session got, takes back the answer it gave to
    /// an ask (the agent didn't use it: Claude Code withdrew the prompt
    /// the ask relays before the answer reached it, #245). Whoever showed
    /// the prompt says it was withdrawn, as for any answer taken back
    /// (#238), named for the agent. The reason, when it was one.
    pub fn revoke(&self, m: &Message) -> Option<String> {
        let a: AnswerBody = serde_json::from_str(&m.body).ok()?;
        let why = a.revoked?;
        let id = m.reply_to.as_deref()?;
        // Lost on its way to the agent's Claude Code, said in its own
        // words (a phone still gets `withdrawn`); anything else was
        // withdrawn, by the agent as its sender sees it.
        let by = if why.ends_with(LOST_WHY) {
            Answerer::lost(&format!("{}'s Claude Code", m.from_name))
        } else {
            Answerer::withdrawn(&m.from_name)
        };
        let found = {
            let given = self.given.lock().unwrap();
            given.iter().find(|(g, _)| g == id).map(|(_, o)| o.clone())
        };
        match found {
            Some(Open::Permission(r)) => {
                r.revoke(by);
            }
            Some(Open::Question(r)) => {
                r.revoke(by);
            }
            None => {}
        }
        Some(why)
    }

    /// How many asks are shown now, about to be, or answered with the
    /// answer still being sent.
    pub fn open(&self) -> usize {
        self.live.load(std::sync::atomic::Ordering::SeqCst)
    }
}

#[cfg(test)]
#[path = "ask_tests.rs"]
mod tests;
