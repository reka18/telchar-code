//! A paired phone driving this UI's sessions (remote access, Phase B):
//! the hub's [`Controller`] hands each command to the runner as an
//! [`Ev::Remote`], which runs it on the tab holding the session, as the
//! user at this terminal would. A turn a device starts shows `📱 From
//! <device name>` (S11), as a bus request shows `⇄ Request from …`.

use super::app::Entry;
use super::bridge::Ev;
use super::mode::{self, Mode};
use super::Runner;
use serde_json::{json, Value};
use telchar_core::command::{self, Invoked};
use telchar_core::remote::tap::{
    refuse_photos_for, with_shared, Command, Controlled, Controller, Device, Origin, Photo,
    Refusal, SharedFile,
};
use tokio::sync::{mpsc::UnboundedSender, oneshot};

/// One device command, and where its answer goes.
pub struct Request {
    pub session: String,
    pub device: Device,
    pub command: Command,
    /// Taken at or after this, it's refused, never run.
    pub deadline: std::time::Instant,
    pub reply: oneshot::Sender<Result<Value, Refusal>>,
}

/// The TUI's controller: commands go to the runner's loop.
pub struct Remote(pub UnboundedSender<Ev>);

impl Controller for Remote {
    fn control(
        &self,
        session: &str,
        device: &Device,
        command: Command,
        deadline: std::time::Instant,
    ) -> Controlled {
        let (reply, rx) = oneshot::channel();
        let sent = self
            .0
            .send(Ev::Remote(Box::new(Request {
                session: session.to_string(),
                device: device.clone(),
                command,
                deadline,
                reply,
            })))
            .is_ok();
        Box::pin(async move {
            if !sent {
                return Err(Refusal::new(
                    503,
                    "unavailable",
                    "the terminal app is closing",
                ));
            }
            rx.await.unwrap_or_else(|_| {
                Err(Refusal::new(
                    503,
                    "unavailable",
                    "the terminal app didn't answer",
                ))
            })
        })
    }
}

/// What a device's turn starts with, for `remote_start` to use in place
/// of the terminal's: who, the text exactly as sent, its client id, and
/// its photos (as the phones list them, and for the model: a custom
/// command's prompt takes them as the message's does).
pub(super) struct FromDevice {
    pub origin: Origin,
    pub text: String,
    pub client_id: Option<String>,
    pub photos: Vec<Photo>,
    pub media: Vec<telchar_ai::Media>,
}

/// GET config's `pending` (C3, D113): the agent, model and effort a
/// device chose that wait for the turn to end, and `permission_mode`, a
/// mode waiting for the turn or for Claude Code's answer (#417); `null`
/// when nothing waits.
fn pending_json(selection: Option<&(String, String)>, mode: Option<Mode>) -> Value {
    let mut v = match (selection, mode) {
        (None, None) => return Value::Null,
        (None, Some(_)) => json!({}),
        (Some((a, m)), _) => {
            let (base, variant) = telchar_core::config::split_variant(m);
            json!({"agent": a, "model": base, "effort": variant})
        }
    };
    if let Some(p) = mode {
        v["permission_mode"] = json!(p.wire());
    }
    v
}

fn closed() -> Refusal {
    Refusal::new(
        409,
        "closed",
        "no process holds this session; open it on the machine first",
    )
}

impl Runner {
    /// The shown tab's session runs a device's command.
    pub(super) async fn remote_command(&mut self, r: Request) {
        // The loop was busy past the deadline: the gateway may have told
        // the phone it failed, so it must not happen now.
        if std::time::Instant::now() >= r.deadline {
            let _ = r.reply.send(Err(Refusal::late()));
            return;
        }
        if self.session_id != r.session {
            let _ = r.reply.send(Err(closed()));
            return;
        }
        match r.command {
            Command::Message {
                text,
                client_id,
                attachments,
                shared,
            } => {
                let out = self.device_message(&r.device, text, client_id, attachments, shared);
                let _ = r.reply.send(out);
            }
            Command::Abort => {
                let running = self.task.is_some() && !self.stopping;
                // Answered first: the stop can take a while (C10 says
                // when it's over).
                let _ = r.reply.send(Ok(json!({ "aborted": running })));
                if running {
                    self.stop_reason = "aborted";
                    self.app
                        .notice(format!("📱 {} stopped the turn", r.device.name));
                    self.interrupt().await;
                }
            }
            Command::GetConfig => {
                let _ = r.reply.send(Ok(self.remote_config()));
            }
            Command::Config(change) => {
                let out = self.remote_change(&r.device, change);
                let _ = r.reply.send(out);
            }
            Command::Commands => {
                let all = crate::all_commands_with(&self.cwd, &self.loaded, &self.mcp);
                let _ = r.reply.send(Ok(command::listed(&all)));
            }
            Command::Undo(undo) => {
                let out = self.device_undo(&r.device, undo);
                let _ = r.reply.send(out);
            }
            // The hub answers these itself: from the session's jobs, its
            // Claude Code's background agents, and its events.
            Command::Jobs
            | Command::JobOutput { .. }
            | Command::CancelJob(_)
            | Command::Background
            | Command::Agents
            | Command::StopAgent(_)
            | Command::ToolOutput { .. } => {
                let _ = r
                    .reply
                    .send(Err(Refusal::bad("not a command for the terminal app")));
            }
        }
    }

    /// Start a device's message as a turn: a slash command it may run
    /// (C4), else an ordinary prompt. 409 `busy` while one runs.
    fn device_message(
        &mut self,
        device: &Device,
        text: String,
        client_id: Option<String>,
        photos: Vec<Photo>,
        shared: Vec<SharedFile>,
    ) -> Result<Value, Refusal> {
        if self.app.busy || self.task.is_some() || self.stopping || self.session.is_none() {
            return Err(Refusal::busy());
        }
        if !shared.is_empty() && text.trim_start().starts_with('/') {
            return Err(Refusal::bad(
                "shared files go with a prompt, not a slash command",
            ));
        }
        let all = if text.trim_start().starts_with('/') {
            crate::all_commands_with(&self.cwd, &self.loaded, &self.mcp)
        } else {
            Default::default()
        };
        refuse_photos_for(&text, &all, &photos)?;
        let media = Photo::all_media(&photos, &self.loaded.config.media.image)?;
        let mut shown: Vec<String> = photos.iter().map(Photo::shown).collect();
        shown.extend(shared.iter().map(|f| format!("[Shared {}]", f.path)));
        self.from_device = Some(FromDevice {
            origin: Origin::device(&device.name),
            text: text.clone(),
            client_id,
            photos,
            media,
        });
        self.last_turn = None;
        let entries = self.app.entries.len();
        match command::invoked(&text, &all) {
            Some(Invoked::Command { name, args, .. }) => {
                if let Err(e) = self.command(&name, &args) {
                    self.app.error(format!("{e:#}"));
                }
            }
            Some(Invoked::Compact) => self.device_compact(),
            None => {
                let media = self.device_media();
                self.submit(text.clone(), with_shared(&text, &shared), media)
            }
        }
        self.from_device = None;
        // Shown as the device's (S11), with its photos under the text.
        if let Some(Entry::User(t)) = self.app.entries.get_mut(entries) {
            // Photos sent without text: no empty line for it.
            let mut v = format!("📱 From {}", device.name);
            if !t.is_empty() {
                v.push('\n');
                v.push_str(t);
            }
            for p in &shown {
                v.push('\n');
                v.push_str(p);
            }
            *t = v;
        }
        match self.last_turn.take() {
            Some(id) if self.task.is_some() => Ok(json!({ "turn": id })),
            _ => Err(Refusal::new(
                500,
                "internal",
                "the turn couldn't start; see the terminal",
            )),
        }
    }

    /// A device's undo or redo of the shown session: as `/undo` and
    /// `/redo`, only while idle, and said in the terminal.
    fn device_undo(&mut self, device: &Device, undo: bool) -> Result<Value, Refusal> {
        if self.app.busy || self.task.is_some() || self.stopping || self.session.is_none() {
            return Err(Refusal::busy());
        }
        let root = telchar_core::config::project_root(&self.cwd);
        if telchar_core::snapshot::Snapshots::for_project(&root).is_none() {
            return Err(Refusal::no_snapshots());
        }
        let changes = self
            .undo_redo(undo)
            .map_err(|e| Refusal::new(500, "internal", format!("{e:#}")))?;
        let what = if undo { "undid" } else { "redid" };
        self.app.notice(match &changes {
            Some(ch) => format!(
                "📱 {} {what} the latest turn; {} file(s)",
                device.name,
                ch.len()
            ),
            None => format!(
                "📱 {} asked to {} but there was nothing to",
                device.name,
                if undo { "undo" } else { "redo" }
            ),
        });
        Ok(telchar_core::remote::tap::undone(changes))
    }

    /// The photos the device's message brought, for the prompt it runs
    /// (taken once).
    pub(super) fn device_media(&mut self) -> Vec<telchar_ai::Media> {
        self.from_device
            .as_mut()
            .map(|d| std::mem::take(&mut d.media))
            .unwrap_or_default()
    }

    /// `/compact` from a device: as the terminal's, but a turn the phones
    /// see start and end.
    fn device_compact(&mut self) {
        let Some(mut s) = self.session.take() else {
            return;
        };
        self.app.entries.push(Entry::User("/compact".into()));
        self.app.start_turn();
        let tap = self.remote_start(Origin::terminal(), Some("/compact"));
        let tx = self.tx.clone();
        let cwd = s.cwd.clone();
        self.task = Some(tokio::spawn(async move {
            let mut sink = super::bridge::turn_sink(tx.clone(), cwd, &tap);
            let result = s.compact(&mut sink).await.map_err(|e| format!("{e:#}"));
            let _ = tx.send(Ev::Done {
                result,
                session: Box::new(s),
            });
        }));
    }

    /// The agent and model the shown session runs on (or did, while its
    /// turn has it).
    fn selected(&self) -> (String, String) {
        match &self.session {
            Some(s) => (s.agent.id.clone(), s.model_spec.clone()),
            None => self.tap_slot.get().mirror().map_or_else(
                || (String::new(), String::new()),
                |m| {
                    let i = m.snapshot().info;
                    (i.agent, i.model)
                },
            ),
        }
    }

    fn remote_config(&self) -> Value {
        let (agent, model) = self.selected();
        let mut v = telchar_core::selection::choices(&self.loaded.config, &agent, &model);
        v["pending"] = pending_json(
            self.remote_pending.as_ref(),
            self.app.modes.config_pending(&self.session_id),
        );
        // The permission mode (D113) and the modes a phone may choose now.
        v["permission_mode"] = json!(self.app.modes.wire());
        v["permission_modes"] = json!(self.remote_modes());
        v
    }

    /// The permission modes a phone may choose now (D113): Build and
    /// accept edits, Plan while the plan agent is there, Auto where it is
    /// available.
    fn remote_modes(&self) -> Vec<&'static str> {
        let mut out = vec![Mode::Build.wire()];
        if self.plan_agent_ok() {
            out.push(Mode::Plan.wire());
        }
        if self.auto_unavailable().is_none() {
            out.push(Mode::Auto.wire());
        }
        out.push(Mode::AcceptEdits.wire());
        out
    }

    /// The mode a device's change asks for, if it asks for one, checked
    /// (D113): one Telchar sets, and available here. Auto without a
    /// classifier model (or in a read-only run, or turned off) is refused
    /// with why, as Shift+Tab skips it.
    fn remote_mode(
        &self,
        change: &telchar_core::selection::Change,
    ) -> Result<Option<Mode>, Refusal> {
        let Some(asked) = &change.permission_mode else {
            return Ok(None);
        };
        let m = telchar_core::selection::permission_mode(asked).map_err(Refusal::bad)?;
        if m == Mode::Auto {
            if let Some(why) = self.auto_unavailable() {
                return Err(Refusal::new(
                    409,
                    "mode_unavailable",
                    format!("auto mode isn't available here: {why}"),
                ));
            }
        }
        if m == Mode::Plan && !self.plan_agent_ok() {
            return Err(Refusal::new(
                409,
                "mode_unavailable",
                "plan mode isn't available here: the plan agent is turned off",
            ));
        }
        if self.app.modes.asking_for(&self.session_id).is_some() {
            return Err(Refusal::new(
                409,
                "busy",
                "a change of permission mode is waiting for Claude Code's answer; try again",
            ));
        }
        Ok(Some(m))
    }

    /// A device's change of agent, model or effort (C3), and of the
    /// permission mode (D113): now when idle, else when the turn ends.
    /// Everything it asks for is checked before anything changes, and the
    /// mode, the one part that can still be refused once tried (auto mode
    /// the session refuses), changes first.
    fn remote_change(
        &mut self,
        device: &Device,
        change: telchar_core::selection::Change,
    ) -> Result<Value, Refusal> {
        let mode = self.remote_mode(&change)?;
        let selection = telchar_core::selection::Change {
            permission_mode: None,
            ..change
        };
        // Plan mode is the plan agent: an agent given with a mode must agree.
        if let (Some(m), Some(a)) = (mode, &selection.agent) {
            if (m == Mode::Plan) != (a == mode::PLAN_AGENT) {
                return Err(Refusal::bad(format!(
                    "plan mode is the {} agent: give agent {a:?} without permission_mode {:?}, or one that agrees",
                    mode::PLAN_AGENT,
                    m.wire()
                )));
            }
        }
        let next = if selection.is_empty() {
            None
        } else {
            let (agent, model) = self
                .remote_pending
                .clone()
                .unwrap_or_else(|| self.selected());
            Some(
                telchar_core::selection::apply(&self.loaded.config, &selection, &agent, &model)
                    .map_err(|e| Refusal::bad(e.to_string()))?,
            )
        };
        // Auto mode with the model chosen with it: that model must have a
        // classifier, checked now, before anything changes.
        if let (Some(Mode::Auto), Some((_, model))) = (mode, &next) {
            let config = &self.loaded.config;
            if let Ok(r) = config.resolve_model(model) {
                if let Err(why) = telchar_core::auto_mode::classifier_spec(config, model, &r) {
                    return Err(Refusal::new(
                        409,
                        "mode_unavailable",
                        format!("auto mode isn't available with {model}: {why}"),
                    ));
                }
            }
        }
        if let Some(m) = mode {
            self.remote_mode_change(device, m)?;
        }
        if let Some(next) = next {
            self.app
                .notice(format!("📱 {} chose {} on {}", device.name, next.0, next.1));
            self.remote_pending = Some(next);
            self.apply_remote_pending();
        }
        Ok(self.remote_config())
    }

    /// A device's change of permission mode (D113, D43), as Shift+Tab
    /// changes it: at once, mid-turn too, except into or out of Plan,
    /// which switches the agent and so waits for a running turn to end
    /// (shown pending). Leaving auto mode is never held back.
    fn remote_mode_change(&mut self, device: &Device, m: Mode) -> Result<(), Refusal> {
        let busy = self.app.busy || self.task.is_some() || self.session.is_none();
        if busy && mode::waits_for_turn(self.app.modes.mode, m) {
            self.app.modes.pending = (m != self.app.modes.mode).then_some(m);
            self.app.notice(format!(
                "📱 {} chose {} after this turn",
                device.name,
                m.label(&self.app.modes.agent)
            ));
            return Ok(());
        }
        self.app.modes.pending = None;
        if m == self.app.modes.mode {
            return Ok(());
        }
        self.app.notice(format!(
            "📱 {} chose {}",
            device.name,
            m.label(&self.app.modes.agent)
        ));
        if let Err(e) = self.request_mode(m) {
            return Err(Refusal::new(500, "internal", format!("{e:#}")));
        }
        // The session refused auto mode after all (its classifier model
        // didn't resolve): it went back to Build, and the phone is told.
        if m == Mode::Auto && !self.app.modes.claude_route && self.app.modes.mode != Mode::Auto {
            return Err(Refusal::new(
                409,
                "mode_unavailable",
                "auto mode isn't available here: the session refused it, and stays in build mode",
            ));
        }
        Ok(())
    }

    /// Apply a device's waiting change once the session is idle.
    pub(super) fn apply_remote_pending(&mut self) {
        if self.app.busy || self.task.is_some() || self.session.is_none() {
            return;
        }
        let Some((agent, model)) = self.remote_pending.take() else {
            return;
        };
        let before = self.current_agent();
        let (pa, pm) = (self.agent.replace(agent), self.model.replace(model));
        if let Err(e) = self.reload_chosen() {
            self.agent = pa;
            self.model = pm;
            self.app.error(format!("{e:#}"));
            return;
        }
        // Back to the agent the held process runs: nothing waits now.
        let now = self.current_agent();
        if self
            .held_agent
            .as_ref()
            .is_some_and(|(s, a)| *s == self.session_id && *a == now)
        {
            self.held_agent = None;
            return;
        }
        // Another agent while background agents run waits for them (D109,
        // Q6): Claude Code still runs `before` meanwhile.
        if now != before
            && !self.app.agents.is_empty()
            && !self
                .held_agent
                .as_ref()
                .is_some_and(|(s, _)| *s == self.session_id)
        {
            self.held_agent = Some((self.session_id.clone(), before));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::mode::Modes;
    use super::*;

    /// #417: while Claude Code decides on auto mode, GET config's
    /// `pending.permission_mode` is `auto`; once it answers, `null`.
    #[test]
    fn get_config_shows_auto_pending_while_claude_code_decides() {
        let mut m = Modes::starting(None);
        m.claude_route = true;
        m.asking = Some((Mode::Auto, "ses_a".into()));
        assert_eq!(
            pending_json(None, m.config_pending("ses_a")),
            json!({"permission_mode": "auto"})
        );
        // With a device's agent change waiting too.
        let chosen = ("review".to_string(), "fake/m".to_string());
        let v = pending_json(Some(&chosen), m.config_pending("ses_a"));
        assert_eq!(v["permission_mode"], "auto", "{v}");
        assert_eq!(v["agent"], "review", "{v}");
        // Another session shown in the tab before the answer came: it
        // asked for nothing, so nothing of it is pending.
        assert_eq!(pending_json(None, m.config_pending("ses_b")), Value::Null);
        let v = pending_json(Some(&chosen), m.config_pending("ses_b"));
        assert_eq!(v.get("permission_mode"), None, "{v}");
        // Taken: nothing pending.
        assert!(m.answered("ses_a"));
        m.set(Mode::Auto);
        assert_eq!(pending_json(None, m.config_pending("ses_a")), Value::Null);
    }

    /// A mode waiting for the turn is still shown as before.
    #[test]
    fn get_config_shows_a_mode_waiting_for_the_turn() {
        let mut m = Modes::starting(None);
        m.pending = Some(Mode::Plan);
        assert_eq!(
            pending_json(None, m.config_pending("ses_a")),
            json!({"permission_mode": "plan"})
        );
        assert_eq!(pending_json(None, None), Value::Null);
    }
}
