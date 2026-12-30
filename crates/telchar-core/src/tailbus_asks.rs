//! Questions over tailbus (D91, D126), both ways.
//!
//! - **Answering** ([`Received`]): an agent working on a request this
//!   session sent asks this session's user, shown with its own permission
//!   prompt or question carousel, and the answer goes back with
//!   `ask_answer`.
//! - **Asking** ([`Asks`], D126): a headless agent on tailbus asks the
//!   sender of the tailbus request a turn serves. A permission that would
//!   ask, or the `question` tool, becomes an `ask_send` to that sender
//!   (tailbus's `RunAsk`); the turn waits for the answer (a message of
//!   kind `answer` whose `reply_to` is the ask's id) until
//!   `remote.prompt_timeout` passes, the sender cancels the request, or the
//!   agent stops. Anything but an answer refuses, and the model is told
//!   why. "Always" counts as "for this session", for that sender only.
//!
//! [D91]: https://github.com/reka18/telchar-code/blob/main/DECISIONLOG.md#d91

use crate::permission::{Reply, Request};
use crate::question::{Choice, Prompt};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// An ask received from an agent serving this session's request, as this
/// session's user is shown it.
#[derive(Debug, Clone, PartialEq)]
pub enum Received {
    /// A permission: shown as a permission prompt; `offer` is what it may
    /// be answered with (`once`, `session`, `reject`).
    Permission {
        request: Request,
        offer: Vec<String>,
    },
    /// Questions: shown as a carousel.
    Questions(Vec<Prompt>),
}

/// What ask `m` asks, or `None` when it carries neither a permission nor
/// questions.
pub fn received(m: &crate::tailbus_peer::Incoming) -> Option<Received> {
    let ask = m.ask.as_ref()?;
    if let Some(p) = ask.get("permission").filter(|p| p.is_object()) {
        let s = |k: &str| p.get(k).and_then(Value::as_str).unwrap_or("").to_string();
        let action = s("action");
        let resource = if p.get("command").is_some() {
            s("command")
        } else {
            s("resource")
        };
        let offer: Vec<String> = p
            .get("offer")
            .and_then(Value::as_array)
            .map(|o| {
                o.iter()
                    .filter_map(|v| v.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_else(|| vec!["once".into(), "reject".into()]);
        let access = match s("access").as_str() {
            "read" => Some(crate::permission::Access::Read),
            "write" => Some(crate::permission::Access::Write),
            _ => None,
        };
        let title = if resource.is_empty() {
            format!("{} (asked by {}, working on your request)", action, m.from)
        } else {
            format!(
                "{action}: {resource} (asked by {}, working on your request)",
                m.from
            )
        };
        return Some(Received::Permission {
            request: Request {
                action,
                resources: if resource.is_empty() {
                    vec![]
                } else {
                    vec![resource]
                },
                // Nothing is saved here: the answer is for the asking agent.
                save: vec![],
                title,
                access,
            },
            offer,
        });
    }
    let qs = ask.get("questions")?.as_array()?;
    let prompts: Vec<Prompt> = qs
        .iter()
        .filter_map(|q| {
            Some(Prompt {
                question: q.get("question")?.as_str()?.to_string(),
                header: q
                    .get("header")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                options: q
                    .get("options")
                    .and_then(Value::as_array)
                    .map(|o| {
                        o.iter()
                            .filter_map(|c| {
                                Some(Choice {
                                    label: c.get("label")?.as_str()?.to_string(),
                                    description: c
                                        .get("description")
                                        .and_then(Value::as_str)
                                        .unwrap_or("")
                                        .to_string(),
                                })
                            })
                            .collect()
                    })
                    .unwrap_or_default(),
                multiple: q
                    .get("multiSelect")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
            })
        })
        .collect();
    (!prompts.is_empty()).then_some(Received::Questions(prompts))
}

/// The `ask_answer` arguments for a permission prompt's `reply` to ask
/// `id`, within what the ask `offer`s: "always" counts as for the session
/// (the answer is for the asking agent's session, never saved), and a
/// reply it doesn't offer falls back to once, then reject.
pub fn permission_answer(id: &str, reply: &Reply, offer: &[String]) -> Value {
    let has = |r: &str| offer.iter().any(|o| o == r);
    let r = match reply {
        Reply::Always(_) | Reply::Session(_) if has("session") => "session",
        Reply::Once(_) | Reply::Always(_) | Reply::Session(_) if has("once") => "once",
        _ => "reject",
    };
    json!({"reply_to": id, "reply": r})
}

/// The `ask_answer` arguments for a carousel's `answers` to ask `id`:
/// dismissed when there are none.
pub fn questions_answer(id: &str, answers: Option<Vec<Vec<String>>>) -> Value {
    match answers {
        Some(a) => json!({"reply_to": id, "answers": a}),
        None => json!({"reply_to": id, "dismissed": true}),
    }
}

/// What tailbus allows a question's header: 12 characters.
const HEADER_MAX: usize = 12;

/// How long an ask with no `remote.prompt_timeout` (`0`, wait for ever)
/// stays open on tailbus: a year.
const FOREVER: Duration = Duration::from_secs(365 * 24 * 60 * 60);

/// How often a waiting ask checks whether its prompt was settled elsewhere
/// (Claude Code withdrew it).
const GONE_POLL: Duration = Duration::from_millis(50);

/// The most answers kept for asks not registered yet: a peer can't grow
/// the list without end.
const EARLY_MAX: usize = 64;

/// The most senders whose answers are kept for one ask not registered
/// yet: the first of each, so another's answer can't shadow the one from
/// the sender asked. Past this cap an answer is ignored, even the asked
/// sender's (as the ninth to answer early): only the asked peer is given
/// the ask's id, so that takes eight others guessing it.
const EARLY_SENDERS: usize = 8;

/// What follows each refusal, for the model.
const CARRY_ON: &str = "Carry on without it, or say in your answer what couldn't be done and why.";

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// The `ask` of an `ask_send` for permission request `req`: allow once,
/// allow for the rest of that session, or reject.
pub fn permission_ask(req: &Request, expires_at: u64) -> Value {
    let resource = req.resources.join(", ");
    let mut p = json!({
        "action": req.action,
        "offer": ["once", "session", "reject"],
    });
    if req.action == "shell" {
        p["command"] = json!(resource);
    } else if !resource.is_empty() {
        p["resource"] = json!(resource);
    }
    if let Some(a) = req.access {
        p["access"] = json!(a.as_str());
    }
    json!({"expires_at": expires_at, "permission": p})
}

/// The `ask` of an `ask_send` for the `question` tool's `prompts`. A
/// header is cut to tailbus's 12 characters; options are sent only when
/// there are 2 to 4 of them (otherwise the question takes free text).
pub fn questions_ask(prompts: &[Prompt], expires_at: u64) -> Value {
    let qs: Vec<Value> = prompts
        .iter()
        .map(|p| {
            let header: String = p.header.chars().take(HEADER_MAX).collect();
            let mut q = json!({"question": p.question, "header": header});
            if (2..=4).contains(&p.options.len()) {
                q["options"] = p
                    .options
                    .iter()
                    .map(|o| {
                        let mut c = json!({"label": o.label});
                        if !o.description.is_empty() {
                            c["description"] = json!(o.description);
                        }
                        c
                    })
                    .collect();
            }
            if p.multiple {
                q["multiSelect"] = json!(true);
            }
            q
        })
        .collect();
    json!({"expires_at": expires_at, "questions": qs})
}

/// The ask id in an `ask_send` result's text (`… Ask id: <id>. …`).
pub fn ask_id(text: &str) -> Option<String> {
    let rest = text.split("Ask id: ").nth(1)?;
    let id: String = rest
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
        .collect();
    (!id.is_empty()).then_some(id)
}

/// A permission answer from `from` (`{"reply": …}`) as a [`Reply`]:
/// anything but `once` or `session` refuses, saying why.
pub fn reply_of(answer: &Value, from: &str) -> Reply {
    match answer.get("reply").and_then(Value::as_str) {
        Some("once") => Reply::Once(None),
        Some("session") | Some("always") => Reply::Session(None),
        Some("reject") => Reply::Reject(Some(format!("{from}'s user declined this. {CARRY_ON}"))),
        _ if answer.get("dismissed").and_then(Value::as_bool) == Some(true) => Reply::Reject(Some(
            format!("{from}'s user dismissed this without answering, so it's refused. {CARRY_ON}"),
        )),
        _ => Reply::Reject(Some(format!(
            "{from} sent an answer Telchar couldn't read, so it's refused. {CARRY_ON}"
        ))),
    }
}

/// A questions answer (`{"answers": [[…], …]}`): `None` when dismissed,
/// missing, or not one list per question.
pub fn answers_of(answer: &Value, count: usize) -> Option<Vec<Vec<String>>> {
    let a = answer.get("answers")?.as_array()?;
    let out: Vec<Vec<String>> = a
        .iter()
        .map(|q| {
            q.as_array().map(|l| {
                l.iter()
                    .filter_map(|s| s.as_str().map(str::to_string))
                    .collect()
            })
        })
        .collect::<Option<_>>()?;
    (out.len() == count).then_some(out)
}

/// The tailbus request a turn serves: whom its asks go to.
#[derive(Debug, Clone)]
struct Serving {
    request: String,
    from: String,
}

/// An ask's answer slot: someone waits for it from the sender asked, or
/// answers came first: the first from each sender, at most
/// [`EARLY_SENDERS`], `n`th of those kept.
enum Slot {
    Waiting(tokio::sync::oneshot::Sender<Value>, String),
    Early(Vec<(String, Value)>, u64),
}

/// What [`Asks::deliver`] did with a message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Delivered {
    /// Not an answer: someone else's to deal with.
    NotAnswer,
    /// An answer, taken (or kept for an ask not registered yet).
    Taken,
    /// An answer from someone other than the sender asked: ignored, and
    /// why, for the log.
    Ignored(String),
}

/// Says when an ask is no longer needed: its prompt was settled elsewhere.
type Gone = Box<dyn Fn() -> bool + Send + Sync>;

/// Whether a secret's guard covers a request: the agent's gate answers.
pub use crate::relayed::grants::Guarded;

/// Where an ask notes an answer it ignored: the agent's log.
pub type Log = Arc<dyn Fn(String) + Send + Sync>;

/// A headless agent's asks over tailbus (D126): its gate's
/// [`crate::permission::Asker`] and its [`crate::question::Questioner`],
/// asking the sender of the tailbus request the running turn serves.
/// Needs a Tokio runtime.
pub struct Asks {
    mcp: Arc<crate::mcp::Mcp>,
    server: String,
    handle: tokio::runtime::Handle,
    turn: Mutex<Option<Serving>>,
    timeout: Option<Duration>,
    /// The agent's shutdown signal, and what the request a waiting ask
    /// belongs to is answered with then.
    stop: Mutex<Option<(tokio::sync::watch::Receiver<bool>, String)>>,
    /// What an ask gets in a turn no tailbus request started.
    nobody: String,
    cancels: Arc<crate::relayed::Cancels>,
    /// Answers by ask id, shared by every request's asks
    /// ([`Asks::child`]): the agent hands each `answer` it gets to
    /// [`Asks::deliver`].
    waiting: Arc<Mutex<HashMap<String, Slot>>>,
    /// The order answers that came before their asks were kept in.
    early_seq: Arc<std::sync::atomic::AtomicU64>,
    /// Approvals "for this session", by the sender that gave them.
    grants: Arc<crate::relayed::Grants>,
    guarded: Mutex<Option<Guarded>>,
    /// The messages the agent answered: a request cut short by a shutdown
    /// while it asks is answered once.
    answered: crate::relayed::Answered,
    /// Where an answer ignored when its ask is registered is noted
    /// ([`Asks::set_log`]), shared by every request's asks.
    log: Arc<Mutex<Option<Log>>>,
}

impl Asks {
    /// Asks through MCP server `server`, waiting up to `timeout` for each
    /// answer (`None`: until answered, called off or the agent stops).
    /// `nobody` is what one gets in a turn no tailbus request started;
    /// `cancels` holds the requests their senders called off. Call inside
    /// a Tokio runtime.
    pub fn new(
        mcp: Arc<crate::mcp::Mcp>,
        server: &str,
        timeout: Option<Duration>,
        nobody: &str,
        cancels: Arc<crate::relayed::Cancels>,
        answered: crate::relayed::Answered,
    ) -> Arc<Asks> {
        Arc::new(Asks {
            mcp,
            server: server.to_string(),
            handle: tokio::runtime::Handle::current(),
            turn: Mutex::new(None),
            timeout,
            stop: Mutex::new(None),
            nobody: nobody.to_string(),
            cancels,
            waiting: Arc::default(),
            early_seq: Arc::default(),
            grants: crate::relayed::Grants::new(),
            guarded: Mutex::new(None),
            answered,
            log: Arc::default(),
        })
    }

    /// Asks for one request running beside others: everything shared but
    /// the turn served and the session's guard. Make it after
    /// [`Asks::set_stop`].
    pub fn child(&self) -> Arc<Asks> {
        Arc::new(Asks {
            mcp: self.mcp.clone(),
            server: self.server.clone(),
            handle: self.handle.clone(),
            turn: Mutex::new(None),
            timeout: self.timeout,
            stop: Mutex::new(self.stop.lock().unwrap().clone()),
            nobody: self.nobody.clone(),
            cancels: self.cancels.clone(),
            waiting: self.waiting.clone(),
            early_seq: self.early_seq.clone(),
            grants: self.grants.clone(),
            guarded: Mutex::new(None),
            answered: self.answered.clone(),
            log: self.log.clone(),
        })
    }

    /// Stop waiting once `rx` turns true (the agent shutting down): the
    /// ask's request is answered with `answer` first.
    pub fn set_stop(&self, rx: tokio::sync::watch::Receiver<bool>, answer: &str) {
        *self.stop.lock().unwrap() = Some((rx, answer.to_string()));
    }

    /// Note with `log` each early answer from someone other than the
    /// sender asked, ignored when its ask is registered. The answers
    /// [`Asks::deliver`] ignores aren't logged here: it returns them to
    /// its caller as [`Delivered::Ignored`].
    pub fn set_log(&self, log: Log) {
        *self.log.lock().unwrap() = Some(log);
    }

    /// What says a secret's guard covers a request: such a request is
    /// asked each time, its approval allowed once only. Until it is set,
    /// every request is asked (#454).
    pub fn set_guarded(&self, g: Guarded) {
        *self.guarded.lock().unwrap() = Some(g);
    }

    /// The turn that follows serves `m`: asks go to its sender when it's a
    /// request.
    pub fn begin(&self, m: &crate::tailbus_peer::Incoming) {
        *self.turn.lock().unwrap() =
            (m.kind == crate::tailbus_peer::Kind::Request).then(|| Serving {
                request: m.id.clone(),
                from: m.from.clone(),
            });
    }

    /// The turn ended.
    pub fn end(&self) {
        *self.turn.lock().unwrap() = None;
    }

    /// Take `m` if it answers an ask. Only the sender the ask went to
    /// can answer it: an answer from anyone else is ignored
    /// ([`Delivered::Ignored`]), and the ask waits on.
    pub fn deliver(&self, m: &crate::tailbus_peer::Incoming) -> Delivered {
        if m.kind != crate::tailbus_peer::Kind::Answer {
            return Delivered::NotAnswer;
        }
        let Some(id) = m.reply_to.clone() else {
            return Delivered::Ignored(format!("an answer from {} names no ask", m.from));
        };
        let answer = m.answer.clone().unwrap_or(Value::Null);
        let mut w = self.waiting.lock().unwrap();
        match w.remove(&id) {
            Some(Slot::Waiting(tx, from)) if from == m.from => {
                let _ = tx.send(answer);
                Delivered::Taken
            }
            Some(Slot::Waiting(tx, from)) => {
                w.insert(id.clone(), Slot::Waiting(tx, from.clone()));
                Delivered::Ignored(format!(
                    "ignored an answer to ask {id} from {}: it was asked of {from}",
                    m.from
                ))
            }
            Some(Slot::Early(mut kept, n)) => {
                // The first answer from each sender stands; which one
                // counts is settled when the ask is registered.
                let why = if kept.iter().any(|(by, _)| *by == m.from) {
                    Some(format!(
                        "ignored a second answer to ask {id} from {}",
                        m.from
                    ))
                } else if kept.len() >= EARLY_SENDERS {
                    Some(format!(
                        "ignored an answer to ask {id} from {}: too many answered it before it was asked",
                        m.from
                    ))
                } else {
                    kept.push((m.from.clone(), answer));
                    None
                };
                w.insert(id, Slot::Early(kept, n));
                why.map_or(Delivered::Taken, Delivered::Ignored)
            }
            None => {
                let early: Vec<(String, u64)> = w
                    .iter()
                    .filter_map(|(k, s)| match s {
                        Slot::Early(_, n) => Some((k.clone(), *n)),
                        Slot::Waiting(..) => None,
                    })
                    .collect();
                if early.len() >= EARLY_MAX {
                    // The oldest kept goes.
                    if let Some((k, _)) = early.iter().min_by_key(|(_, n)| *n) {
                        w.remove(k);
                    }
                }
                let n = self
                    .early_seq
                    .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                w.insert(id, Slot::Early(vec![(m.from.clone(), answer)], n));
                Delivered::Taken
            }
        }
    }

    /// Whether `from` granted `req` for the session already, and no
    /// secret's guard covers it.
    fn granted(&self, from: &str, req: &Request) -> bool {
        let guarded = self.guarded.lock().unwrap();
        let guard = crate::relayed::grants::or_closed(&guarded);
        self.grants.covers(from, req, &guard)
    }

    /// Keep `from`'s grant of `req` for its later requests, given by the
    /// answer that settled `race`: if that answer is taken back, so is the
    /// grant. Nothing is kept when a secret's guard covers it.
    fn grant(&self, from: &str, req: &Request, race: Option<&crate::race::Race<Reply>>) {
        let guarded = self.guarded.lock().unwrap();
        self.grants.grant(
            from,
            req,
            race,
            &crate::relayed::grants::or_closed(&guarded),
        );
    }

    /// Ask the sender, and wait for its answer: `Ok(None)` when `gone`
    /// withdrew it first, `Err` saying why there's none. Blocks: called on
    /// a blocking section of the session task.
    fn exchange(
        &self,
        make: impl FnOnce(u64) -> Value,
        gone: Option<Gone>,
    ) -> Result<Option<(Value, String)>, String> {
        let Some(turn) = self.turn.lock().unwrap().clone() else {
            return Err(self.nobody.clone());
        };
        let expires_at = now_ms() + self.timeout.unwrap_or(FOREVER).as_millis() as u64;
        let ask = make(expires_at);
        let ctx = Exchange {
            mcp: self.mcp.clone(),
            server: self.server.clone(),
            turn: turn.clone(),
            timeout: self.timeout,
            stop: self.stop.lock().unwrap().clone(),
            cancels: self.cancels.clone(),
            waiting: self.waiting.clone(),
            answered: self.answered.clone(),
            log: self.log.lock().unwrap().clone(),
        };
        let (tx, rx) = std::sync::mpsc::channel();
        self.handle.spawn(async move {
            let _ = tx.send(ctx.converse(ask, gone).await);
        });
        rx.recv()
            .unwrap_or_else(|_| Err(format!("Asking {} stopped. {CARRY_ON}", turn.from)))
            .map(|a| a.map(|v| (v, turn.from)))
    }

    fn permission(
        &self,
        req: &Request,
        gone: Option<Gone>,
        race: Option<&crate::race::Race<Reply>>,
    ) -> Option<Reply> {
        let from = self.turn.lock().unwrap().as_ref().map(|t| t.from.clone());
        // This sender allowed it for the session before: no need to ask.
        if from.as_deref().is_some_and(|f| self.granted(f, req)) {
            return Some(Reply::Once(None));
        }
        let answered = self
            .exchange(|at| permission_ask(req, at), gone)
            .map(|a| a.map(|(a, from)| (reply_of(&a, &from), from)));
        self.conclude(req, answered, race)
    }

    /// What the gate gets for `answered`, the sender's answer to `req`
    /// (`Ok(None)`: withdrawn first). With `race`, the answer settles it
    /// first, as the local bus's does: one a withdrawal or another answer
    /// beat isn't used and keeps nothing (#481). Only then is a "for this
    /// session" answer kept, for this sender only, never as a rule, and
    /// taken back with the answer if it is.
    fn conclude(
        &self,
        req: &Request,
        answered: Result<Option<(Reply, String)>, String>,
        race: Option<&crate::race::Race<Reply>>,
    ) -> Option<Reply> {
        let (reply, keep) = match answered {
            Ok(Some((Reply::Session(c) | Reply::Always(c), from))) => (Reply::Once(c), Some(from)),
            Ok(Some((r, _))) => (r, None),
            Ok(None) => return None,
            Err(why) => (Reply::Reject(Some(why)), None),
        };
        if let Some(r) = race {
            if !r.settle(reply.clone(), crate::race::Answerer::terminal()) {
                return None;
            }
        }
        if let Some(from) = keep {
            self.grant(&from, req, race);
        }
        Some(reply)
    }

    fn questions(
        &self,
        prompts: &[Prompt],
        gone: Option<Gone>,
        race: Option<&crate::race::Race<crate::question::Answers>>,
    ) -> Option<crate::question::Answers> {
        let answers = match self.exchange(|at| questions_ask(prompts, at), gone) {
            Ok(Some((a, _))) => answers_of(&a, prompts.len()),
            Ok(None) => return None,
            Err(_) => None,
        };
        match race {
            Some(r) if !r.settle(answers.clone(), crate::race::Answerer::terminal()) => None,
            _ => Some(answers),
        }
    }
}

/// One ask on its way: what [`Asks::exchange`] hands the runtime.
struct Exchange {
    mcp: Arc<crate::mcp::Mcp>,
    server: String,
    turn: Serving,
    timeout: Option<Duration>,
    stop: Option<(tokio::sync::watch::Receiver<bool>, String)>,
    cancels: Arc<crate::relayed::Cancels>,
    waiting: Arc<Mutex<HashMap<String, Slot>>>,
    answered: crate::relayed::Answered,
    log: Option<Log>,
}

/// Register ask `id`, asked of `from`, in `waiting`: the answer `from`
/// sent before it was registered, if one came (the ask is then done), else
/// `tx` waits for it. Every early answer from anyone else is ignored, and
/// noted with `log`.
fn register(
    waiting: &Mutex<HashMap<String, Slot>>,
    id: &str,
    from: &str,
    tx: tokio::sync::oneshot::Sender<Value>,
    log: Option<&Log>,
) -> Option<Value> {
    let mut found = None;
    let mut ignored = Vec::new();
    {
        let mut w = waiting.lock().unwrap();
        if let Some(Slot::Early(kept, _)) = w.remove(id) {
            for (by, a) in kept {
                if by == from {
                    found = Some(a);
                } else {
                    ignored.push(format!(
                        "ignored an answer to ask {id} from {by}: it was asked of {from}"
                    ));
                }
            }
        }
        if found.is_none() {
            w.insert(id.to_string(), Slot::Waiting(tx, from.to_string()));
        }
    }
    // Logged with the lock released: a hook may call back into the asks.
    if let Some(log) = log {
        for line in ignored {
            log(line);
        }
    }
    found
}

impl Exchange {
    /// Answer the request being served with `text`, once.
    async fn answer_request(&self, client: Option<&crate::mcp::Client>, text: &str) {
        if text.is_empty()
            || !self
                .answered
                .insert(&crate::tailbus_peer::Transport, &self.turn.request)
        {
            return;
        }
        if let Some(c) = client {
            let args = json!({"to": self.turn.from, "body": text, "reply_to": self.turn.request});
            let _ = c.call_raw("msg_send", args).await;
        }
    }

    async fn converse(mut self, ask: Value, gone: Option<Gone>) -> Result<Option<Value>, String> {
        let from = self.turn.from.clone();
        let client = self.mcp.client(&self.server);
        let shutting_down =
            format!("The agent is shutting down, so this is refused before {from} answered.");
        let (mut stop, stop_answer) = match self.stop.take() {
            Some((rx, a)) => (Some(rx), a),
            None => (None, String::new()),
        };
        if stop.as_ref().is_some_and(|rx| *rx.borrow()) {
            self.answer_request(client.as_deref(), &stop_answer).await;
            return Err(shutting_down);
        }
        let called_off = || format!("{from} called off its request, so this is refused.");
        if self
            .cancels
            .is_cancelled(&crate::tailbus_peer::Transport, &self.turn.request)
        {
            return Err(called_off());
        }
        if gone.as_ref().is_some_and(|g| g()) {
            return Ok(None);
        }
        let Some(c) = client.clone() else {
            return Err(format!(
                "Couldn't ask {from}: the agent isn't on tailbus now. {CARRY_ON}"
            ));
        };
        let args = json!({"reply_to": self.turn.request, "ask": ask});
        let r = c
            .call_raw("ask_send", args)
            .await
            .map_err(|e| format!("Couldn't ask {from}: {e}. {CARRY_ON}"))?;
        let (text, is_error) = crate::mcp::result_text(&r);
        if is_error {
            return Err(format!("Couldn't ask {from}: {}. {CARRY_ON}", text.trim()));
        }
        let Some(id) = ask_id(&text) else {
            return Err(format!(
                "Couldn't ask {from}: tailbus gave no ask id. {CARRY_ON}"
            ));
        };
        let (tx, rx) = tokio::sync::oneshot::channel();
        // Only the sender asked answers it; another's early answer is
        // ignored, and this waits on.
        let out = match register(&self.waiting, &id, &from, tx, self.log.as_ref()) {
            Some(a) => Ok(Some(a)),
            None => {
                let timeout = self.timeout.unwrap_or(FOREVER);
                let stopping = async {
                    match stop.as_mut() {
                        Some(rx) => {
                            let _ = rx.wait_for(|s| *s).await;
                        }
                        None => std::future::pending::<()>().await,
                    }
                };
                let settled = async {
                    match &gone {
                        Some(g) => loop {
                            if g() {
                                return;
                            }
                            tokio::time::sleep(GONE_POLL).await;
                        },
                        None => std::future::pending::<()>().await,
                    }
                };
                let out = tokio::select! {
                    a = rx => match a {
                        Ok(a) => Ok(Some(a)),
                        Err(_) => Err(format!("Asking {from} stopped. {CARRY_ON}")),
                    },
                    _ = tokio::time::sleep(timeout) => {
                        let t = crate::remote::tap::human_duration(timeout);
                        Err(format!("Nobody at {from} answered within {t}, so it's refused. {CARRY_ON}"))
                    }
                    _ = self.cancels.wait(&crate::tailbus_peer::Transport, &self.turn.request) => Err(called_off()),
                    _ = settled => Ok(None),
                    _ = stopping => {
                        self.answer_request(client.as_deref(), &stop_answer).await;
                        Err(shutting_down.clone())
                    }
                };
                self.waiting.lock().unwrap().remove(&id);
                out
            }
        };
        // An answer that comes as the request is called off, or as the
        // agent starts to stop, counts for nothing: refused as the cancel
        // or the stop has it, so it keeps nothing (#481).
        if matches!(out, Ok(Some(_))) {
            if stop.as_ref().is_some_and(|rx| *rx.borrow()) {
                self.answer_request(client.as_deref(), &stop_answer).await;
                return Err(shutting_down);
            }
            if self
                .cancels
                .is_cancelled(&crate::tailbus_peer::Transport, &self.turn.request)
            {
                return Err(called_off());
            }
        }
        out
    }
}

impl crate::permission::Asker for Asks {
    fn ask(&self, req: &Request) -> Reply {
        self.permission(req, None, None)
            .unwrap_or(Reply::Reject(None))
    }

    /// A prompt settled elsewhere first (Claude Code withdrew it) stops
    /// waiting; the ask lapses at its `expires_at`.
    fn ask_racing(
        &self,
        req: &Request,
        _by: Option<&str>,
        race: &crate::race::Race<Reply>,
    ) -> Option<Reply> {
        let r = race.clone();
        self.permission(req, Some(Box::new(move || r.won().is_some())), Some(race))
    }
}

impl crate::question::Questioner for Asks {
    fn ask(&self, prompts: &[Prompt]) -> Option<Vec<Vec<String>>> {
        self.questions(prompts, None, None).flatten()
    }

    fn ask_racing(
        &self,
        prompts: &[Prompt],
        race: &crate::race::Race<crate::question::Answers>,
    ) -> Option<crate::question::Answers> {
        let r = race.clone();
        self.questions(
            prompts,
            Some(Box::new(move || r.won().is_some())),
            Some(race),
        )
    }
}

/// Beside the local bus's asks (D126): this route serves a turn for a
/// tailbus request.
impl crate::relayed::asks::Route for Asks {
    fn serving(&self) -> bool {
        self.turn.lock().unwrap().is_some()
    }
}

#[cfg(test)]
#[path = "tailbus_asks_tests.rs"]
mod tests;
