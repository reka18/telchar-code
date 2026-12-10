//! D112 stage B: the model's questions and Claude Code's plan approval are
//! drawn inline, as permission asks are: the body in the transcript, the
//! choice pinned above the input box, never a dialog over it.

use super::*;
use ratatui::backend::TestBackend;
use ratatui::crossterm::event::{KeyEventKind, KeyEventState};
use ratatui::Terminal;
use telchar_core::question::{Choice, Prompt};
use tokio::sync::oneshot;

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent {
        code,
        modifiers: KeyModifiers::NONE,
        kind: KeyEventKind::Press,
        state: KeyEventState::NONE,
    }
}

fn screen(a: &App, w: u16, h: u16) -> Vec<String> {
    let mut t = Terminal::new(TestBackend::new(w, h)).unwrap();
    t.draw(|f| super::super::view::draw(f, a)).unwrap();
    let buf = t.backend().buffer().clone();
    (0..h)
        .map(|y| (0..w).map(|x| buf[(x, y)].symbol().to_string()).collect())
        .collect()
}

fn plan(text: &str) -> Request {
    Request {
        action: "ExitPlanMode".into(),
        resources: vec!["ExitPlanMode".into()],
        save: vec!["in this project: allow ExitPlanMode".into()],
        title: format!("Claude Code asks: ExitPlanMode: {text}"),
        access: None,
    }
}

fn prompts() -> Vec<Prompt> {
    vec![
        Prompt {
            question: "Which parser should the fix target?".into(),
            header: "Parser".into(),
            options: vec![
                Choice {
                    label: "The streaming parser".into(),
                    description: "Used by the TUI and the server".into(),
                },
                Choice {
                    label: "The batch parser".into(),
                    description: String::new(),
                },
            ],
            multiple: false,
        },
        Prompt {
            question: "Add tests?".into(),
            header: "Tests".into(),
            options: vec![Choice {
                label: "Yes".into(),
                description: String::new(),
            }],
            multiple: false,
        },
    ]
}

fn notices(a: &App) -> Vec<String> {
    a.entries
        .iter()
        .filter_map(|e| match e {
            Entry::Notice(n) => Some(n.clone()),
            _ => None,
        })
        .collect()
}

/// The questions show above the input box, with the decided layout:
/// a tab per question, a cursor, numbered choices with their
/// descriptions, "Type something" last, and Claude Code's keys.
#[test]
fn questions_are_drawn_inline() {
    let mut a = App::new();
    let (tx, _rx) = oneshot::channel();
    a.on_event(Ev::Question(prompts(), tx));
    let s = screen(&a, 100, 30).join("\n");
    assert!(
        s.contains("☐ Parser") && s.contains("☐ Tests") && s.contains("Submit"),
        "{s}"
    );
    assert!(s.contains("❯ 1. The streaming parser"), "{s}");
    assert!(s.contains("Used by the TUI and the server"), "{s}");
    assert!(s.contains("2. The batch parser"), "{s}");
    assert!(s.contains("3. Type something"), "{s}");
    assert!(
        s.contains("Enter to select · ↑/↓ to navigate · ←/→ questions · Esc to cancel"),
        "{s}"
    );
    // No dialog box: nothing is drawn with a border over the transcript,
    // and the input box is still there, below the choice.
    let rows = screen(&a, 100, 30);
    assert!(a.areas.get().dialog.is_none(), "no dialog");
    let choice = rows
        .iter()
        .position(|l| l.contains("Esc to cancel"))
        .unwrap();
    let input = rows
        .iter()
        .rposition(|l| l.contains('╭') || l.contains('┌'));
    assert!(input.is_some_and(|i| i > choice), "{s}");
}

/// The keys are the form's: a number picks, ←/→ move between questions,
/// and the answers go back once the last one is submitted.
#[test]
fn questions_answer_with_the_forms_keys() {
    let mut a = App::new();
    let (tx, mut rx) = oneshot::channel();
    a.on_event(Ev::Question(prompts(), tx));
    a.guard_until = None;
    a.on_key(key(KeyCode::Char('2')));
    let s = screen(&a, 100, 30).join("\n");
    assert!(s.contains("✔ Parser"), "the first is ticked: {s}");
    a.on_key(key(KeyCode::Char('1')));
    // The review: Enter sends both answers.
    a.on_key(key(KeyCode::Enter));
    let got = rx.try_recv().unwrap().unwrap();
    assert_eq!(
        got,
        vec![vec!["The batch parser".to_string()], vec!["Yes".into()]]
    );
    assert!(a.modal().is_none());
}

/// Esc dismisses the questions, as before.
#[test]
fn esc_dismisses_the_questions() {
    let mut a = App::new();
    let (tx, mut rx) = oneshot::channel();
    a.on_event(Ev::Question(prompts(), tx));
    a.guard_until = None;
    a.on_key(key(KeyCode::Esc));
    assert_eq!(rx.try_recv().unwrap(), None);
}

/// A key pressed as questions appear answers nothing (the guard, S10),
/// as with a permission ask.
#[test]
fn a_key_pressed_as_questions_appear_answers_nothing() {
    let mut a = App::new();
    a.prompt_guard = std::time::Duration::from_secs(30);
    let (tx, mut rx) = oneshot::channel();
    a.on_event(Ev::Question(prompts(), tx));
    a.on_key(key(KeyCode::Char('1')));
    a.on_key(key(KeyCode::Esc));
    assert!(rx.try_recv().is_err());
    assert!(matches!(a.modal(), Some(Modal::Question { .. })));
}

/// Questions taller than the window keep their choices and keys in view;
/// a tiny window draws without a panic.
#[test]
fn tall_questions_keep_their_keys_in_view() {
    let mut many = prompts();
    many[0].options = (0..30)
        .map(|i| Choice {
            label: format!("Choice {i}"),
            description: "a description that is long enough to wrap on a narrow terminal".into(),
        })
        .collect();
    let mut a = App::new();
    let (tx, _rx) = oneshot::channel();
    a.on_event(Ev::Question(many, tx));
    let s = screen(&a, 60, 24).join("\n");
    assert!(s.contains("Esc to"), "{s}");
    assert!(
        s.contains("❯ 1. Choice 0"),
        "the highlighted choice shows: {s}"
    );
    for _ in 0..20 {
        a.on_key(key(KeyCode::Down));
    }
    let s = screen(&a, 60, 24).join("\n");
    assert!(s.contains("❯ 21. Choice 20") && s.contains("Esc to"), "{s}");
    for (w, h) in [(10, 4), (20, 6), (1, 1), (200, 3)] {
        screen(&a, w, h);
    }
}

/// D112: Claude Code's plan approval shows the plan as markdown, not raw
/// JSON, with its plan options but for auto mode and accepting edits
/// (D113), and no "don't ask again".
#[test]
fn a_plan_is_shown_as_markdown_with_the_plan_options() {
    let mut a = App::new();
    let (tx, _rx) = oneshot::channel();
    a.on_event(Ev::Relayed(
        plan("# Fix the parser\n\n- **Read** the tests\n- Change `parse`"),
        None,
        tx,
    ));
    let s = screen(&a, 100, 40).join("\n");
    assert!(s.contains("Ready to code? Here is Claude's plan:"), "{s}");
    assert!(s.contains("Fix the parser") && !s.contains("# Fix"), "{s}");
    assert!(s.contains("Read the tests") && !s.contains("**"), "{s}");
    assert!(s.contains("Would you like to proceed?"), "{s}");
    assert!(s.contains("1. Yes, and manually approve edits"), "{s}");
    assert!(s.contains("2. No, keep planning"), "{s}");
    assert!(
        !s.contains("auto mode") && !s.contains("accept edits"),
        "{s}"
    );
    assert!(!s.contains("don't ask again"), "{s}");
    assert!(!s.contains("{\"plan\""), "{s}");
}

/// Yes allows the plan and the work goes on in Build once the turn
/// ends; the record says so.
#[test]
fn approving_a_plan_goes_on_in_build() {
    let mut a = App::new();
    let (tx, mut rx) = oneshot::channel();
    a.on_event(Ev::Relayed(plan("do it"), None, tx));
    a.guard_until = None;
    a.on_key(key(KeyCode::Char('1')));
    assert_eq!(rx.try_recv().unwrap(), Reply::Once(None));
    assert_eq!(a.agent_next.as_deref(), Some("build"));
    assert!(
        notices(&a).iter().any(|n| n.contains("Plan approved")),
        "{:?}",
        notices(&a)
    );
}

/// No keeps planning, with a comment that says what to change; nothing
/// switches. `2` is No: there is no option 2 to remember.
#[test]
fn no_keeps_planning_with_what_to_change() {
    let mut a = App::new();
    let (tx, mut rx) = oneshot::channel();
    a.on_event(Ev::Relayed(plan("do it"), None, tx));
    a.guard_until = None;
    a.on_key(key(KeyCode::Down));
    a.on_key(key(KeyCode::Tab));
    for c in "test first".chars() {
        a.on_key(key(KeyCode::Char(c)));
    }
    a.on_key(key(KeyCode::Enter));
    assert_eq!(
        rx.try_recv().unwrap(),
        Reply::Reject(Some("test first".into()))
    );
    assert_eq!(a.agent_next, None);
    assert!(notices(&a).iter().any(|n| n.contains("Kept planning")));

    let (tx, mut rx) = oneshot::channel();
    a.on_event(Ev::Relayed(plan("do it"), None, tx));
    a.guard_until = None;
    a.on_key(key(KeyCode::Char('2')));
    assert_eq!(rx.try_recv().unwrap(), Reply::Reject(None));
    assert_eq!(a.agent_next, None);
}

/// A plan a phone approved goes on in Build too; one it declined
/// doesn't.
#[test]
fn a_plan_approved_on_a_phone_goes_on_in_build() {
    for (answer, build) in [("allowed once", true), ("declined", false)] {
        let mut a = App::new();
        let (tx, rx) = oneshot::channel();
        a.on_event(Ev::Relayed(plan("do it"), None, tx));
        drop(rx);
        a.on_event(Ev::PromptClosed {
            by: "Phone".into(),
            answer: Some(answer),
        });
        assert!(a.modal().is_none());
        assert_eq!(a.agent_next.is_some(), build, "{answer}");
        assert!(notices(&a).iter().any(|n| n.contains("plan")));
    }
}

/// Only Claude Code's own `ExitPlanMode`, relayed by Telchar, is a plan:
/// a Telchar prompt that merely has that name gets the usual options.
#[test]
fn only_a_relayed_exit_plan_mode_is_a_plan() {
    let mut a = App::new();
    let (tx, _rx) = oneshot::channel();
    a.on_event(Ev::Permission(plan("do it"), tx));
    let s = screen(&a, 100, 30).join("\n");
    assert!(
        !s.contains("Ready to code?") && !s.contains("keep planning"),
        "{s}"
    );
    assert!(s.contains("1. Yes"), "{s}");
}
