//! The permission mode (D113) applied in the terminal UI: Shift+Tab,
//! the agent switch Plan makes, the session and phones told, and Claude
//! Code told and listened to. The rules themselves are in [`super::mode`].

use super::bridge::Ev;
use super::mode::{self, Mode, PLAN_AGENT};
use super::Runner;
use anyhow::Result;
use telchar_core::claude_agents;
use telchar_core::permission_mode::Route;

/// Said when Shift+Tab has nowhere to go.
const NOWHERE: &str =
    "No other permission mode here: the plan agent is turned off and auto mode isn't available";

impl Runner {
    /// Why auto mode isn't available in the shown tab, or `None` when it
    /// is: the one check for the cycle, `--permission-mode auto` and the
    /// asks' "auto mode" options (D113), as the session said when it was
    /// installed ([`telchar_core::session::Session::auto_unavailable`]).
    pub(super) fn auto_unavailable(&self) -> Option<String> {
        if telchar_core::permission::read_only() {
            return Some(telchar_core::permission_mode::READ_ONLY_NO_AUTO.into());
        }
        self.app.modes.auto_why.clone()
    }

    /// Whether the `plan` agent is there to switch to.
    pub(super) fn plan_agent_ok(&self) -> bool {
        telchar_core::agent::resolve(&self.loaded.config, PLAN_AGENT)
            .is_some_and(|a| telchar_core::agent::selectable(&a))
    }

    /// Shift+Tab: the next permission mode. Mid-turn, a change between
    /// Build, Auto and accept edits applies at once, as Claude Code's
    /// does; one into or out of Plan changes the agent, so it waits for
    /// the turn to end (D43), shown as pending.
    pub(super) fn cycle_mode(&mut self) -> Result<()> {
        if self.app.modes.asking {
            return Ok(());
        }
        let auto = self.auto_unavailable().is_none();
        let from = self.app.modes.pending.unwrap_or(self.app.modes.mode);
        let Some(next) = mode::cycled(from, auto, self.plan_agent_ok()) else {
            self.app.notice(NOWHERE);
            return Ok(());
        };
        if self.app.busy
            && (self.app.modes.pending.is_some() || mode::waits_for_turn(self.app.modes.mode, next))
        {
            self.app.modes.pending = (next != self.app.modes.mode).then_some(next);
            return Ok(());
        }
        self.request_mode(next)
    }

    /// The turn ended: a mode chosen meanwhile that changes the agent
    /// applies now.
    pub(super) fn mode_after_turn(&mut self) {
        if self.app.busy {
            return;
        }
        if let Some(m) = self.app.modes.pending.take() {
            if let Err(e) = self.request_mode(m) {
                self.app.error(format!("{e:#}"));
            }
        }
    }

    /// Go to mode `next`. Entering auto on Claude Code's route with its
    /// process running asks Claude Code first, and changes only once it
    /// took it: a refusal (auto mode its account or model doesn't allow)
    /// leaves the mode where it was, with Claude Code's reason.
    pub(super) fn request_mode(&mut self, next: Mode) -> Result<()> {
        if next == Mode::Auto {
            if let Some(why) = self.auto_unavailable() {
                self.app.notice(format!("Not in auto mode: {why}"));
                return Ok(());
            }
        }
        if self.ask_auto_first(next) {
            return Ok(());
        }
        self.apply_mode(next)
    }

    /// Entering auto mode on Claude Code's route with its process running
    /// and not in auto yet: ask Claude Code, and switch once it took it
    /// ([`Runner::mode_asked`]). `false` when there is nothing to ask.
    fn ask_auto_first(&mut self, next: Mode) -> bool {
        let now = claude_agents::permission_mode(&self.session_id);
        if next != Mode::Auto || !self.app.modes.claude_route || now.is_none() || now == Some(next)
        {
            return false;
        }
        self.app.modes.asking = true;
        let tx = self.tx.clone();
        let id = self.session_id.clone();
        tokio::spawn(async move {
            let result = claude_agents::set_permission_mode(&id, Mode::Auto).await;
            let _ = tx.send(Ev::ModeAsked {
                session: id,
                mode: Mode::Auto,
                result,
            });
        });
        true
    }

    /// Claude Code answered a mode change asked before switching
    /// ([`Runner::request_mode`]).
    pub(super) fn mode_asked(
        &mut self,
        session: &str,
        mode: Mode,
        result: Option<Result<Mode, String>>,
    ) {
        self.app.modes.asking = false;
        if session != self.session_id {
            return;
        }
        match result {
            Some(Err(why)) => {
                self.app.notice(why);
                self.refused();
            }
            // Claude Code answered with another mode in effect: it stays
            // there, and the label follows it.
            Some(Ok(now)) if now != mode => {
                self.app
                    .notice(telchar_ai::claude_agent::registry::mode_refused(
                        mode.claude(),
                        &format!("it is in {}", now.claude()),
                    ));
                self.refused();
            }
            // Taken (or no process any more: the next one starts in it).
            Some(Ok(_)) | None => {
                if let Err(e) = self.apply_mode(mode) {
                    self.app.error(format!("{e:#}"));
                }
            }
        }
    }

    /// Auto mode was refused: the mode stays, but Plan without the plan
    /// agent goes to Build ([`mode::refused_fallback`]).
    fn refused(&mut self) {
        let agent = self.current_agent();
        if let Some(m) = mode::refused_fallback(self.app.modes.mode, &agent) {
            self.app.modes.set(m);
            self.mode_shown();
        }
    }

    /// Switch to mode `next`: Plan switches to the `plan` agent and
    /// leaving it goes back to the Build slot's agent (the mode follows
    /// once the agent changed, [`mode::Modes::installed`]); any other change
    /// applies at once.
    pub(super) fn apply_mode(&mut self, next: Mode) -> Result<()> {
        let current = self.current_agent();
        let default = telchar_core::agent::default_id(&self.loaded.config);
        let target = mode::agent_for(
            next,
            &current,
            self.app.modes.build_agent.as_deref(),
            &default,
        );
        match target {
            Some(agent) => {
                self.app.modes.after_plan = (next != Mode::Plan).then_some(next);
                self.set_agent(&agent)
            }
            None => {
                self.mode_now(next);
                Ok(())
            }
        }
    }

    /// Set the mode now: the session, the label and the phones, and on
    /// Claude Code's route Claude Code itself (a turn running or not).
    pub(super) fn mode_now(&mut self, m: Mode) {
        if self.ask_auto_first(m) {
            return;
        }
        self.app.modes.set(m);
        self.mode_shown();
        let already = claude_agents::permission_mode(&self.session_id) == Some(m);
        // As at launch: never in a read-only run, which stays in plan.
        let read_only = telchar_core::permission::read_only();
        if self.app.modes.claude_route && m.settable() && !already && !read_only {
            let tx = self.tx.clone();
            let id = self.session_id.clone();
            tokio::spawn(async move {
                if let Some(Err(why)) = claude_agents::set_permission_mode(&id, m).await {
                    let _ = tx.send(Ev::Notice(why));
                }
            });
        }
    }

    /// Tell the session and the phones the tab's mode, and keep the label
    /// current.
    pub(super) fn mode_shown(&mut self) {
        let told = self.app.modes.told();
        let took = if let Some(s) = self.session.as_mut() {
            s.set_permission_mode(told)
        } else if let Some(switch) = &self.app.mode_switch {
            // A turn runs on the session: its checks, its subagents'
            // included, switch at once.
            switch.apply(told)
        } else {
            Ok(())
        };
        // The session refused auto mode (no classifier model): Build.
        if let Err(why) = took {
            self.app.notice(format!("Back to build mode: {why}"));
            self.app.modes.set(Mode::Build);
            if let Some(s) = self.session.as_mut() {
                let _ = s.set_permission_mode(self.app.modes.told());
            } else if let Some(switch) = &self.app.mode_switch {
                let _ = switch.apply(self.app.modes.told());
            }
        }
        self.tap_slot.get().permission_mode(self.app.modes.wire());
    }

    /// A session is installed in the tab (a reload, a new session, a
    /// turn's end, a restored tab, one picked in `/sessions`): the mode is
    /// brought in line with its agent and route ([`mode::Modes::installed`])
    /// and the session takes it.
    pub(super) fn mode_installed(&mut self, s: &mut telchar_core::session::Session) {
        let claude_route = s.mode_route() == Route::ClaudeCode;
        self.app.modes.claude_route = claude_route;
        let why = s.auto_unavailable();
        self.app.modes.auto_ok = why.is_none();
        self.app.modes.auto_why = why;
        self.app.mode_switch = Some(s.mode_switch());
        let said = claude_agents::permission_mode(&s.id);
        let done = self.app.modes.installed(&s.agent.id, claude_route, said);
        if done.auto_dropped {
            if let Some(why) = self.auto_unavailable() {
                self.app.notice(format!("Back to build mode: {why}"));
            }
        }
        // Accept edits on Telchar's own route needs a session to check
        // in; Claude Code's own modes stay Claude Code's.
        if let Err(why) = s.set_permission_mode(self.app.modes.told()) {
            self.app.notice(format!("Back to build mode: {why}"));
            self.app.modes.set(Mode::Build);
            let _ = s.set_permission_mode(self.app.modes.told());
        }
        if done.changed {
            self.tap_slot.get().permission_mode(self.app.modes.wire());
        }
    }

    /// Before each redraw: on Claude Code's route, adopt a mode Claude
    /// Code says it changed to by itself (its settings, a plan approval,
    /// its own fallback), unless a change made here is on its way.
    pub(super) fn watch_mode(&mut self) {
        if !self.app.modes.claude_route {
            // Telchar's own auto mode paused after too many blocks, or
            // resumed (D113): the label and the phones follow.
            let paused = self.app.modes.mode == Mode::Auto
                && telchar_core::auto_mode::state(&self.session_id).paused();
            if paused != self.app.modes.paused {
                self.app.modes.paused = paused;
                self.tap_slot.get().permission_mode(self.app.modes.wire());
            }
            return;
        }
        let said = claude_agents::permission_mode(&self.session_id);
        if let Some(m) = self.app.modes.heard(said) {
            self.app.modes.mode = m;
            self.app.modes.chosen = true;
            self.mode_shown();
        }
    }

    /// The tab's starting mode from `--permission-mode` (`flag`) or the
    /// global `permissionMode`: the flag wins. A mode that doesn't parse
    /// or isn't available here starts in Build with a notice saying why.
    pub(super) fn starting_mode(&mut self, flag: Option<Mode>) -> Option<Mode> {
        let configured = self.loaded.config.permission_mode.clone();
        match (flag, configured) {
            (Some(m), _) => Some(m),
            (None, Some(c)) => match Mode::parse(&c) {
                Some(m) => Some(m),
                None => {
                    self.app.error(format!(
                        "permissionMode in telchar.json: {}",
                        Mode::parse_or_err(&c).unwrap_err()
                    ));
                    None
                }
            },
            (None, None) => None,
        }
    }
}
