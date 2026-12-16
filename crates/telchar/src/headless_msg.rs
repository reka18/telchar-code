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

    /// The repository it names (D110): the bus request's `repo`, or a
    /// tailbus request's first lines ([`peer::named`]).
    pub(crate) fn repo(&self) -> Option<String> {
        match self {
            Msg::Bus(m) => m.repo.clone(),
            Msg::Tailbus(m) if m.kind == TbKind::Request => peer::named(&m.body).repo,
            Msg::Tailbus(_) => None,
        }
    }

    /// The task it names (D110), as [`Msg::repo`].
    pub(crate) fn task(&self) -> Option<String> {
        match self {
            Msg::Bus(m) => m.task.clone(),
            Msg::Tailbus(m) if m.kind == TbKind::Request => peer::named(&m.body).task,
            Msg::Tailbus(_) => None,
        }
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
}

impl Carry {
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
    /// answers, and reads its replies itself (#410), if any: the local
    /// bus's.
    pub(crate) fn claimed_elsewhere(&self, m: &Msg, own: &str) -> Option<String> {
        let Msg::Bus(m) = m else { return None };
        let by = self.b.as_ref()?.claimant(m.reply_to.as_deref()?)?;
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
    pub(crate) fn cancels(&self) -> Arc<bus::ask::Cancels> {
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

/// Take what tailbus delivers (D126): an answer goes to the ask waiting
/// for it, a cancel marks its request called off (and, with `called_off`,
/// takes it out of the line), an ask is logged (nobody here can answer
/// it; it lapses), a progress note is logged, and every message that
/// starts a turn goes to `work`, once each (tailbus delivers at least
/// once).
pub(crate) fn route_tailbus(
    mut rx: tokio::sync::mpsc::UnboundedReceiver<peer::Event>,
    asks: Arc<tailbus_asks::Asks>,
    cancels: Arc<bus::ask::Cancels>,
    called_off: Option<tokio::sync::mpsc::UnboundedSender<String>>,
    work: tokio::sync::mpsc::UnboundedSender<Msg>,
) {
    tokio::spawn(async move {
        let mut seen = std::collections::HashSet::new();
        while let Some(e) = rx.recv().await {
            let m = match e {
                peer::Event::Message(m) => m,
                peer::Event::Paused(why) => {
                    crate::headless::log(format!("tailbus: {why}"));
                    continue;
                }
                peer::Event::Refused(why) => {
                    crate::headless::log(why);
                    continue;
                }
                peer::Event::TooOld => {
                    crate::headless::log(peer::TOO_OLD);
                    continue;
                }
            };
            if !seen.insert(m.id.clone()) {
                continue;
            }
            if asks.deliver(&m) {
                continue;
            }
            match m.kind {
                TbKind::Cancel => {
                    if let Some(r) = &m.reply_to {
                        crate::headless::log(format!("{} called off request {r}", m.from));
                        cancels.cancel(r);
                        if let Some(c) = &called_off {
                            let _ = c.send(r.clone());
                        }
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
                    if work.send(Msg::Tailbus(*m)).is_err() {
                        return;
                    }
                }
                _ => crate::headless::log(format!(
                    "{} from {} isn't handled: {}",
                    m.kind.as_str(),
                    m.from,
                    m.body.lines().next().unwrap_or("")
                )),
            }
        }
    });
}
