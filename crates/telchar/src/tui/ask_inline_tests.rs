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
        title: telchar_core::permission::plan_title(
            telchar_core::permission::CLAUDE_CODE_ASKS,
            None,
            text,
        ),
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
/// JSON, with its plan options (D113's accept edits among them, auto mode
/// only where it is available), and no "don't ask again".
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
    assert!(s.contains("1. Yes, and accept edits"), "{s}");
    assert!(s.contains("2. Yes, and manually approve edits"), "{s}");
    assert!(s.contains("3. No, keep planning"), "{s}");
    assert!(!s.contains("use auto mode"), "{s}");
    assert!(!s.contains("don't ask again"), "{s}");
    assert!(!s.contains("{\"plan\""), "{s}");
    // The highlight starts on manual approval, as before.
    assert!(s.contains("❯ 2. Yes, and manually approve edits"), "{s}");

    // Auto mode available: Claude Code's four options.
    let mut a = App::new();
    a.modes.auto_ok = true;
    let (tx, _rx) = oneshot::channel();
    a.on_event(Ev::Relayed(plan("do it"), None, tx));
    let s = screen(&a, 100, 40).join("\n");
    assert!(s.contains("1. Yes, and use auto mode"), "{s}");
    assert!(s.contains("2. Yes, and accept edits"), "{s}");
    assert!(s.contains("3. Yes, and manually approve edits"), "{s}");
    assert!(s.contains("4. No, keep planning"), "{s}");
}

/// D113: "use auto mode" and "accept edits" allow the plan, go on in
/// Build's agent, and switch the mode once the answer stands.
#[test]
fn a_plans_mode_options_switch_the_mode() {
    use super::super::mode::Mode;
    for (n, mode, said) in [
        ('1', Mode::Auto, "auto mode on"),
        ('2', Mode::AcceptEdits, "accept edits on"),
    ] {
        let mut a = App::new();
        a.modes.auto_ok = true;
        let (tx, mut rx) = oneshot::channel();
        a.on_event(Ev::Relayed(plan("do it"), None, tx));
        a.guard_until = None;
        a.on_key(key(KeyCode::Char(n)));
        assert_eq!(rx.try_recv().unwrap(), Reply::Once(None));
        assert_eq!(a.agent_next.as_deref(), Some("build"));
        assert_eq!(a.mode_next, Some(mode));
        assert!(
            notices(&a).iter().any(|x| x.contains(said)),
            "{:?}",
            notices(&a)
        );
        // A later plain answer to another ask keeps the switch.
        let (tx, _rx) = oneshot::channel();
        a.on_event(Ev::Permission(edit_ask("a.rs"), tx));
        a.guard_until = None;
        a.on_key(key(KeyCode::Char('1')));
        assert_eq!(a.mode_next, Some(mode));
    }
    // Manual approval switches no mode.
    let mut a = App::new();
    let (tx, _rx) = oneshot::channel();
    a.on_event(Ev::Relayed(plan("do it"), None, tx));
    a.guard_until = None;
    a.on_key(key(KeyCode::Enter));
    assert_eq!(a.agent_next.as_deref(), Some("build"));
    assert_eq!(a.mode_next, None);
}

/// D113: a peer's or a background agent's plan offers no mode switch.
#[test]
fn a_peers_plan_offers_no_mode() {
    let mut a = App::new();
    a.modes.auto_ok = true;
    let (tx, _rx) = oneshot::channel();
    a.on_event(Ev::Relayed(plan("do it"), Some("worker".into()), tx));
    let s = screen(&a, 100, 40).join("\n");
    assert!(s.contains("1. Yes, and manually approve edits"), "{s}");
    assert!(
        !s.contains("auto mode") && !s.contains("accept edits"),
        "{s}"
    );
}

fn edit_ask(path: &str) -> Request {
    Request {
        action: "edit".into(),
        resources: vec![path.into()],
        save: Vec::new(),
        title: format!("Edit {path}"),
        access: None,
    }
}

fn claude_edit(path: &str) -> Request {
    Request {
        action: "Edit".into(),
        resources: vec![path.into()],
        save: Vec::new(),
        title: format!("{}Edit {path}", telchar_core::permission::CLAUDE_CODE_ASKS),
        access: None,
    }
}

/// D112/D113: Claude Code's edit asks offer "allow all edits during this
/// session (shift+tab)", which Shift+Tab or its number answers: allowed
/// once, and the session switches to accept edits.
#[test]
fn an_edit_ask_offers_all_edits_for_the_session() {
    use super::super::mode::Mode;
    for by_key in [true, false] {
        let mut a = App::new();
        let (tx, mut rx) = oneshot::channel();
        a.on_event(Ev::Relayed(claude_edit("src/a.rs"), None, tx));
        let s = screen(&a, 100, 30).join("\n");
        assert!(
            s.contains("2. Yes, allow all edits during this session (shift+tab)"),
            "{s}"
        );
        assert!(s.contains("3. No"), "{s}");
        a.guard_until = None;
        a.on_key(if by_key {
            KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT)
        } else {
            key(KeyCode::Char('2'))
        });
        assert_eq!(rx.try_recv().unwrap(), Reply::Once(None));
        // Not yet: only once the answer is known to stand (D113).
        assert_eq!(a.mode_next, None);
        assert_eq!(a.mode_pending, Some(Mode::AcceptEdits));
        assert!(
            notices(&a).iter().any(|n| n.contains("accept edits on")),
            "{:?}",
            notices(&a)
        );
        a.on_event(Ev::AnswerStood);
        assert_eq!(a.mode_next, Some(Mode::AcceptEdits));
        assert_eq!(a.mode_pending, None);
    }
}

/// "Allow all edits" that didn't stand switches nothing: a phone answered
/// first, or Claude Code withdrew the prompt (#238), and a late
/// `AnswerStood` from an earlier ask doesn't bring it back.
#[test]
fn all_edits_that_did_not_stand_switches_nothing() {
    use super::super::mode::Mode;
    for beaten in [true, false] {
        let mut a = App::new();
        let (tx, _rx) = oneshot::channel();
        a.on_event(Ev::Relayed(claude_edit("src/a.rs"), None, tx));
        a.guard_until = None;
        a.on_key(key(KeyCode::Char('2')));
        assert_eq!(a.mode_pending, Some(Mode::AcceptEdits));
        a.on_event(if beaten {
            Ev::AnswerBeaten { by: "Phone".into() }
        } else {
            Ev::AnswerWithdrawn {
                by: "Claude Code".into(),
            }
        });
        assert_eq!(a.mode_pending, None, "beaten: {beaten}");
        a.on_event(Ev::AnswerStood);
        assert_eq!(a.mode_next, None, "beaten: {beaten}");
        assert_eq!(a.modes.mode, Mode::Build, "beaten: {beaten}");
    }
}

/// Not offered where it would mean nothing or reach too far: edits are
/// accepted already, another session's turn, a Bash ask, Telchar's own
/// edit ask (asked by an `ask` rule, which accept edits leaves asking).
/// Shift+Tab there answers nothing.
#[test]
fn all_edits_is_offered_only_on_this_turns_claude_edit_asks() {
    use super::super::mode::Mode;
    let bash = Request {
        action: "Bash".into(),
        resources: vec!["make".into()],
        save: Vec::new(),
        title: format!("{}Bash make", telchar_core::permission::CLAUDE_CODE_ASKS),
        access: None,
    };
    let cases: Vec<(Request, Option<String>, bool, bool)> = vec![
        (claude_edit("a.rs"), None, true, true),
        (claude_edit("a.rs"), Some("worker".into()), false, true),
        (bash, None, false, true),
        (edit_ask("a.rs"), None, false, false),
    ];
    for (req, by, accepting, relayed) in cases {
        let mut a = App::new();
        if accepting {
            a.modes.mode = Mode::AcceptEdits;
        }
        let (tx, mut rx) = oneshot::channel();
        if relayed {
            a.on_event(Ev::Relayed(req.clone(), by.clone(), tx));
        } else {
            a.on_event(Ev::Permission(req.clone(), tx));
        }
        let s = screen(&a, 100, 30).join("\n");
        assert!(!s.contains("allow all edits"), "{}: {s}", req.action);
        a.guard_until = None;
        a.on_key(KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT));
        assert!(rx.try_recv().is_err(), "{}: Shift+Tab answered", req.action);
        assert_eq!(a.mode_next, None);
    }
}

/// Yes allows the plan and the work goes on in Build once the turn
/// ends; the record says so.
#[test]
fn approving_a_plan_goes_on_in_build() {
    let mut a = App::new();
    let (tx, mut rx) = oneshot::channel();
    a.on_event(Ev::Relayed(plan("do it"), None, tx));
    a.guard_until = None;
    a.on_key(key(KeyCode::Char('2')));
    assert_eq!(rx.try_recv().unwrap(), Reply::Once(None));
    assert_eq!(a.agent_next.as_deref(), Some("build"));
    assert_eq!(a.mode_next, None);
    assert!(
        notices(&a).iter().any(|n| n.contains("Plan approved")),
        "{:?}",
        notices(&a)
    );
}

/// No keeps planning, with a comment that says what to change; nothing
/// switches. `3` is No: there is no option to remember.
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
    a.on_key(key(KeyCode::Char('3')));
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

/// A plan a headless agent or another session asks (`by`), or one of
/// Claude Code's background agents, never switches this session to
/// Build: only its own turn's does.
#[test]
fn only_this_turns_plan_switches_to_build() {
    let mut a = App::new();
    let (tx, mut rx) = oneshot::channel();
    a.on_event(Ev::Relayed(plan("do it"), Some("worker".into()), tx));
    a.guard_until = None;
    a.on_key(key(KeyCode::Char('1')));
    assert_eq!(rx.try_recv().unwrap(), Reply::Once(None));
    assert_eq!(a.agent_next, None, "a peer's plan");

    let (tx, mut rx) = oneshot::channel();
    a.on_event(Ev::PermissionBy(plan("do it"), "worker".into(), tx));
    a.guard_until = None;
    a.on_key(key(KeyCode::Char('1')));
    assert!(rx.try_recv().unwrap().allows());
    assert_eq!(a.agent_next, None, "a headless agent's ask");

    let mut bg = plan("do it");
    bg.title = telchar_core::permission::plan_title(
        &telchar_ai::claude_agent::relay::background_heading("lint"),
        None,
        "do it",
    );
    let (tx, mut rx) = oneshot::channel();
    a.on_event(Ev::Relayed(bg, None, tx));
    a.guard_until = None;
    let s = screen(&a, 100, 30).join("\n");
    assert!(s.contains("Background agent \"lint\" asks:"), "{s}");
    a.on_key(key(KeyCode::Char('1')));
    assert_eq!(rx.try_recv().unwrap(), Reply::Once(None));
    assert_eq!(a.agent_next, None, "a background agent's plan");

    // A phone answering a peer's plan doesn't switch either.
    let (tx, rx) = oneshot::channel();
    a.on_event(Ev::Relayed(plan("do it"), Some("worker".into()), tx));
    drop(rx);
    a.on_event(Ev::PromptClosed {
        by: "Phone".into(),
        answer: Some("allowed once"),
    });
    assert_eq!(a.agent_next, None);
}

/// A Yes that didn't stand switches nothing: a phone's No came first
/// (`AnswerBeaten`), or Claude Code withdrew the prompt after it showed
/// as answered (#238).
#[test]
fn a_yes_that_did_not_stand_switches_nothing() {
    for beaten in [true, false] {
        let mut a = App::new();
        let (tx, _rx) = oneshot::channel();
        a.on_event(Ev::Relayed(plan("do it"), None, tx));
        a.guard_until = None;
        a.on_key(key(KeyCode::Char('1')));
        assert_eq!(a.agent_next.as_deref(), Some("build"));
        a.on_event(if beaten {
            Ev::AnswerBeaten { by: "Phone".into() }
        } else {
            Ev::AnswerWithdrawn {
                by: "Claude Code".into(),
            }
        });
        assert_eq!(a.agent_next, None, "beaten: {beaten}");
        // '1' was "accept edits": its switch goes too (D113).
        assert_eq!(a.mode_next, None, "beaten: {beaten}");
    }
    // One beaten after another ask was answered leaves the plan's alone.
    let mut a = App::new();
    let (tx, _rx) = oneshot::channel();
    a.on_event(Ev::Relayed(plan("do it"), None, tx));
    a.guard_until = None;
    a.on_key(key(KeyCode::Char('1')));
    let (tx, _rx2) = oneshot::channel();
    a.on_event(Ev::Question(prompts(), tx));
    a.guard_until = None;
    a.on_key(key(KeyCode::Esc));
    a.on_event(Ev::AnswerBeaten { by: "Phone".into() });
    assert_eq!(a.agent_next.as_deref(), Some("build"));
}

/// Bidi controls and invisible characters in a plan come out escaped,
/// also when the markdown writes them as character references.
#[test]
fn a_plans_hidden_characters_are_shown() {
    for (src, shown) in [
        ("&#x202E;", "\\u{202e}"),
        ("&#x200B;", "\\u{200b}"),
        ("&#xE0041;", "\\u{e0041}"),
        ("\u{202E}", "\\u{202e}"),
    ] {
        let lines = super::super::ask_view::plan_lines(&format!("run {src}rm -rf x"), 80);
        let text: String = lines
            .iter()
            .flat_map(|l| l.spans.iter().map(|s| s.content.to_string()))
            .collect();
        assert!(text.contains(shown), "{src}: {text:?}");
        for c in ['\u{202e}', '\u{200b}', '\u{e0041}'] {
            assert!(!text.contains(c), "{src}: {text:?}");
        }
    }
}

/// Claude Code's reason shows on a line of its own, not in the plan.
#[test]
fn a_plans_reason_is_kept_out_of_the_markdown() {
    let mut req = plan("x");
    req.title = telchar_core::permission::plan_title(
        telchar_core::permission::CLAUDE_CODE_ASKS,
        Some("**bold** reason"),
        "# Heading",
    );
    let mut a = App::new();
    let (tx, _rx) = oneshot::channel();
    a.on_event(Ev::Relayed(req, None, tx));
    let s = screen(&a, 100, 30).join("\n");
    assert!(s.contains("**bold** reason"), "shown as written: {s}");
    assert!(s.contains("Heading") && !s.contains("# Heading"), "{s}");
}

/// A paste while questions are held (you were typing) or guarded goes
/// to the input box, as with a permission ask; afterwards it goes to the
/// form.
#[test]
fn a_paste_into_held_or_guarded_questions_goes_to_the_input_box() {
    // Guarded.
    let mut a = App::new();
    a.prompt_guard = std::time::Duration::from_secs(30);
    let (tx, mut rx) = oneshot::channel();
    a.on_event(Ev::Question(prompts(), tx));
    a.on_paste("hello");
    assert!(a.input.text().contains("hello"), "{}", a.input.text());
    assert!(rx.try_recv().is_err());
    // Held: typing when they came.
    let mut a = App::new();
    a.ask_hold = std::time::Duration::from_secs(60);
    a.on_key(key(KeyCode::Char('x')));
    let (tx, mut rx) = oneshot::channel();
    a.on_event(Ev::Question(prompts(), tx));
    assert!(a.ask_held());
    a.on_paste("there");
    assert!(a.input.text().contains("there"), "{}", a.input.text());
    assert!(rx.try_recv().is_err());
    // Neither: the form takes it.
    let mut a = App::new();
    let (tx, _rx) = oneshot::channel();
    a.on_event(Ev::Question(prompts(), tx));
    a.guard_until = None;
    a.on_paste("mine");
    assert!(!a.input.text().contains("mine"));
}

/// Typing your own answer, ←/→ move in the text: the keys don't offer
/// them for questions then.
#[test]
fn typing_an_answer_the_keys_drop_the_question_arrows() {
    let mut a = App::new();
    let (tx, _rx) = oneshot::channel();
    a.on_event(Ev::Question(prompts(), tx));
    a.guard_until = None;
    assert!(screen(&a, 100, 30).join("\n").contains("←/→ questions"));
    a.on_key(key(KeyCode::Down));
    a.on_key(key(KeyCode::Down));
    a.on_key(key(KeyCode::Char('m')));
    let s = screen(&a, 100, 30).join("\n");
    assert!(
        s.contains("Esc to close") && !s.contains("←/→ questions"),
        "{s}"
    );
}

fn shell_ask(cmd: &str) -> Request {
    Request {
        action: "shell".into(),
        resources: vec![cmd.into()],
        save: vec![format!("{cmd} *")],
        title: format!("$ {cmd}"),
        access: None,
    }
}

/// D112's option 3 (D113): Telchar's own shell ask offers "Yes, and
/// switch to auto mode" when auto mode is available; choosing it allows
/// the call and switches once the answer stands.
#[test]
fn a_shell_ask_offers_switching_to_auto_mode() {
    use super::super::mode::Mode;
    let mut a = App::new();
    a.modes.auto_ok = true;
    let (tx, mut rx) = oneshot::channel();
    a.on_event(Ev::Permission(shell_ask("git push"), tx));
    let s = screen(&a, 100, 30).join("\n");
    assert!(s.contains("3. Yes, and switch to auto mode"), "{s}");
    a.guard_until = None;
    a.on_key(key(KeyCode::Char('3')));
    assert_eq!(rx.try_recv().unwrap(), Reply::Once(None));
    assert_eq!(a.mode_pending, Some(Mode::Auto));
    assert!(
        notices(&a).iter().any(|n| n.contains("auto mode on")),
        "{:?}",
        notices(&a)
    );
}

#[test]
fn switching_to_auto_mode_is_offered_only_where_it_can_be() {
    use super::super::mode::Mode;
    let shown = |a: &App| {
        screen(a, 100, 30)
            .join("\n")
            .contains("switch to auto mode")
    };
    // Not available.
    let mut a = App::new();
    let (tx, _rx) = oneshot::channel();
    a.on_event(Ev::Permission(shell_ask("git push"), tx));
    assert!(!shown(&a));
    // Already in auto mode (a paused auto mode's ask).
    let mut a = App::new();
    a.modes.auto_ok = true;
    a.modes.set(Mode::Auto);
    let (tx, _rx) = oneshot::channel();
    a.on_event(Ev::Permission(shell_ask("git push"), tx));
    assert!(!shown(&a));
    // Not a shell command, one only a person may approve, or a peer's.
    for (req, by) in [
        (edit_ask("a.rs"), None),
        (shell_ask("telchar headless sign"), None),
        (shell_ask("git push"), Some("worker")),
    ] {
        let mut a = App::new();
        a.modes.auto_ok = true;
        let (tx, _rx) = oneshot::channel();
        match by {
            Some(b) => a.on_event(Ev::PermissionBy(req.clone(), b.into(), tx)),
            None => a.on_event(Ev::Permission(req.clone(), tx)),
        }
        assert!(!shown(&a), "{}", req.title);
    }
}

/// D113: a paused auto mode's ask shows its countdown; an arrow key stops
/// it, and the ask then waits for the answer.
#[test]
fn a_paused_asks_countdown_shows_and_an_arrow_stops_it() {
    let mut a = App::new();
    let c = telchar_core::permission::Countdown::new(std::time::Duration::from_secs(120));
    let (tx, _rx) = oneshot::channel();
    a.on_event(Ev::Counting(
        c.clone(),
        Box::new(Ev::Permission(shell_ask("git push"), tx)),
    ));
    let s = screen(&a, 100, 30).join("\n");
    assert!(s.contains("blocked in 2:00 unless you answer"), "{s}");
    assert!(a.countdown_left().is_some());
    a.guard_until = None;
    a.on_key(key(KeyCode::Down));
    assert!(c.stopped());
    let s = screen(&a, 100, 30).join("\n");
    assert!(!s.contains("unless you answer"), "{s}");
    assert!(a.countdown_left().is_none());
    // A plain ask has none.
    let mut a = App::new();
    let (tx, _rx) = oneshot::channel();
    a.on_event(Ev::Permission(shell_ask("git push"), tx));
    assert!(a.countdown_left().is_none());
}

/// D120: the step limit ask, drawn inline as every ask is: the limit
/// reached, "Keep going?", Yes (another block, on Enter) and No (stop and
/// summarize), nothing to remember and no comment. Each answer leaves a
/// one-line record.
#[test]
fn the_step_limit_ask_keeps_going_or_stops() {
    let req = telchar_core::permission::step_limit_request(50);
    let mut a = App::new();
    let (tx, _rx) = oneshot::channel();
    a.on_event(Ev::StepLimit(req.clone(), tx));
    let s = screen(&a, 100, 30).join("\n");
    assert!(s.contains("Reached the step limit (50 steps)."), "{s}");
    assert!(s.contains("Keep going?"), "{s}");
    assert!(s.contains("❯ 1. Yes, 50 more steps"), "{s}");
    assert!(s.contains("2. No, stop and summarize"), "{s}");
    assert!(!s.contains("Do you want to proceed?"), "{s}");
    assert!(
        !s.contains("don't ask again") && !s.contains("Tab to amend"),
        "{s}"
    );

    // Enter: Yes, once; Tab opens no comment first.
    let mut a = App::new();
    let (tx, mut rx) = oneshot::channel();
    a.on_event(Ev::StepLimit(req.clone(), tx));
    a.guard_until = None;
    a.on_key(key(KeyCode::Tab));
    a.on_key(key(KeyCode::Enter));
    assert_eq!(rx.try_recv().unwrap(), Reply::Once(None));
    assert!(
        notices(&a).contains(&"✓ Kept going: 50 more steps".to_string()),
        "{:?}",
        notices(&a)
    );
    assert!(a.modal().is_none());

    // 2: No, the summary step.
    let mut a = App::new();
    let (tx, mut rx) = oneshot::channel();
    a.on_event(Ev::StepLimit(req.clone(), tx));
    a.guard_until = None;
    a.on_key(key(KeyCode::Char('2')));
    assert_eq!(rx.try_recv().unwrap(), Reply::Reject(None));
    assert!(
        notices(&a).contains(&"✗ Stopped at the step limit: summarizing".to_string()),
        "{:?}",
        notices(&a)
    );
}

/// D120: Esc at the step limit ask stops the turn, as an abort does: it
/// interrupts rather than answering No, so no summary step is asked for.
/// Esc at any other ask is still No.
#[test]
fn esc_at_the_step_limit_stops_the_turn() {
    let mut a = App::new();
    a.busy = true;
    let (tx, mut rx) = oneshot::channel();
    a.on_event(Ev::StepLimit(
        telchar_core::permission::step_limit_request(3),
        tx,
    ));
    a.guard_until = None;
    assert_eq!(a.on_key(key(KeyCode::Esc)), Some(Action::Interrupt));
    assert!(rx.try_recv().is_err(), "not answered No");
    // An ordinary ask with the same action, not the loop's: Esc is No.
    let mut a = App::new();
    let (tx, mut rx) = oneshot::channel();
    a.on_event(Ev::Permission(
        telchar_core::permission::step_limit_request(3),
        tx,
    ));
    a.guard_until = None;
    a.on_key(key(KeyCode::Esc));
    assert_eq!(rx.try_recv().unwrap(), Reply::Reject(None));
}

/// D120: answered on the phone first, the record says what happened.
#[test]
fn a_phone_answer_to_the_step_limit_is_recorded() {
    let mut a = App::new();
    let (tx, rx) = oneshot::channel();
    a.on_event(Ev::StepLimit(
        telchar_core::permission::step_limit_request(3),
        tx,
    ));
    // The asker stopped waiting once the phone won.
    drop(rx);
    a.prompt_closed("Phone", Some("allowed once"));
    assert!(
        notices(&a).contains(&"📱 Answered on Phone: kept going".to_string()),
        "{:?}",
        notices(&a)
    );
}

/// An `external_directory` ask about a command whose folder is only known
/// when it runs: "always" saves nothing for it (#453).
fn unknown_folder_ask(cmd: &str) -> Request {
    Request {
        action: "external_directory".into(),
        resources: vec![cmd.into()],
        save: vec![],
        title: format!("$ {cmd} (changes to a directory only known when it runs)"),
        access: Some(telchar_core::permission::Access::Write),
    }
}

/// #453: an ask its asker marked as allowed as written for the session
/// offers "Yes, for this session" for the request itself; choosing it
/// answers "for this session" and the record says so. Unmarked, the same
/// ask offers only Yes and No.
#[test]
fn a_marked_ask_offers_for_this_session_as_written() {
    let cmd = "HOME=/w CDPATH=/w cd sub && make";
    let mut a = App::new();
    let (tx, mut rx) = oneshot::channel();
    a.on_event(Ev::AsWritten(Box::new(Ev::Permission(
        unknown_folder_ask(cmd),
        tx,
    ))));
    let s = screen(&a, 120, 30).join("\n");
    assert!(
        s.contains(&format!(
            "2. Yes, for this session: external_directory: {cmd}"
        )),
        "{s}"
    );
    assert!(s.contains("3. No"), "{s}");
    a.guard_until = None;
    a.on_key(key(KeyCode::Char('2')));
    assert_eq!(rx.try_recv().unwrap(), Reply::Session(None));
    assert!(
        notices(&a)
            .iter()
            .any(|n| n.starts_with("✓ Allowed for this session")),
        "{:?}",
        notices(&a)
    );

    let mut a = App::new();
    let (tx, mut rx) = oneshot::channel();
    a.on_event(Ev::Permission(unknown_folder_ask(cmd), tx));
    let s = screen(&a, 120, 30).join("\n");
    assert!(!s.contains("for this session"), "{s}");
    assert!(s.contains("2. No"), "{s}");
    a.guard_until = None;
    a.on_key(key(KeyCode::Char('2')));
    assert!(matches!(rx.try_recv().unwrap(), Reply::Reject(_)));
}

/// #453: the mark is the asker's, for one ask: the next ask, unmarked,
/// doesn't inherit it, and a step limit ask never offers it.
#[test]
fn the_mark_goes_with_its_own_ask_only() {
    let cmd = "CDPATH=/w cd sub && make";
    let mut a = App::new();
    let (tx1, _rx1) = oneshot::channel();
    let (tx2, _rx2) = oneshot::channel();
    a.on_event(Ev::AsWritten(Box::new(Ev::Permission(
        unknown_folder_ask(cmd),
        tx1,
    ))));
    // Held behind the first.
    a.on_event(Ev::Permission(unknown_folder_ask("make b"), tx2));
    a.guard_until = None;
    a.on_key(key(KeyCode::Char('1')));
    let s = screen(&a, 120, 30).join("\n");
    assert!(s.contains("make b"), "{s}");
    assert!(!s.contains("for this session"), "{s}");
}

/// #453 end to end at the terminal: the gate asks through the terminal's
/// prompter on a thread whose asking site marked the request; "Yes, for
/// this session" there covers the identical request later in the
/// session (nothing reaches the UI), and a different one is asked.
#[test]
fn the_terminals_session_answer_covers_the_identical_request() {
    use telchar_core::permission::{exact_session_grant, Gate};
    let cmd = "HOME=/w CDPATH=/w cd sub && make";
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let prompter = std::sync::Arc::new(super::super::bridge::ChanPrompter::new(tx));
    let gate = Gate::new(vec![], prompter);
    let ask = |gate: &Gate, cmd: &str| {
        let (gate, req) = (gate.clone(), unknown_folder_ask(cmd));
        std::thread::spawn(move || {
            let _mark = exact_session_grant(true);
            gate.assert(&req).is_ok()
        })
    };
    let mut a = App::new();
    let asking = ask(&gate, cmd);
    a.on_event(rx.blocking_recv().expect("asked"));
    assert!(screen(&a, 120, 30)
        .join("\n")
        .contains("2. Yes, for this session"));
    a.guard_until = None;
    a.on_key(key(KeyCode::Char('2')));
    assert!(asking.join().unwrap());
    // The identical request: allowed, never shown.
    assert!(ask(&gate, cmd).join().unwrap());
    while let Ok(ev) = rx.try_recv() {
        assert!(!matches!(ev.untagged(), Ev::Permission(..)), "asked again");
    }
    // A different one is asked.
    let asking = ask(&gate, "CDPATH=/w cd sub && make all");
    let ev = rx.blocking_recv().expect("asked");
    assert!(
        matches!(ev.untagged(), Ev::Permission(r, _) if r.resources == ["CDPATH=/w cd sub && make all"])
    );
    a.on_event(ev);
    a.guard_until = None;
    a.on_key(key(KeyCode::Char('1')));
    assert!(asking.join().unwrap());
}
