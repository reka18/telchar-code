//! Claude Code's background agents in the terminal (D109, stage 3): the
//! `Agent` call's card, the status line, the tab strip, and the subagent
//! panel's rows, progress view and stop key, drawn and driven as the user
//! sees them. The task rows come from Claude Code's own task events
//! through the registry's task table.

use super::app::{Action, App, BgCard, Entry, Modal, Tool};
use super::panel;
use ratatui::backend::TestBackend;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::Terminal;
use serde_json::{json, Value};
use telchar_ai::claude_agent::tasks::{Table, Task};

const NOW: u64 = 1_800_000_000_000;

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

fn ctrl(c: char) -> KeyEvent {
    KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL)
}

fn frame(a: &App, w: u16, h: u16) -> String {
    let mut t = Terminal::new(TestBackend::new(w, h)).unwrap();
    t.draw(|f| super::view::draw(f, a)).unwrap();
    let buf = t.backend().buffer().clone();
    (0..h)
        .map(|y| (0..w).map(|x| buf[(x, y)].symbol()).collect::<String>())
        .collect::<Vec<_>>()
        .join("\n")
}

fn started(id: &str, description: &str, call: &str, background: bool, kind: &str) -> Value {
    json!({"type": "system", "subtype": "task_started", "task_id": id,
           "description": description, "task_type": kind, "tool_use_id": call,
           "subagent_type": "general-purpose", "is_backgrounded": background})
}

fn progress(id: &str, tokens: u64) -> Value {
    json!({"type": "system", "subtype": "task_progress", "task_id": id,
           "usage": {"total_tokens": tokens, "tool_uses": 7}, "last_tool_name": "Bash"})
}

fn ended(id: &str, status: &str) -> Value {
    json!({"type": "system", "subtype": "task_notification", "task_id": id,
           "status": status, "summary": "Found 3 bugs"})
}

/// The tasks after `events`, as the registry gives them.
fn tasks(events: &[Value]) -> Vec<Task> {
    let mut t = Table::default();
    for e in events {
        t.apply(e);
    }
    t.all()
}

fn running(events: &[Value]) -> Vec<Task> {
    tasks(events).into_iter().filter(Task::holds).collect()
}

fn agent_call(id: &str) -> Entry {
    Entry::Tool(Tool {
        id: id.into(),
        name: "Agent".into(),
        detail: "Review the parser".into(),
        result: Some(("Async agent launched".into(), false)),
        ..Default::default()
    })
}

fn card(a: &App, i: usize) -> Option<BgCard> {
    match &a.entries[i] {
        Entry::Tool(t) => t.bg.clone(),
        _ => None,
    }
}

/// The card follows the task that its own call started, and nothing else:
/// a background shell's, a foreground subagent's, a nested agent's and
/// another call's task leave the other cards alone.
#[test]
fn the_agent_call_card_follows_its_task() {
    let mut a = App::new();
    a.entries = vec![
        agent_call("toolu_1"),
        agent_call("toolu_2"),
        agent_call("toolu_3"),
    ];
    let mut evs = vec![
        started("t1", "Review the parser", "toolu_1", true, "local_agent"),
        started("sh", "npm run dev", "toolu_2", true, "local_bash"),
        started("fg", "Look around", "toolu_3", false, "local_agent"),
    ];
    a.apply_tasks(&tasks(&evs), NOW);
    let c = card(&a, 0).expect("its card");
    assert!(c.running && c.ended.is_none());
    assert_eq!(c.description, "Review the parser");
    assert_eq!(card(&a, 1), None, "a shell isn't an agent");
    assert_eq!(card(&a, 2), None, "a foreground subagent has its own view");
    assert!(!a.cards_stale());
    evs.push(progress("t1", 9800));
    evs.push(ended("t1", "completed"));
    // One table, as the registry keeps it: its end time is fixed.
    let done = tasks(&evs);
    let real = done[0].ended.expect("its end time");
    a.apply_tasks(&done, NOW + 65_000);
    let c = card(&a, 0).unwrap();
    assert!(!c.running);
    assert_eq!(c.status.as_deref(), Some("completed"));
    assert_eq!(c.tokens, 9800);
    assert_eq!(c.ended, Some(real), "its real end");
    // Seen again later, and after the transcript was rebuilt (cards
    // gone), it keeps its real end, not the time it was seen ended.
    a.apply_tasks(&done, NOW + 99_000);
    assert_eq!(card(&a, 0).unwrap().ended, Some(real));
    a.entries = vec![
        agent_call("toolu_1"),
        agent_call("toolu_2"),
        agent_call("toolu_3"),
    ];
    a.apply_tasks(&done, real + 3_600_000);
    assert_eq!(card(&a, 0).unwrap().ended, Some(real));
    a.entries.push(agent_call("toolu_4"));
    assert!(a.cards_stale(), "a new call reads the tasks again");
}

/// The card's lines: running, then how it ended with its time, tokens and
/// why (Telchar's reason before Claude Code's summary); a hostile
/// description or summary stays on one line, and nothing passes the width.
#[test]
fn the_card_says_how_the_agent_is_doing() {
    let base = BgCard {
        description: "Review the parser".into(),
        running: true,
        started: NOW,
        ..Default::default()
    };
    let text = |c: &BgCard, w: usize| super::view::bg_line(c, w).to_string();
    assert_eq!(
        text(&base, 80),
        "  ⋯ running in the background · Review the parser"
    );
    let done = BgCard {
        running: false,
        status: Some("completed".into()),
        summary: Some("Found 3 bugs".into()),
        tokens: 12_400,
        ended: Some(NOW + 65_000),
        ..base.clone()
    };
    let t = text(&done, 120);
    assert!(
        t.starts_with("  ✓ background agent completed · 1m 05s"),
        "{t}"
    );
    assert!(t.contains("tokens") && t.ends_with("Found 3 bugs"), "{t}");
    let failed = BgCard {
        status: Some("failed".into()),
        ..done.clone()
    };
    assert!(text(&failed, 120).starts_with("  ✗ background agent failed"));
    for status in ["killed", "stopped"] {
        let stopped = BgCard {
            status: Some(status.into()),
            why: Some("Stopped: you stopped it in the terminal".into()),
            ..done.clone()
        };
        let t = text(&stopped, 120);
        assert!(t.starts_with("  ■ background agent stopped"), "{t}");
        assert!(
            t.ends_with("Stopped: you stopped it in the terminal"),
            "{t}"
        );
    }
    let evil = BgCard {
        description: "a\n\x1b[2Jb".into(),
        summary: Some("x\r\n\x07y".into()),
        ..done.clone()
    };
    for c in [
        &evil,
        &BgCard {
            running: true,
            ..evil.clone()
        },
    ] {
        let t = text(c, 200);
        assert!(!t.contains(['\n', '\r', '\x1b', '\x07']), "{t:?}");
    }
    // Bounded: no width makes a line wider than it.
    for w in 0..60 {
        for c in [&base, &done, &evil] {
            let t = text(c, w);
            assert!(
                unicode_width::UnicodeWidthStr::width(t.as_str()) <= w.max(1),
                "{w}: {t:?}"
            );
        }
    }
}

/// The transcript draws the card under its call.
#[test]
fn the_transcript_shows_the_card() {
    let mut a = App::new();
    a.entries = vec![agent_call("toolu_1")];
    let evs = [started(
        "t1",
        "Review the parser",
        "toolu_1",
        true,
        "local_agent",
    )];
    a.apply_tasks(&tasks(&evs), NOW);
    let f = frame(&a, 100, 20);
    assert!(
        f.contains("running in the background · Review the parser"),
        "{f}"
    );
}

/// The status line says how many agents run, and the commands beside
/// them; without agents it's as before.
#[test]
fn the_status_line_counts_background_agents() {
    let mut a = App::new();
    let f = frame(&a, 100, 20);
    assert!(!f.contains("background agent"), "{f}");
    a.agents = running(&[
        started("t1", "One", "c1", true, "local_agent"),
        started("t2", "Two", "c2", true, "local_workflow"),
    ]);
    let f = frame(&a, 100, 20);
    assert!(f.contains("2 background agents running"), "{f}");
    a.agents.truncate(1);
    a.background = 1;
    let f = frame(&a, 100, 20);
    assert!(
        f.contains("1 background agent and 1 background command running"),
        "{f}"
    );
}

/// A tab with background agents shows busy in the strip, like a turn.
#[test]
fn a_tab_with_agents_shows_busy() {
    let mut a = App::new();
    assert!(!super::tabs_host::strip_busy(Some(&a), false));
    a.agents = running(&[started("t1", "One", "c1", true, "local_agent")]);
    assert!(super::tabs_host::strip_busy(Some(&a), false));
    assert!(!super::tabs_host::strip_busy(None, false));
    assert!(super::tabs_host::strip_busy(None, true));
}

fn with_agents() -> App {
    let mut a = App::new();
    a.clock_ms = NOW + 125_000;
    let mut evs = vec![
        started("t1", "Review the parser", "c1", true, "local_agent"),
        started("t2", "Lint everything", "c2", true, "local_agent"),
    ];
    evs.push(progress("t1", 4200));
    a.agents = running(&evs);
    for t in &mut a.agents {
        t.started = NOW;
    }
    a
}

fn panel_open(a: &App) -> Option<&panel::Panel> {
    match a.modal() {
        Some(Modal::Panel(p)) => Some(p),
        _ => None,
    }
}

/// The panel lists background agents first, with their running time and
/// last tool; Enter shows one's progress, ctrl+d asks to stop it (from the
/// list and from its progress), Esc goes back.
#[test]
fn the_panel_shows_and_stops_background_agents() {
    let mut a = with_agents();
    a.toggle_panel(Some(panel::Tab::Subagents));
    let f = frame(&a, 100, 24);
    assert!(
        f.contains("Review the parser · background · 2m 05s · Bash"),
        "{f}"
    );
    assert!(f.contains("Lint everything · background"), "{f}");
    assert!(!f.contains("No active subagents"), "{f}");
    assert_eq!(
        a.on_key(ctrl('d')),
        Some(Action::StopAgent {
            id: "t1".into(),
            description: "Review the parser".into()
        })
    );
    a.on_key(key(KeyCode::Down));
    assert_eq!(
        a.on_key(ctrl('d')),
        Some(Action::StopAgent {
            id: "t2".into(),
            description: "Lint everything".into()
        })
    );
    a.on_key(key(KeyCode::Up));
    assert_eq!(a.on_key(key(KeyCode::Enter)), None);
    assert_eq!(panel_open(&a).unwrap().detail.as_deref(), Some("t1"));
    let f = frame(&a, 100, 24);
    assert!(f.contains("Background agent: Review the parser"), "{f}");
    assert!(
        f.contains("4.2K") || f.contains("4200") || f.contains("4,200"),
        "{f}"
    );
    assert!(f.contains("stop") && f.contains("ctrl+d"), "{f}");
    assert_eq!(
        a.on_key(ctrl('d')),
        Some(Action::StopAgent {
            id: "t1".into(),
            description: "Review the parser".into()
        })
    );
    a.on_key(key(KeyCode::Esc));
    let p = panel_open(&a).expect("still open");
    assert_eq!(p.detail, None);
    // It ended while shown: back to the list, no stop sent.
    a.on_key(key(KeyCode::Enter));
    a.agents.retain(|t| t.id != "t1");
    assert_eq!(a.on_key(ctrl('d')), None);
    assert_eq!(panel_open(&a).unwrap().detail, None);
}

/// With no agents and no subagents the panel says so; a description that
/// carries terminal controls is drawn escaped.
#[test]
fn the_panel_draws_hostile_descriptions_escaped() {
    let mut a = App::new();
    a.clock_ms = NOW;
    a.agents = running(&[started(
        "t1",
        "Review\x1b[2J\nthe parser",
        "c1",
        true,
        "local_agent",
    )]);
    a.toggle_panel(Some(panel::Tab::Subagents));
    let f = frame(&a, 100, 24);
    assert!(!f.contains('\x1b'), "{f:?}");
    assert!(f.contains("the parser"), "{f}");
    a.agents.clear();
    let f = frame(&a, 100, 24);
    assert!(f.contains("No active subagents"), "{f}");
}

/// Bounded property: any mix of agents and subagents keeps the panel's
/// selection on a row, and ctrl+d gives a stop only for an agent row.
#[test]
fn panel_keys_stay_on_a_row() {
    let mut seed: u64 = 0x9e37_79b9_7f4a_7c15;
    let mut rnd = |n: u64| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed % n
    };
    for _ in 0..200 {
        let mut a = App::new();
        a.clock_ms = NOW;
        let n = rnd(5) as usize;
        let evs: Vec<Value> = (0..n)
            .map(|i| {
                started(
                    &format!("t{i}"),
                    &format!("Agent {i}"),
                    "c",
                    true,
                    "local_agent",
                )
            })
            .collect();
        a.agents = running(&evs);
        a.toggle_panel(Some(panel::Tab::Subagents));
        for _ in 0..12 {
            let k = match rnd(4) {
                0 => key(KeyCode::Down),
                1 => key(KeyCode::Up),
                2 => key(KeyCode::Esc),
                _ => ctrl('d'),
            };
            let sel = panel_open(&a).map(|p| p.sel);
            match a.on_key(k) {
                Some(Action::StopAgent { id, .. }) => {
                    let i = sel.unwrap();
                    assert!(i < n, "a stop only on an agent row");
                    assert_eq!(id, format!("t{i}"));
                }
                Some(other) => panic!("{other:?}"),
                None => {}
            }
            if let Some(p) = panel_open(&a) {
                assert!(p.sel < n.max(1), "{} of {n}", p.sel);
                if p.detail.is_none() {
                    let _ = frame(&a, 60, 16);
                }
            } else {
                a.toggle_panel(Some(panel::Tab::Subagents));
            }
        }
    }
}

// ---------------------------------------------------------------------------
// The quit keys' double press (D109, the maintainer's decision of
// 2026-12-06), on a clock the test moves.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

fn clocked() -> (App, Arc<AtomicU64>) {
    let mut a = App::new();
    let t = Arc::new(AtomicU64::new(NOW));
    let c = t.clone();
    a.clock = super::quit::Clock(Arc::new(move || c.load(Ordering::SeqCst)));
    (a, t)
}

fn hinted(a: &mut App, text: &str) {
    // What the runner does with a first press.
    a.quit_hint = Some(text.to_string());
}

/// One press only says so (in the prompt's title, until its second runs
/// out); a second within a second quits at once with no question; presses
/// 1.1 s apart never quit; ctrl+c and ctrl+d count for each other.
#[test]
fn the_quit_keys_take_two_presses_within_a_second() {
    let (mut a, t) = clocked();
    assert_eq!(a.on_key(ctrl('c')), Some(Action::QuitArmed));
    assert!(!a.quit && a.modal().is_none(), "no question");
    assert_eq!(a.quit_key, "ctrl+c");
    hinted(&mut a, "Press ctrl+c again to quit");
    let f = frame(&a, 100, 20);
    assert!(f.contains("Press ctrl+c again to quit"), "{f}");
    assert_eq!(
        a.quit_hint_left(),
        Some(std::time::Duration::from_millis(1001))
    );
    t.fetch_add(900, Ordering::SeqCst);
    assert_eq!(a.on_key(ctrl('c')), Some(Action::Quit));
    assert!(a.quit);

    // 1.1 s apart: each a first press; the message is gone meanwhile.
    let (mut a, t) = clocked();
    assert_eq!(a.on_key(ctrl('d')), Some(Action::QuitArmed));
    assert_eq!(a.quit_key, "ctrl+d");
    hinted(&mut a, "Press ctrl+d again to quit");
    t.fetch_add(1100, Ordering::SeqCst);
    assert_eq!(a.quit_hint_shown(), None);
    assert!(!frame(&a, 100, 20).contains("again to quit"));
    assert_eq!(a.on_key(ctrl('d')), Some(Action::QuitArmed));
    assert!(!a.quit);
    t.fetch_add(1100, Ordering::SeqCst);
    assert_eq!(a.on_key(ctrl('c')), Some(Action::QuitArmed));
    assert!(!a.quit);

    // Mixed keys within the second.
    t.fetch_add(500, Ordering::SeqCst);
    assert_eq!(a.on_key(ctrl('d')), Some(Action::Quit));
    assert!(a.quit);
}

/// Another key between two presses starts over; ctrl+c still clears a
/// prompt with text and interrupts a running turn first, and neither
/// counts as a quit press.
#[test]
fn only_quit_presses_count() {
    let (mut a, t) = clocked();
    assert_eq!(a.on_key(ctrl('c')), Some(Action::QuitArmed));
    a.on_key(key(KeyCode::Char('x')));
    assert_eq!(a.quit_hint_shown(), None);
    assert_eq!(a.on_key(ctrl('c')), None, "clears the prompt");
    assert_eq!(a.on_key(ctrl('c')), Some(Action::QuitArmed), "starts over");
    t.fetch_add(100, Ordering::SeqCst);
    a.busy = true;
    assert_eq!(a.on_key(ctrl('c')), Some(Action::Interrupt));
    assert!(!a.quit);
    a.busy = false;
    assert_eq!(a.on_key(ctrl('c')), Some(Action::QuitArmed), "starts over");
    // The leader's quit asks as /exit does.
    let (mut a, _) = clocked();
    a.on_key(ctrl('x'));
    assert_eq!(
        a.on_key(key(KeyCode::Char('q'))),
        Some(Action::Slash {
            name: "exit".into(),
            args: String::new()
        })
    );
    assert!(!a.quit);
}

/// In the subagent panel ctrl+d is the panel's stop: it never arms or
/// quits, however fast it's pressed.
#[test]
fn ctrl_d_in_the_panel_stops_an_agent_and_never_quits() {
    let (mut a, _) = clocked();
    a.agents = running(&[started("t1", "One", "c1", true, "local_agent")]);
    a.toggle_panel(Some(panel::Tab::Subagents));
    for _ in 0..3 {
        assert!(matches!(
            a.on_key(ctrl('d')),
            Some(Action::StopAgent { .. })
        ));
        assert!(!a.quit);
        assert_eq!(a.quit_hint_shown(), None);
    }
}

/// The panel's lists refresh under the selection: a key acts on the row
/// chosen, found again by its identity, or on none; never on whichever
/// row now has its index (an agent's end must not make ctrl+d interrupt
/// the turn through the subagent row that moved up).
#[test]
fn a_panel_key_never_acts_on_a_row_that_moved_into_place() {
    use super::app::{Sub, SubStatus};
    let sub = |id: &str| {
        let mut s = Sub::default();
        s.session = id.into();
        s.agent = "explore".into();
        s.title = format!("Sub {id}");
        s.status = SubStatus::Running;
        Entry::Tool(Tool {
            id: format!("call-{id}"),
            name: "subagent".into(),
            sub: Some(Box::new(s)),
            ..Default::default()
        })
    };
    let (mut a, _) = clocked();
    a.busy = true;
    a.entries = vec![sub("child-a")];
    let both = running(&[
        started("t1", "One", "c1", true, "local_agent"),
        started("t2", "Two", "c2", true, "local_agent"),
    ]);
    a.agents = both.clone();
    a.toggle_panel(Some(panel::Tab::Subagents));
    a.on_key(key(KeyCode::Down)); // t2
                                  // t2 ends between keys: the subagent row now has its index.
    a.agents.retain(|t| t.id != "t2");
    a.resync_panel();
    assert_eq!(a.on_key(ctrl('d')), None, "never the subagent's interrupt");
    assert!(!a.quit);
    // Now on the row in its place, chosen afresh: keys act on it.
    assert_eq!(a.on_key(ctrl('d')), Some(Action::Interrupt));
    // An agent starting above the selection moves its index, not it.
    let (mut a, _) = clocked();
    a.busy = true;
    a.entries = vec![sub("child-a")];
    a.agents = running(&[started("t2", "Two", "c2", true, "local_agent")]);
    a.toggle_panel(Some(panel::Tab::Subagents));
    a.on_key(key(KeyCode::Down)); // child-a
    a.agents = both.clone();
    a.resync_panel();
    assert_eq!(panel_open(&a).unwrap().sel, 2, "the highlight follows it");
    assert_eq!(a.on_key(ctrl('d')), Some(Action::Interrupt));
    // Without the refresh, the key itself finds it again.
    let (mut a, _) = clocked();
    a.agents = both.clone();
    a.toggle_panel(Some(panel::Tab::Subagents));
    a.on_key(key(KeyCode::Down)); // t2
    a.agents = running(&[
        started("t0", "Zero", "c0", true, "local_agent"),
        started("t1", "One", "c1", true, "local_agent"),
        started("t2", "Two", "c2", true, "local_agent"),
    ]);
    assert_eq!(
        a.on_key(ctrl('d')),
        Some(Action::StopAgent {
            id: "t2".into(),
            description: "Two".into()
        })
    );
    // Its row gone with no refresh: nothing, then the row in its place.
    a.agents.retain(|t| t.id != "t2");
    assert_eq!(a.on_key(key(KeyCode::Enter)), None);
    assert_eq!(panel_open(&a).unwrap().detail, None);
}
