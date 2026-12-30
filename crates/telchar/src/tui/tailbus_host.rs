//! The UI on tailbus (D91, `telchar_core::tailbus_peer`): when tailbus's
//! launcher (`tailbus @NAME telchar`) set `TAILBUS_AGENT`, the UI runs
//! tailbus's MCP server under that name and waits for messages itself. A
//! request, a response or a notice starts a turn in the session shown when
//! it's idle, and waits its turn otherwise, as local bus messages do; a
//! progress note is shown. A request always gets an answer.
//!
//! What the UI deals with that asks nothing back is marked handled on
//! tailbus (`msg_ack`, #507), as a headless agent's is (#505): tailbus
//! marks those itself only at the end of a turn it sees, and it sees none
//! of Telchar's. One that starts a turn is marked when its turn ends or is
//! stopped, never as it comes or while it waits; the rest once shown or
//! acted on. A request is marked by its answer, an ask by `ask_answer`,
//! and a message set aside unread ([`peer::refusal`]) not at all.

use super::app::Entry;
use super::bridge::Ev;
use super::Runner;
use telchar_core::permission::Reply;
use telchar_core::tailbus_asks as asks;
use telchar_core::tailbus_peer::{self as peer, Incoming, Kind};

/// What the UI's tailbus side carries on when `run` starts the UI again
/// in the same process, in another folder (#397): as on a switch of
/// session, nothing closed, so what waits isn't answered, and the
/// requests the sessions sent and the messages they answered stay known.
#[derive(Default)]
pub(super) struct Kept {
    pub(super) awaited: telchar_core::relayed::Awaited,
    pub(super) answered: telchar_core::relayed::Answered,
    pub(super) queue: std::collections::VecDeque<(u64, Incoming)>,
    pub(super) seen: std::collections::HashSet<String>,
    /// The arrival order goes on from here, so what was carried starts
    /// first.
    pub(super) seq: u64,
}

/// How the transcript shows a message that starts a turn, live, with the
/// files it came with listed after the body; a reload shows the same
/// ([`telchar_core::relayed`], #144, D123).
pub(super) fn shown(m: &Incoming) -> String {
    peer::relayed(m).shown()
}

impl Runner {
    /// Join tailbus under `TAILBUS_AGENT`, unless it's unset or turned
    /// off: start tailbus's MCP server (unless the user's config already
    /// runs one) and the loop that waits for messages.
    pub(super) async fn join_tailbus(&mut self) {
        if self.tailbus_agent.is_some() {
            return;
        }
        let name = match peer::agent(self.loaded.config.tailbus) {
            Ok(Some(n)) => n,
            Ok(None) => return,
            Err(e) => {
                self.app.error(e);
                return;
            }
        };
        let Some(s) = &self.session else { return };
        let model = s.model_spec.clone();
        let server = s.tailbus_server().unwrap_or(peer::SERVER).to_string();
        let billing = s.tailbus_billing();
        if let Err(e) = peer::join(
            &self.mcp,
            &self.loaded.config.mcp.servers,
            &name,
            &billing,
            &model,
            None,
        )
        .await
        {
            self.app.error(format!("tailbus: {e}"));
            return;
        }
        self.tailbus_agent = Some(name.clone());
        self.tailbus_model = Some(model);
        self.app.notice(format!(
            "On tailbus as {name}: other agents can reach this session."
        ));
        self.tailbus_server = Some(server.clone());
        // A failed ack is said, never waited on: the acker runs on its own.
        let failed = self.tx.clone();
        self.tailbus_acker = Some(peer::Acker::start(
            self.mcp.clone(),
            server.clone(),
            move |line| {
                let _ = failed.send(Ev::Notice(line));
            },
        ));
        let (wtx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        tokio::spawn(peer::wait_loop(self.mcp.clone(), server, wtx));
        // Messages carried from before a start in another folder (#397).
        self.relayed_next();
        let tx = self.tx.clone();
        tokio::spawn(async move {
            while let Some(e) = rx.recv().await {
                let ev = match e {
                    peer::Event::Message(m) => Ev::Tailbus(m),
                    peer::Event::Paused(why) => Ev::Notice(format!("tailbus: {why}")),
                    // Set aside unread: never marked handled, since nobody
                    // read it and tailbus would tell its sender it was
                    // (#507). It stays open there until it lapses.
                    peer::Event::Refused(why) => Ev::Notice(why),
                    peer::Event::TooOld => Ev::Notice(peer::TOO_OLD.into()),
                    // A session with a user ends the pause by typing: it
                    // shows nothing more (#505 is for headless agents).
                    peer::Event::Resumed => continue,
                };
                if tx.send(ev).is_err() {
                    break;
                }
            }
        });
    }

    /// Tell tailbus when the session's model changed (`model_set`).
    pub(super) fn tailbus_follow(&mut self) {
        let (Some(_), Some(s)) = (&self.tailbus_agent, &self.session) else {
            return;
        };
        if self.tailbus_model.as_deref() == Some(s.model_spec.as_str()) {
            return;
        }
        let model = s.model_spec.clone();
        self.tailbus_model = Some(model.clone());
        if let Some(c) = self
            .tailbus_server
            .as_deref()
            .and_then(|n| self.mcp.client(n))
        {
            tokio::spawn(async move {
                // An older tailbus has no model_set: nothing to update.
                let _ = c
                    .call_raw("model_set", serde_json::json!({"model": model}))
                    .await;
            });
        }
    }

    /// A message from another agent over tailbus.
    pub(super) async fn on_tailbus(&mut self, m: Incoming) {
        // Delivered at least once: a message already taken isn't run again.
        if !self.tailbus_seen.insert(m.id.clone()) {
            return;
        }
        if peer::starts_turn(&m.kind) {
            // Too many waiting: no turn (D125); tailbus carries no hop
            // count, so its messages are never too far along a chain here,
            // and a response to a request a session here sent is never
            // turned away by the cap (#397). The check is shared with a
            // headless agent on tailbus (D126). A request is answered at
            // once; anything else is shown, as a progress note is.
            if let Some((why, line)) =
                peer::arrival(&m, Some(&self.tailbus_awaited), self.relayed_waiting())
            {
                let first = m.body.lines().next().unwrap_or("").to_string();
                if m.kind == Kind::Request {
                    self.relayed_notice(line);
                    if let Some(c) = self
                        .tailbus_server
                        .as_deref()
                        .and_then(|n| self.mcp.client(n))
                    {
                        tokio::spawn(async move {
                            let _ = c.call_raw("msg_send", peer::answer_args(&m, &why)).await;
                        });
                    }
                } else {
                    self.relayed_notice(format!(
                        "{line}\n⇄ {} ({}): {first}",
                        m.from,
                        m.kind.as_str()
                    ));
                    // Shown without a turn: that's all it gets.
                    self.tailbus_handled(&m);
                }
                return;
            }
            let n = self.relayed_arrived();
            self.tailbus_queue.push_back((n, m));
            self.relayed_next();
            return;
        }
        let first = m.body.lines().next().unwrap_or("").to_string();
        match m.kind {
            // An ask is closed by its answer, or lapses.
            Kind::Ask => return self.show_ask(m),
            Kind::Progress => self.app.notice(format!("⇄ {} (progress): {first}", m.from)),
            Kind::Cancel => self.tailbus_cancelled(&m).await,
            _ => self.app.notice(format!(
                "⇄ {} from {} isn't handled yet: {first}",
                m.kind.as_str(),
                m.from
            )),
        }
        // Shown, or acted on: dealt with (a kind Telchar doesn't know
        // stays open: tailbus may want something for it).
        self.tailbus_handled(&m);
    }

    /// Mark `m` handled on tailbus (#507), when it's a kind the runtime
    /// marks ([`peer::acked_by_runtime`]). Never waits: the acker does it
    /// on its own, and says when it fails.
    fn tailbus_handled(&self, m: &Incoming) {
        if let Some(a) = &self.tailbus_acker {
            a.ack(m);
        }
    }

    /// The tailbus message the running turn answers, taken, when that
    /// turn is the shown session's: another tab's turn ending, or being
    /// stopped, leaves it running.
    fn tailbus_take_running(&mut self) -> Option<Incoming> {
        if self
            .tailbus_running
            .as_ref()
            .is_some_and(|(s, _)| *s == self.session_id)
        {
            return self.tailbus_running.take().map(|(_, m)| m);
        }
        None
    }

    /// Wait at most [`peer::ACK_WAIT`] for what was handed to the acker to
    /// be marked handled (#507), as the UI ends: past that, the rest stay
    /// open on tailbus and come again to the next session.
    pub(super) async fn tailbus_drain_acks(&mut self) {
        if let Some(a) = self.tailbus_acker.take() {
            a.drain(peer::ACK_WAIT).await;
        }
    }

    /// An agent working on a request this session sent asks this
    /// session's user something (D91): shown with the UI's own permission
    /// prompt or question carousel, and the answer sent back with
    /// `ask_answer`. Nothing is saved as a rule here.
    fn show_ask(&mut self, m: Incoming) {
        let Some(c) = self
            .tailbus_server
            .as_deref()
            .and_then(|n| self.mcp.client(n))
        else {
            return;
        };
        let Some(r) = asks::received(&m) else {
            self.app.notice(format!(
                "⇄ {} asked something this Telchar can't show",
                m.from
            ));
            return;
        };
        self.app.notice(format!(
            "⇄ {} asks you something about your request",
            m.from
        ));
        let tx = self.tx.clone();
        tokio::spawn(async move {
            let args = match r {
                asks::Received::Permission { request, offer } => {
                    let (otx, orx) = tokio::sync::oneshot::channel();
                    if tx.send(Ev::Uncommented(request, otx)).is_err() {
                        return;
                    }
                    let reply = orx.await.unwrap_or(Reply::Reject(None));
                    asks::permission_answer(&m.id, &reply, &offer)
                }
                asks::Received::Questions(prompts) => {
                    let (otx, orx) = tokio::sync::oneshot::channel();
                    if tx.send(Ev::Question(prompts, otx)).is_err() {
                        return;
                    }
                    asks::questions_answer(&m.id, orx.await.ok().flatten())
                }
            };
            if let Err(e) = c.call_raw("ask_answer", args).await {
                let _ = tx.send(Ev::Notice(format!("⇄ couldn't send your answer: {e:#}")));
            }
        });
    }

    /// The sender of a request cancelled it: a turn serving it stops, and
    /// one still waiting is dropped. No answer goes back (tailbus refuses
    /// one now).
    async fn tailbus_cancelled(&mut self, m: &Incoming) {
        let Some(id) = m.reply_to.clone() else { return };
        let before = self.tailbus_queue.len();
        self.tailbus_queue.retain(|(_, q)| q.id != id);
        if self.tailbus_queue.len() != before {
            self.app.notice(format!(
                "⇄ {} cancelled its request before it started",
                m.from
            ));
            return;
        }
        if self
            .tailbus_running
            .as_ref()
            .is_some_and(|(_, r)| r.id == id)
        {
            // The turn may still finish before it's stopped: it won't answer.
            if let Some(c) = &self.tailbus_cancels {
                c.lock().unwrap().insert(id.clone());
            }
            self.app.notice(format!(
                "⇄ {} cancelled its request; stopping its turn",
                m.from
            ));
            // Not told it was stopped: the sender cancelled it.
            self.tailbus_running = None;
            self.interrupt().await;
        }
    }

    /// Start the next waiting tailbus message's turn, if the session is
    /// free.
    pub(super) fn tailbus_next(&mut self) {
        if self.app.busy
            || self.task.is_some()
            || self.stopping
            || self.session.is_none()
            || self.relayed_running()
            || self.bus_paused
            || self.relayed_first() != Some(super::First::Tailbus)
            || !self.relayed_room()
        {
            return;
        }
        let Some((n, m)) = self.tailbus_queue.pop_front() else {
            return;
        };
        let Some(mut s) = self.session.take() else {
            self.tailbus_queue.push_front((n, m));
            return;
        };
        if m.kind == Kind::Request {
            if let Err(e) = s.tailbus_allows(&m) {
                self.app
                    .notice(format!("⇄ refused a request from {}: {e}", m.from));
                let tx = self.tx.clone();
                tokio::spawn(async move {
                    s.answer_tailbus(&m, "Refused by the receiving session.")
                        .await;
                    let _ = tx.send(Ev::TailbusRefused(Box::new(s)));
                });
                return;
            }
        }
        self.app.entries.push(Entry::User(shown(&m)));
        self.app.start_turn();
        self.app.relayed_from = Some(m.from.clone());
        self.tailbus_running = Some((self.session_id.clone(), m.clone()));
        self.tailbus_cancels = Some(s.tailbus_cancelled());
        let tap = self.remote_start(peer::relayed(&m).origin(), Some(&m.body));
        s.set_typed(&m.body);
        let tx = self.tx.clone();
        let cwd = s.cwd.clone();
        self.task = Some(tokio::spawn(async move {
            let mut sink = super::bridge::turn_sink(tx.clone(), cwd, &tap);
            let result = s
                .prompt_from_tailbus(&m, &mut sink)
                .await
                .map_err(|e| format!("{e:#}"));
            let _ = tx.send(Ev::Done {
                result,
                session: Box::new(s),
            });
        }));
    }

    /// A refused request was answered: the session is back, and the next
    /// message may go.
    pub(super) fn tailbus_refused(&mut self, s: telchar_core::session::Session) {
        self.session = Some(s);
        // The session is back: the oldest message waiting, on any
        // transport, may go.
        self.relayed_next();
    }

    /// A turn ended, whether it went well or failed: the tailbus message
    /// it was for is dealt with, and marked handled (#507), and the next
    /// one may go.
    pub(super) fn tailbus_turn_done(&mut self) {
        if let Some(m) = self.tailbus_take_running() {
            self.app.relayed_from = None;
            self.tailbus_handled(&m);
        }
        self.tailbus_follow();
        self.relayed_next();
    }

    /// The tailbus requests waiting for their turn that nothing answered
    /// yet: what [`Runner::tailbus_closing`] answers.
    pub(super) fn tailbus_owed(&self) -> usize {
        if self.tailbus_server.is_none() {
            return 0;
        }
        self.tailbus_queue
            .iter()
            .filter(|(_, m)| {
                m.kind == Kind::Request && !self.tailbus_answered.contains(&peer::Transport, &m.id)
            })
            .count()
    }

    /// Telchar ends (#397): each tailbus request still waiting for its
    /// turn is answered at once with [`telchar_core::relayed::CLOSED`], so
    /// its sender isn't left waiting; the list is kept in memory only. One
    /// a session here answered already (its model read it with
    /// `msg_recv`) isn't answered again. Anything else waiting (a
    /// response, a notice) is dropped: nothing answers it. The answers go
    /// together, and Telchar waits at most [`peer::CLOSING_WAIT`] for them
    /// ([`peer::answer_closed`], shared with a headless agent, D126).
    pub(super) async fn tailbus_closing(&mut self) {
        let waiting = std::mem::take(&mut self.tailbus_queue)
            .into_iter()
            .map(|(_, m)| m);
        let client = self
            .tailbus_server
            .as_deref()
            .and_then(|n| self.mcp.client(n));
        peer::answer_closed(client.as_deref(), waiting, &self.tailbus_answered).await;
    }

    /// The user stopped a turn. The request it answered is told so, and
    /// any other message it was for is marked handled (#507): the user
    /// chose to stop it, so it isn't handed out again. Waiting messages
    /// hold until `/bus resume`, as local bus messages do, so the user has
    /// the session back.
    pub(super) fn tailbus_interrupted(&mut self) {
        if let Some(m) = self.tailbus_take_running() {
            self.app.relayed_from = None;
            self.tailbus_handled(&m);
            // The turn was aborted, so it can't answer: the sender is told
            // here. (If the model had answered already, tailbus refuses
            // this second answer.)
            let client = self
                .tailbus_server
                .as_deref()
                .and_then(|n| self.mcp.client(n));
            if let (Kind::Request, Some(c)) = (&m.kind, client) {
                tokio::spawn(async move {
                    let _ = c
                        .call_raw("msg_send", peer::answer_args(&m, peer::STOPPED))
                        .await;
                });
            }
        }
        if !self.tailbus_queue.is_empty() {
            self.bus_paused = true;
            self.app.notice(format!(
                "⇄ {} tailbus message(s) wait; /bus resume to take them.",
                self.tailbus_queue.len()
            ));
        }
    }
}
