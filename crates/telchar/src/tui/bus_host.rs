//! The UI on the local bus (see `telchar_core::bus`): one member per
//! UI, which follows the session shown. A request or a response from
//! another session starts a turn when the session is idle and waits its
//! turn otherwise; a progress note is shown. `/bus` looks and changes
//! what peers see.
//!
//! What the bus hands the UI comes on the UI's own channel, not a tab's,
//! so it's handled in the tab shown, whose session the member is,
//! whichever tabs were closed since Telchar started (#512).

use super::app::Entry;
use super::bridge::Ev;
use super::Runner;
use telchar_core::bus::{self, client, Joined, Kind, Message};
use telchar_core::relayed;
use telchar_core::session::Session;

/// The `/bus` help.
pub const HELP: &str =
    "/bus — this session on the local bus: its name, the other sessions, and messages waiting
/bus name NAME — what other sessions call this one
/bus pause — take no new requests (they wait) · /bus resume";

/// How the transcript shows a message that starts a turn, live; a
/// reload shows the same ([`telchar_core::relayed`], #144, D123).
pub(super) fn shown(m: &Message) -> String {
    bus::relayed(m).shown()
}

impl Runner {
    /// Join the bus as the session now shown, unless it's turned off.
    pub(super) fn join_bus(&mut self) {
        if self.bus.is_some() || !bus::enabled(&self.loaded.config) {
            return;
        }
        let Some(s) = &self.session else { return };
        let mut member = client::session_member(
            &s.id,
            s.title.as_deref(),
            &s.cwd.display().to_string(),
            &s.agent.id,
            &s.model_spec,
            true,
        );
        // Interactive, or background when the phone host runs it (D92):
        // either may send work to a headless agent (D101).
        member.kind = Some(
            if std::env::var_os(telchar_core::host::BACKGROUND_ENV).is_some() {
                bus::SessionKind::Background
            } else {
                bus::SessionKind::Interactive
            },
        );
        let b = bus::Bus::join(member, client::Options::default());
        // The UI's own channel, handled in the tab shown: a tab's would end
        // with the tab, and every message after it with it (#512).
        if let Some(mut rx) = b.incoming() {
            let tx = self.tabs.main();
            tokio::spawn(async move {
                while let Some(m) = rx.recv().await {
                    if tx.send(Ev::Bus(Box::new(m))).is_err() {
                        break;
                    }
                }
            });
        }
        {
            let mut w = b.watch();
            let tx = self.tabs.main();
            tokio::spawn(async move {
                loop {
                    let st = w.borrow_and_update().clone();
                    if tx.send(Ev::BusStatus(st)).is_err() {
                        break;
                    }
                    if w.changed().await.is_err() {
                        break;
                    }
                }
            });
        }
        // The UI's calls for its member, one after another (#512).
        let (q, jobs) = tokio::sync::mpsc::unbounded_channel::<BusJob>();
        tokio::spawn(run_jobs(jobs));
        self.bus_ops = Some(q);
        self.bus = Some(b.clone());
        if let Some(s) = self.session.as_mut() {
            s.set_bus(Some(b));
            s.bus_only_as_self();
        }
    }

    /// Give a session being installed the bus, and tell the bus when the
    /// session shown, its title, agent or model changed
    /// ([`Runner::bus_move`]). Its bus tools act only while the member is
    /// on it (#512).
    pub(super) fn bus_follow(&mut self, s: &mut Session) {
        let Some(b) = &self.bus else { return };
        s.set_bus(Some(b.clone()));
        s.bus_only_as_self();
        // A tab not shown (its turn ended, say) moves nothing: the tab
        // shown settles where the member is (#512).
        if self.background {
            return;
        }
        let details = Details::of(s);
        self.bus_move(s.id.clone(), Some(details));
    }

    /// Put the member on the session shown, if nothing holds it where it
    /// is ([`Runner::bus_move`]). From a tab not shown, nothing: the tab
    /// shown does it when told (`Ev::RelayedNext`).
    pub(super) fn bus_settle(&mut self) {
        if self.background || self.session_id.is_empty() {
            return;
        }
        let details = self.session.as_ref().map(Details::of);
        self.bus_move(self.session_id.clone(), details);
    }

    /// The session the member is on, or was last asked to move to: the
    /// moves go in order ([`Runner::bus_spawn`]).
    fn bus_on(&self) -> Option<String> {
        let b = self.bus.as_ref()?;
        Some(
            self.bus_seen
                .as_ref()
                .map_or_else(|| b.session(), |k| k.0.clone()),
        )
    }

    /// Whether the member must stay on `session` (#512). The broker takes
    /// a request's answer, progress note or ask, an ask's answer and an
    /// acknowledgement only from the session the message was sent to, and
    /// a turn's own sends and waits go as the member's session. So it
    /// stays while the tab of that session runs a turn (or is stopping
    /// one), while a closed tab's turn is still being stopped, and while
    /// an ask from an agent is shown or its answer is on its way.
    fn bus_held(&self, session: &str) -> bool {
        self.bus_closing.contains(session)
            || self.bus_asked.open() > 0
            || self
                .tab_states()
                .iter()
                .any(|(id, _, busy)| id == session && *busy)
    }

    /// Move the member to `target`, the session shown, unless what it's on
    /// holds it ([`Runner::bus_held`]): then the move waits, and messages to
    /// `target` wait in the bus's mailbox, delivered once it's made. A
    /// turn's end, a stop, a closed tab's turn stopped and a switch of tab
    /// try again. Moves and every other call the UI makes for the member
    /// go in order, so an answer sent for one session never goes after a
    /// move to the next.
    fn bus_move(&mut self, target: String, details: Option<Details>) {
        let Some(b) = self.bus.clone() else { return };
        let Some(current) = self.bus_on() else { return };
        if current == target {
            self.bus_pending = false;
            self.bus_adopt();
            let Some(d) = details else { return };
            let key = d.key(&target);
            if self.bus_seen.as_ref() == Some(&key) {
                return;
            }
            let first = self.bus_seen.is_none();
            self.bus_seen = Some(key);
            if first {
                // It joined as this session, with these.
                return;
            }
            let change = d.change(None);
            self.bus_spawn(async move {
                let _ = b.update(change).await;
            });
            return;
        }
        if self.bus_held(&current) {
            self.bus_pending = true;
            return;
        }
        self.bus_pending = false;
        // What waits for the last session goes back to the bus's mailbox,
        // and comes again when the member is on that session again.
        self.bus_hand_back_all();
        let change = match details {
            Some(d) => {
                self.bus_seen = Some(d.key(&target));
                d.change(Some(target))
            }
            None => {
                // Not the whole key: the turn's end sends the rest.
                self.bus_seen = Some((target.clone(), None, String::new(), String::new()));
                client::Change {
                    session: Some(target),
                    ..Default::default()
                }
            }
        };
        self.bus_spawn(async move {
            let _ = b.update(change).await;
        });
    }

    /// The UI closes: wait a moment for the calls still queued for its
    /// member (answers, acknowledgements) to go (#512).
    pub(super) async fn bus_drain(&self) {
        let Some(q) = &self.bus_ops else { return };
        let (done, gone) = tokio::sync::oneshot::channel();
        if q.send(Box::pin(async move {
            let _ = done.send(());
        }))
        .is_ok()
        {
            let _ = tokio::time::timeout(JOB_DRAIN, gone).await;
        }
    }

    /// Run `f`, a call the UI makes for its member, after every one before
    /// it: moves, answers and acknowledgements arrive in the order made
    /// (#512).
    pub(super) fn bus_spawn(&self, f: impl std::future::Future<Output = ()> + Send + 'static) {
        match &self.bus_ops {
            Some(q) => {
                let _ = q.send(Box::pin(f));
            }
            None => {
                tokio::spawn(f);
            }
        }
    }

    pub(super) fn on_bus_status(&mut self, st: Joined) {
        self.app.bus_name = match st {
            Joined::On(n) => Some(n),
            _ => None,
        };
    }

    /// A message from another session.
    ///
    /// The member is on one session at a time, the tab shown's or one a
    /// background tab's turn holds (#512). One for the session it's on is
    /// taken: for the tab shown, as ever; for a background tab, kept for
    /// it until it's shown, except what can't wait (a cancel stops the
    /// turn serving its request, an ask is shown now, a progress note
    /// said). One for any other session (the member moved since, or its
    /// tab closed) is handed back to the bus, which delivers it again
    /// when the member is on that session again.
    pub(super) fn on_bus(&mut self, m: Message) {
        let on = self.bus_on();
        let left = m.to != self.session_id;
        if on.as_deref() != Some(m.to.as_str()) || (left && !self.tab_open(&m.to)) {
            self.bus_hand_back(&m.id);
            return;
        }
        // Copies of replies the model read don't count toward the cap.
        self.bus_purge_taken();
        if self.bus_taken(&m) {
            return;
        }
        match m.kind {
            Kind::Progress => {
                let first = m.body.lines().next().unwrap_or("").to_string();
                let tab = self.bus_tab_label(&m.to, left);
                self.app
                    .notice(format!("⇄ {} (progress{tab}): {first}", m.from_name));
                if let Some(b) = self.bus.clone() {
                    let id = m.id.clone();
                    self.bus_spawn(async move {
                        let _ = b.ack(&id).await;
                    });
                }
            }
            Kind::Ask => self.show_bus_ask(m, left),
            Kind::Cancel => {
                // A request its sender called off: dropped if it's still
                // waiting here; a turn serving it stops, in whichever tab
                // runs it, as tailbus's does (#510, #512). Not answered:
                // the cancel answered it.
                let id = m.reply_to.clone().unwrap_or_default();
                let before = self.bus_queue.len() + self.bus_kept.len();
                self.bus_queue.retain(|(_, q)| q.id != id);
                self.bus_kept.retain(|(_, q)| q.id != id);
                self.app.bus_waiting = self.bus_queue.len();
                if self.bus_queue.len() + self.bus_kept.len() != before {
                    self.app
                        .notice(format!("⇄ {} called off its request", m.from_name));
                }
                if let Some((session, _)) = self.bus_running.as_ref().filter(|(_, r)| r.id == id) {
                    self.tailbus_answered.insert(&bus::Transport, &id);
                    self.app.notice(format!(
                        "⇄ {} called off its request; stopping its turn",
                        m.from_name
                    ));
                    if *session == self.session_id {
                        let _ = self.tx.send(Ev::BusCalledOff(id.clone()));
                    } else if let Some(tx) = &self.bus_running_tx {
                        let _ = tx.send(Ev::BusCalledOff(id.clone()));
                    }
                }
                if let Some(b) = self.bus.clone() {
                    let ids = [m.id.clone(), id];
                    self.bus_spawn(async move {
                        for i in ids {
                            let _ = b.ack(&i).await;
                        }
                    });
                }
            }
            Kind::Answer => {
                // Only an agent's withdrawal of an ask comes here, or its
                // taking back the answer given to one (#245), which the
                // prompt's asker says as for any answer taken back.
                if let Some(why) = self.bus_asked.withdraw(&m) {
                    self.app.notice(format!(
                        "⇄ {} stopped waiting for your answer: {why}",
                        m.from_name
                    ));
                } else {
                    self.bus_asked.revoke(&m);
                }
                if let Some(b) = self.bus.clone() {
                    let id = m.id.clone();
                    self.bus_spawn(async move {
                        let _ = b.ack(&id).await;
                    });
                }
            }
            Kind::Request | Kind::Response => {
                if self.bus_queue.iter().any(|(_, q)| q.id == m.id)
                    || self.bus_kept.iter().any(|(_, q)| q.id == m.id)
                    || self.bus_running.as_ref().is_some_and(|(_, r)| r.id == m.id)
                {
                    return;
                }
                // Too far along its chain, or too many waiting: no turn
                // (D125). A request is answered at once; a response is
                // shown, as a progress note is. A response to this
                // session's own request is never turned away by the cap:
                // the broker sends one only to the session that asked,
                // once (#397).
                let own = m.kind == Kind::Response
                    && relayed::own_response(&bus::Transport, None, m.reply_to.as_deref());
                let refusal = relayed::refuse_arrival(
                    &m.from_name,
                    m.kind.as_str(),
                    Some(m.hop),
                    self.relayed_waiting(),
                    own,
                );
                if let Some((why, line)) = refusal {
                    let first = m.body.lines().next().unwrap_or("");
                    self.relayed_notice(match m.kind {
                        Kind::Request => line,
                        _ => format!("{line}\n⇄ {} ({}): {first}", m.from_name, m.kind.as_str()),
                    });
                    if let Some(b) = self.bus.clone() {
                        self.bus_spawn(async move {
                            if m.kind == Kind::Request {
                                // Below the chain's limit, so the asking
                                // session takes it.
                                let _ = b
                                    .send(
                                        "",
                                        Kind::Response,
                                        &why,
                                        Some(&m.id),
                                        relayed::answer_hop(m.hop),
                                    )
                                    .await;
                            }
                            let _ = b.ack(&m.id).await;
                        });
                    }
                    return;
                }
                let n = self.relayed_arrived();
                if left {
                    // For the background tab whose turn holds the member:
                    // it waits for that tab (#512).
                    self.bus_kept.push_back((n, m));
                    return;
                }
                self.bus_queue.push_back((n, m));
                self.app.bus_waiting = self.bus_queue.len();
                self.relayed_next();
            }
        }
    }

    /// Hand message `id` back to the bus (#512): not acknowledged, and
    /// forgotten as seen, so the broker's next delivery of it, once the
    /// member is on its session again, is taken.
    fn bus_hand_back(&self, id: &str) {
        if let Some(b) = &self.bus {
            b.forget(id);
        }
    }

    /// The member leaves its session (#512): every message waiting for it
    /// here goes back to the bus.
    fn bus_hand_back_all(&mut self) {
        let queue = std::mem::take(&mut self.bus_queue);
        let kept = std::mem::take(&mut self.bus_kept);
        for (_, m) in queue.iter().chain(kept.iter()) {
            self.bus_hand_back(&m.id);
        }
        self.app.bus_waiting = 0;
    }

    /// The tab of the session the member is on is shown (#512): what was
    /// kept for it while it was in the background waits in its queue now,
    /// in the order it came.
    fn bus_adopt(&mut self) {
        if self.bus_kept.is_empty() {
            return;
        }
        let mut all: Vec<_> = std::mem::take(&mut self.bus_queue).into();
        all.extend(std::mem::take(&mut self.bus_kept));
        all.sort_by_key(|(n, _)| *n);
        self.bus_queue = all.into();
        self.app.bus_waiting = self.bus_queue.len();
    }

    /// ` for tab "TITLE"`, when `left` (the message is for a background
    /// tab's session), else nothing.
    fn bus_tab_label(&self, session: &str, left: bool) -> String {
        if !left {
            return String::new();
        }
        let title = self
            .tab_title(session)
            .unwrap_or_else(|| super::tabs::NEW_SESSION_TITLE.to_string());
        format!(", for tab \"{}\"", super::display_safe(&title))
    }

    /// The sender of bus request `id`, served by the shown tab's turn,
    /// cancelled it: that turn stops (#512). Not answered.
    pub(super) async fn bus_called_off(&mut self, id: &str) {
        if self
            .bus_running
            .as_ref()
            .is_some_and(|(s, r)| r.id == id && *s == self.session_id)
        {
            self.bus_running = None;
            self.app.relayed_from = None;
            self.bus_busy(false);
            self.interrupt().await;
        }
    }

    /// Drop the replies waiting in the queue that the model read meanwhile
    /// with `bus_wait` or `bus_inbox` (#407): handled already, they start
    /// no turn, count toward no cap, and hold nothing up.
    pub(super) fn bus_purge_taken(&mut self) {
        if self.bus_queue.iter().any(|(_, q)| self.bus_taken(q)) {
            let queue = std::mem::take(&mut self.bus_queue);
            self.bus_queue = queue
                .into_iter()
                .filter(|(_, q)| !self.bus_taken(q))
                .collect();
            self.app.bus_waiting = self.bus_queue.len();
        }
    }

    /// Whether the model already read reply `m` with `bus_wait` or
    /// `bus_inbox` (#407): handled, so it starts no turn and isn't shown
    /// again. A request is never taken that way.
    fn bus_taken(&self, m: &Message) -> bool {
        m.kind != Kind::Request && self.bus.as_ref().is_some_and(|b| b.taken(&m.id))
    }

    /// A headless agent serving a request this session sent asks its user
    /// something (D101): shown with this session's own asker or
    /// questioner (on a phone with control of it too), whatever this
    /// session is doing, and the answer sent back. Nothing is saved as a
    /// rule here.
    /// One about a background tab's request (`left`) is shown now, in the
    /// tab shown, saying which tab's request it's about (#512).
    fn show_bus_ask(&mut self, m: Message, left: bool) {
        let Some(b) = self.bus.clone() else { return };
        let about = if left {
            let tab = self.bus_tab_label(&m.to, true);
            format!("the request{tab}")
        } else {
            "your request".to_string()
        };
        self.app.notice(format!(
            "⇄ {} asks you something about {about}",
            m.from_name
        ));
        self.bus_asked
            .show(b, m, self.asker.clone(), self.questioner.clone());
    }

    /// Start the next waiting message's turn, if the session is free.
    pub(super) fn bus_next(&mut self) {
        self.bus_purge_taken();
        if self.app.busy
            || self.task.is_some()
            || self.stopping
            || self.session.is_none()
            || self.relayed_running()
            || self.bus_paused
            || self.relayed_first() != Some(super::First::Bus)
            || !self.relayed_room()
        {
            return;
        }
        // A bus message is for one session: it starts only in that
        // session's tab, shown (#512).
        if self
            .bus_queue
            .front()
            .is_some_and(|(_, m)| m.to != self.session_id)
        {
            return;
        }
        let Some((n, m)) = self.bus_queue.pop_front() else {
            return;
        };
        self.app.bus_waiting = self.bus_queue.len();
        let Some(mut s) = self.session.take() else {
            self.bus_queue.push_front((n, m));
            return;
        };
        // `bus_receive`: whether this session takes requests from the sender.
        if m.kind == Kind::Request {
            let gate = s.gate_for_bus();
            let req = telchar_core::permission::Request {
                action: "bus_receive".into(),
                resources: vec![m.from_name.clone()],
                save: telchar_core::permission::literal_saves(std::slice::from_ref(&m.from_name)),
                title: format!(
                    "Take a request from {}: {}",
                    m.from_name,
                    m.body.lines().next().unwrap_or("")
                ),
                access: None,
            };
            gate.set_origin(Some(m.from_name.clone()));
            let allowed = tokio::task::block_in_place(|| gate.assert_receive(&req));
            gate.set_origin(None);
            if let Err(e) = allowed {
                self.session = Some(s);
                self.app
                    .notice(format!("⇄ refused a request from {}: {e}", m.from_name));
                if let Some(b) = self.bus.clone() {
                    let id = m.id.clone();
                    let hop = m.hop;
                    self.bus_spawn(async move {
                        let _ = b
                            .send(
                                "",
                                Kind::Response,
                                "Refused by the receiving session.",
                                Some(&id),
                                hop,
                            )
                            .await;
                        let _ = b.ack(&id).await;
                    });
                }
                self.relayed_next();
                return;
            }
        }
        self.app.entries.push(Entry::User(shown(&m)));
        self.app.start_turn();
        self.app.relayed_from = Some(m.from_name.clone());
        self.bus_running = Some((self.session_id.clone(), m.clone()));
        self.bus_running_tx = Some(self.tx.clone());
        self.bus_busy(true);
        let tap = self.remote_start(bus::relayed(&m).origin(), Some(&m.body));
        s.set_typed(&m.body);
        // A prompt from a person's foreground session is a use of this
        // one (D105, D106); an automation's or a background agent's isn't.
        if m.from_kind == Some(telchar_core::bus::protocol::SessionKind::Interactive) {
            s.touch_bucket();
        }
        let tx = self.tx.clone();
        let cwd = s.cwd.clone();
        self.task = Some(tokio::spawn(async move {
            let mut sink = super::bridge::turn_sink(tx.clone(), cwd, &tap);
            let result = s
                .prompt_from_bus(&m, &mut sink)
                .await
                .map_err(|e| format!("{e:#}"));
            let _ = tx.send(Ev::Done {
                result,
                session: Box::new(s),
            });
        }));
    }

    /// A turn ended: the message it answered is handled. Only the turn of
    /// the session it runs in counts: another tab's turn ending leaves it
    /// running. The caller starts the next message, once every transport
    /// has seen the turn end: started before, one would be taken as the
    /// turn that ended.
    pub(super) fn bus_turn_done(&mut self) {
        if let Some(m) = self.bus_take_running() {
            self.app.relayed_from = None;
            if let Some(b) = self.bus.clone() {
                self.bus_spawn(async move {
                    let _ = b.ack(&m.id).await;
                });
            }
            self.bus_busy(false);
        }
    }

    /// The bus message the running turn answers, taken, when that turn is
    /// the shown session's.
    fn bus_take_running(&mut self) -> Option<telchar_core::bus::Message> {
        if self
            .bus_running
            .as_ref()
            .is_some_and(|(s, _)| *s == self.session_id)
        {
            return self.bus_running.take().map(|(_, m)| m);
        }
        None
    }

    /// Tell request `m` its turn was stopped, unless a session here
    /// answered it already (its model did, with `bus_send`, #516), and
    /// mark it handled.
    fn bus_answer_stopped(&self, m: telchar_core::bus::Message) {
        let owed = self.tailbus_answered.insert(&bus::Transport, &m.id);
        if let Some(b) = self.bus.clone() {
            if !owed {
                self.bus_spawn(async move {
                    let _ = b.ack(&m.id).await;
                });
                return;
            }
            self.bus_spawn(async move {
                let _ = b
                    .send(
                        "",
                        Kind::Response,
                        "The session's user stopped this request before it finished.",
                        Some(&m.id),
                        m.hop,
                    )
                    .await;
                let _ = b.ack(&m.id).await;
            });
        }
    }

    /// The tab of `session` was closed: a bus message's turn running there
    /// is over. A request is told it was stopped; anything else is left in
    /// the bus's mailbox. `true` when one was.
    pub(super) fn bus_tab_closed(&mut self, session: &str) -> bool {
        if !self.bus_running.as_ref().is_some_and(|(s, _)| s == session) {
            return false;
        }
        if let Some((_, m)) = self.bus_running.take() {
            if m.kind == Kind::Request {
                self.bus_answer_stopped(m);
            }
        }
        self.bus_busy(false);
        true
    }

    /// The user stopped a turn. One answering a request answers it so;
    /// waiting messages hold until `/bus resume`, so the user has the
    /// session back.
    pub(super) fn bus_interrupted(&mut self) {
        if let Some(m) = self.bus_take_running() {
            self.app.relayed_from = None;
            if m.kind == Kind::Request {
                self.bus_answer_stopped(m);
            } else if let Some(b) = self.bus.clone() {
                self.bus_spawn(async move {
                    let _ = b.ack(&m.id).await;
                });
            }
            self.bus_busy(false);
        }
        // Replies the model read before the stop are handled: they hold
        // nothing up (#410).
        self.bus_purge_taken();
        if !self.bus_queue.is_empty() {
            self.bus_paused = true;
            self.app.notice(format!(
                "⇄ {} bus message(s) wait; /bus resume to take them.",
                self.bus_queue.len()
            ));
        }
    }

    /// Tell peers whether this session is busy.
    pub(super) fn bus_busy(&self, busy: bool) {
        if let Some(b) = self.bus.clone() {
            self.bus_spawn(async move {
                let _ = b
                    .update(client::Change {
                        busy: Some(busy),
                        ..Default::default()
                    })
                    .await;
            });
        }
    }

    /// `/bus …`.
    pub(super) fn bus_command(&mut self, args: &str) {
        let Some(b) = self.bus.clone() else {
            self.app.notice(if bus::enabled(&self.loaded.config) {
                "This session isn't on the bus yet."
            } else {
                "The bus is off (\"bus\": false or TELCHAR_BUS=0)."
            });
            return;
        };
        let mut words = args.split_whitespace();
        let verb = words.next().unwrap_or("");
        let arg = words.next().unwrap_or("").to_string();
        let tx = self.tx.clone();
        let say = move |m: String| {
            let _ = tx.send(Ev::Notice(m));
        };
        match verb {
            "" | "status" | "peers" => {
                tokio::spawn(async move {
                    let me = b.session();
                    let name = b.name().unwrap_or_else(|| "(joining)".into());
                    let peers = b.peers().await;
                    let inbox = b.inbox(None).await;
                    let mut out = format!("⇄ On the bus as {name}.");
                    match peers {
                        Ok(p) => {
                            out.push('\n');
                            out.push_str(&telchar_core::tool::bus::describe_peers(&me, &p));
                        }
                        Err(e) => out.push_str(&format!("\nThe bus didn't answer: {e}")),
                    }
                    if let Ok(i) = inbox {
                        out.push_str(&format!("\n{} message(s) waiting.", i.len()));
                    }
                    say(out);
                });
            }
            "name" if !arg.is_empty() && self.bus_on().as_deref() != Some(&self.session_id) => {
                self.app.notice(NOT_ON_BUS_TAB);
            }
            "name" if !arg.is_empty() => {
                self.bus_spawn(async move {
                    match b
                        .update(client::Change {
                            name: Some(arg),
                            ..Default::default()
                        })
                        .await
                    {
                        Ok(n) => say(format!("⇄ This session is now {n} on the bus.")),
                        Err(e) => say(format!("⇄ {e}")),
                    }
                });
            }
            "pause" | "resume" => {
                let on = verb == "pause";
                self.bus_paused = on;
                self.bus_spawn(async move {
                    match b.pause(on).await {
                        Ok(()) if on => say(
                            "⇄ Taking no new requests; they wait. /bus resume to take them.".into(),
                        ),
                        Ok(()) => say("⇄ Taking requests again.".into()),
                        Err(e) => say(format!("⇄ {e}")),
                    }
                });
                if !on {
                    self.relayed_next();
                }
            }
            "name" | "help" => self.app.notice(HELP),
            v => self.app.notice(unknown(v)),
        }
    }
}

/// A call the UI makes for its member ([`Runner::bus_spawn`]).
pub(super) type BusJob = std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>>;

/// How long one of the UI's calls for its member may take: two of the
/// client's calls (an answer and its acknowledgement), each given up after
/// 10 seconds.
const JOB_WAIT: std::time::Duration = std::time::Duration::from_secs(25);

/// How long each may take once one ran out of time, until one finishes in
/// time again: a broker that stopped answering doesn't make every move
/// waiting behind it take the full wait.
const JOB_WAIT_SLOW: std::time::Duration = std::time::Duration::from_secs(2);

/// How long closing waits for the calls still queued.
const JOB_DRAIN: std::time::Duration = std::time::Duration::from_secs(2);

/// Run the UI's calls for its member one after another (#512). Each runs on
/// a task of its own, so one that panics ends only itself; one that runs
/// out of time is stopped, and the next ones get less time until one
/// finishes in time.
async fn run_jobs(mut jobs: tokio::sync::mpsc::UnboundedReceiver<BusJob>) {
    let mut slow = false;
    while let Some(job) = jobs.recv().await {
        let wait = if slow { JOB_WAIT_SLOW } else { JOB_WAIT };
        let mut task = tokio::spawn(job);
        match tokio::time::timeout(wait, &mut task).await {
            Ok(_) => slow = false,
            Err(_) => {
                task.abort();
                slow = true;
            }
        }
    }
}

/// What `/bus name` says in a tab that isn't on the bus now (#512).
const NOT_ON_BUS_TAB: &str =
    "⇄ This tab isn't on the bus right now: another tab's turn holds Telchar's place on it. Its messages wait until that turn ends.";

/// What peers are told about a session: its title, folder, agent and model.
pub(super) struct Details {
    title: Option<String>,
    project: String,
    agent: String,
    model: String,
}

impl Details {
    fn of(s: &Session) -> Details {
        Details {
            title: s.title.clone(),
            project: s.cwd.display().to_string(),
            agent: s.agent.id.clone(),
            model: s.model_spec.clone(),
        }
    }

    /// What the UI keeps of what the bus last heard (`bus_seen`).
    fn key(&self, session: &str) -> (String, Option<String>, String, String) {
        (
            session.to_string(),
            self.title.clone(),
            self.agent.clone(),
            self.model.clone(),
        )
    }

    /// The member's change to these, moving to `session` when given.
    fn change(self, session: Option<String>) -> client::Change {
        client::Change {
            session,
            title: self.title,
            project: Some(self.project),
            agent: Some(self.agent),
            model: Some(self.model),
            ..Default::default()
        }
    }
}

/// What `/bus VERB` says for a verb it doesn't have (`share` and
/// `unshare` went with tailbus's bridges, D101).
fn unknown(verb: &str) -> String {
    format!(
        "⇄ /bus has no {:?} command.\n{HELP}",
        super::view::display_safe(verb)
    )
}

#[cfg(test)]
mod job_tests {
    use super::{run_jobs, BusJob, JOB_WAIT, JOB_WAIT_SLOW};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    fn job(f: impl std::future::Future<Output = ()> + Send + 'static) -> BusJob {
        Box::pin(f)
    }

    /// #512: a call that panics ends only itself, and one that never
    /// returns is stopped: those after it still run, in order, and a run
    /// of them that time out takes the short wait each, not the long one.
    #[tokio::test(start_paused = true)]
    async fn the_queue_outlives_a_panic_and_a_wedged_broker() {
        let (q, jobs) = tokio::sync::mpsc::unbounded_channel::<BusJob>();
        let worker = tokio::spawn(run_jobs(jobs));
        let ran = Arc::new(AtomicUsize::new(0));
        let start = tokio::time::Instant::now();
        q.send(job(async { panic!("a job that panics") })).unwrap();
        for _ in 0..3 {
            q.send(job(std::future::pending())).unwrap();
        }
        let (done, gone) = tokio::sync::oneshot::channel();
        let r = ran.clone();
        q.send(job(async move {
            r.fetch_add(1, Ordering::SeqCst);
            let _ = done.send(());
        }))
        .unwrap();
        gone.await.unwrap();
        assert_eq!(ran.load(Ordering::SeqCst), 1);
        // One long wait, then the short one for each of the other two.
        assert_eq!(start.elapsed(), JOB_WAIT + JOB_WAIT_SLOW * 2);
        drop(q);
        worker.await.unwrap();
    }
}

#[cfg(test)]
mod help_tests {
    use super::{unknown, HELP};

    #[test]
    fn share_and_unshare_are_gone() {
        for gone in ["share", "unshare", "bridge", "relay"] {
            assert!(!HELP.contains(gone), "{gone}: {HELP}");
        }
        let u = unknown("share");
        assert!(u.contains("/bus has no \"share\" command"), "{u}");
        assert!(u.ends_with(HELP), "{u}");
    }
}
