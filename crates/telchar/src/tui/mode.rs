//! The permission mode in the terminal UI (D113): each tab's mode, what
//! Shift+Tab does with it, and what Claude Code says its mode is.
//!
//! - **Shift+Tab** cycles Build → Plan → Auto → Build ([`Mode::next`]),
//!   Auto skipped where it isn't available, Plan skipped when the `plan`
//!   agent is turned off.
//! - **Plan is the `plan` agent:** entering it switches to `plan`, leaving
//!   it goes back to the agent you had (the Build slot), your own
//!   included. Tab still cycles the agents: landing on `plan` is Plan
//!   mode, landing on another agent from Plan is Build with that agent.
//! - **Claude Code's own tools** (D96): the mode is Claude Code's. Telchar
//!   passes it, and shows the mode Claude Code says it is in, adopting a
//!   change Claude Code made (its settings started it in auto, its plan
//!   approval moved on) unless a change made here is still on its way.
//!
//! [`super::mode_host`] applies these to the session and the screen.

pub use telchar_core::permission_mode::{Mode, PLAN_AGENT};

/// One tab's permission mode and what goes with it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Modes {
    pub mode: Mode,
    /// A mode was chosen (`--permission-mode`, `permissionMode`, a key or
    /// an answer here, or one Claude Code said it is in): Claude Code is
    /// told it. Until then Claude Code's own settings decide its mode.
    pub chosen: bool,
    /// The agent the Build slot holds while Plan runs: what leaving Plan
    /// goes back to.
    pub build_agent: Option<String>,
    /// The mode to take once the agent leaves `plan` (Shift+Tab from Plan,
    /// a plan approval's answer); Build when unset.
    pub after_plan: Option<Mode>,
    /// The mode Claude Code last said it is in, so only a change of it is
    /// adopted.
    pub claude_seen: Option<Mode>,
    /// A mode set here that Claude Code hasn't said it is in yet, and how
    /// many turns had ended when it was set: until it says so (or a turn
    /// has passed, which carried the mode), what it says isn't adopted.
    pub awaiting: Option<(Mode, u64)>,
    /// How many turns have ended in this tab.
    pub turns: u64,
    /// How many modes were set here ([`Modes::set`]): an ask to Claude
    /// Code carries the count it was made at, so its answer only moves
    /// the tab back while no newer change was made since (#419).
    pub sets: u64,
    /// The mode a request to Claude Code is on its way for (auto mode),
    /// and the session it asked for: the mode changes only once Claude
    /// Code takes it, and meanwhile that session's phones see it as
    /// pending (#417). Another session shown in the tab meanwhile asked
    /// for nothing.
    pub asking: Option<(Mode, String)>,
    /// The current agent's id, for the label (`⏸ review mode on`).
    pub agent: String,
    /// The session runs Claude Code's own tools (D96): the mode is Claude
    /// Code's, and auto mode is Claude Code's own.
    pub claude_route: bool,
    /// Auto mode is available in this tab (the route and `--read-only`
    /// allow it, [`telchar_core::permission_mode::auto_unavailable`]).
    pub auto_ok: bool,
    /// A mode chosen mid-turn that changes the agent (into or out of
    /// Plan): it waits for the turn to end, as a phone's agent change
    /// does (D43), and the label shows it as pending.
    pub pending: Option<Mode>,
    /// Why auto mode isn't available in this tab, when it isn't: what the
    /// notices say ([`telchar_core::permission_mode::auto_unavailable`]).
    pub auto_why: Option<String>,
    /// Telchar's own auto mode is paused after too many blocks (D113):
    /// the label says so, and the phones get `auto_paused`.
    pub paused: bool,
}

/// What installing a session did to the tab's mode
/// ([`Modes::installed`]).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Installed {
    /// The mode changed.
    pub changed: bool,
    /// Auto mode was dropped because it isn't available any more.
    pub auto_dropped: bool,
}

impl Modes {
    /// Starting in `mode`, chosen when a flag or config gave it.
    pub fn starting(mode: Option<Mode>) -> Modes {
        Modes {
            mode: mode.unwrap_or_default(),
            chosen: mode.is_some(),
            ..Modes::default()
        }
    }

    /// What the mode lets a permission ask offer (D113).
    pub fn offer(&self) -> super::ask::Offer {
        super::ask::Offer {
            auto: self.auto_ok && self.mode != Mode::Auto,
            accepting: self.mode == Mode::AcceptEdits,
        }
    }

    /// The mode on the remote protocol: `auto_paused` while Telchar's own
    /// auto mode is paused (D113), else the mode's own name.
    pub fn wire(&self) -> &'static str {
        if self.mode == Mode::Auto && self.paused {
            telchar_core::permission_mode::PAUSED_WIRE
        } else {
            self.mode.wire()
        }
    }

    /// The mode Claude Code is being asked to enter for session
    /// `session`, if it is.
    pub fn asking_for(&self, session: &str) -> Option<Mode> {
        self.asking
            .as_ref()
            .filter(|(_, s)| s == session)
            .map(|(m, _)| *m)
    }

    /// Claude Code answered the ask for `session`: it's over, if it was
    /// that session's. `false` for another session's (an old one's).
    pub fn answered(&mut self, session: &str) -> bool {
        let mine = self.asking_for(session).is_some();
        if mine {
            self.asking = None;
        }
        mine
    }

    /// The mode a phone's `GET …/config` for `session` reports as
    /// `pending` (D113, #417): the one Claude Code is being asked to
    /// enter for it, else one waiting for the turn to end; never the mode
    /// already in effect.
    pub fn config_pending(&self, session: &str) -> Option<Mode> {
        self.asking_for(session)
            .or(self.pending)
            .filter(|p| *p != self.mode)
    }

    /// The status line's label: `⏸ build mode on`, `⏵⏵ auto mode on`,
    /// and a mode waiting for the turn to end (`⏸ build mode on → ⏸ plan
    /// mode on after this turn`).
    pub fn label(&self) -> String {
        let now = if self.mode == Mode::Auto && self.paused {
            telchar_core::permission_mode::PAUSED_LABEL.to_string()
        } else {
            self.mode.label(&self.agent)
        };
        match self.pending.filter(|p| *p != self.mode) {
            Some(p) => format!("{now} → {} after this turn", p.label(&self.agent)),
            None => now,
        }
    }

    /// A session running agent `to` was installed in the tab, on Claude
    /// Code's own tools (`claude_route`) or Telchar's, with Claude Code
    /// saying it is in `said`. Brings the mode in line with it:
    ///
    /// - an agent change from the one installed before moves the mode as
    ///   [`after_agent`] says (into Plan on `plan`, out of it on leaving);
    /// - on Claude Code's route, a mode Claude Code changed by itself is
    ///   taken ([`Modes::heard`]), also in a tab not shown;
    /// - the `plan` agent is always Plan mode, and Plan without it is
    ///   Build, unless Claude Code itself says it is planning;
    /// - on Telchar's route, a mode only Claude Code has (`dontAsk`,
    ///   `bypassPermissions`) is Build, and so is auto mode where it isn't
    ///   available (`auto_dropped`).
    pub fn installed(&mut self, to: &str, claude_route: bool, said: Option<Mode>) -> Installed {
        let before = self.mode;
        let from = std::mem::replace(&mut self.agent, to.to_string());
        self.claude_route = claude_route;
        if !from.is_empty() && from != to {
            let after = self.after_plan.take();
            if to == PLAN_AGENT && from != PLAN_AGENT {
                self.build_agent = Some(from.clone());
            }
            if let Some(m) = after_agent(self.mode, &from, to, after) {
                self.set(m);
            }
        }
        if claude_route {
            if let Some(m) = self.heard(said) {
                self.mode = m;
                self.chosen = true;
            }
        }
        let planning_by_itself = claude_route && self.claude_seen == Some(Mode::Plan);
        if to == PLAN_AGENT && self.mode != Mode::Plan {
            self.set(Mode::Plan);
        } else if to != PLAN_AGENT && self.mode == Mode::Plan && !planning_by_itself {
            self.set(Mode::Build);
        }
        if !claude_route && matches!(self.mode, Mode::Bypass | Mode::DontAsk) {
            self.set(Mode::Build);
        }
        let mut auto_dropped = false;
        if self.mode == Mode::Auto && !self.auto_ok {
            self.set(Mode::Build);
            auto_dropped = true;
        }
        Installed {
            changed: self.mode != before,
            auto_dropped,
        }
    }

    /// The mode Claude Code is told, if any: `None` until one was chosen.
    pub fn told(&self) -> Option<Mode> {
        self.chosen.then_some(self.mode)
    }

    /// Note a mode set here, which Claude Code is told next.
    pub fn set(&mut self, mode: Mode) {
        self.mode = mode;
        self.chosen = true;
        self.awaiting = Some((mode, self.turns));
        self.sets += 1;
    }

    /// Claude Code refused a mode set here, or didn't answer in time
    /// (#419): back to `mode`, the one it is really in. Nothing is
    /// awaited any more, so a change Claude Code makes later (a late
    /// answer taking it after all) is adopted as any of its own is.
    pub fn back_to(&mut self, mode: Mode) {
        self.mode = mode;
        self.chosen = true;
        self.awaiting = None;
    }

    /// Follow whether Telchar's own auto mode is paused (`state_paused`,
    /// D113), on either route: on Claude Code's, Telchar's judge pauses on
    /// Telchar's own tools beside Claude Code's (#270). `true` when the
    /// label and the phones need telling.
    pub fn follow_pause(&mut self, state_paused: bool) -> bool {
        let paused = self.mode == Mode::Auto && state_paused;
        let changed = paused != self.paused;
        self.paused = paused;
        changed
    }

    /// What Claude Code says now (`said`): the mode to adopt, if the label
    /// should change. A change Claude Code made is adopted; while a mode
    /// set here is on its way, only once Claude Code says it (or a turn
    /// carried it and Claude Code says otherwise: it didn't take it).
    pub fn heard(&mut self, said: Option<Mode>) -> Option<Mode> {
        let said = said?;
        if let Some((want, at)) = self.awaiting {
            if said == want {
                self.awaiting = None;
                self.claude_seen = Some(said);
                return None;
            }
            if self.turns <= at {
                return None;
            }
            self.awaiting = None;
        } else if self.claude_seen == Some(said) {
            return None;
        }
        self.claude_seen = Some(said);
        (said != self.mode).then_some(said)
    }
}

/// What a press of Shift+Tab does from `mode`, with `auto` (auto mode
/// available) and `plan` (the `plan` agent is there): the next mode, Plan
/// skipped without its agent. `None` when there is nowhere to go.
pub fn cycled(mode: Mode, auto: bool, plan: bool) -> Option<Mode> {
    let mut next = mode.next(auto);
    if next == Mode::Plan && !plan {
        next = Mode::Plan.next(auto);
    }
    (next != mode).then_some(next)
}

/// A new tab's modes and agent: starting in `start`, and for a new
/// session (`fresh`) in Plan, the `plan` agent, with `agent` kept in the
/// Build slot. A restored tab keeps its session's agent; installing it
/// brings the mode in line ([`Modes::installed`]).
pub fn fresh_tab(
    start: Option<Mode>,
    agent: Option<String>,
    fresh: bool,
) -> (Modes, Option<String>) {
    let mut modes = Modes::starting(start);
    if fresh && start == Some(Mode::Plan) && agent.as_deref() != Some(PLAN_AGENT) {
        modes.build_agent = agent;
        return (modes, Some(PLAN_AGENT.to_string()));
    }
    (modes, agent)
}

/// Where a refused auto mode leaves the tab (D113): where it was, but
/// Plan without the `plan` agent (a plan approval's "use auto mode" after
/// the agent left `plan`) is Build, so the next turn doesn't tell Claude
/// Code to plan again.
pub fn refused_fallback(mode: Mode, agent: &str) -> Option<Mode> {
    (mode == Mode::Plan && agent != PLAN_AGENT).then_some(Mode::Build)
}

/// Whether going from `from` to `to` changes the agent (into or out of
/// Plan), so a press mid-turn waits for the turn to end.
pub fn waits_for_turn(from: Mode, to: Mode) -> bool {
    from == Mode::Plan || to == Mode::Plan
}

/// How a change to mode `to` from agent `agent` moves the agent: to `plan`
/// on entering Plan, back to the Build slot's agent (`build`, else
/// `default`) on leaving it, else not at all.
pub fn agent_for(to: Mode, agent: &str, build: Option<&str>, default: &str) -> Option<String> {
    match (to == Mode::Plan, agent == PLAN_AGENT) {
        (true, false) => Some(PLAN_AGENT.to_string()),
        (false, true) => Some(
            build
                .filter(|b| *b != PLAN_AGENT && !b.is_empty())
                .unwrap_or(default)
                .to_string(),
        ),
        _ => None,
    }
}

/// The mode once the agent changed from `from` to `to` (a Tab, `/agent`,
/// Shift+Tab's own switch, or a plan approval): `plan` is Plan mode;
/// leaving it takes `after` (Build by default); another agent keeps the
/// mode, filling the Build slot. `None` when the mode stays.
pub fn after_agent(mode: Mode, from: &str, to: &str, after: Option<Mode>) -> Option<Mode> {
    if to == PLAN_AGENT {
        return (mode != Mode::Plan).then_some(Mode::Plan);
    }
    if mode == Mode::Plan || from == PLAN_AGENT {
        let next = after.filter(|m| *m != Mode::Plan).unwrap_or(Mode::Build);
        return (next != mode).then_some(next);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn installed_in(agent: &str, mode: Mode) -> Modes {
        let mut m = Modes::starting(Some(mode));
        m.agent = agent.into();
        m.auto_ok = true;
        m
    }

    // Review #4: Plan with a non-plan agent on Telchar's route is Build
    // (a phone's agent change, `/new` under permissionMode plan, a
    // session picked in /sessions); the plan agent is always Plan.
    #[test]
    fn installing_brings_plan_in_line_with_the_agent() {
        for (from, to) in [
            ("plan", "build"),
            ("", "build"),
            ("build", "review"),
            ("", "review"),
        ] {
            let mut m = installed_in(from, Mode::Plan);
            let done = m.installed(to, false, None);
            assert_eq!(m.mode, Mode::Build, "{from} -> {to}");
            assert!(done.changed);
            assert_eq!(m.agent, to);
        }
        for from in ["", "build"] {
            let mut m = installed_in(from, Mode::Build);
            m.installed("plan", false, None);
            assert_eq!(m.mode, Mode::Plan, "{from}");
        }
        // Leaving plan takes the mode a plan approval chose.
        let mut m = installed_in("plan", Mode::Plan);
        m.after_plan = Some(Mode::AcceptEdits);
        m.installed("build", false, None);
        assert_eq!(m.mode, Mode::AcceptEdits);
        assert_eq!(m.after_plan, None);
        // Entering plan keeps the agent for Build.
        let mut m = installed_in("review", Mode::Build);
        m.installed("plan", false, None);
        assert_eq!(m.build_agent.as_deref(), Some("review"));
        // The same agent installed again (a turn's end) keeps a stored
        // after_plan for the switch still to come.
        let mut m = installed_in("plan", Mode::Plan);
        m.after_plan = Some(Mode::Auto);
        let done = m.installed("plan", true, None);
        assert!(!done.changed);
        assert_eq!(m.after_plan, Some(Mode::Auto));
    }

    // On Claude Code's route Plan without the plan agent stays while
    // Claude Code itself says it is planning.
    #[test]
    fn claude_codes_own_plan_stays() {
        let mut m = installed_in("build", Mode::Build);
        m.chosen = false;
        m.installed("build", true, Some(Mode::Plan));
        assert_eq!(m.mode, Mode::Plan);
        let mut m = installed_in("build", Mode::Plan);
        m.installed("build", true, Some(Mode::Build));
        assert_eq!(m.mode, Mode::Build);
    }

    // Review #5: a mode only Claude Code has is Build on Telchar's route,
    // and Claude Code's word isn't read there; auto where it isn't
    // available is Build and says so.
    #[test]
    fn telchars_route_never_keeps_claude_codes_own_modes() {
        for mode in [Mode::DontAsk, Mode::Bypass] {
            let mut m = installed_in("build", mode);
            m.installed("build", false, Some(Mode::DontAsk));
            assert_eq!(m.mode, Mode::Build, "{mode:?}");
        }
        let mut m = installed_in("build", Mode::Build);
        m.chosen = false;
        m.installed("build", false, Some(Mode::DontAsk));
        assert_eq!(m.mode, Mode::Build);
        assert_eq!(m.claude_seen, None);
        let mut m = installed_in("build", Mode::Auto);
        m.auto_ok = false;
        let done = m.installed("build", false, None);
        assert_eq!(m.mode, Mode::Build);
        assert!(done.auto_dropped);
    }

    // Review #7: a tab not shown takes a mode Claude Code changed by
    // itself when its session is installed.
    #[test]
    fn installing_hears_claude_code() {
        let mut m = installed_in("build", Mode::Build);
        m.claude_seen = Some(Mode::Build);
        let done = m.installed("build", true, Some(Mode::AcceptEdits));
        assert_eq!(m.mode, Mode::AcceptEdits);
        assert!(done.changed);
    }

    // Review #6: a refused auto leaves Plan without the plan agent as
    // Build; anything else stays.
    #[test]
    fn a_refused_auto_falls_back_to_build_off_the_plan_agent() {
        assert_eq!(refused_fallback(Mode::Plan, "build"), Some(Mode::Build));
        assert_eq!(refused_fallback(Mode::Plan, "plan"), None);
        assert_eq!(refused_fallback(Mode::Build, "build"), None);
        assert_eq!(refused_fallback(Mode::AcceptEdits, "build"), None);
    }

    // A new tab starting in Plan is in the plan agent; a restored one
    // keeps its session's.
    #[test]
    fn a_fresh_tab_starting_in_plan_runs_the_plan_agent() {
        let (m, a) = fresh_tab(Some(Mode::Plan), Some("review".into()), true);
        assert_eq!(a.as_deref(), Some("plan"));
        assert_eq!(m.build_agent.as_deref(), Some("review"));
        let (_, a) = fresh_tab(Some(Mode::Plan), None, false);
        assert_eq!(a, None);
        let (_, a) = fresh_tab(Some(Mode::Build), Some("review".into()), true);
        assert_eq!(a.as_deref(), Some("review"));
    }

    // Mid-turn: a change into or out of Plan waits, and the label says
    // so; others don't.
    #[test]
    fn a_pending_mode_shows_in_the_label() {
        assert!(waits_for_turn(Mode::Build, Mode::Plan));
        assert!(waits_for_turn(Mode::Plan, Mode::Auto));
        assert!(!waits_for_turn(Mode::Build, Mode::Auto));
        assert!(!waits_for_turn(Mode::Auto, Mode::AcceptEdits));
        let mut m = installed_in("build", Mode::Build);
        assert_eq!(m.label(), Mode::Build.label("build"));
        m.pending = Some(Mode::Plan);
        let l = m.label();
        assert!(l.contains("→") && l.ends_with("after this turn"), "{l}");
        assert!(l.contains(&Mode::Plan.label("build")), "{l}");
    }

    #[test]
    fn shift_tab_cycles_build_plan_auto_and_back() {
        let mut m = Mode::Build;
        let mut seen = vec![m];
        for _ in 0..3 {
            m = cycled(m, true, true).unwrap();
            seen.push(m);
        }
        assert_eq!(seen, [Mode::Build, Mode::Plan, Mode::Auto, Mode::Build]);
    }

    #[test]
    fn without_auto_it_cycles_build_and_plan() {
        assert_eq!(cycled(Mode::Build, false, true), Some(Mode::Plan));
        assert_eq!(cycled(Mode::Plan, false, true), Some(Mode::Build));
        // From auto (Claude Code said so) the first press goes to Build.
        assert_eq!(cycled(Mode::Auto, false, true), Some(Mode::Build));
        assert_eq!(cycled(Mode::Auto, true, true), Some(Mode::Build));
    }

    #[test]
    fn without_the_plan_agent_plan_is_skipped() {
        assert_eq!(cycled(Mode::Build, true, false), Some(Mode::Auto));
        assert_eq!(cycled(Mode::AcceptEdits, true, false), Some(Mode::Auto));
        // Nothing to cycle to.
        assert_eq!(cycled(Mode::Build, false, false), None);
        assert_eq!(cycled(Mode::AcceptEdits, false, false), Some(Mode::Build));
    }

    #[test]
    fn accept_edits_and_bypass_go_on_in_claude_codes_order() {
        assert_eq!(cycled(Mode::AcceptEdits, true, true), Some(Mode::Plan));
        assert_eq!(cycled(Mode::AcceptEdits, false, true), Some(Mode::Plan));
        assert_eq!(cycled(Mode::Bypass, true, true), Some(Mode::Auto));
        assert_eq!(cycled(Mode::Bypass, false, true), Some(Mode::Build));
        // The cycle never reaches accept edits.
        for start in [Mode::Build, Mode::Plan, Mode::Auto, Mode::AcceptEdits] {
            let mut m = start;
            for _ in 0..8 {
                m = cycled(m, true, true).unwrap();
                assert_ne!(m, Mode::AcceptEdits);
            }
        }
    }

    #[test]
    fn plan_switches_the_agent_and_back_to_the_one_you_had() {
        assert_eq!(
            agent_for(Mode::Plan, "build", None, "build").as_deref(),
            Some("plan")
        );
        // A custom agent in the Build slot comes back.
        assert_eq!(
            agent_for(Mode::Auto, "plan", Some("reviewer"), "build").as_deref(),
            Some("reviewer")
        );
        assert_eq!(
            agent_for(Mode::Build, "plan", Some("reviewer"), "build").as_deref(),
            Some("reviewer")
        );
        // None remembered (started in plan): the default agent.
        assert_eq!(
            agent_for(Mode::Build, "plan", None, "build").as_deref(),
            Some("build")
        );
        // A slot that names plan itself never loops back to it.
        assert_eq!(
            agent_for(Mode::Build, "plan", Some("plan"), "build").as_deref(),
            Some("build")
        );
        // Modes outside Plan leave the agent alone.
        assert_eq!(agent_for(Mode::Auto, "reviewer", None, "build"), None);
        assert_eq!(agent_for(Mode::Build, "build", None, "build"), None);
        assert_eq!(agent_for(Mode::Plan, "plan", None, "build"), None);
    }

    #[test]
    fn tab_onto_plan_is_plan_mode_and_off_it_is_build_with_that_agent() {
        assert_eq!(
            after_agent(Mode::Build, "build", "plan", None),
            Some(Mode::Plan)
        );
        assert_eq!(
            after_agent(Mode::Auto, "build", "plan", None),
            Some(Mode::Plan)
        );
        assert_eq!(
            after_agent(Mode::Plan, "plan", "reviewer", None),
            Some(Mode::Build)
        );
        // Shift+Tab from Plan asked for Auto.
        assert_eq!(
            after_agent(Mode::Plan, "plan", "build", Some(Mode::Auto)),
            Some(Mode::Auto)
        );
        // A plan approval's accept edits.
        assert_eq!(
            after_agent(Mode::Plan, "plan", "build", Some(Mode::AcceptEdits)),
            Some(Mode::AcceptEdits)
        );
        // Another agent keeps the mode: it fills the Build slot.
        assert_eq!(after_agent(Mode::Auto, "build", "reviewer", None), None);
        assert_eq!(
            after_agent(Mode::AcceptEdits, "build", "reviewer", None),
            None
        );
        assert_eq!(after_agent(Mode::Build, "build", "reviewer", None), None);
        // Plan (Claude Code said so) without the plan agent: leaving it by
        // a Tab is Build.
        assert_eq!(
            after_agent(Mode::Plan, "build", "reviewer", None),
            Some(Mode::Build)
        );
    }

    #[test]
    fn a_change_claude_code_made_is_adopted_once() {
        let mut m = Modes::default();
        // Claude Code's settings started it in auto.
        assert_eq!(m.heard(Some(Mode::Auto)), Some(Mode::Auto));
        m.mode = Mode::Auto;
        assert_eq!(m.heard(Some(Mode::Auto)), None);
        // Nothing said: nothing changes.
        assert_eq!(m.heard(None), None);
        // Its circuit breaker went back to default.
        assert_eq!(m.heard(Some(Mode::Build)), Some(Mode::Build));
    }

    #[test]
    fn a_change_made_here_isnt_undone_while_on_its_way() {
        let mut m = Modes {
            claude_seen: Some(Mode::Build),
            ..Modes::default()
        };
        m.set(Mode::Plan);
        assert!(m.chosen);
        // Claude Code still says default: not adopted, the press stands.
        assert_eq!(m.heard(Some(Mode::Build)), None);
        assert_eq!(m.mode, Mode::Plan);
        // It took it.
        assert_eq!(m.heard(Some(Mode::Plan)), None);
        assert_eq!(m.awaiting, None);
        assert_eq!(m.claude_seen, Some(Mode::Plan));
    }

    #[test]
    fn a_mode_claude_code_didnt_take_is_corrected_after_a_turn() {
        let mut m = Modes {
            claude_seen: Some(Mode::Build),
            ..Modes::default()
        };
        m.set(Mode::Auto);
        assert_eq!(m.heard(Some(Mode::Build)), None);
        // The turn carried auto; Claude Code still says default.
        m.turns += 1;
        assert_eq!(m.heard(Some(Mode::Build)), Some(Mode::Build));
        assert_eq!(m.awaiting, None);
    }

    #[test]
    fn labels_follow_the_mode_and_the_build_slots_agent() {
        let mut m = Modes::starting(None);
        assert!(!m.chosen);
        assert_eq!(m.told(), None);
        m.agent = "build".into();
        assert_eq!(m.label(), "⏸ build mode on");
        m.agent = "reviewer".into();
        assert_eq!(m.label(), "⏸ reviewer mode on");
        let m = Modes::starting(Some(Mode::AcceptEdits));
        assert!(m.chosen);
        assert_eq!(m.told(), Some(Mode::AcceptEdits));
        assert_eq!(m.label(), "⏵⏵ accept edits on");
    }

    /// Bounded property: from any mode, with or without auto and the plan
    /// agent, pressing Shift+Tab never lands on accept edits, never on Auto
    /// without it, and comes back round within three presses.
    #[test]
    fn property_the_cycle_is_closed_and_short() {
        let all = [
            Mode::Build,
            Mode::Plan,
            Mode::Auto,
            Mode::AcceptEdits,
            Mode::Bypass,
            Mode::DontAsk,
        ];
        for auto in [false, true] {
            for plan in [false, true] {
                for start in all {
                    let mut m = start;
                    let mut path = Vec::new();
                    for _ in 0..6 {
                        let Some(n) = cycled(m, auto, plan) else {
                            break;
                        };
                        assert_ne!(n, Mode::AcceptEdits);
                        assert!(auto || n != Mode::Auto, "{start:?} {path:?}");
                        assert!(plan || n != Mode::Plan, "{start:?} {path:?}");
                        path.push(n);
                        m = n;
                    }
                    if let Some(first) = path.first().copied() {
                        let back = path.iter().skip(1).position(|x| *x == first);
                        assert!(
                            back.is_some_and(|i| i < 3) || path.len() < 2,
                            "{start:?} auto={auto} plan={plan}: {path:?}"
                        );
                    }
                }
            }
        }
    }

    /// D113: a paused auto mode says so on the status line and to the
    /// phones; resumed, it's auto mode again.
    #[test]
    fn a_paused_auto_mode_says_so() {
        let mut m = installed_in("build", Mode::Auto);
        m.auto_ok = true;
        assert_eq!(m.wire(), "auto");
        m.paused = true;
        assert!(
            m.label().starts_with("⏸ auto mode paused · asking"),
            "{}",
            m.label()
        );
        assert_eq!(m.wire(), "auto_paused");
        // Only in auto mode.
        m.set(Mode::Build);
        assert_eq!(m.wire(), Mode::Build.wire());
        assert!(!m.label().contains("paused"));
    }

    /// #270: on Claude Code's route too, Telchar's judge pausing (on
    /// Telchar's own tools) shows as paused, and resuming clears it.
    #[test]
    fn a_pause_is_followed_on_claude_codes_route_too() {
        for claude in [false, true] {
            let mut m = installed_in("build", Mode::Auto);
            m.auto_ok = true;
            m.claude_route = claude;
            assert!(m.follow_pause(true), "{claude}");
            assert_eq!(m.wire(), "auto_paused");
            assert!(m.label().starts_with("⏸ auto mode paused · asking"));
            assert!(!m.follow_pause(true), "no change, nothing to tell");
            assert!(m.follow_pause(false));
            assert_eq!(m.wire(), "auto");
            // Outside auto mode a paused state shows nothing.
            m.set(Mode::Build);
            m.follow_pause(true);
            assert!(!m.label().contains("paused"));
        }
    }
}
