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
        self.bus = Some(b.clone());
        if let Some(s) = self.session.as_mut() {
            s.set_bus(Some(b));
        }
    }

    /// Give a session being installed the bus, and tell the bus when the
    /// session shown, its title, agent or model changed.
    pub(super) fn bus_follow(&mut self, s: &mut Session) {
        let Some(b) = &self.bus else { return };
        s.set_bus(Some(b.clone()));
        // A tab not shown (its turn ended, say) keeps the member where it
        // is: on the session shown (#512).
        if self.background {
            return;
        }
        let key = (
            s.id.clone(),
            s.title.clone(),
            s.agent.id.clone(),
            s.model_spec.clone(),
        );
        if self.bus_seen.as_ref() == Some(&key) {
            return;
        }
        let first = self.bus_seen.is_none();
        let switched = self.bus_seen.as_ref().is_some_and(|k| k.0 != key.0);
        self.bus_seen = Some(key);
        if first && b.session() == s.id {
            // It joined as this session, with these.
            return;
        }
        if switched {
            // Requests waiting for the last session stay for it.
            self.bus_queue.clear();
            self.app.bus_waiting = 0;
        }
        let change = client::Change {
            session: switched.then(|| s.id.clone()),
            title: s.title.clone(),
            project: Some(s.cwd.display().to_string()),
            agent: Some(s.agent.id.clone()),
            model: Some(s.model_spec.clone()),
            ..Default::default()
        };
        let b = b.clone();
        tokio::spawn(async move {
            let _ = b.update(change).await;
        });
    }

    /// Another tab is shown (#512): the member follows its session, as it
    /// does a session installed. One whose turn holds its session tells
    /// the bus its id now, and the rest once the turn gives it back.
    pub(super) fn bus_follow_shown(&mut self) {
        if self.bus.is_none() || self.session_id.is_empty() {
            return;
        }
        if let Some(mut s) = self.session.take() {
            self.bus_follow(&mut s);
            self.session = Some(s);
            return;
        }
        if self
            .bus_seen
            .as_ref()
            .is_some_and(|k| k.0 == self.session_id)
        {
            return;
        }
        // Requests waiting for the last session stay for it.
        self.bus_queue.clear();
        self.app.bus_waiting = 0;
        // Not the whole key: the turn's end sends the rest.
        self.bus_seen = Some((self.session_id.clone(), None, String::new(), String::new()));
        let change = client::Change {
            session: Some(self.session_id.clone()),
            ..Default::default()
        };
        if let Some(b) = self.bus.clone() {
            tokio::spawn(async move {
                let _ = b.update(change).await;
            });
        }
    }

    pub(super) fn on_bus_status(&mut self, st: Joined) {
        self.app.bus_name = match st {
            Joined::On(n) => Some(n),
            _ => None,
        };
    }

    /// A message from another session.
    pub(super) fn on_bus(&mut self, m: Message) {
        if m.to != self.session_id {
            // For a session no longer shown: it comes back when that one is.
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
                self.app
                    .notice(format!("⇄ {} (progress): {first}", m.from_name));
                if let Some(b) = self.bus.clone() {
                    let id = m.id.clone();
                    tokio::spawn(async move {
                        let _ = b.ack(&id).await;
                    });
                }
            }
            Kind::Ask => self.show_bus_ask(m),
            Kind::Cancel => {
                // A request its sender called off: dropped if it's still
                // waiting here. (A turn already serving it goes on.)
                let id = m.reply_to.clone().unwrap_or_default();
                let before = self.bus_queue.len();
                self.bus_queue.retain(|(_, q)| q.id != id);
                self.app.bus_waiting = self.bus_queue.len();
                if self.bus_queue.len() != before {
                    self.app
                        .notice(format!("⇄ {} called off its request", m.from_name));
                }
                if let Some(b) = self.bus.clone() {
                    let ids = [m.id.clone(), id];
                    tokio::spawn(async move {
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
                    tokio::spawn(async move {
                        let _ = b.ack(&id).await;
                    });
                }
            }
            Kind::Request | Kind::Response => {
                if self.bus_queue.iter().any(|(_, q)| q.id == m.id)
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
                        tokio::spawn(async move {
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
                self.bus_queue.push_back((n, m));
                self.app.bus_waiting = self.bus_queue.len();
                self.relayed_next();
            }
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
    fn show_bus_ask(&mut self, m: Message) {
        let Some(b) = self.bus.clone() else { return };
        self.app.notice(format!(
            "⇄ {} asks you something about your request",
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
                    tokio::spawn(async move {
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
                tokio::spawn(async move {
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

    /// Tell request `m` its turn was stopped, and mark it handled.
    fn bus_answer_stopped(&self, m: telchar_core::bus::Message) {
        if let Some(b) = self.bus.clone() {
            tokio::spawn(async move {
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
                tokio::spawn(async move {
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
            tokio::spawn(async move {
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
            "name" if !arg.is_empty() => {
                tokio::spawn(async move {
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
                tokio::spawn(async move {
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

/// What `/bus VERB` says for a verb it doesn't have (`share` and
/// `unshare` went with tailbus's bridges, D101).
fn unknown(verb: &str) -> String {
    format!(
        "⇄ /bus has no {:?} command.\n{HELP}",
        super::view::display_safe(verb)
    )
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
