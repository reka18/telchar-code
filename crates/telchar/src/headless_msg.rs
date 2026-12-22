//! What a headless agent serves, over the local bus and, when it's on
//! there too, tailbus (D126): one message type for both ([`Msg`]), what
//! each transport does with one ([`Carry`]: acknowledge, answer, note
//! progress), and where a turn's asks go ([`Asking`]: the request's own
//! sender, over the transport it came by). `headless` runs the turns.
//!
//! Turns themselves go through `telchar_core::relayed` for both
//! transports (D123), so a tailbus request counts towards the agent's
//! limit on turns from other agents with the local bus's (D125), and is
//! never the user's intent for auto mode (D113).

use std::sync::Arc;
use telchar_core::bus::{self, Kind as BusKind};
use telchar_core::relayed;
use telchar_core::tailbus_asks;
use telchar_core::tailbus_peer::{self as peer, Kind as TbKind};

/// A message from another agent, over either transport.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Msg {
    Bus(bus::Message),
    Tailbus(peer::Incoming),
}

impl Msg {
    pub(crate) fn id(&self) -> &str {
        match self {
            Msg::Bus(m) => &m.id,
            Msg::Tailbus(m) => &m.id,
        }
    }

    /// Its sender: a session's name on the bus, `agent@machine` on tailbus.
    pub(crate) fn from(&self) -> &str {
        match self {
            Msg::Bus(m) => &m.from_name,
            Msg::Tailbus(m) => &m.from,
        }
    }

    pub(crate) fn kind(&self) -> &str {
        match self {
            Msg::Bus(m) => m.kind.as_str(),
            Msg::Tailbus(m) => m.kind.as_str(),
        }
    }

    /// The transport that carried it.
    pub(crate) fn carrier(&self) -> &'static dyn relayed::Transport {
        match self {
            Msg::Bus(_) => &bus::Transport,
            Msg::Tailbus(_) => &peer::Transport,
        }
    }

    /// Whether `cancels` holds this request as called off, on its own
    /// transport.
    pub(crate) fn cancelled(&self, cancels: &relayed::Cancels) -> bool {
        cancels.is_cancelled(self.carrier(), self.id())
    }

    /// Which transport carried it, for the log.
    pub(crate) fn via(&self) -> &'static str {
        match self {
            Msg::Bus(_) => "local",
            Msg::Tailbus(_) => "tailbus",
        }
    }

    pub(crate) fn is_request(&self) -> bool {
        match self {
            Msg::Bus(m) => m.kind == BusKind::Request,
            Msg::Tailbus(m) => m.kind == TbKind::Request,
        }
    }

    /// Whether it starts a turn: a request, a response, or (tailbus) a
    /// notice.
    pub(crate) fn starts_turn(&self) -> bool {
        match self {
            Msg::Bus(m) => matches!(m.kind, BusKind::Request | BusKind::Response),
            Msg::Tailbus(m) => peer::starts_turn(&m.kind),
        }
    }

    pub(crate) fn body(&self) -> &str {
        match self {
            Msg::Bus(m) => &m.body,
            Msg::Tailbus(m) => &m.body,
        }
    }

    pub(crate) fn first_line(&self) -> &str {
        self.body().lines().next().unwrap_or("")
    }

    /// What a request names (D110): the bus request's `repo` and `task`,
    /// or a tailbus request's first lines ([`peer::named`]), with the rest
    /// of its body; `Err` says why those lines can't be read.
    pub(crate) fn named(&self) -> Result<peer::Named, String> {
        match self {
            Msg::Bus(m) => Ok(peer::Named {
                repo: m.repo.clone(),
                task: m.task.clone(),
                rest: m.body.clone(),
            }),
            Msg::Tailbus(m) if m.kind == TbKind::Request => peer::named(&m.body),
            Msg::Tailbus(m) => Ok(peer::Named {
                rest: m.body.clone(),
                ..Default::default()
            }),
        }
    }

    /// The repository it names, when it names one readably.
    pub(crate) fn repo(&self) -> Option<String> {
        self.named().ok().and_then(|n| n.repo)
    }

    /// The task it names, when it names one readably.
    pub(crate) fn task(&self) -> Option<String> {
        self.named().ok().and_then(|n| n.task)
    }

    /// The request's own words, without the lines naming its repository
    /// and task: what its worktree is named from.
    pub(crate) fn request_text(&self) -> String {
        self.named()
            .map(|n| n.rest)
            .unwrap_or_else(|_| self.body().to_string())
    }
}

/// The agent on tailbus (D126): its server, its asks, and what it shares
/// between its sessions.
#[derive(Clone)]
pub(crate) struct Tailbus {
    pub(crate) mcp: Arc<telchar_core::mcp::Mcp>,
    pub(crate) server: String,
    pub(crate) asks: Arc<tailbus_asks::Asks>,
    /// The messages the agent answered, by any of its sessions: one
    /// already answered isn't answered again (on closing, say).
    pub(crate) answered: relayed::Answered,
    /// The requests its sessions sent over tailbus and wait on (#397).
    pub(crate) awaited: relayed::Awaited,
}

impl Tailbus {
    fn client(&self) -> Option<Arc<telchar_core::mcp::Client>> {
        self.mcp.client(&self.server)
    }
}

/// What carries the agent's messages: the local bus, and tailbus when
/// it's on there.
#[derive(Clone, Default)]
pub(crate) struct Carry {
    pub(crate) b: Option<bus::Bus>,
    pub(crate) tb: Option<Tailbus>,
    /// Where the agent says why its last request failed, for the
    /// dashboard (#451).
    pub(crate) failures: Option<std::path::PathBuf>,
}

impl Carry {
    /// Say a request's turn failed, and why, where the dashboard looks
    /// (#451); a failure to say it is logged, never fatal.
    pub(crate) fn failed(&self, reason: &str) {
        if let Some(p) = &self.failures {
            let f = telchar_core::agents::Failure::Request {
                reason: reason.to_string(),
            };
            if let Err(e) = telchar_core::agents::write_failure(p, &f) {
                crate::headless::log(format!("couldn't note that a request failed: {e}"));
            }
        }
    }

    /// A turn that started at `started` ended well: a failure said
    /// before it started is old news (#451); one a request running beside
    /// it said since stays.
    pub(crate) fn went_well(&self, started: std::time::SystemTime) {
        if let Some(p) = &self.failures {
            telchar_core::agents::clear_failure_before(p, started);
        }
    }

    pub(crate) fn bus(&self) -> Option<&bus::Bus> {
        self.b.as_ref()
    }

    /// Mark `m` handled: the bus's mailbox lets it go. tailbus took it
    /// when it was delivered.
    pub(crate) async fn ack(&self, m: &Msg) {
        if let (Msg::Bus(m), Some(b)) = (m, &self.b) {
            let _ = b.ack(&m.id).await;
        }
    }

    /// Answer request `m` with `text` (no turn ran) and mark it handled.
    pub(crate) async fn answer(&self, m: &Msg, text: &str) {
        match m {
            Msg::Bus(m) => {
                if let Some(b) = &self.b {
                    // Below the chain's limit, so the asking session takes
                    // it (D125).
                    let _ = b
                        .send(
                            "",
                            BusKind::Response,
                            text,
                            Some(&m.id),
                            relayed::answer_hop(m.hop),
                        )
                        .await;
                    let _ = b.ack(&m.id).await;
                }
            }
            Msg::Tailbus(m) => {
                let Some(tb) = &self.tb else { return };
                if !tb.answered.insert(&peer::Transport, &m.id) {
                    return;
                }
                if let Some(c) = tb.client() {
                    let _ = c.call_raw("msg_send", peer::answer_args(m, text)).await;
                }
            }
        }
    }

    /// Tell request `m`'s sender `note`, without answering it.
    pub(crate) async fn progress(&self, m: &Msg, note: &str) {
        match m {
            Msg::Bus(m) => {
                if let Some(b) = &self.b {
                    let _ = b
                        .send("", BusKind::Progress, note, Some(&m.id), m.hop)
                        .await;
                }
            }
            Msg::Tailbus(m) => {
                if let Some(c) = self.tb.as_ref().and_then(Tailbus::client) {
                    let _ = c.call_raw("msg_send", peer::progress_args(m, note)).await;
                }
            }
        }
    }

    /// Whether the agent's model already read reply `m` with `bus_wait` or
    /// `bus_inbox` (#407): it's handled, and starts no turn. A request
    /// never is, nor a tailbus message: only the runtime takes those.
    pub(crate) fn taken(&self, m: &Msg) -> bool {
        match m {
            Msg::Bus(m) => {
                m.kind != BusKind::Request && self.b.as_ref().is_some_and(|b| b.taken(&m.id))
            }
            Msg::Tailbus(_) => false,
        }
    }

    /// The live session other than `own` that sent the request reply `m`
    /// answers (#410): on the local bus, one that reads its replies
    /// itself; on tailbus (D126), a request's session still running
    /// (`live`), whose sessions record the requests they send. Its reply
    /// waits for it to end, then runs in the agent's own session.
    pub(crate) fn claimed_elsewhere(
        &self,
        m: &Msg,
        own: &str,
        live: &std::sync::Mutex<std::collections::HashSet<String>>,
    ) -> Option<String> {
        let by = match m {
            Msg::Bus(m) => self.b.as_ref()?.claimant(m.reply_to.as_deref()?)?,
            Msg::Tailbus(t) => {
                let by = self
                    .tb
                    .as_ref()?
                    .awaited
                    .sender(&peer::Transport, t.reply_to.as_deref()?)?;
                let running = live.lock().unwrap_or_else(|e| e.into_inner()).contains(&by);
                if !running {
                    return None;
                }
                by
            }
        };
        (by != own).then_some(by)
    }

    /// Whether `m`, which starts a turn, is turned away as it comes
    /// (D125), with `waiting` others waiting: `Some((answer, line))`. A
    /// response to a request the agent sent waits however many do (#397):
    /// the bus's broker vouches for its responses, and tailbus's are
    /// checked against the requests the agent's sessions sent.
    pub(crate) fn arrival(&self, m: &Msg, waiting: usize) -> Option<(String, String)> {
        match m {
            Msg::Bus(m) => {
                let own = m.kind == BusKind::Response
                    && relayed::own_response(&bus::Transport, None, m.reply_to.as_deref());
                relayed::refuse_arrival(&m.from_name, m.kind.as_str(), Some(m.hop), waiting, own)
            }
            Msg::Tailbus(m) => peer::arrival(m, self.tb.as_ref().map(|t| &t.awaited), waiting),
        }
    }

    /// The agent stops (#397): tailbus requests in `waiting` are answered
    /// "not taken" ([`relayed::CLOSED`]), unless answered already; local
    /// bus messages stay in its mailbox, for when the agent is back. The
    /// number answered.
    pub(crate) async fn answer_closed(&self, waiting: Vec<Msg>) -> usize {
        let Some(tb) = &self.tb else { return 0 };
        let tailbus: Vec<peer::Incoming> = waiting
            .into_iter()
            .filter_map(|m| match m {
                Msg::Tailbus(m) => Some(m),
                Msg::Bus(_) => None,
            })
            .collect();
        peer::answer_closed(tb.client().as_deref(), tailbus, &tb.answered).await
    }
}

/// Where a turn's asks go: the sender of the request it serves, over the
/// transport that request came by ([`relayed::asks::Router`]).
#[derive(Clone)]
pub(crate) struct Asking {
    pub(crate) bus: Arc<bus::ask::Asks>,
    pub(crate) tb: Option<Arc<tailbus_asks::Asks>>,
}

impl Asking {
    /// Asks for one request running beside others.
    pub(crate) fn child(&self) -> Asking {
        Asking {
            bus: self.bus.child(),
            tb: self.tb.as_ref().map(|t| t.child()),
        }
    }

    /// The session's asker and questioner.
    pub(crate) fn router(&self) -> Arc<relayed::asks::Router> {
        let mut routes: Vec<Arc<dyn relayed::asks::Route>> = vec![self.bus.clone()];
        if let Some(t) = &self.tb {
            routes.push(t.clone());
        }
        relayed::asks::Router::new(routes)
    }

    /// The requests called off, on either transport.
    pub(crate) fn cancels(&self) -> Arc<relayed::Cancels> {
        self.bus.cancels()
    }

    /// The turn that follows serves `m`: its asks go to its sender.
    pub(crate) fn begin(&self, m: &Msg) {
        match m {
            Msg::Bus(m) => self.bus.begin(m),
            Msg::Tailbus(m) => {
                if let Some(t) = &self.tb {
                    t.begin(m)
                }
            }
        }
    }

    pub(crate) fn end(&self) {
        self.bus.end();
        if let Some(t) = &self.tb {
            t.end();
        }
    }

    /// A grant for the session that a secret's guard covers is kept for
    /// no one: `gate` says which.
    pub(crate) fn set_guarded(&self, gate: &telchar_core::permission::Gate) {
        let g = gate.clone();
        self.bus.set_guarded(Box::new(move |a, r| g.guarded(a, r)));
        if let Some(t) = &self.tb {
            let g = gate.clone();
            t.set_guarded(Box::new(move |a, r| g.guarded(a, r)));
        }
    }
}

/// What a cancel names: its transport and the request's id.
pub(crate) type CalledOff = (&'static str, String);

/// The most message ids [`route_tailbus`] remembers, to drop a message
/// tailbus delivers twice, and the requests it remembers the senders of.
pub(crate) const SEEN_MAX: usize = 4096;

/// The last [`SEEN_MAX`] keys, oldest dropped first.
#[derive(Default)]
pub(crate) struct Recent<V> {
    order: std::collections::VecDeque<String>,
    map: std::collections::HashMap<String, V>,
}

impl<V> Recent<V> {
    /// Remember `k` with `v`: `false` when it was already.
    pub(crate) fn insert(&mut self, k: &str, v: V) -> bool {
        if self.map.contains_key(k) {
            return false;
        }
        if self.order.len() >= SEEN_MAX {
            if let Some(old) = self.order.pop_front() {
                self.map.remove(&old);
            }
        }
        self.order.push_back(k.to_string());
        self.map.insert(k.to_string(), v);
        true
    }

    pub(crate) fn get(&self, k: &str) -> Option<&V> {
        self.map.get(k)
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.map.len()
    }
}

/// The task taking what tailbus delivers: [`TailbusRoute::drain`] passes
/// on what it has before the agent answers what waits, as it stops.
pub(crate) struct TailbusRoute {
    stop: tokio::sync::oneshot::Sender<()>,
    done: tokio::sync::oneshot::Receiver<()>,
}

impl TailbusRoute {
    /// Pass on every event taken from tailbus and not handled yet, then
    /// stop: at most a second.
    pub(crate) async fn drain(self) {
        let _ = self.stop.send(());
        let _ = tokio::time::timeout(std::time::Duration::from_secs(1), self.done).await;
    }
}

/// Take what tailbus delivers (D126): an answer goes to the ask waiting
/// for it (only from the sender asked), a cancel marks its request called
/// off (and, with `called_off`, takes it out of the line) when its sender
/// sent that request over tailbus, an ask is logged (nobody here can
/// answer it; it lapses), a progress note is logged, and every message
/// that starts a turn goes to `work`, once each (tailbus delivers at least
/// once). The first wait that answers is logged as the agent being on
/// tailbus as `name`.
pub(crate) fn route_tailbus(
    mut rx: tokio::sync::mpsc::UnboundedReceiver<peer::Event>,
    asks: Arc<tailbus_asks::Asks>,
    cancels: Arc<relayed::Cancels>,
    called_off: Option<tokio::sync::mpsc::UnboundedSender<CalledOff>>,
    work: tokio::sync::mpsc::UnboundedSender<Msg>,
) -> TailbusRoute {
    let (stop, mut stopping) = tokio::sync::oneshot::channel::<()>();
    let (finished, done) = tokio::sync::oneshot::channel::<()>();
    tokio::spawn(async move {
        let mut seen: Recent<()> = Recent::default();
        // Each tailbus request's sender, by id: only it may cancel it.
        let mut senders: Recent<String> = Recent::default();
        let mut handle = |e: peer::Event| -> bool {
            let m = match e {
                peer::Event::Message(m) => m,
                peer::Event::Paused(why) => {
                    crate::headless::log(format!("tailbus: {why}"));
                    return true;
                }
                peer::Event::Refused(why) => {
                    crate::headless::log(why);
                    return true;
                }
                peer::Event::TooOld => {
                    crate::headless::log(peer::TOO_OLD);
                    return true;
                }
            };
            if !seen.insert(&m.id, ()) {
                return true;
            }
            match asks.deliver(&m) {
                tailbus_asks::Delivered::NotAnswer => {}
                tailbus_asks::Delivered::Taken => return true,
                tailbus_asks::Delivered::Ignored(why) => {
                    crate::headless::log(why);
                    return true;
                }
            }
            match m.kind {
                TbKind::Cancel => {
                    let Some(r) = &m.reply_to else { return true };
                    if senders.get(r) != Some(&m.from) {
                        crate::headless::log(format!(
                            "ignored {}'s cancel of request {r}: it didn't send that request over tailbus",
                            m.from
                        ));
                        return true;
                    }
                    crate::headless::log(format!("{} called off request {r}", m.from));
                    cancels.cancel(&peer::Transport, r);
                    if let Some(c) = &called_off {
                        let _ = c.send((relayed::Transport::name(&peer::Transport), r.clone()));
                    }
                }
                TbKind::Ask => crate::headless::log(format!(
                    "an ask from {} can't be shown here (headless); it will lapse",
                    m.from
                )),
                TbKind::Progress => crate::headless::log(format!(
                    "progress from {}: {}",
                    m.from,
                    m.body.lines().next().unwrap_or("")
                )),
                _ if peer::starts_turn(&m.kind) => {
                    if m.kind == TbKind::Request {
                        senders.insert(&m.id, m.from.clone());
                    }
                    if work.send(Msg::Tailbus(*m)).is_err() {
                        return false;
                    }
                }
                _ => crate::headless::log(format!(
                    "{} from {} isn't handled: {}",
                    m.kind.as_str(),
                    m.from,
                    m.body.lines().next().unwrap_or("")
                )),
            }
            true
        };
        loop {
            tokio::select! {
                e = rx.recv() => match e {
                    Some(e) => {
                        if !handle(e) {
                            break;
                        }
                    }
                    None => break,
                },
                _ = &mut stopping => {
                    // Stopping: what was taken already goes on, so it's
                    // answered.
                    while let Ok(e) = rx.try_recv() {
                        if !handle(e) {
                            break;
                        }
                    }
                    break;
                }
            }
        }
        let _ = finished.send(());
    });
    TailbusRoute { stop, done }
}

#[cfg(test)]
mod tests {
    use super::Recent;

    /// #451: a request's failed turn is said where the dashboard looks,
    /// and a turn that ends well forgets it; with nowhere to say it
    /// (not a `telchar headless` agent), nothing is written.
    #[test]
    fn a_failed_turn_is_noted_for_the_dashboard_and_a_good_one_clears_it() {
        use telchar_core::agents::{read_failure, Failure};
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(telchar_core::agents::LAST_FAILURE);
        let c = super::Carry {
            b: None,
            tb: None,
            failures: Some(file.clone()),
        };
        let why = "msg_1 from asker: HTTP 403: Model 'x' is not allowed";
        c.failed(why);
        assert_eq!(
            read_failure(&file),
            Some(Failure::Request { reason: why.into() })
        );
        // A turn that started before the failure was said (one running
        // beside it) leaves it.
        c.went_well(std::time::SystemTime::UNIX_EPOCH);
        assert!(read_failure(&file).is_some(), "said since that turn began");
        // One that started after: cleared.
        c.went_well(std::time::SystemTime::now());
        assert_eq!(read_failure(&file), None);
        let none = super::Carry {
            b: None,
            tb: None,
            failures: None,
        };
        none.failed(why);
        none.went_well(std::time::SystemTime::now());
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[test]
    fn recent_keeps_the_last_few_thousand() {
        let mut r: Recent<()> = Recent::default();
        for i in 0..super::SEEN_MAX + 10 {
            assert!(r.insert(&format!("m{i}"), ()));
        }
        assert_eq!(r.len(), super::SEEN_MAX);
        assert!(r.get("m0").is_none(), "the oldest went");
        assert!(!r.insert("m20", ()), "a recent one is still seen");
        assert!(r.insert("m0", ()), "a forgotten one is new again");
    }

    async fn on_tailbus() -> (super::Carry, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let mcp =
            telchar_core::mcp::Mcp::connect(&telchar_core::mcp::McpConfig::default(), dir.path())
                .await;
        let answered = telchar_core::relayed::Answered::default();
        let asks = telchar_core::tailbus_asks::Asks::new(
            mcp.clone(),
            "tailbus",
            None,
            "nobody",
            std::sync::Arc::default(),
            answered.clone(),
        );
        let c = super::Carry {
            b: None,
            tb: Some(super::Tailbus {
                mcp,
                server: "tailbus".into(),
                asks,
                answered,
                awaited: Default::default(),
            }),
            failures: None,
        };
        (c, dir)
    }

    fn response(reply_to: &str) -> super::Msg {
        super::Msg::Tailbus(telchar_core::tailbus_peer::Incoming {
            id: "01RESP".into(),
            kind: telchar_core::tailbus_peer::Kind::Response,
            from: "helper@far-mac".into(),
            to: "worker@this-mac".into(),
            owner: None,
            body: "here".into(),
            reply_to: Some(reply_to.into()),
            expects_reply: false,
            attachments: vec![],
            ask: None,
            answer: None,
        })
    }

    /// #410 for tailbus (D126): a response to a request a request's
    /// session sent waits for that session while it runs, then goes to
    /// the agent's own session; one for the agent's own session, or one
    /// nobody here recorded, isn't held.
    #[tokio::test]
    async fn a_reply_to_a_running_requests_session_is_parked_for_it() {
        let (c, _dir) = on_tailbus().await;
        let live = std::sync::Mutex::new(std::collections::HashSet::new());
        let tb = c.tb.as_ref().unwrap();
        tb.awaited
            .sent_by(&telchar_core::tailbus_peer::Transport, "01SENT1", "ses_req");
        tb.awaited
            .sent_by(&telchar_core::tailbus_peer::Transport, "01SENT2", "ses_own");
        let m = response("01SENT1");
        // Not running: nothing holds it.
        assert_eq!(c.claimed_elsewhere(&m, "ses_own", &live), None);
        live.lock().unwrap().insert("ses_req".to_string());
        assert_eq!(
            c.claimed_elsewhere(&m, "ses_own", &live).as_deref(),
            Some("ses_req")
        );
        live.lock().unwrap().insert("ses_own".to_string());
        assert_eq!(
            c.claimed_elsewhere(&response("01SENT2"), "ses_own", &live),
            None
        );
        assert_eq!(
            c.claimed_elsewhere(&response("01NOPE"), "ses_own", &live),
            None
        );
    }

    fn tb(
        id: &str,
        kind: telchar_core::tailbus_peer::Kind,
        from: &str,
        reply_to: Option<&str>,
    ) -> telchar_core::tailbus_peer::Event {
        telchar_core::tailbus_peer::Event::Message(Box::new(telchar_core::tailbus_peer::Incoming {
            id: id.into(),
            kind,
            from: from.into(),
            to: "worker@this-mac".into(),
            owner: None,
            body: "go".into(),
            reply_to: reply_to.map(str::to_string),
            expects_reply: true,
            attachments: vec![],
            ask: None,
            answer: None,
        }))
    }

    /// D126: a tailbus cancel calls off a request only when its sender
    /// sent that request over tailbus; another peer's cancel, or one
    /// naming a local bus request's id, calls off nothing. A message
    /// delivered twice goes on once.
    #[tokio::test]
    async fn only_a_requests_own_sender_cancels_it_over_tailbus() {
        use telchar_core::tailbus_peer::Kind;
        let (c, _dir) = on_tailbus().await;
        let cancels = std::sync::Arc::new(telchar_core::relayed::Cancels::default());
        let (etx, erx) = tokio::sync::mpsc::unbounded_channel();
        let (wtx, mut wrx) = tokio::sync::mpsc::unbounded_channel();
        let (ctx, mut crx) = tokio::sync::mpsc::unbounded_channel();
        let route = super::route_tailbus(
            erx,
            c.tb.as_ref().unwrap().asks.clone(),
            cancels.clone(),
            Some(ctx),
            wtx,
        );
        etx.send(tb("01R1", Kind::Request, "coord@far", None))
            .unwrap();
        etx.send(tb("01R1", Kind::Request, "coord@far", None))
            .unwrap();
        etx.send(tb("01C1", Kind::Cancel, "evil@near", Some("01R1")))
            .unwrap();
        etx.send(tb("01C2", Kind::Cancel, "coord@far", Some("busreq")))
            .unwrap();
        etx.send(tb("01C3", Kind::Cancel, "coord@far", Some("01R1")))
            .unwrap();
        route.drain().await;
        assert_eq!(wrx.try_recv().unwrap().id(), "01R1");
        assert!(wrx.try_recv().is_err(), "once");
        let tbt = &telchar_core::tailbus_peer::Transport;
        assert!(cancels.is_cancelled(tbt, "01R1"));
        assert!(!cancels.is_cancelled(&telchar_core::bus::Transport, "busreq"));
        assert!(!cancels.is_cancelled(tbt, "busreq"));
        assert_eq!(crx.try_recv().unwrap(), ("tailbus", "01R1".to_string()));
        assert!(crx.try_recv().is_err());
    }
}
