//! A member's side of the bus: [`Bus::join`] connects in the background
//! (starting the broker when none answers, and asking an older one to make
//! way), joins again whenever the connection drops, and hands each message
//! to whoever waits for it ([`Bus::wait`]) or else to [`Bus::incoming`].

use super::broker::read_registration;
use super::protocol::{
    newer, now_ms, Envelope, Frame, Hello, Kind, Member, Message, Peer, Request, MAX_FRAME,
    PROTOCOL,
};
use crate::daemon::fs;
use serde_json::Value;
use std::collections::{HashMap, VecDeque};
use std::io;
use std::os::fd::AsRawFd;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::sync::{mpsc, oneshot, watch};

/// How long a call waits for its reply.
const CALL_TIMEOUT: Duration = Duration::from_secs(10);
/// How long the broker may owe an answer before a member that joins again
/// ([`Options::reconnect`]) drops the connection and does (#520): three
/// calls' time, so a broker busy for a few seconds, or one just woken with
/// its machine (the clock this is read on doesn't count sleep), isn't
/// taken for one that stopped.
const SILENT_LIMIT: Duration = Duration::from_secs(30);
/// How long starting a broker may take.
const START_TIMEOUT: Duration = Duration::from_secs(5);
/// Message ids remembered to drop repeats.
const SEEN: usize = 2048;
/// How many times in all a request's cancel is sent before it's given up
/// on ([`Bus::cancel`], #527).
const CANCEL_TRIES: u32 = 3;

/// Where a member is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Joined {
    Connecting,
    /// On the bus, under this name.
    On(String),
    /// Off it for now, and why (it keeps trying).
    Off(String),
}

/// How to join.
#[derive(Clone, Debug)]
pub struct Options {
    /// Start a broker when none answers (an observer doesn't).
    pub start: bool,
    /// Keep trying after a connection fails or drops.
    pub reconnect: bool,
    /// `HOME` for a broker this member starts, instead of this process's.
    pub home: Option<PathBuf>,
    /// This program's version, which decides who makes way.
    pub version: String,
    /// The bus directory, instead of [`super::dir`] (tests).
    pub dir: Option<PathBuf>,
    /// `XDG_STATE_HOME` for a broker this member starts, so its mailbox is
    /// the user's (a headless agent's `HOME` is its own, D101).
    pub state_home: Option<PathBuf>,
    /// A call's time limit and [`SILENT_LIMIT`], shorter (tests).
    #[cfg(test)]
    pub(crate) limits: Option<(Duration, Duration)>,
}

impl Options {
    /// How long a call waits for its reply.
    fn call_timeout(&self) -> Duration {
        #[cfg(test)]
        if let Some((call, _)) = self.limits {
            return call;
        }
        CALL_TIMEOUT
    }

    /// [`SILENT_LIMIT`].
    fn silent_limit(&self) -> Duration {
        #[cfg(test)]
        if let Some((_, silent)) = self.limits {
            return silent;
        }
        SILENT_LIMIT
    }
}

impl Default for Options {
    fn default() -> Self {
        Options {
            start: true,
            reconnect: true,
            home: None,
            version: env!("CARGO_PKG_VERSION").to_string(),
            dir: None,
            state_home: None,
            #[cfg(test)]
            limits: None,
        }
    }
}

struct Waiter {
    reply_to: Option<String>,
    /// With no `reply_to`: only replies to these requests ([`Bus::wait_mine`]).
    mine: Option<Vec<String>>,
    tx: oneshot::Sender<Message>,
}

impl Waiter {
    fn takes(&self, m: &Message) -> bool {
        !self.tx.is_closed() && takes_mine(self.reply_to.as_deref(), self.mine.as_deref(), m)
    }
}

struct Inner {
    member: Mutex<Member>,
    opts: Options,
    calls: mpsc::UnboundedSender<Call>,
    /// Changes of session queued and not yet answered ([`Bus::update`]):
    /// while one is on its way, the broker may already have this member on
    /// the new session, so a call made for the old one is refused
    /// ([`Bus::as_session`], #518). Raised under `member`'s lock as the
    /// change is queued; lowered by the connection ([`run`]) once the
    /// answer is in (after a success has changed the session here), or the
    /// change failed unsent, or the connection was lost, whatever became of
    /// its caller.
    moving: std::sync::atomic::AtomicUsize,
    status: watch::Sender<Joined>,
    waiters: Mutex<Vec<Waiter>>,
    incoming_tx: mpsc::UnboundedSender<Message>,
    incoming_rx: Mutex<Option<mpsc::UnboundedReceiver<Message>>>,
    seen: Mutex<VecDeque<String>>,
    /// Messages acknowledged here, or tried ([`Bus::ack`]), most recent
    /// last: one the broker delivers again, its acknowledgement lost with
    /// the connection, was dealt with, and is acknowledged again, never
    /// handled again; but for a request ([`dispatch`], #527).
    acked: Mutex<VecDeque<String>>,
    /// Messages a model's read took ([`Bus::wait`], [`Bus::read_inbox`]),
    /// most recent last: one may also be in [`Bus::incoming`], or in a
    /// queue fed by it, and must start no turn there (#407).
    taken: Mutex<VecDeque<String>>,
    /// Replies a model's read returned that aren't committed yet
    /// ([`Bus::commit`], [`Bus::release`]), each with whether a copy went
    /// to [`Bus::incoming`] (#410).
    provisional: Mutex<HashMap<String, (Message, bool)>>,
    /// Requests a live session sent, by the session that sent them
    /// ([`Bus::claim`]): a headless agent leaves a reply to one for that
    /// session to read (#410).
    claims: Mutex<HashMap<String, String>>,
    /// Requests this member sent headless agents, not yet answered nor
    /// called off: a stopped turn cancels its own (D101), never another
    /// session's sharing this member (the UI's tabs, #520).
    outstanding: Mutex<HashMap<String, Sent>>,
    /// Each session's turn running now, counted from its first.
    turns: Mutex<HashMap<String, u64>>,
}

/// A request this member sent a headless agent ([`Inner::outstanding`]).
#[derive(Clone, Debug)]
struct Sent {
    /// The session it went as.
    session: String,
    /// That session's turn it was sent in.
    turn: u64,
    /// Cancels sent for it that the broker didn't take: its session's next
    /// stop tries again, up to [`CANCEL_TRIES`] in all (#527).
    tries: u32,
}

/// A call for the connection: the request, where its reply goes, when it
/// was made, and, for a change of session, its count on [`Inner::moving`].
type Call = (
    Request,
    oneshot::Sender<Result<Value, String>>,
    tokio::time::Instant,
    Option<Moving>,
);

/// Where a queued call's reply comes.
type Answer = oneshot::Receiver<Result<Value, String>>;

/// The reply to a queued call, or why there's none.
async fn reply(rx: Answer, limit: Duration) -> Result<Value, String> {
    match tokio::time::timeout(limit, rx).await {
        Ok(Ok(r)) => r,
        Ok(Err(_)) => Err("the bus connection was lost".into()),
        Err(_) => Err(DIDNT_ANSWER.into()),
    }
}

/// A call's error when the broker didn't answer it in time, or when an
/// earlier call is still unanswered past that ([`run`], #518).
pub(super) const DIDNT_ANSWER: &str = "the bus didn't answer in time";

/// A change of session on its way ([`Inner::moving`]) until dropped. It
/// goes with the call to the connection, never stays with the caller, so a
/// caller that stops waiting can't end it early (#518).
struct Moving(std::sync::Weak<Inner>);

impl Drop for Moving {
    fn drop(&mut self) {
        if let Some(inner) = self.0.upgrade() {
            inner
                .moving
                .fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
        }
    }
}

/// A member's handle; clones share one connection.
#[derive(Clone)]
pub struct Bus {
    inner: Arc<Inner>,
    /// The only session this handle's calls may go as
    /// ([`Bus::as_session`]).
    only_as: Option<Arc<str>>,
}

impl std::fmt::Debug for Bus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Bus({:?})", self.status())
    }
}

impl Bus {
    /// Join as `member`, in the background. Needs a Tokio runtime.
    pub fn join(member: Member, opts: Options) -> Bus {
        let (calls, rx) = mpsc::unbounded_channel();
        let (incoming_tx, incoming_rx) = mpsc::unbounded_channel();
        let (status, _) = watch::channel(Joined::Connecting);
        let inner = Arc::new(Inner {
            member: Mutex::new(member),
            opts,
            calls,
            moving: Default::default(),
            status,
            waiters: Mutex::new(Vec::new()),
            incoming_tx,
            incoming_rx: Mutex::new(Some(incoming_rx)),
            seen: Mutex::new(VecDeque::new()),
            acked: Mutex::new(VecDeque::new()),
            taken: Mutex::new(VecDeque::new()),
            provisional: Mutex::new(HashMap::new()),
            claims: Mutex::new(HashMap::new()),
            outstanding: Mutex::new(Default::default()),
            turns: Mutex::new(Default::default()),
        });
        tokio::spawn(run(Arc::downgrade(&inner), rx));
        Bus {
            inner,
            only_as: None,
        }
    }

    /// This member, for calls that may go only as `session` (#518): each
    /// call made through it but a look at the peers is refused with
    /// [`super::NOT_ON_BUS_NOW`] unless the member is on `session` and no
    /// change of session is on its way, checked as the call is queued, so
    /// none goes out after a move away from it. For a front end whose one
    /// member moves between its sessions (the UI's tabs, #512). Calls made
    /// on the member itself aren't checked here: the acknowledgements of
    /// replies a model read ([`Reads`]), say, which the broker refuses for
    /// a message not sent to the session the member is on.
    pub fn as_session(&self, session: &str) -> Bus {
        Bus {
            inner: self.inner.clone(),
            only_as: Some(session.into()),
        }
    }

    /// Whether calls may go as `session` now: the member is on it, and no
    /// change of session is on its way ([`Bus::as_session`]).
    pub fn speaks_as(&self, session: &str) -> bool {
        let m = self.inner.member.lock().unwrap();
        m.session == session && self.inner.moving.load(std::sync::atomic::Ordering::SeqCst) == 0
    }

    pub fn status(&self) -> Joined {
        self.inner.status.borrow().clone()
    }

    /// This member's name, once on the bus.
    pub fn name(&self) -> Option<String> {
        match self.status() {
            Joined::On(n) => Some(n),
            _ => None,
        }
    }

    pub fn session(&self) -> String {
        self.inner.member.lock().unwrap().session.clone()
    }

    /// Wait until on the bus (or `timeout`). A member that doesn't
    /// reconnect stops waiting as soon as its one try failed: it won't
    /// join later, so a caller can give a slow broker plenty of time
    /// without making the no-broker case wait for it (#312).
    pub async fn ready(&self, timeout: Duration) -> Joined {
        let mut rx = self.inner.status.subscribe();
        let reconnect = self.inner.opts.reconnect;
        let _ = tokio::time::timeout(timeout, async {
            loop {
                match &*rx.borrow_and_update() {
                    Joined::On(_) => return,
                    Joined::Off(_) if !reconnect => return,
                    _ => {}
                }
                if rx.changed().await.is_err() {
                    return;
                }
            }
        })
        .await;
        self.status()
    }

    /// Status changes, for a UI.
    pub fn watch(&self) -> watch::Receiver<Joined> {
        self.inner.status.subscribe()
    }

    /// Messages nobody waited for (requests, and replies outside a wait),
    /// once: the first caller gets the receiver.
    pub fn incoming(&self) -> Option<mpsc::UnboundedReceiver<Message>> {
        self.inner.incoming_rx.lock().unwrap().take()
    }

    async fn call(&self, req: Request) -> Result<Value, String> {
        reply(self.queue(req)?, self.inner.opts.call_timeout()).await
    }

    /// Queue `req` for the connection. A change of session counts as on
    /// its way ([`Inner::moving`]) from now until the connection is done
    /// with it. Queued under `member`'s lock, so a call checked for one
    /// session and a move away from it are queued, and sent, in the order
    /// checked (#518).
    fn queue(&self, req: Request) -> Result<Answer, String> {
        let (tx, rx) = oneshot::channel();
        let m = self.inner.member.lock().unwrap();
        if let Some(only) = &self.only_as {
            let moving = self.inner.moving.load(std::sync::atomic::Ordering::SeqCst) > 0;
            if !matches!(req, Request::Peers) && (moving || m.session != **only) {
                return Err(super::NOT_ON_BUS_NOW.into());
            }
        }
        let moving = matches!(
            req,
            Request::Update {
                session: Some(_),
                ..
            }
        )
        .then(|| {
            self.inner
                .moving
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Moving(Arc::downgrade(&self.inner))
        });
        // Not sent, the call and its count are dropped here.
        self.inner
            .calls
            .send((req, tx, tokio::time::Instant::now(), moving))
            .map_err(|_| "the bus connection has stopped".to_string())?;
        drop(m);
        Ok(rx)
    }

    pub async fn peers(&self) -> Result<Vec<Peer>, String> {
        let v = self.call(Request::Peers).await?;
        serde_json::from_value(v).map_err(|e| e.to_string())
    }

    /// Send; returns each message's `{id, to, delivered}`.
    pub async fn send(
        &self,
        to: &str,
        kind: Kind,
        body: &str,
        reply_to: Option<&str>,
        hop: u32,
    ) -> Result<Vec<Value>, String> {
        self.send_to(to, kind, body, reply_to, hop, None, None)
            .await
    }

    /// Send a request to a headless agent naming a repository (`repo`, a
    /// name from its list or an absolute path) and a worktree (`task`)
    /// (D110); as [`Bus::send`].
    pub async fn send_request(
        &self,
        to: &str,
        body: &str,
        hop: u32,
        repo: Option<&str>,
        task: Option<&str>,
    ) -> Result<Vec<Value>, String> {
        self.send_to(to, Kind::Request, body, None, hop, repo, task)
            .await
    }

    /// Any send with `repo` and `task`, unchecked here (tests: the broker
    /// refuses what it must).
    #[cfg(test)]
    pub(crate) async fn send_to_raw(
        &self,
        to: &str,
        kind: Kind,
        body: &str,
        reply_to: Option<&str>,
        repo: Option<&str>,
        task: Option<&str>,
    ) -> Result<Vec<Value>, String> {
        self.send_to(to, kind, body, reply_to, 0, repo, task).await
    }

    #[allow(clippy::too_many_arguments)]
    async fn send_to(
        &self,
        to: &str,
        kind: Kind,
        body: &str,
        reply_to: Option<&str>,
        hop: u32,
        repo: Option<&str>,
        task: Option<&str>,
    ) -> Result<Vec<Value>, String> {
        // The session it goes as: this handle's only one, else the
        // member's (whose session doesn't move under a plain handle's
        // turn, #520).
        let from = match &self.only_as {
            Some(s) => s.to_string(),
            None => self.session(),
        };
        let v = self
            .call(Request::Send {
                to: to.into(),
                kind,
                body: body.into(),
                reply_to: reply_to.map(str::to_string),
                hop,
                repo: repo.map(str::to_string),
                task: task.map(str::to_string),
            })
            .await?;
        let sent = v.as_array().cloned().unwrap_or_default();
        if kind == Kind::Cancel {
            if let Some(r) = reply_to {
                self.inner.outstanding.lock().unwrap().remove(r);
            }
        }
        if kind == Kind::Request {
            let turn = self.turn_of(&from);
            let mut o = self.inner.outstanding.lock().unwrap();
            for s in &sent {
                if s["kind"] == "headless" {
                    if let Some(id) = s["id"].as_str() {
                        o.insert(
                            id.to_string(),
                            Sent {
                                session: from.clone(),
                                turn,
                                tries: 0,
                            },
                        );
                    }
                }
            }
        }
        Ok(sent)
    }

    /// A turn of `session` starts: requests it sends from now on are this
    /// turn's. Each session counts its own, so a turn in one tab never
    /// makes another tab's running turn's requests an earlier turn's
    /// (#520). Only for a session whose stops call off its turn's requests
    /// ([`Bus::cancel_turn`]): each session counted is remembered while
    /// the member lives.
    pub fn begin_turn(&self, session: &str) {
        *self
            .inner
            .turns
            .lock()
            .unwrap()
            .entry(session.to_string())
            .or_default() += 1;
    }

    /// `session`'s turn running now (or last run), for
    /// [`Bus::cancel_turn`]: read when the turn is stopped, since another
    /// may begin before the cancels go.
    pub fn turn_of(&self, session: &str) -> u64 {
        self.inner
            .turns
            .lock()
            .unwrap()
            .get(session)
            .copied()
            .unwrap_or_default()
    }

    /// The requests this member sent headless agents that aren't answered
    /// yet (nor cancelled).
    pub fn outstanding(&self) -> Vec<String> {
        let mut v: Vec<String> = self
            .inner
            .outstanding
            .lock()
            .unwrap()
            .keys()
            .cloned()
            .collect();
        v.sort();
        v
    }

    /// Those of [`Bus::outstanding`] that `session` sent during its turn
    /// `turn` ([`Bus::turn_of`]), and those it sent earlier whose cancel
    /// the broker didn't take ([`Bus::cancel`]).
    pub fn outstanding_in(&self, session: &str, turn: u64) -> Vec<String> {
        let mut v: Vec<String> = self
            .inner
            .outstanding
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, s)| s.session == session && (s.turn == turn || s.tries > 0))
            .map(|(id, _)| id.clone())
            .collect();
        v.sort();
        v
    }

    /// Call off request `id`, which this member sent: a headless agent
    /// serving it stops, and one still waiting is dropped. It's forgotten
    /// once the broker took the cancel ([`Bus::send`]), or answered. One
    /// whose cancel didn't get through ([`unsent`]: not on the bus, no
    /// answer, the connection lost), sent as the session that sent it,
    /// stays, for that session's next stop to try again
    /// ([`Bus::cancel_turn`]), up to [`CANCEL_TRIES`] in all; a response
    /// to it meanwhile forgets it, and the broker refuses a cancel of a
    /// request already answered. A refusal (by the broker, or here by
    /// [`Bus::as_session`]) isn't tried again, and a cancel sent as
    /// another session never counts for this one's (#527).
    pub async fn cancel(&self, id: &str) -> Result<(), String> {
        self.cancel_counted(id).await.map_err(|(e, _)| e)
    }

    /// [`Bus::cancel`], saying of a failure whether the request's next
    /// stop tries again.
    async fn cancel_counted(&self, id: &str) -> Result<(), (String, bool)> {
        let from = match &self.only_as {
            Some(s) => s.to_string(),
            None => self.session(),
        };
        let Err(e) = self.send("", Kind::Cancel, "", Some(id), 0).await else {
            return Ok(());
        };
        let mut again = false;
        if unsent(&e) {
            let mut o = self.inner.outstanding.lock().unwrap();
            if let Some(s) = o.get_mut(id).filter(|s| s.session == from) {
                s.tries += 1;
                again = s.tries < CANCEL_TRIES;
                if !again {
                    o.remove(id);
                }
            }
        }
        Err((e, again))
    }

    /// Call off the requests in [`Bus::outstanding_in`] for `session`'s
    /// turn `turn`, and `session`'s earlier ones whose cancel didn't get
    /// through: those cancelled ([`Bus::call_off_turn`]).
    pub async fn cancel_turn(&self, session: &str, turn: u64) -> Vec<String> {
        self.call_off_turn(session, turn).await.done
    }

    /// [`Bus::cancel_turn`], saying too which it couldn't call off. Other
    /// turns' go on, and other sessions'. Each cancel goes only as
    /// `session`, the requests' sender ([`Bus::as_session`]): the broker
    /// takes a cancel only from it, and one made once the member has moved
    /// on is refused here, never sent as another session (#520). A front
    /// end whose member moves queues this before any move away from
    /// `session`.
    pub async fn call_off_turn(&self, session: &str, turn: u64) -> CallOff {
        let me = self.as_session(session);
        let mut out = CallOff::default();
        for id in self.outstanding_in(session, turn) {
            match me.cancel_counted(&id).await {
                Ok(()) => out.done.push(id),
                Err((_, true)) => out.again.push(id),
                Err((_, false)) => out.failed.push(id),
            }
        }
        out
    }

    /// Whether a model already read message `id` ([`Bus::wait`],
    /// [`Bus::read_inbox`]): it's handled, and starts no turn, wherever
    /// else it waits (#407).
    pub fn taken(&self, id: &str) -> bool {
        self.inner.taken.lock().unwrap().iter().any(|t| t == id)
    }

    /// What `bus_inbox` shows the model: the messages to this session not
    /// yet handled. The responses and progress notes among them that
    /// answer requests in `mine` (those the reading session sent) are its
    /// to read now, at most `cap` of them: each is returned in
    /// [`InboxRead::taken`], taken provisionally, for the session to
    /// [`Bus::commit`] once the model has them, or [`Bus::release`]
    /// (#407, #410). The rest of its own replies are left for the next
    /// read ([`InboxRead::more`]). Replies to other requests are listed
    /// but not taken; a request stays for its own turn.
    pub async fn read_inbox(&self, mine: &[String], cap: usize) -> Result<InboxRead, String> {
        let all = self.inbox(None).await?;
        let mut out = InboxRead::default();
        for m in all {
            let own = takes_mine(None, Some(mine), &m);
            if own && out.taken.len() >= cap {
                out.more += 1;
                continue;
            }
            if own {
                if self.hold(&m) {
                    out.taken.push(m.id.clone());
                }
            } else if takes(None, &m) {
                out.others += 1;
            }
            out.list.push(m);
        }
        Ok(out)
    }

    /// Hold `m`, which a model's read returned, until it is committed or
    /// released; false if it is held or taken already.
    fn hold(&self, m: &Message) -> bool {
        if self.taken(&m.id) {
            return false;
        }
        let mut p = self.inner.provisional.lock().unwrap();
        if p.contains_key(&m.id) {
            return false;
        }
        // Delivered here before: a copy went to `incoming`. Otherwise one
        // arriving later is dropped as a repeat.
        let copied = !remember(&self.inner, &m.id);
        p.insert(m.id.clone(), (m.clone(), copied));
        true
    }

    /// The replies `ids`, which a model read, reached it: handled,
    /// acknowledged, and marked taken so they start no turn
    /// ([`Bus::taken`]). The acknowledgement goes on its own, so a turn
    /// stopped meanwhile can't leave one marked but unacknowledged.
    pub fn commit(&self, ids: &[String]) {
        for id in ids {
            let held = self.inner.provisional.lock().unwrap().remove(id);
            if let Some((m, _)) = held {
                settled(&self.inner, &m);
            }
            take(&self.inner, id);
            let b = self.clone();
            let id = id.clone();
            tokio::spawn(async move {
                let _ = b.ack(&id).await;
            });
        }
    }

    /// The replies `ids`, which a model's read returned, never reached it
    /// (its turn stopped first): each is unhandled again, and starts its
    /// turn as any reply does. One whose only copy the read had goes to
    /// [`Bus::incoming`].
    pub fn release(&self, ids: &[String]) {
        for id in ids {
            let held = self.inner.provisional.lock().unwrap().remove(id);
            if let Some((m, false)) = held {
                let _ = self.inner.incoming_tx.send(m);
            }
        }
    }

    /// Request `id` was sent by `session`, which reads its replies itself
    /// while it lives ([`Bus::claimant`]).
    pub fn claim(&self, id: &str, session: &str) {
        self.inner
            .claims
            .lock()
            .unwrap()
            .insert(id.to_string(), session.to_string());
    }

    /// Request `id`'s sender no longer reads its replies.
    pub fn unclaim(&self, id: &str) {
        self.inner.claims.lock().unwrap().remove(id);
    }

    /// The live session that sent request `id`, when one claimed it.
    pub fn claimant(&self, id: &str) -> Option<String> {
        self.inner.claims.lock().unwrap().get(id).cloned()
    }

    pub async fn inbox(&self, session: Option<&str>) -> Result<Vec<Message>, String> {
        let v = self
            .call(Request::Inbox {
                session: session.map(str::to_string),
            })
            .await?;
        serde_json::from_value(v).map_err(|e| e.to_string())
    }

    /// Where message `id`, which this session sent or was sent, is now
    /// (#408).
    pub async fn message_state(&self, id: &str) -> Result<super::protocol::Status, String> {
        let v = self.call(Request::Status { id: id.into() }).await?;
        serde_json::from_value(v).map_err(|e| e.to_string())
    }

    /// Mark a message handled. It's remembered as dealt with, whether the
    /// broker takes this or not: delivered again (the acknowledgement lost
    /// with the connection), it's acknowledged again, not handled again
    /// (#527).
    pub async fn ack(&self, id: &str) -> Result<(), String> {
        remember_in(&self.inner.acked, id);
        self.call(Request::Ack { id: id.into() }).await.map(|_| ())
    }

    pub async fn pause(&self, on: bool) -> Result<(), String> {
        self.call(Request::Pause { on }).await.map(|_| ())
    }

    /// Change what peers see; kept for the next join too. A name asked for
    /// is answered with the name given.
    #[allow(clippy::too_many_arguments)]
    pub async fn update(&self, change: Change) -> Result<String, String> {
        // What this member is here changes only once the broker took it, so
        // a refused change leaves the two agreeing (#512). The session
        // itself is changed by the connection as the answer comes, before
        // the change stops counting as on its way (#518).
        let answer = self.queue(Request::Update {
            session: change.session.clone(),
            name: change.name.clone(),
            title: change.title.clone(),
            project: change.project.clone(),
            agent: change.agent.clone(),
            model: change.model.clone(),
            busy: change.busy,
            running: change.running,
            queued: change.queued,
        })?;
        let v = reply(answer, self.inner.opts.call_timeout()).await?;
        {
            let mut m = self.inner.member.lock().unwrap();
            if let Some(t) = &change.title {
                m.title = Some(t.clone());
            }
            if let Some(p) = &change.project {
                m.project = p.clone();
            }
            if let Some(a) = &change.agent {
                m.agent = a.clone();
            }
            if let Some(x) = &change.model {
                m.model = x.clone();
            }
            if let Some(b) = change.busy {
                m.busy = b;
            }
            if let Some(n) = change.running {
                m.running = n;
            }
            if let Some(n) = change.queued {
                m.queued = n;
            }
        }
        let name = v["name"].as_str().unwrap_or_default().to_string();
        if !name.is_empty() {
            if change.name.is_some() {
                self.inner.member.lock().unwrap().name = Some(name.clone());
            }
            self.inner.status.send_replace(Joined::On(name.clone()));
        }
        Ok(name)
    }

    /// Hand message `id` back: forgotten as seen, so the broker's next
    /// delivery of it (when this member is on its session again) is taken,
    /// not dropped as a repeat. For a UI that took a message for a session
    /// it couldn't keep it for (#512).
    pub fn forget(&self, id: &str) {
        self.inner.seen.lock().unwrap().retain(|s| s != id);
        // Handed back, it isn't dealt with, whatever was acknowledged.
        self.inner.acked.lock().unwrap().retain(|s| s != id);
    }

    /// Have the broker hand over again what waits for this member's session,
    /// and take what was handed back meanwhile ([`Bus::forget`]); what
    /// this member still holds is dropped as a repeat (#512). For a UI
    /// whose member just moved, or tried to: what it handed back while it
    /// thought it was elsewhere comes again.
    pub async fn redeliver(&self) {
        let Ok(v) = self.call(Request::Inbox { session: None }).await else {
            return;
        };
        let Ok(waiting) = serde_json::from_value::<Vec<Message>>(v) else {
            return;
        };
        for m in waiting {
            dispatch(&self.inner, m);
        }
    }

    /// Wait up to `timeout` for a response or progress note (to `reply_to`
    /// when given), or, with `reply_to` an ask's id, its answer. It's
    /// handled once taken: acknowledged, and not also passed to
    /// [`Bus::incoming`].
    pub async fn wait(&self, timeout: Duration, reply_to: Option<&str>) -> Option<Message> {
        let m = self.wait_for(timeout, reply_to, None).await?;
        self.commit(std::slice::from_ref(&m.id));
        Some(m)
    }

    /// [`Bus::wait`] for a model's `bus_wait`: with no `reply_to`, only a
    /// reply to a request in `mine` (those its session sent), so sessions
    /// sharing this member never take each other's (#410). What it returns
    /// is taken provisionally: the session [`Bus::commit`]s it once the
    /// model has it, or [`Bus::release`]s it.
    pub async fn wait_mine(
        &self,
        timeout: Duration,
        reply_to: Option<&str>,
        mine: &[String],
    ) -> Option<Message> {
        self.wait_for(timeout, reply_to, Some(mine)).await
    }

    async fn wait_for(
        &self,
        timeout: Duration,
        reply_to: Option<&str>,
        mine: Option<&[String]>,
    ) -> Option<Message> {
        let (tx, rx) = oneshot::channel();
        self.inner.waiters.lock().unwrap().push(Waiter {
            reply_to: reply_to.map(str::to_string),
            mine: mine.map(<[String]>::to_vec),
            tx,
        });
        // A reply given to this wait but not read, because it timed out or
        // was dropped, isn't lost: it goes to `incoming`.
        let mut guard = WaitGuard {
            rx: Some(rx),
            bus: self.clone(),
        };
        // One that came before the wait began, and is still unhandled
        // (#407): a copy went to `incoming` too.
        if let Ok(pending) = self.inbox(None).await {
            for m in pending {
                if takes_mine(reply_to, mine, &m) && self.hold(&m) {
                    return Some(m);
                }
            }
        }
        let rx = guard.rx.as_mut().expect("set above");
        let r = tokio::time::timeout(timeout, rx)
            .await
            .ok()
            .and_then(Result::ok);
        guard.rx = None;
        self.inner
            .waiters
            .lock()
            .unwrap()
            .retain(|w| !w.tx.is_closed());
        let m = r?;
        // Given to this wait alone: no copy in `incoming`.
        self.inner
            .provisional
            .lock()
            .unwrap()
            .insert(m.id.clone(), (m.clone(), false));
        Some(m)
    }
}

/// A wait's receiver until the wait returns: dropped with a reply in it
/// (the wait timed out as the reply came, or its turn stopped), the reply
/// goes to [`Bus::incoming`], unless a read holds or took it.
struct WaitGuard {
    rx: Option<oneshot::Receiver<Message>>,
    bus: Bus,
}

impl Drop for WaitGuard {
    fn drop(&mut self) {
        let Some(mut rx) = self.rx.take() else { return };
        rx.close();
        if let Ok(m) = rx.try_recv() {
            let held = self
                .bus
                .inner
                .provisional
                .lock()
                .unwrap()
                .contains_key(&m.id);
            if !held && !self.bus.taken(&m.id) {
                let _ = self.bus.inner.incoming_tx.send(m);
            }
        }
        self.bus
            .inner
            .waiters
            .lock()
            .unwrap()
            .retain(|w| !w.tx.is_closed());
    }
}

/// What [`Bus::read_inbox`] read.
#[derive(Clone, Debug, Default)]
pub struct InboxRead {
    /// What to show the model.
    pub list: Vec<Message>,
    /// The replies taken provisionally, to commit or release.
    pub taken: Vec<String>,
    /// The reading session's own replies left for the next read.
    pub more: usize,
    /// Replies listed that answer requests the session didn't send: not
    /// taken.
    pub others: usize,
}

/// What a stop called off ([`Bus::call_off_turn`]).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CallOff {
    /// Called off.
    pub done: Vec<String>,
    /// Not called off: the cancel didn't get through, and the session's
    /// next stop tries again.
    pub again: Vec<String>,
    /// Not called off, and not tried again.
    pub failed: Vec<String>,
}

/// Whether call error `e` means the call didn't get through (not on the
/// bus, no answer in time, the connection lost or stopped), not that it
/// was refused.
fn unsent(e: &str) -> bool {
    e.starts_with("not on the bus")
        || e.starts_with("the bus connection")
        || e.starts_with("the bus didn't answer")
}

/// What [`Bus::update`] changes.
#[derive(Clone, Debug, Default)]
pub struct Change {
    pub session: Option<String>,
    pub name: Option<String>,
    pub title: Option<String>,
    pub project: Option<String>,
    pub agent: Option<String>,
    pub model: Option<String>,
    pub busy: Option<bool>,
    /// A headless agent's requests running and waiting (D110).
    pub running: Option<u32>,
    pub queued: Option<u32>,
}

/// Remember `id` as seen; false if it already was.
fn remember(inner: &Inner, id: &str) -> bool {
    remember_in(&inner.seen, id)
}

/// Add `id` to `ids`, the most recent [`SEEN`] kept; false if it was
/// there.
fn remember_in(ids: &Mutex<VecDeque<String>>, id: &str) -> bool {
    let mut ids = ids.lock().unwrap();
    if ids.iter().any(|s| s == id) {
        return false;
    }
    ids.push_back(id.to_string());
    while ids.len() > SEEN {
        ids.pop_front();
    }
    true
}

/// Mark `id` taken by a model's read ([`Bus::taken`]).
fn take(inner: &Inner, id: &str) {
    let mut taken = inner.taken.lock().unwrap();
    if taken.iter().any(|t| t == id) {
        return;
    }
    taken.push_back(id.to_string());
    while taken.len() > SEEN {
        taken.pop_front();
    }
}

/// Whether a wait for replies (to `reply_to` when given) takes `m`: a
/// response or progress note, or an answer to exactly the ask it waits
/// on. An ask, and an answer to anything else, go to `incoming`, so a
/// model's `bus_wait` never sees them (D101).
fn takes(reply_to: Option<&str>, m: &Message) -> bool {
    match m.kind {
        Kind::Request | Kind::Ask | Kind::Cancel => false,
        Kind::Answer => reply_to.is_some() && m.reply_to.as_deref() == reply_to,
        Kind::Progress | Kind::Response => {
            reply_to.is_none_or(|r| m.reply_to.as_deref() == Some(r))
        }
    }
}

/// [`takes`], and with no `reply_to`, `mine` given, only a reply to one of
/// those requests (#410).
fn takes_mine(reply_to: Option<&str>, mine: Option<&[String]>, m: &Message) -> bool {
    takes(reply_to, m)
        && (reply_to.is_some()
            || mine.is_none_or(|mine| m.reply_to.as_ref().is_some_and(|r| mine.contains(r))))
}

/// A response settles the outstanding request it answers.
fn settled(inner: &Inner, m: &Message) {
    if m.kind == Kind::Response {
        if let Some(r) = &m.reply_to {
            inner.outstanding.lock().unwrap().remove(r);
        }
    }
}

/// Give a delivered message to a waiter for it, else to `incoming`. A
/// repeat is dropped; one acknowledged here already ([`Bus::ack`]) is
/// acknowledged again, since the broker delivers it again only when it
/// didn't get that (#527). One still waiting or running here isn't
/// acknowledged: it's acknowledged once dealt with. Nor is a request: the
/// broker leaves out one that's answered (#518), so one it delivers again
/// wasn't, whatever was acknowledged (its answer didn't get through), and
/// it stays in the mailbox to come again.
fn dispatch(inner: &Inner, m: Message) {
    if m.kind != Kind::Request && inner.acked.lock().unwrap().iter().any(|a| *a == m.id) {
        let (tx, _) = oneshot::channel();
        let _ = inner.calls.send((
            Request::Ack { id: m.id },
            tx,
            tokio::time::Instant::now(),
            None,
        ));
        return;
    }
    if !remember(inner, &m.id) {
        return;
    }
    settled(inner, &m);
    if m.kind != Kind::Request {
        let mut waiters = inner.waiters.lock().unwrap();
        let i = waiters.iter().position(|w| w.takes(&m));
        if let Some(i) = i {
            let w = waiters.remove(i);
            if let Err(m) = w.tx.send(m) {
                drop(waiters);
                let _ = inner.incoming_tx.send(m);
            }
            return;
        }
    }
    let _ = inner.incoming_tx.send(m);
}

async fn read_line<R: tokio::io::AsyncBufRead + Unpin>(r: &mut R) -> io::Result<Option<String>> {
    let mut buf = Vec::new();
    let n = (&mut *r)
        .take(MAX_FRAME as u64 + 1)
        .read_until(b'\n', &mut buf)
        .await?;
    if n == 0 {
        return Ok(None);
    }
    if buf.len() > MAX_FRAME {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "line too long"));
    }
    Ok(Some(String::from_utf8_lossy(&buf).trim_end().to_string()))
}

/// Connect to the broker in `dir`, after checking it is this user's.
async fn connect(dir: &std::path::Path) -> io::Result<(UnixStream, super::protocol::Registration)> {
    let reg = read_registration(dir)?;
    let stream = UnixStream::connect(dir.join(super::SOCKET)).await?;
    if fs::peer_uid(stream.as_raw_fd())? != fs::euid() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "the bus socket belongs to another user",
        ));
    }
    Ok((stream, reg))
}

/// Ask the broker in `dir` to stop for `version`, and wait until it has.
async fn replace(dir: &std::path::Path, reg: &super::protocol::Registration, version: &str) {
    if let Ok(mut s) = UnixStream::connect(dir.join(super::SOCKET)).await {
        let mut l = serde_json::to_string(&serde_json::json!({
            "op": "shutdown", "token": reg.token, "version": version
        }))
        .unwrap_or_default();
        l.push('\n');
        let _ = s.write_all(l.as_bytes()).await;
        let mut r = BufReader::new(s);
        let _ = tokio::time::timeout(Duration::from_secs(2), read_line(&mut r)).await;
    }
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < deadline {
        if read_registration(dir).map_or(true, |r| r.token != reg.token) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// Start a broker in `dir` unless one starts meanwhile, and connect.
async fn start(
    dir: &std::path::Path,
    opts: &Options,
) -> io::Result<(UnixStream, super::protocol::Registration)> {
    let Some(program) = super::program() else {
        return Err(io::Error::other("no Telchar program to start the bus with"));
    };
    let lock_path = dir.join(super::START_LOCK);
    let lock = tokio::task::spawn_blocking(move || -> io::Result<std::fs::File> {
        use std::os::unix::fs::OpenOptionsExt;
        let f = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(&lock_path)?;
        let deadline = std::time::Instant::now() + START_TIMEOUT;
        while !fs::try_lock(&f) {
            if std::time::Instant::now() >= deadline {
                return Err(io::Error::other("another process is starting the bus"));
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        Ok(f)
    })
    .await
    .map_err(io::Error::other)??;
    // Someone else may have started it while we waited.
    if let Ok(c) = connect(dir).await {
        drop(lock);
        return Ok(c);
    }
    let mut cmd = std::process::Command::new(program);
    cmd.arg(super::CHILD_ARG)
        .arg("--dir")
        .arg(dir)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .env_remove(crate::SERVER_TOKEN_VAR);
    if let Some(h) = &opts.home {
        cmd.env("HOME", h)
            .env_remove("XDG_STATE_HOME")
            .env_remove("XDG_DATA_HOME")
            .env_remove("XDG_CONFIG_HOME")
            .env_remove("XDG_CACHE_HOME");
    }
    if let Some(s) = &opts.state_home {
        cmd.env("XDG_STATE_HOME", s);
    }
    {
        use std::os::unix::process::CommandExt;
        // Its own session: no terminal's signals reach it.
        // SAFETY: setsid is async-signal-safe.
        unsafe {
            cmd.pre_exec(|| {
                libc::setsid();
                Ok(())
            });
        }
    }
    let mut child = cmd.spawn()?;
    let deadline = tokio::time::Instant::now() + START_TIMEOUT;
    let r = loop {
        if let Ok(c) = connect(dir).await {
            break Ok(c);
        }
        if let Ok(Some(status)) = child.try_wait() {
            // Exited at once: another broker took the lock, or it failed.
            if let Ok(c) = connect(dir).await {
                break Ok(c);
            }
            break Err(io::Error::other(format!(
                "the bus broker exited ({status})"
            )));
        }
        if tokio::time::Instant::now() >= deadline {
            break Err(io::Error::other("the bus broker didn't start in time"));
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    // Reap it when it exits, so it never lingers as a zombie.
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    drop(lock);
    r
}

/// A call sent on the connection, waiting for its reply ([`run`]).
struct Pending {
    tx: oneshot::Sender<Result<Value, String>>,
    made: tokio::time::Instant,
    /// The session it moves the member to, for a change of session.
    to: Option<String>,
    /// That change's count on [`Inner::moving`], dropped with this.
    _moving: Option<Moving>,
}

/// One connection, from finding the broker to a welcome.
async fn open(
    inner: &Inner,
) -> Result<
    (
        BufReader<tokio::net::unix::OwnedReadHalf>,
        tokio::net::unix::OwnedWriteHalf,
        String,
    ),
    String,
> {
    let opts = &inner.opts;
    let dir = match &opts.dir {
        Some(d) => d.clone(),
        None => super::dir().map_err(|e| format!("the bus directory: {e}"))?,
    };
    let (stream, reg) = match connect(&dir).await {
        Ok((s, reg)) if newer(&opts.version, &reg.version) => {
            // An older broker makes way for this newer Telchar.
            drop(s);
            replace(&dir, &reg, &opts.version).await;
            if !opts.start {
                return Err("no session is on the bus".into());
            }
            start(&dir, opts).await.map_err(|e| e.to_string())?
        }
        Ok(c) => c,
        Err(_) if opts.start => start(&dir, opts).await.map_err(|e| e.to_string())?,
        Err(_) => return Err("no session is on the bus".into()),
    };
    if reg.protocol != PROTOCOL {
        return Err(format!(
            "the bus is run by Telchar {} (protocol {}), which this one ({}) can't talk to; restart this session after upgrading",
            reg.version, reg.protocol, opts.version
        ));
    }
    let (r, mut w) = stream.into_split();
    let mut r = BufReader::new(r);
    let member = inner.member.lock().unwrap().clone();
    let hello = Hello {
        op: "hello".into(),
        protocol: PROTOCOL,
        version: opts.version.clone(),
        token: reg.token.clone(),
        member,
    };
    let mut l = serde_json::to_string(&hello).map_err(|e| e.to_string())?;
    l.push('\n');
    w.write_all(l.as_bytes()).await.map_err(|e| e.to_string())?;
    let first = tokio::time::timeout(Duration::from_secs(5), read_line(&mut r))
        .await
        .map_err(|_| "the bus didn't answer".to_string())?
        .map_err(|e| e.to_string())?
        .ok_or("the bus closed the connection")?;
    match serde_json::from_str::<Frame>(&first) {
        Ok(Frame::Welcome { name, .. }) => Ok((r, w, name)),
        Ok(Frame::Bye { reason }) => Err(reason),
        _ => Err("the bus sent something unexpected".into()),
    }
}

async fn run(inner: std::sync::Weak<Inner>, mut calls: mpsc::UnboundedReceiver<Call>) {
    let mut backoff = Duration::from_millis(100);
    loop {
        let Some(me) = inner.upgrade() else { return };
        let opened = open(&me).await;
        let (mut r, mut w, name) = match opened {
            Ok(x) => x,
            Err(why) => {
                me.status.send_replace(Joined::Off(why.clone()));
                let reconnect = me.opts.reconnect;
                drop(me);
                // Calls made while off fail at once.
                let until = tokio::time::Instant::now() + backoff;
                loop {
                    tokio::select! {
                        c = calls.recv() => match c {
                            Some((_, tx, _, _)) => { let _ = tx.send(Err(format!("not on the bus: {why}"))); }
                            None => return,
                        },
                        _ = tokio::time::sleep_until(until) => break,
                    }
                }
                if !reconnect {
                    // One try only: keep failing calls until dropped.
                    while let Some((_, tx, _, _)) = calls.recv().await {
                        let _ = tx.send(Err(format!("not on the bus: {why}")));
                    }
                    return;
                }
                backoff = (backoff * 2).min(Duration::from_secs(5));
                continue;
            }
        };
        backoff = Duration::from_millis(100);
        me.status.send_replace(Joined::On(name));
        let (call_timeout, silent_limit) = (me.opts.call_timeout(), me.opts.silent_limit());
        let reconnect = me.opts.reconnect;
        drop(me);
        // Each call sent and not yet answered: where its reply goes, when
        // it was made, and whether it changes the member's session.
        let mut pending: HashMap<u64, Pending> = HashMap::new();
        let mut next: u64 = 1;
        let lost = loop {
            // The longest the broker has owed an answer: past
            // [`SILENT_LIMIT`], it stays connected but isn't answering, and
            // only a new connection tells whether it's still there (#520).
            // What it delivered and nobody acknowledged stays in its
            // mailbox, and comes again on the next join.
            let silent = pending
                .values()
                .map(|p| p.made)
                .min()
                .map(|made| made + silent_limit)
                // A member that doesn't join again keeps its connection:
                // the broker may answer yet, and calls go again then.
                .filter(|_| reconnect);
            tokio::select! {
                _ = async {
                    match silent {
                        Some(at) => tokio::time::sleep_until(at).await,
                        None => std::future::pending().await,
                    }
                } => break "the bus stopped answering".to_string(),
                c = calls.recv() => {
                    let Some((req, tx, made, moving)) = c else { return };
                    // A broker that owes an answer past a call's time limit
                    // isn't answering: a call made meanwhile fails at once,
                    // unsent, rather than waiting its own full limit behind
                    // it, until the broker answers again (#518).
                    if pending.values().any(|p| p.made.elapsed() >= call_timeout) {
                        let _ = tx.send(Err(DIDNT_ANSWER.into()));
                        continue;
                    }
                    let to = match &req {
                        Request::Update { session: Some(s), .. } => Some(s.clone()),
                        _ => None,
                    };
                    let rid = next;
                    next += 1;
                    let mut l = match serde_json::to_string(&Envelope { rid, request: req }) {
                        Ok(l) => l,
                        Err(e) => { let _ = tx.send(Err(e.to_string())); continue; }
                    };
                    l.push('\n');
                    if w.write_all(l.as_bytes()).await.is_err() {
                        let _ = tx.send(Err("the bus connection was lost".into()));
                        break "the bus connection was lost".to_string();
                    }
                    pending.insert(rid, Pending { tx, made, to, _moving: moving });
                }
                l = read_line(&mut r) => {
                    let l = match l {
                        Ok(Some(l)) => l,
                        _ => break "the bus connection was lost".to_string(),
                    };
                    match serde_json::from_str::<Frame>(&l) {
                        Ok(Frame::Reply(rep)) => {
                            if let Some(p) = pending.remove(&rep.rid) {
                                if let (true, Some(to)) = (rep.ok, &p.to) {
                                    // A change of session the broker made
                                    // after its caller gave up on it: joining
                                    // again, as the session the member has
                                    // here, puts the two back in step (#518).
                                    if p.tx.is_closed() {
                                        break "the bus answered a change of session too late".to_string();
                                    }
                                    // Made here before it stops counting as
                                    // on its way, so no call checked in
                                    // between goes as the old session.
                                    let Some(me) = inner.upgrade() else { return };
                                    let mut m = me.member.lock().unwrap();
                                    m.session = to.clone();
                                    // A new session starts from its own name.
                                    m.name = None;
                                }
                                let _ = p.tx.send(if rep.ok { Ok(rep.data) } else { Err(rep.error.unwrap_or_default()) });
                            }
                        }
                        Ok(Frame::Deliver { message }) => {
                            let Some(me) = inner.upgrade() else { return };
                            dispatch(&me, message);
                        }
                        Ok(Frame::Bye { reason }) => break reason,
                        _ => {}
                    }
                }
            }
        };
        for (_, p) in pending.drain() {
            let _ = p.tx.send(Err("the bus connection was lost".into()));
        }
        let Some(me) = inner.upgrade() else { return };
        me.status.send_replace(Joined::Off(lost));
        if !me.opts.reconnect {
            drop(me);
            while let Some((_, tx, _, _)) = calls.recv().await {
                let _ = tx.send(Err("not on the bus".into()));
            }
            return;
        }
        drop(me);
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// A member for a session.
pub fn session_member(
    session: &str,
    title: Option<&str>,
    project: &str,
    agent: &str,
    model: &str,
    accepts: bool,
) -> Member {
    Member {
        role: super::Role::Session,
        session: session.to_string(),
        name: None,
        title: title.map(str::to_string),
        project: project.to_string(),
        agent: agent.to_string(),
        model: model.to_string(),
        pid: std::process::id(),
        busy: false,
        accepts,
        kind: None,
        repositories: Vec::new(),
        running: 0,
        queued: 0,
    }
}

/// A made-up id for an observer.
pub fn transient_id(prefix: &str) -> String {
    format!("{prefix}-{}-{}", now_ms(), crate::paths::random_token(6))
}

/// The most requests a session remembers sending ([`Reads::mine`]).
const MINE: usize = 512;

/// A session's own side of reading the bus (#407, #410): the requests it
/// sent, which it claims while it lives ([`Bus::claim`]) and whose
/// replies alone its model's reads take, and the replies a read took that
/// aren't committed yet. Dropped, as when its turn is stopped and the
/// session thrown away, it releases what it holds and its claims.
#[derive(Default)]
pub struct Reads {
    bus: Option<Bus>,
    session: String,
    mine: VecDeque<String>,
    held: Vec<String>,
}

impl Reads {
    /// The requests sent, oldest first.
    pub fn mine(&self) -> Vec<String> {
        self.mine.iter().cloned().collect()
    }

    fn use_bus(&mut self, bus: &Bus, session: &str) {
        if self.bus.is_none() {
            self.bus = Some(bus.clone());
        }
        self.session = session.to_string();
    }

    /// Request `id` went out from `session` over `bus`.
    pub fn sent(&mut self, bus: &Bus, session: &str, id: &str) {
        self.use_bus(bus, session);
        bus.claim(id, session);
        self.mine.push_back(id.to_string());
        while self.mine.len() > MINE {
            if let Some(old) = self.mine.pop_front() {
                bus.unclaim(&old);
            }
        }
    }

    /// Reply `id`, taken provisionally by a read over `bus`.
    pub fn hold(&mut self, bus: &Bus, session: &str, id: &str) {
        self.use_bus(bus, session);
        self.held.push(id.to_string());
    }

    /// What the reads took reached the model: committed ([`Bus::commit`]).
    pub fn commit(&mut self) {
        let held = std::mem::take(&mut self.held);
        if let (Some(b), false) = (&self.bus, held.is_empty()) {
            b.commit(&held);
        }
    }

    /// What the reads took never reached the model: released
    /// ([`Bus::release`]).
    pub fn release(&mut self) {
        let held = std::mem::take(&mut self.held);
        if let (Some(b), false) = (&self.bus, held.is_empty()) {
            b.release(&held);
        }
    }
}

impl Drop for Reads {
    fn drop(&mut self) {
        self.release();
        if let Some(b) = &self.bus {
            for id in &self.mine {
                // Only this session's claim: a later one may have taken it.
                if b.claimant(id).as_deref() == Some(self.session.as_str()) {
                    b.unclaim(id);
                }
            }
        }
    }
}
