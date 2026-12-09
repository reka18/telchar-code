//! Tests for leaving the UI and upgrading from it (D93).

use super::*;
use crate::upgrade::{Detected, Method};

#[test]
fn exit_and_upgrade_alone_are_reserved() {
    for t in ["exit", "EXIT", " Exit ", "\texit\n"] {
        assert_eq!(reserved(t), Some("exit"), "{t:?}");
    }
    for t in ["upgrade", "Upgrade", "  UPGRADE "] {
        assert_eq!(reserved(t), Some("upgrade"), "{t:?}");
    }
    // With anything else, or another word: a message.
    for t in [
        "exit now",
        "please exit",
        "exit.",
        "exits",
        "quit",
        "upgrade telchar",
        "",
        "/exit",
    ] {
        assert_eq!(reserved(t), None, "{t:?}");
    }
}

#[test]
fn what_leaving_cuts_off_is_said_only_when_something_runs() {
    assert_eq!(cut_off(0, 0, 0), None);
    assert_eq!(cut_off(1, 0, 0).as_deref(), Some("A turn is running"));
    assert_eq!(
        cut_off(3, 0, 0).as_deref(),
        Some("Turns are running in 3 tabs")
    );
    assert_eq!(
        cut_off(0, 1, 0).as_deref(),
        Some("1 background command is running")
    );
    assert_eq!(
        cut_off(0, 4, 0).as_deref(),
        Some("4 background commands are running")
    );
    assert_eq!(
        cut_off(1, 2, 0).as_deref(),
        Some("A turn is running and 2 background commands are running")
    );
}

/// D109, Q3: Claude Code's background agents count in the question, with
/// turns and commands.
#[test]
fn leaving_counts_background_agents() {
    assert_eq!(
        cut_off(0, 0, 1).as_deref(),
        Some("1 background agent is running")
    );
    assert_eq!(
        cut_off(0, 0, 2).as_deref(),
        Some("2 background agents are running")
    );
    assert_eq!(
        cut_off(1, 1, 3).as_deref(),
        Some("A turn is running, 1 background command is running and 3 background agents are running")
    );
}

/// D109, Q3: closing a tab says what runs in it; nothing running, no
/// question.
#[test]
fn closing_a_tab_says_what_stops() {
    assert_eq!(in_tab(0, 0, 0), None);
    assert_eq!(
        in_tab(0, 0, 1).as_deref(),
        Some("1 background agent is running in it.")
    );
    assert_eq!(
        in_tab(0, 2, 0).as_deref(),
        Some("2 background commands are running in it.")
    );
    assert_eq!(in_tab(1, 0, 0).as_deref(), Some("A turn is running in it."));
    assert_eq!(
        in_tab(0, 1, 1).as_deref(),
        Some("1 background command and 1 background agent are running in it.")
    );
    assert_eq!(
        in_tab(1, 2, 3).as_deref(),
        Some("A turn, 2 background commands and 3 background agents are running in it.")
    );
}

/// Bounded property: the question is said exactly when something runs,
/// and always names every count given.
#[test]
fn the_questions_say_every_count_and_only_then() {
    for turns in 0..4 {
        for commands in 0..4 {
            for agents in 0..4 {
                let q = cut_off(turns, commands, agents);
                assert_eq!(q.is_some(), turns + commands + agents > 0);
                let t = in_tab(turns.min(1), commands, agents);
                assert_eq!(t.is_some(), turns + commands + agents > 0);
                if let Some(q) = q {
                    if agents > 0 {
                        assert!(q.contains(&format!("{agents} background agent")), "{q}");
                    }
                    if commands > 0 {
                        assert!(q.contains(&format!("{commands} background command")), "{q}");
                    }
                    // Capitalized, unless it starts with a count.
                    let c = q.chars().next().unwrap();
                    assert!(c.is_uppercase() || c.is_ascii_digit(), "{q}");
                }
            }
        }
    }
}

#[test]
fn only_a_copy_that_can_upgrade_itself_leaves_for_it() {
    assert_eq!(
        plan(&Detected::Method(Method::Binary), false),
        Ok(Method::Binary)
    );
    assert_eq!(
        plan(&Detected::Method(Method::Brew), false),
        Ok(Method::Brew)
    );
    assert_eq!(
        plan(&Detected::Method(Method::Cargo), false),
        Ok(Method::Cargo)
    );
    assert!(plan(&Detected::Source, false)
        .unwrap_err()
        .contains("source checkout"));
    assert!(plan(&Detected::System, false)
        .unwrap_err()
        .contains("package manager"));
    assert!(plan(&Detected::Unknown, false).is_err());
    // The apt package: apt's own command, the same as `telchar upgrade`.
    let why = plan(&Detected::System, true).unwrap_err();
    assert!(why.contains(crate::upgrade::APT), "{why}");
}

#[test]
fn each_package_manager_gets_its_own_command() {
    assert_eq!(manager_command(Method::Binary), None);
    assert_eq!(
        manager_command(Method::Brew),
        Some(("brew", vec!["upgrade", "reka18/tap/telchar"]))
    );
    let (prog, args) = manager_command(Method::Cargo).unwrap();
    assert_eq!(prog, "cargo");
    assert_eq!(args[0], "install");
    assert!(args.contains(&"--locked") && args.last() == Some(&"telchar"));
}

#[test]
fn the_new_telchar_starts_on_the_same_session() {
    assert_eq!(
        resume_args(Some("ses_1"), false, false),
        ["--session", "ses_1"]
    );
    assert_eq!(
        resume_args(Some("ses_1"), true, true),
        ["--session", "ses_1", "--any-folder", "--auto"]
    );
    // No session yet: a plain start.
    assert!(resume_args(None, false, false).is_empty());
    assert!(resume_args(Some(""), false, false).is_empty());
}

/// Closing a tab asks only when background commands or agents would stop
/// (the maintainer confirmed it, 2026-12-06), and then names a running
/// turn too; a turn alone closes as before.
#[test]
fn closing_a_tab_asks_only_for_commands_or_agents() {
    assert_eq!(close_tab_question(0, 0, 0), None);
    assert_eq!(close_tab_question(1, 0, 0), None, "a turn alone");
    assert_eq!(
        close_tab_question(0, 0, 1).as_deref(),
        Some("Close this tab? 1 background agent is running in it.")
    );
    let q = close_tab_question(1, 2, 1).unwrap();
    assert!(
        q.to_lowercase().contains("a turn")
            && q.contains("2 background commands")
            && q.contains("1 background agent"),
        "{q}"
    );
    for t in 0..2 {
        for c in 0..3 {
            for a in 0..3 {
                assert_eq!(close_tab_question(t, c, a).is_some(), c + a > 0);
            }
        }
    }
}

/// #219: leaving the session for another in the same tab (tabs off:
/// `/new`, another session picked, `/fork`) asks in closing a tab's words,
/// only while background commands or agents would stop.
#[test]
fn leaving_the_session_asks_as_closing_a_tab_does() {
    assert_eq!(leave_session_question(0, 0), None, "nothing runs");
    assert_eq!(
        leave_session_question(0, 1).as_deref(),
        Some("Leave this session? 1 background agent is running in it.")
    );
    assert_eq!(
        leave_session_question(1, 0).as_deref(),
        Some("Leave this session? 1 background command is running in it.")
    );
    assert_eq!(
        leave_session_question(2, 3).as_deref(),
        Some(
            "Leave this session? 2 background commands and 3 background agents are running in it."
        )
    );
    for c in 0..3 {
        for a in 0..3 {
            let q = leave_session_question(c, a);
            assert_eq!(q.is_some(), c + a > 0, "{c} {a}");
            // The same words as closing the tab, with no turn running.
            let tab = close_tab_question(0, c, a);
            assert_eq!(
                q.as_deref()
                    .map(|q| q.trim_start_matches("Leave this session? ")),
                tab.as_deref()
                    .map(|q| q.trim_start_matches("Close this tab? ")),
            );
        }
    }
}

/// Each way of leaving goes ahead with its own answer; the other is Stay.
#[test]
fn each_way_of_leaving_names_its_answer() {
    assert_eq!(
        away_choice(&Away::New(None)),
        ("New", "Stop them and start a new session")
    );
    assert_eq!(
        away_choice(&Away::Open("ses_2".into())),
        ("Open", "Stop them and open it")
    );
    assert_eq!(
        away_choice(&Away::Fork(String::new())),
        ("Fork", "Stop them and fork")
    );
    for away in [
        Away::New(None),
        Away::Open("ses_2".into()),
        Away::Fork("4".into()),
    ] {
        let (go, says) = away_choice(&away);
        let q = leave_session_question(1, 1).unwrap();
        let p = super::super::agents_host::yes_no("Leave session", q, go, says);
        assert_eq!(p.len(), 1);
        assert_eq!(p[0].header, "Leave session");
        assert_eq!(p[0].options.len(), 2);
        assert_eq!(p[0].options[0].label, go);
        assert_eq!(p[0].options[1].label, "Stay");
        assert!(!p[0].multiple);
    }
}

/// An agreement to leave applies only to the session asked about, with no
/// turn begun meanwhile (an agent that ended starts its report's turn):
/// otherwise nothing stops and nothing changes.
#[test]
fn an_agreement_to_leave_applies_only_while_nothing_changed() {
    use super::super::agents_host::still_applies;
    assert!(still_applies("ses_1", "ses_1", false));
    assert!(
        !still_applies("ses_1", "ses_1", true),
        "a report's turn began"
    );
    assert!(
        !still_applies("ses_1", "ses_2", false),
        "another session shown"
    );
}
