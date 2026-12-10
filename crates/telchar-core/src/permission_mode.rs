//! Permission modes (D113): Build, Plan and Auto, which Shift+Tab cycles,
//! and accept edits outside the cycle, as Claude Code's `default`, `plan`,
//! `auto` and `acceptEdits`.
//!
//! - **Build** is Telchar's rules as they are: what they ask, you're
//!   asked. Its slot holds the agent you work with (`build`, or one of
//!   your own primary agents).
//! - **Plan** is the `plan` agent.
//! - **Auto** has a model judge what the rules would ask about. On Claude
//!   Code's own tools (D96) it is Claude Code's own auto mode; Telchar's
//!   own classifier is a later stage, so on Telchar's tools it isn't
//!   available yet ([`auto_unavailable`]).
//! - **Accept edits** runs edits inside the project that would ask
//!   without asking; reached by `--permission-mode acceptEdits`, the
//!   `permissionMode` config and D112's two answers that ask for it.
//!
//! Claude Code can also be in a mode Telchar never sets (its settings'
//! `defaultMode`): `bypassPermissions` or `dontAsk`. Telchar shows it and
//! Shift+Tab goes on in Claude Code's order.

use serde::{Deserialize, Serialize};

/// The `plan` agent, which Plan mode switches to.
pub const PLAN_AGENT: &str = "plan";

/// A session's permission mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Mode {
    /// Claude Code's `default` ("manual"): the rules decide, and what they
    /// ask, you're asked.
    #[default]
    Build,
    /// Claude Code's `plan`: the `plan` agent.
    Plan,
    /// Claude Code's `auto`: a model judges what the rules would ask.
    Auto,
    /// Claude Code's `acceptEdits`, outside the cycle.
    AcceptEdits,
    /// Claude Code's `bypassPermissions`, which only Claude Code's own
    /// settings start in: shown, never set by Telchar.
    Bypass,
    /// Claude Code's `dontAsk`, which only Claude Code's own settings
    /// start in: shown, never set by Telchar.
    DontAsk,
}

/// What `--permission-mode` and `permissionMode` take, for messages.
pub const NAMES: &str = "build (or default, manual), plan, auto, acceptEdits";

impl Mode {
    /// A mode by the name `--permission-mode` and `permissionMode` take:
    /// `build` (Claude Code's `default` and `manual` too), `plan`, `auto`
    /// or `acceptEdits`. Claude Code's own `bypassPermissions` and
    /// `dontAsk` are not taken: Telchar never sets them.
    pub fn parse(s: &str) -> Option<Mode> {
        Some(match s.trim() {
            "build" | "default" | "manual" => Mode::Build,
            "plan" => Mode::Plan,
            "auto" => Mode::Auto,
            "acceptEdits" => Mode::AcceptEdits,
            _ => return None,
        })
    }

    /// [`Mode::parse`], or an error naming the modes it takes.
    pub fn parse_or_err(s: &str) -> Result<Mode, String> {
        Mode::parse(s).ok_or_else(|| format!("unknown permission mode {s:?}: use one of {NAMES}"))
    }

    /// The mode Claude Code names `s` (its `init` message, its answer to a
    /// mode change, D113): `default`, `plan`, `auto`, `acceptEdits`,
    /// `bypassPermissions` or `dontAsk`.
    pub fn from_claude(s: &str) -> Option<Mode> {
        Some(match s {
            "default" => Mode::Build,
            "plan" => Mode::Plan,
            "auto" => Mode::Auto,
            "acceptEdits" => Mode::AcceptEdits,
            "bypassPermissions" => Mode::Bypass,
            "dontAsk" => Mode::DontAsk,
            _ => return None,
        })
    }

    /// Claude Code's name for it, as `--permission-mode` and its mode
    /// change take it.
    pub fn claude(self) -> &'static str {
        match self {
            Mode::Build => "default",
            Mode::Plan => "plan",
            Mode::Auto => "auto",
            Mode::AcceptEdits => "acceptEdits",
            Mode::Bypass => "bypassPermissions",
            Mode::DontAsk => "dontAsk",
        }
    }

    /// Its name on the remote protocol's `session_status`
    /// (`permission_mode`): `build`, `plan`, `auto`, `acceptEdits`, and
    /// for the two only Claude Code sets, Claude Code's own name.
    pub fn wire(self) -> &'static str {
        match self {
            Mode::Build => "build",
            Mode::Plan => "plan",
            Mode::Auto => "auto",
            Mode::AcceptEdits => "acceptEdits",
            Mode::Bypass => "bypassPermissions",
            Mode::DontAsk => "dontAsk",
        }
    }

    /// The mode Shift+Tab goes to: Build → Plan → Auto → Build, Auto
    /// skipped when it isn't available (`auto`). Accept edits goes to Plan
    /// and `bypassPermissions` to Auto, as Claude Code's cycle runs;
    /// `dontAsk`, never in Claude Code's cycle, goes to Build.
    pub fn next(self, auto: bool) -> Mode {
        match self {
            Mode::Build | Mode::AcceptEdits => Mode::Plan,
            Mode::Plan | Mode::Bypass if auto => Mode::Auto,
            Mode::Plan | Mode::Bypass | Mode::Auto | Mode::DontAsk => Mode::Build,
        }
    }

    /// The status line's label, as Claude Code's footer words it: `⏸
    /// build mode on`, with one of your own agents in the Build slot `⏸
    /// review mode on` (`agent`, its id).
    pub fn label(self, agent: &str) -> String {
        match self {
            Mode::Build => {
                let a = if agent.is_empty() || agent == PLAN_AGENT {
                    "build"
                } else {
                    agent
                };
                format!("⏸ {a} mode on")
            }
            Mode::Plan => "⏸ plan mode on".into(),
            Mode::Auto => "⏵⏵ auto mode on".into(),
            Mode::AcceptEdits => "⏵⏵ accept edits on".into(),
            Mode::Bypass => "⏵⏵ bypass permissions on".into(),
            Mode::DontAsk => "⏵⏵ don't ask on".into(),
        }
    }

    /// Whether the mode is one Telchar sets: the cycle's three and accept
    /// edits.
    pub fn settable(self) -> bool {
        !matches!(self, Mode::Bypass | Mode::DontAsk)
    }
}

/// Where a session's tool calls are checked, for whether auto mode is
/// available.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Route {
    /// Telchar's own gate (every provider, Claude Code with Telchar's
    /// tools included).
    Telchar,
    /// Claude Code's own tools (D96): Claude Code's own classifier decides.
    ClaudeCode,
}

/// Why auto mode isn't available here, or `None` when it is: the single
/// check the cycle, `--permission-mode auto` and the plan approval's
/// "use auto mode" ask (D113).
///
/// - A read-only run ([D97](../../../DECISIONLOG.md#d97)) is absolute:
///   auto would approve nothing more.
/// - On Claude Code's own tools, Claude Code's own classifier decides, so
///   it is available (Claude Code may still refuse it, and says why).
/// - On Telchar's own tools it needs Telchar's classifier, which isn't
///   built yet (D113's second stage switches it on here).
pub fn auto_unavailable(route: Route, read_only: bool) -> Option<&'static str> {
    if read_only {
        return Some(READ_ONLY_NO_AUTO);
    }
    match route {
        Route::ClaudeCode => None,
        Route::Telchar => Some(TELCHAR_NO_AUTO),
    }
}

/// Why auto mode isn't available in a read-only run.
pub const READ_ONLY_NO_AUTO: &str = "auto mode isn't available in a read-only run";

/// Why auto mode isn't available on Telchar's own tools yet.
pub const TELCHAR_NO_AUTO: &str =
    "auto mode is available only with Claude Code's own tools for now (claude-agent)";

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: [Mode; 6] = [
        Mode::Build,
        Mode::Plan,
        Mode::Auto,
        Mode::AcceptEdits,
        Mode::Bypass,
        Mode::DontAsk,
    ];

    #[test]
    fn the_cycle_runs_build_plan_auto_build() {
        assert_eq!(Mode::Build.next(true), Mode::Plan);
        assert_eq!(Mode::Plan.next(true), Mode::Auto);
        assert_eq!(Mode::Auto.next(true), Mode::Build);
    }

    #[test]
    fn auto_is_skipped_when_it_isnt_available() {
        assert_eq!(Mode::Build.next(false), Mode::Plan);
        assert_eq!(Mode::Plan.next(false), Mode::Build);
        // A mode Claude Code reported stays reachable to leave.
        assert_eq!(Mode::Auto.next(false), Mode::Build);
        assert_eq!(Mode::Bypass.next(false), Mode::Build);
    }

    #[test]
    fn modes_outside_the_cycle_go_on_in_claude_codes_order() {
        assert_eq!(Mode::AcceptEdits.next(true), Mode::Plan);
        assert_eq!(Mode::AcceptEdits.next(false), Mode::Plan);
        assert_eq!(Mode::Bypass.next(true), Mode::Auto);
        assert_eq!(Mode::DontAsk.next(true), Mode::Build);
    }

    #[test]
    fn the_cycle_never_reaches_a_mode_outside_it() {
        for auto in [true, false] {
            for m in ALL {
                let mut cur = m;
                for _ in 0..10 {
                    cur = cur.next(auto);
                    assert!(
                        matches!(cur, Mode::Build | Mode::Plan | Mode::Auto),
                        "{m:?} reached {cur:?}"
                    );
                    if !auto {
                        assert_ne!(cur, Mode::Auto, "{m:?} reached auto unavailable");
                    }
                }
            }
        }
    }

    #[test]
    fn names_parse_and_round_trip() {
        for (s, m) in [
            ("build", Mode::Build),
            ("default", Mode::Build),
            ("manual", Mode::Build),
            ("plan", Mode::Plan),
            ("auto", Mode::Auto),
            ("acceptEdits", Mode::AcceptEdits),
        ] {
            assert_eq!(Mode::parse(s), Some(m), "{s}");
        }
        for m in ALL {
            assert_eq!(Mode::from_claude(m.claude()), Some(m));
        }
        for m in ALL.into_iter().filter(|m| m.settable()) {
            assert_eq!(Mode::parse(m.wire()), Some(m));
        }
    }

    #[test]
    fn unknown_and_unsettable_names_are_refused() {
        for s in [
            "",
            "Build",
            "AUTO",
            "accept-edits",
            "acceptedits",
            "bypassPermissions",
            "dontAsk",
            "auto ",
            "plan\n",
            "autoo",
        ] {
            // Surrounding space is forgiven, nothing else.
            let trimmed = s.trim();
            if ["auto", "plan"].contains(&trimmed) {
                assert!(Mode::parse(s).is_some(), "{s:?}");
                continue;
            }
            assert_eq!(Mode::parse(s), None, "{s:?}");
            let e = Mode::parse_or_err(s).unwrap_err();
            assert!(e.contains("acceptEdits"), "{e}");
        }
        assert_eq!(Mode::from_claude("manual"), None);
        assert_eq!(Mode::from_claude(""), None);
    }

    #[test]
    fn labels_are_claude_codes_with_the_build_slots_agent() {
        assert_eq!(Mode::Build.label("build"), "⏸ build mode on");
        assert_eq!(Mode::Build.label(""), "⏸ build mode on");
        assert_eq!(Mode::Build.label("review"), "⏸ review mode on");
        // Never "plan mode" for Build.
        assert_eq!(Mode::Build.label("plan"), "⏸ build mode on");
        assert_eq!(Mode::Plan.label("build"), "⏸ plan mode on");
        assert_eq!(Mode::Auto.label("review"), "⏵⏵ auto mode on");
        assert_eq!(Mode::AcceptEdits.label("x"), "⏵⏵ accept edits on");
        assert_eq!(Mode::Bypass.label("x"), "⏵⏵ bypass permissions on");
        assert_eq!(Mode::DontAsk.label("x"), "⏵⏵ don't ask on");
    }

    #[test]
    fn auto_is_available_only_on_claude_codes_own_tools_and_never_read_only() {
        assert_eq!(auto_unavailable(Route::ClaudeCode, false), None);
        assert_eq!(
            auto_unavailable(Route::ClaudeCode, true),
            Some(READ_ONLY_NO_AUTO)
        );
        assert_eq!(
            auto_unavailable(Route::Telchar, false),
            Some(TELCHAR_NO_AUTO)
        );
        assert_eq!(
            auto_unavailable(Route::Telchar, true),
            Some(READ_ONLY_NO_AUTO)
        );
    }
}
