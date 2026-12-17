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

/// Why Claude Code didn't take mode `mode` it was asked for, as the
/// notice says it, or `None` when it took it (or its process is gone:
/// the next one starts in it). `result` is
/// [`claude_agents::set_permission_mode`]'s: a refusal or no answer in
/// time is its own text; an answer with another mode in effect means it
/// stays there.
fn refusal(mode: Mode, result: Option<Result<Mode, String>>) -> Option<String> {
    match result {
        Some(Err(why)) => Some(why),
        Some(Ok(now)) if now != mode => Some(telchar_ai::claude_agent::registry::mode_refused(
            mode.claude(),
            &format!("it is in {}", now.claude()),
        )),
        Some(Ok(_)) | None => None,
    }
}

/// What Claude Code's answer to an ask means for the tab
/// ([`Runner::mode_asked`]).
#[derive(Debug, PartialEq, Eq)]
enum Asked {
    /// For a session not shown now: nothing changes here.
    Elsewhere,
    /// Refused, or no answer in time: this notice, in the terminal and to
    /// the phones, and the mode stays.
    Refused(String),
    /// Taken: switch to this mode.
    Take(Mode),
}

/// Claude Code answered `result` to the ask for `mode` in session
/// `session`, with session `shown` in the tab: the ask is over if it was
/// that session's ([`mode::Modes::answered`]), and what to do now.
fn asked(
    modes: &mut mode::Modes,
    shown: &str,
    session: &str,
    mode: Mode,
    result: Option<Result<Mode, String>>,
) -> Asked {
    modes.answered(session);
    if session != shown {
        return Asked::Elsewhere;
    }
    match refusal(mode, result) {
        Some(why) => Asked::Refused(why),
        None => Asked::Take(mode),
    }
}

/// What Claude Code's answer to a mode set here first means for the tab
/// ([`Runner::mode_set`], #419).
#[derive(Debug, PartialEq, Eq)]
enum Set {
    /// For a session not shown now: nothing changes here.
    Elsewhere,
    /// Taken, or no process any more (the next one starts in it): the
    /// mode stays.
    Taken,
    /// Refused, or no answer in time: this notice, in the terminal and to
    /// the phones, and the tab goes back to `back`, the mode Claude Code
    /// is really in. `None` when another mode was set here since: its own
    /// answer settles it.
    Refused { why: String, back: Option<Back> },
}

/// The mode a refused change goes back to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Back {
    mode: Mode,
    /// Claude Code said it is in it (its answer, or what it reports);
    /// `false` for the mode before the change, when it said nothing.
    claude: bool,
}

/// Claude Code answered `result` to mode `mode`, set from `before` in
/// session `session` as the `seq`th change ([`mode::Modes::sets`]) before
/// asking it, with session `shown` in the tab and `said` the mode Claude
/// Code says it is in now ([`claude_agents::permission_mode`]): what it
/// means. A refusal goes back to the mode Claude Code is in, else the one
/// before the change; no answer in time while Claude Code says it is in
/// the mode asked for is taken.
#[allow(clippy::too_many_arguments)]
fn set_answered(
    modes: &mode::Modes,
    shown: &str,
    session: &str,
    mode: Mode,
    seq: u64,
    before: Mode,
    said: Option<Mode>,
    result: Option<Result<Mode, String>>,
) -> Set {
    if session != shown {
        return Set::Elsewhere;
    }
    if matches!(result, Some(Err(_))) && said == Some(mode) {
        return Set::Taken;
    }
    let answered = result.as_ref().and_then(|r| r.as_ref().ok()).copied();
    let back = match answered.or(said) {
        Some(now) => Back {
            mode: now,
            claude: true,
        },
        None => Back {
            mode: before,
            claude: false,
        },
    };
    match refusal(mode, result) {
        None => Set::Taken,
        Some(why) => Set::Refused {
            why,
            back: (modes.sets == seq).then_some(back),
        },
    }
}

/// What the tab does with an answer ([`settled`]).
#[derive(Debug, Default, PartialEq, Eq)]
struct Settled {
    /// The notice for the terminal and the phones, with the same text.
    notice: Option<String>,
    /// The mode the tab goes back to, when it changes.
    back: Option<Mode>,
}

/// What answer `answer` does to the tab in `modes` running agent `agent`:
/// the notice, and the one mode to go back to. Plan Claude Code says it
/// is in stays, as [`mode::Modes::installed`] keeps it; Plan only from
/// the mode before the change, without the plan agent, is Build
/// ([`mode::refused_fallback`]).
fn settled(modes: &mode::Modes, agent: &str, answer: Set) -> Settled {
    let Set::Refused { why, back } = answer else {
        return Settled::default();
    };
    let back = back
        .map(|b| match b.claude {
            true => b.mode,
            false => mode::refused_fallback(b.mode, agent).unwrap_or(b.mode),
        })
        .filter(|m| *m != modes.mode);
    Settled {
        notice: Some(why),
        back,
    }
}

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
        if self.app.modes.asking_for(&self.session_id).is_some() {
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
        self.app.modes.asking = Some((next, self.session_id.clone()));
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
        match asked(&mut self.app.modes, &self.session_id, session, mode, result) {
            Asked::Elsewhere => {}
            // The terminal's notice, and the phones' the same (#417).
            Asked::Refused(why) => {
                self.notice_everywhere(why);
                self.refused();
            }
            Asked::Take(m) => {
                if let Err(e) = self.apply_mode(m) {
                    self.app.error(format!("{e:#}"));
                }
            }
        }
    }

    /// Claude Code answered a mode change made here first
    /// ([`Runner::mode_now`]): a refusal, or no answer in time, is the
    /// terminal's notice and the phones' the same, and the tab goes back
    /// to the mode Claude Code is really in (#419).
    pub(super) fn mode_set(
        &mut self,
        session: &str,
        mode: Mode,
        seq: u64,
        before: Mode,
        result: Option<Result<Mode, String>>,
    ) {
        let said = claude_agents::permission_mode(session);
        let shown = self.session_id.clone();
        let modes = &self.app.modes;
        let answer = set_answered(modes, &shown, session, mode, seq, before, said, result);
        let done = settled(modes, &self.current_agent(), answer);
        if let Some(why) = done.notice {
            self.notice_everywhere(why);
        }
        if let Some(m) = done.back {
            self.app.modes.back_to(m);
            self.mode_shown();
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
    /// Claude Code's route Claude Code itself (a turn running or not). If
    /// Claude Code refuses it or doesn't answer in time, the tab goes back
    /// to the mode it is really in ([`Runner::mode_set`], #419).
    pub(super) fn mode_now(&mut self, m: Mode) {
        if self.ask_auto_first(m) {
            return;
        }
        let before = self.app.modes.mode;
        self.app.modes.set(m);
        let seq = self.app.modes.sets;
        self.mode_shown();
        let already = claude_agents::permission_mode(&self.session_id) == Some(m);
        // As at launch: never in a read-only run, which stays in plan.
        let read_only = telchar_core::permission::read_only();
        if self.app.modes.claude_route && m.settable() && !already && !read_only {
            let tx = self.tx.clone();
            let id = self.session_id.clone();
            tokio::spawn(async move {
                let result = claude_agents::set_permission_mode(&id, m).await;
                let _ = tx.send(Ev::ModeSet {
                    session: id,
                    mode: m,
                    seq,
                    before,
                    result,
                });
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
        // Telchar's own auto mode paused after too many blocks, or resumed
        // (D113), on either route (on Claude Code's, its judge of
        // Telchar's own tools, #270): the label and the phones follow.
        let paused = telchar_core::auto_mode::state(&self.session_id).paused();
        if self.app.modes.follow_pause(paused) {
            self.tap_slot.get().permission_mode(self.app.modes.wire());
        }
        if !self.app.modes.claude_route {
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

#[cfg(test)]
mod tests {
    #[cfg(all(unix, feature = "remote"))]
    use super::super::app::{App, Entry};
    use super::super::mode::Modes;
    use super::*;
    #[cfg(all(unix, feature = "remote"))]
    use serde_json::Value;
    use telchar_ai::claude_agent::registry::mode_refused;

    /// What Claude Code's no-answer refusal reads as in the terminal
    /// (`set_permission_mode` waits `MODE_WAIT`, 10 seconds).
    fn timed_out() -> String {
        mode_refused("auto", "Claude Code didn't answer within 10 seconds")
    }

    const SES: &str = "ses_asked";
    const OTHER: &str = "ses_other";

    /// A tab in Build asking Claude Code for auto mode in [`SES`], as
    /// [`Runner::ask_auto_first`] leaves it.
    fn asking() -> Modes {
        let mut m = Modes::starting(None);
        m.claude_route = true;
        m.auto_ok = true;
        m.asking = Some((Mode::Auto, SES.into()));
        m
    }

    #[test]
    fn a_refusal_is_claude_codes_own_text() {
        let why = mode_refused("auto", "auto mode isn't available on this plan");
        assert_eq!(refusal(Mode::Auto, Some(Err(why.clone()))), Some(why));
        assert_eq!(
            refusal(Mode::Auto, Some(Err(timed_out()))),
            Some(timed_out())
        );
        // Another mode in effect: it stays there, and says so.
        assert_eq!(
            refusal(Mode::Auto, Some(Ok(Mode::Build))),
            Some(mode_refused("auto", "it is in default"))
        );
        // Taken, or no process any more: nothing to say.
        assert_eq!(refusal(Mode::Auto, Some(Ok(Mode::Auto))), None);
        assert_eq!(refusal(Mode::Auto, None), None);
    }

    #[test]
    fn asking_shows_auto_pending_until_claude_code_answers() {
        let mut m = asking();
        assert_eq!(m.config_pending(SES), Some(Mode::Auto));
        // Taken: the ask is over, and the mode to switch to is auto.
        assert_eq!(
            asked(&mut m, SES, SES, Mode::Auto, Some(Ok(Mode::Auto))),
            Asked::Take(Mode::Auto)
        );
        assert_eq!(m.asking, None);
        m.set(Mode::Auto);
        assert_eq!(m.config_pending(SES), None);
        // No process any more: taken too (the next one starts in it).
        let mut m = asking();
        assert_eq!(
            asked(&mut m, SES, SES, Mode::Auto, None),
            Asked::Take(Mode::Auto)
        );
        // A mode waiting for the turn still shows when nothing is asked.
        let mut m = Modes::starting(None);
        m.pending = Some(Mode::Plan);
        assert_eq!(m.config_pending(SES), Some(Mode::Plan));
        // Never the mode already in effect.
        let mut m = asking();
        m.mode = Mode::Auto;
        assert_eq!(m.config_pending(SES), None);
    }

    /// The refusal and the timeout are the notice to show, and the ask is
    /// over with the mode where it was.
    #[test]
    fn a_refusal_or_timeout_is_the_notice_and_clears_the_ask() {
        let refused = mode_refused("auto", "auto mode isn't available on this plan");
        for why in [refused, timed_out()] {
            let mut m = asking();
            assert_eq!(
                asked(&mut m, SES, SES, Mode::Auto, Some(Err(why.clone()))),
                Asked::Refused(why)
            );
            assert_eq!(m.asking, None);
            assert_eq!(m.config_pending(SES), None);
            assert_eq!(m.mode, Mode::Build);
        }
    }

    /// Another session shown in the tab while the ask is out never sees
    /// it as pending, nor as busy; the old session's answer changes
    /// nothing in it, and ends only its own ask.
    #[test]
    fn another_session_shown_meanwhile_asked_for_nothing() {
        let mut m = asking();
        assert_eq!(m.asking_for(OTHER), None);
        assert_eq!(m.config_pending(OTHER), None);
        // The old session's answer comes while the other is shown.
        assert_eq!(
            asked(&mut m, OTHER, SES, Mode::Auto, Some(Err(timed_out()))),
            Asked::Elsewhere
        );
        assert_eq!(m.asking, None);
        // The other session asked meanwhile: an old answer leaves its ask.
        let mut m = asking();
        m.asking = Some((Mode::Auto, OTHER.into()));
        assert_eq!(
            asked(&mut m, OTHER, SES, Mode::Auto, Some(Ok(Mode::Auto))),
            Asked::Elsewhere
        );
        assert_eq!(m.asking_for(OTHER), Some(Mode::Auto));
        assert_eq!(m.config_pending(OTHER), Some(Mode::Auto));
    }

    /// #419: a tab in Auto that set accept edits in [`SES`] before asking
    /// Claude Code, as [`Runner::mode_now`] leaves it.
    fn set_first() -> Modes {
        let mut m = Modes::starting(None);
        m.claude_route = true;
        m.auto_ok = true;
        m.set(Mode::Auto);
        m.claude_seen = Some(Mode::Auto);
        m.awaiting = None;
        m.set(Mode::AcceptEdits);
        m
    }

    /// Claude Code's refusal of accept edits, as the terminal shows it.
    fn edits_refused() -> String {
        mode_refused("acceptEdits", "not allowed by your settings")
    }

    /// No answer to accept edits in time, as the terminal shows it.
    fn edits_timed_out() -> String {
        mode_refused("acceptEdits", "Claude Code didn't answer within 10 seconds")
    }

    /// Claude Code's answer `result` to the latest change in `m` (accept
    /// edits, set from `before`) while [`SES`] is shown and it says `said`.
    fn answer(
        m: &Modes,
        before: Mode,
        said: Option<Mode>,
        result: Option<Result<Mode, String>>,
    ) -> Set {
        let seq = m.sets;
        set_answered(m, SES, SES, Mode::AcceptEdits, seq, before, said, result)
    }

    /// What [`Runner::mode_set`] does with `answer` in tab `m` running
    /// agent `agent`: the notices it sends, and the tab gone back.
    fn apply(m: &mut Modes, agent: &str, answer: Set) -> Vec<String> {
        let done = settled(m, agent, answer);
        if let Some(b) = done.back {
            m.back_to(b);
        }
        done.notice.into_iter().collect()
    }

    /// #419: refused, the tab goes back to the mode Claude Code says it
    /// is in, once, with the label, GET config and `session_status` (all
    /// read [`Modes::mode`]) saying so, nothing left pending, and one
    /// notice.
    #[test]
    fn a_refused_mode_change_goes_back_to_claude_codes_mode() {
        let mut m = set_first();
        let a = answer(&m, Mode::Auto, Some(Mode::Auto), Some(Err(edits_refused())));
        assert_eq!(apply(&mut m, "build", a), vec![edits_refused()]);
        assert_eq!(m.mode, Mode::Auto);
        assert_eq!(m.wire(), Mode::Auto.wire());
        assert_eq!(m.told(), Some(Mode::Auto));
        assert_eq!(m.config_pending(SES), None);
        assert_eq!(m.awaiting, None);
        // Claude Code says the mode it was in: nothing more to adopt.
        assert_eq!(m.heard(Some(Mode::Auto)), None);
        // Claude Code reports a mode other than the one before: that one.
        let mut m = set_first();
        let a = answer(
            &m,
            Mode::Auto,
            Some(Mode::Build),
            Some(Err(edits_refused())),
        );
        assert_eq!(apply(&mut m, "build", a), vec![edits_refused()]);
        assert_eq!(m.mode, Mode::Build);
        // It answered with another mode in effect: that one, and says so.
        let mut m = set_first();
        let a = answer(&m, Mode::Auto, None, Some(Ok(Mode::Build)));
        assert_eq!(
            apply(&mut m, "build", a),
            vec![mode_refused("acceptEdits", "it is in default")]
        );
        assert_eq!(m.mode, Mode::Build);
    }

    /// #419: no answer in time goes back too, to the mode before the
    /// change when Claude Code hasn't said one; a late answer taking it
    /// after all is then adopted as Claude Code's own change.
    #[test]
    fn a_mode_change_with_no_answer_goes_back() {
        let mut m = set_first();
        let a = answer(&m, Mode::Auto, None, Some(Err(edits_timed_out())));
        assert_eq!(
            a,
            Set::Refused {
                why: edits_timed_out(),
                back: Some(Back {
                    mode: Mode::Auto,
                    claude: false
                })
            }
        );
        assert_eq!(apply(&mut m, "build", a), vec![edits_timed_out()]);
        assert_eq!(m.mode, Mode::Auto);
        assert_eq!(m.heard(Some(Mode::AcceptEdits)), Some(Mode::AcceptEdits));
    }

    /// No answer in time while Claude Code already says it is in the mode
    /// asked for: taken, with no notice that it didn't switch.
    #[test]
    fn no_answer_but_claude_code_in_the_mode_is_taken() {
        let mut m = set_first();
        let a = answer(
            &m,
            Mode::Auto,
            Some(Mode::AcceptEdits),
            Some(Err(edits_timed_out())),
        );
        assert_eq!(a, Set::Taken);
        assert!(apply(&mut m, "build", a).is_empty());
        assert_eq!(m.mode, Mode::AcceptEdits);
    }

    /// Taken, or no process any more: the mode stays as set, no notice.
    #[test]
    fn a_mode_change_claude_code_takes_stays() {
        for result in [Some(Ok(Mode::AcceptEdits)), None] {
            let mut m = set_first();
            let a = answer(&m, Mode::Auto, Some(Mode::AcceptEdits), result);
            assert_eq!(a, Set::Taken);
            assert!(apply(&mut m, "build", a).is_empty());
            assert_eq!(m.mode, Mode::AcceptEdits);
            assert_eq!(m.config_pending(SES), None);
        }
    }

    /// An answer for a session no longer shown changes nothing in the
    /// shown one, and sends no notice.
    #[test]
    fn an_answer_for_another_session_changes_nothing() {
        let mut m = set_first();
        let seq = m.sets;
        let a = set_answered(
            &m,
            OTHER,
            SES,
            Mode::AcceptEdits,
            seq,
            Mode::Auto,
            Some(Mode::Auto),
            Some(Err(edits_refused())),
        );
        assert_eq!(a, Set::Elsewhere);
        let before = m.clone();
        assert!(apply(&mut m, "build", a).is_empty());
        assert_eq!(m, before);
    }

    /// A mode set again since the ask (accept edits, build, accept edits
    /// again): the old ask's refusal only shows its notice, even though
    /// the mode is the one it asked for; the newest ask's own answer
    /// still moves the tab.
    #[test]
    fn an_old_asks_answer_leaves_a_newer_change() {
        let mut m = set_first();
        let first = m.sets;
        m.set(Mode::Build);
        m.set(Mode::AcceptEdits);
        let old = set_answered(
            &m,
            SES,
            SES,
            Mode::AcceptEdits,
            first,
            Mode::Auto,
            Some(Mode::Auto),
            Some(Err(edits_refused())),
        );
        assert_eq!(
            old,
            Set::Refused {
                why: edits_refused(),
                back: None
            }
        );
        assert_eq!(apply(&mut m, "build", old), vec![edits_refused()]);
        assert_eq!(m.mode, Mode::AcceptEdits);
        let newest = answer(
            &m,
            Mode::Build,
            Some(Mode::Build),
            Some(Err(edits_refused())),
        );
        assert_eq!(apply(&mut m, "build", newest), vec![edits_refused()]);
        assert_eq!(m.mode, Mode::Build);
    }

    /// Going back to Plan: Plan Claude Code says it is in stays, even
    /// without the plan agent (as installing keeps it), in one move; Plan
    /// only from the mode before the change, without the plan agent, is
    /// Build, also in one move.
    #[test]
    fn going_back_to_plan_follows_claude_code() {
        let mut m = set_first();
        let a = answer(&m, Mode::Auto, Some(Mode::Plan), Some(Err(edits_refused())));
        assert_eq!(
            settled(&m, "build", a),
            Settled {
                notice: Some(edits_refused()),
                back: Some(Mode::Plan)
            }
        );
        let a = answer(&m, Mode::Auto, Some(Mode::Plan), Some(Err(edits_refused())));
        assert_eq!(apply(&mut m, "build", a), vec![edits_refused()]);
        assert_eq!(m.mode, Mode::Plan);
        // Claude Code said nothing, and the mode before was Plan.
        let m = set_first();
        let a = answer(&m, Mode::Plan, None, Some(Err(edits_timed_out())));
        assert_eq!(settled(&m, "build", a).back, Some(Mode::Build));
        let a = answer(&m, Mode::Plan, None, Some(Err(edits_timed_out())));
        assert_eq!(settled(&m, PLAN_AGENT, a).back, Some(Mode::Plan));
        // Back to build mode from accept edits needs no fallback.
        let a = answer(&m, Mode::Build, None, Some(Err(edits_timed_out())));
        assert_eq!(settled(&m, "build", a).back, Some(Mode::Build));
    }

    /// The notices a phone got on `tap`, in order.
    #[cfg(all(unix, feature = "remote"))]
    fn phone_notices(
        hub: &telchar_core::remote::tap::Hub,
        tap: &telchar_core::remote::tap::Tap,
    ) -> Vec<Value> {
        let m = tap.mirror().unwrap();
        m.flush();
        m.subscribe(Some((hub.epoch(), 0)))
            .events
            .into_iter()
            .filter(|e| e["type"] == "notice")
            .collect()
    }

    /// #417: a refusal, or no answer in time, reaches the phones as a
    /// `notice` with exactly the terminal's text.
    #[cfg(all(unix, feature = "remote"))]
    #[tokio::test]
    async fn a_refusal_or_timeout_reaches_the_phone_as_the_terminal_shows_it() {
        use telchar_core::remote::tap::{kind, Hub, Limits};
        let dir = tempfile::tempdir().unwrap();
        // A hub that keeps the events (no gateway needed to read them).
        let hub = Hub::connect_to(
            kind::TUI,
            dir.path().join("no-gateway"),
            Limits {
                merge_window: std::time::Duration::ZERO,
                ..Default::default()
            },
            std::time::Duration::from_secs(60),
        );
        let tap = hub.tap_for("ses_417", Default::default(), 0);
        let refused = mode_refused("auto", "auto mode isn't available on this plan");
        let mut app = App::new();
        for result in [Some(Err(refused.clone())), Some(Err(timed_out()))] {
            let Asked::Refused(why) = asked(&mut asking(), SES, SES, Mode::Auto, result) else {
                panic!("a refusal");
            };
            super::super::notice_to(&tap, &mut app, why);
        }
        let shown: Vec<String> = app
            .entries
            .iter()
            .filter_map(|e| match e {
                Entry::Notice(n) => Some(n.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(shown, vec![refused.clone(), timed_out()]);
        let sent: Vec<String> = phone_notices(&hub, &tap)
            .iter()
            .map(|e| e["message"].as_str().unwrap().to_string())
            .collect();
        assert_eq!(sent, shown);
    }

    /// #419: a refused or unanswered change of another mode reaches the
    /// phones as a `notice` with exactly the terminal's text.
    #[cfg(all(unix, feature = "remote"))]
    #[tokio::test]
    async fn a_refused_mode_change_reaches_the_phone_as_the_terminal_shows_it() {
        use telchar_core::remote::tap::{kind, Hub, Limits};
        let dir = tempfile::tempdir().unwrap();
        let hub = Hub::connect_to(
            kind::TUI,
            dir.path().join("no-gateway"),
            Limits {
                merge_window: std::time::Duration::ZERO,
                ..Default::default()
            },
            std::time::Duration::from_secs(60),
        );
        let tap = hub.tap_for("ses_419", Default::default(), 0);
        let mut app = App::new();
        for result in [Some(Err(edits_refused())), Some(Err(edits_timed_out()))] {
            let mut m = set_first();
            let a = answer(&m, Mode::Auto, None, result);
            for why in apply(&mut m, "build", a) {
                super::super::notice_to(&tap, &mut app, why);
            }
        }
        let shown: Vec<String> = app
            .entries
            .iter()
            .filter_map(|e| match e {
                Entry::Notice(n) => Some(n.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(shown, vec![edits_refused(), edits_timed_out()]);
        let sent: Vec<String> = phone_notices(&hub, &tap)
            .iter()
            .map(|e| e["message"].as_str().unwrap().to_string())
            .collect();
        assert_eq!(sent, shown);
    }
}
