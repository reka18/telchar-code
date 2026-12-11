//! Prompts that arrive while another is open (D96): Claude Code asks
//! several at once (a background subagent beside the main turn, or a
//! subagent's parallel calls). Each waits its turn; none is dropped,
//! because a dropped prompt reads as the user's refusal, which Claude Code
//! takes as an interrupt and reports as "stopped by user".

use super::*;
use crate::tui::bridge::ChanPrompter;
use ratatui::crossterm::event::{KeyEventKind, KeyEventState};
use std::sync::Arc;
use telchar_core::permission::Asker;
use telchar_core::question::{Choice, Prompt, Questioner};
use tokio::sync::oneshot;

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent {
        code,
        modifiers: KeyModifiers::NONE,
        kind: KeyEventKind::Press,
        state: KeyEventState::NONE,
    }
}

fn ctrl_c() -> KeyEvent {
    KeyEvent {
        modifiers: KeyModifiers::CONTROL,
        ..key(KeyCode::Char('c'))
    }
}

fn fetch(url: &str) -> Request {
    Request {
        action: "WebFetch".into(),
        resources: vec![format!("WebFetch: {url}")],
        save: vec![],
        title: format!("Claude Code asks: WebFetch: {url}"),
        access: None,
    }
}

fn question(q: &str) -> Vec<Prompt> {
    vec![Prompt {
        question: q.into(),
        header: String::new(),
        options: vec![
            Choice {
                label: "Yes".into(),
                description: String::new(),
            },
            Choice {
                label: "No".into(),
                description: String::new(),
            },
        ],
        multiple: false,
    }]
}

fn title(a: &App) -> Option<String> {
    match a.modal() {
        Some(Modal::Permission { req, .. }) => Some(req.title.clone()),
        Some(Modal::Question { .. }) => Some("question".into()),
        _ => None,
    }
}

// The transcript's second case: a subagent's two parallel WebFetch calls.
// The second prompt used to replace the first, whose asker saw it dropped
// and refused it with an interrupt.
#[test]
fn a_second_permission_waits_behind_the_first() {
    let mut a = App::new();
    let (tx1, mut rx1) = oneshot::channel();
    let (tx2, mut rx2) = oneshot::channel();
    a.on_event(Ev::Permission(fetch("https://a"), tx1));
    a.on_event(Ev::Permission(fetch("https://b"), tx2));
    assert!(rx1.try_recv().is_err(), "the first is still asked");
    assert!(!tx_closed(&a), "the first prompt is kept");
    assert_eq!(title(&a).unwrap(), "Claude Code asks: WebFetch: https://a");
    assert_eq!(a.held().len(), 1);
    assert!(a.asking());
    a.on_key(key(KeyCode::Enter));
    assert_eq!(rx1.try_recv().unwrap(), Reply::Once(None));
    assert!(rx2.try_recv().is_err(), "one key answers one prompt");
    assert_eq!(title(&a).unwrap(), "Claude Code asks: WebFetch: https://b");
    a.on_key(key(KeyCode::Esc));
    assert_eq!(rx2.try_recv().unwrap(), Reply::Reject(None));
    assert!(a.modal().is_none() && a.held().is_empty());
}

fn tx_closed(a: &App) -> bool {
    match a.modal() {
        Some(Modal::Permission { reply: Some(r), .. }) => r.is_closed(),
        _ => true,
    }
}

// The transcript's first case: a background subagent's WebFetch prompt
// was open when the main turn's AskUserQuestion came, and the question
// replaced it.
#[test]
fn a_question_waits_behind_a_permission_and_the_other_way_round() {
    let mut a = App::new();
    let (ptx, mut prx) = oneshot::channel();
    let (qtx, mut qrx) = oneshot::channel();
    a.on_event(Ev::Permission(fetch("https://census"), ptx));
    a.on_event(Ev::Question(question("Dates?"), qtx));
    assert!(prx.try_recv().is_err());
    assert!(matches!(a.modal(), Some(Modal::Permission { .. })));
    a.on_key(key(KeyCode::Enter));
    assert_eq!(prx.try_recv().unwrap(), Reply::Once(None));
    assert!(matches!(a.modal(), Some(Modal::Question { .. })));
    a.on_key(key(KeyCode::Char('1')));
    assert_eq!(qrx.try_recv().unwrap(), Some(vec![vec!["Yes".to_string()]]));

    let mut a = App::new();
    let (qtx, mut qrx) = oneshot::channel();
    let (ptx, mut prx) = oneshot::channel();
    a.on_event(Ev::Question(question("Dates?"), qtx));
    a.on_event(Ev::Permission(fetch("https://census"), ptx));
    assert!(qrx.try_recv().is_err(), "the question isn't dismissed");
    assert!(matches!(a.modal(), Some(Modal::Question { .. })));
    a.on_key(key(KeyCode::Char('2')));
    assert_eq!(qrx.try_recv().unwrap(), Some(vec![vec!["No".to_string()]]));
    assert!(matches!(a.modal(), Some(Modal::Permission { .. })));
    a.on_key(key(KeyCode::Enter));
    assert_eq!(prx.try_recv().unwrap(), Reply::Once(None));
}

// The next prompt starts the guard (S10) as it shows, so a key meant for
// the one just answered can't answer it.
#[test]
fn the_next_prompt_shown_starts_the_guard() {
    let mut a = App::new();
    let (tx1, mut rx1) = oneshot::channel();
    let (tx2, mut rx2) = oneshot::channel();
    a.on_event(Ev::Permission(fetch("https://a"), tx1));
    a.on_event(Ev::Permission(fetch("https://b"), tx2));
    // The first showed with no guard (tests run without one); the second
    // shows with one.
    a.prompt_guard = std::time::Duration::from_secs(30);
    a.on_key(key(KeyCode::Enter));
    assert_eq!(rx1.try_recv().unwrap(), Reply::Once(None));
    assert!(a.on_key(key(KeyCode::Enter)).is_none());
    assert!(
        rx2.try_recv().is_err(),
        "a key as it appears answers nothing"
    );
    assert_eq!(title(&a).unwrap(), "Claude Code asks: WebFetch: https://b");
}

// A held prompt whose asker stopped waiting (answered on a phone, or the
// turn ended) is skipped, not shown stale.
#[test]
fn a_held_prompt_nobody_waits_for_is_skipped() {
    let mut a = App::new();
    let (tx1, mut rx1) = oneshot::channel();
    let (tx2, rx2) = oneshot::channel();
    let (tx3, mut rx3) = oneshot::channel();
    a.on_event(Ev::Permission(fetch("https://a"), tx1));
    a.on_event(Ev::Permission(fetch("https://b"), tx2));
    a.on_event(Ev::Permission(fetch("https://c"), tx3));
    drop(rx2);
    a.on_key(key(KeyCode::Enter));
    assert_eq!(rx1.try_recv().unwrap(), Reply::Once(None));
    assert_eq!(title(&a).unwrap(), "Claude Code asks: WebFetch: https://c");
    a.on_key(key(KeyCode::Enter));
    assert_eq!(rx3.try_recv().unwrap(), Reply::Once(None));
    // Answered elsewhere while held: it goes, the open one stays.
    let (tx4, _rx4) = oneshot::channel();
    let (tx5, rx5) = oneshot::channel();
    a.on_event(Ev::Permission(fetch("https://d"), tx4));
    a.on_event(Ev::Permission(fetch("https://e"), tx5));
    drop(rx5);
    a.prompt_closed("Phone", None);
    assert!(a.held().is_empty());
    assert_eq!(title(&a).unwrap(), "Claude Code asks: WebFetch: https://d");
}

// #203: a prompt Claude Code withdrew goes, shown or held, by its id.
// One shown says so and starts the guard, so a key meant for it can't
// answer the next; a held one goes silently and the shown one stays; a
// withdrawal of an id nobody shows here changes nothing.
#[test]
fn a_withdrawn_prompt_goes_shown_or_held() {
    let withdrawn = |id| Ev::PromptWithdrawn {
        id,
        by: "Claude Code".into(),
    };
    let tagged = |id, ev| Ev::Tagged(id, Box::new(ev));
    let mut a = App::new();
    let (tx1, rx1) = oneshot::channel();
    let (tx2, rx2) = oneshot::channel();
    let (tx3, mut rx3) = oneshot::channel();
    a.on_event(tagged(1, Ev::Permission(fetch("https://a"), tx1)));
    a.on_event(tagged(2, Ev::Permission(fetch("https://b"), tx2)));
    a.on_event(tagged(3, Ev::Permission(fetch("https://c"), tx3)));
    // Held, not shown: it goes, the shown one stays, nothing is said.
    drop(rx2);
    a.on_event(withdrawn(2));
    assert_eq!(title(&a).unwrap(), "Claude Code asks: WebFetch: https://a");
    assert_eq!(a.held().len(), 1);
    assert!(!a
        .entries
        .iter()
        .any(|e| matches!(e, Entry::Notice(n) if n.contains("withdrew"))));
    // Shown: it goes, says so, and the next shows behind the guard.
    drop(rx1);
    a.prompt_guard = std::time::Duration::from_secs(30);
    a.on_event(withdrawn(1));
    assert_eq!(title(&a).unwrap(), "Claude Code asks: WebFetch: https://c");
    assert!(a.held().is_empty());
    assert!(a
        .entries
        .iter()
        .any(|e| matches!(e, Entry::Notice(n) if n.contains("Claude Code withdrew the prompt"))));
    assert!(a.on_key(key(KeyCode::Enter)).is_none());
    assert!(rx3.try_recv().is_err(), "the next prompt wasn't answered");
    // An id not here (or withdrawn already): nothing changes.
    a.on_event(withdrawn(9));
    a.on_event(withdrawn(1));
    assert_eq!(title(&a).unwrap(), "Claude Code asks: WebFetch: https://c");
    a.guard_until = None;
    a.on_key(key(KeyCode::Enter));
    assert_eq!(rx3.try_recv().unwrap(), Reply::Once(None));
    assert!(a.modal().is_none());
}

// #238: a prompt answered here that Claude Code withdrew before the
// answer could go: the prompt is gone already, the next one stays as it
// is, and the notice says nothing was answered.
#[test]
fn an_answer_withdrawn_before_it_went_says_so() {
    let mut a = App::new();
    let (tx1, mut rx1) = oneshot::channel();
    a.on_event(Ev::Tagged(
        1,
        Box::new(Ev::Permission(fetch("https://a"), tx1)),
    ));
    a.on_event(Ev::AnswerWithdrawn {
        by: "Claude Code".into(),
    });
    assert_eq!(title(&a).unwrap(), "Claude Code asks: WebFetch: https://a");
    assert!(rx1.try_recv().is_err(), "the shown prompt wasn't answered");
    assert!(a.entries.iter().any(|e| matches!(e,
        Entry::Notice(n) if n == "Claude Code withdrew the prompt: nothing was answered.")));
    // #245: one that couldn't be written to Claude Code says it was lost.
    a.on_event(Ev::AnswerLost {
        by: "Claude Code".into(),
    });
    assert!(a.entries.iter().any(|e| matches!(e,
        Entry::Notice(n) if n == "Claude Code stopped before the answer reached it: nothing was answered.")));
    assert_eq!(title(&a).unwrap(), "Claude Code asks: WebFetch: https://a");
}

// A phone answering one prompt while Claude Code withdraws another, both
// closing at once: each goes with its own notice, the phone's answer still
// "Answered on <phone>", not taken for a withdrawal.
#[test]
fn a_withdrawal_and_a_phone_answer_at_once_keep_their_notices() {
    let mut a = App::new();
    let (tx1, rx1) = oneshot::channel();
    let (tx2, rx2) = oneshot::channel();
    a.on_event(Ev::Tagged(
        1,
        Box::new(Ev::Permission(fetch("https://a"), tx1)),
    ));
    a.on_event(Ev::Tagged(
        2,
        Box::new(Ev::Permission(fetch("https://b"), tx2)),
    ));
    // The phone answered the shown one; Claude Code withdrew the held one.
    drop(rx1);
    drop(rx2);
    a.on_event(Ev::PromptWithdrawn {
        id: 2,
        by: "Claude Code".into(),
    });
    assert_eq!(title(&a).unwrap(), "Claude Code asks: WebFetch: https://a");
    assert!(a.held().is_empty());
    a.on_event(Ev::PromptClosed {
        by: "Phone".into(),
        answer: Some("allowed once"),
    });
    assert!(a.modal().is_none());
    let notices: Vec<&String> = a
        .entries
        .iter()
        .filter_map(|e| match e {
            Entry::Notice(n) => Some(n),
            _ => None,
        })
        .collect();
    assert!(
        notices.iter().any(|n| n.contains("📱 Answered on Phone")),
        "{notices:?}"
    );
    assert!(
        !notices.iter().any(|n| n.contains("withdrew")),
        "{notices:?}"
    );
}

// Stopping the turn refuses every prompt, held ones too, with an answer
// rather than by dropping them.
#[test]
fn cancelling_refuses_held_prompts_too() {
    let mut a = App::new();
    let (tx1, mut rx1) = oneshot::channel();
    let (tx2, mut rx2) = oneshot::channel();
    let (qtx, mut qrx) = oneshot::channel();
    a.on_event(Ev::Permission(fetch("https://a"), tx1));
    a.on_event(Ev::Permission(fetch("https://b"), tx2));
    a.on_event(Ev::Question(question("Q?"), qtx));
    a.cancel_modal();
    assert_eq!(rx1.try_recv().unwrap(), Reply::Reject(None));
    assert_eq!(rx2.try_recv().unwrap(), Reply::Reject(None));
    assert_eq!(qrx.try_recv().unwrap(), None);
    assert!(a.modal().is_none() && a.held().is_empty());
}

// Ctrl+C closes only the open dialog: a prompt waiting behind help (or
// behind the prompt refused) stays, and only a refused prompt in a busy
// turn stops it.
#[test]
fn ctrl_c_closes_only_the_open_dialog() {
    let mut a = App::new();
    let (qtx, mut qrx) = oneshot::channel();
    a.set_modal(Some(Modal::Help(0)));
    a.on_event(Ev::Question(question("Q?"), qtx));
    assert!(matches!(a.modal(), Some(Modal::Help(_))));
    assert_eq!(a.on_key(ctrl_c()), None);
    assert!(qrx.try_recv().is_err(), "the held question isn't dismissed");
    assert!(matches!(a.modal(), Some(Modal::Question { .. })));

    let mut a = App::new();
    let (tx1, mut rx1) = oneshot::channel();
    let (tx2, mut rx2) = oneshot::channel();
    a.on_event(Ev::Permission(fetch("https://a"), tx1));
    a.on_event(Ev::Permission(fetch("https://b"), tx2));
    assert_eq!(a.on_key(ctrl_c()), None, "not busy: nothing to stop");
    assert_eq!(rx1.try_recv().unwrap(), Reply::Reject(None));
    assert!(rx2.try_recv().is_err());
    assert_eq!(title(&a).unwrap(), "Claude Code asks: WebFetch: https://b");
    a.busy = true;
    assert_eq!(a.on_key(ctrl_c()), Some(Action::Interrupt));
    assert_eq!(rx2.try_recv().unwrap(), Reply::Reject(None));
}

// A dialog opened over a prompt (the diff viewer's help) keeps the prompt
// to show again once it closes.
#[test]
fn a_dialog_over_a_prompt_keeps_it() {
    let mut a = App::new();
    let (tx, mut rx) = oneshot::channel();
    a.on_event(Ev::Permission(fetch("https://a"), tx));
    a.cover(Modal::DiffHelp(0));
    assert!(matches!(a.modal(), Some(Modal::DiffHelp(_))));
    assert!(rx.try_recv().is_err(), "not refused");
    assert!(a.permission_held());
    a.on_key(key(KeyCode::Esc));
    assert!(matches!(a.modal(), Some(Modal::Permission { .. })));
    a.on_key(key(KeyCode::Enter));
    assert_eq!(rx.try_recv().unwrap(), Reply::Once(None));
}

/// Runs `a`'s side of a `ChanPrompter` until `n` prompts were shown and
/// answered with `answer`, as a person would: the open prompt, each in
/// turn.
fn person(
    a: &mut App,
    rx: &mut tokio::sync::mpsc::UnboundedReceiver<Ev>,
    n: usize,
    mut answer: impl FnMut(&App) -> KeyCode,
) {
    let mut answered = 0;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while answered < n {
        assert!(std::time::Instant::now() < deadline, "timed out");
        while let Ok(ev) = rx.try_recv() {
            a.on_event(ev);
        }
        if a.modal().is_some() {
            let k = answer(a);
            a.on_key(key(k));
            answered += 1;
        } else {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }
}

// End to end through the bridge the session asks on: two asks made at
// once from two threads (Claude Code's concurrent `can_use_tool`
// requests, each on its own blocking task) both get the person's answers.
// Before the fix the first came back `Reject(None)` (sent to Claude Code
// as deny + interrupt) as soon as the second arrived.
#[test]
fn concurrent_asks_through_the_bridge_each_get_the_persons_answer() {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let p = Arc::new(ChanPrompter::new(tx));
    let first = {
        let p = p.clone();
        std::thread::spawn(move || Asker::ask(&*p, &fetch("https://census.gov/a")))
    };
    // The first is on screen before the second comes.
    let ev = rx.blocking_recv().unwrap();
    let mut a = App::new();
    a.on_event(ev);
    let second = {
        let p = p.clone();
        std::thread::spawn(move || Questioner::ask(&*p, &question("Dates?")))
    };
    let third = {
        let p = p.clone();
        std::thread::spawn(move || Asker::ask(&*p, &fetch("https://census.gov/b")))
    };
    // Let both arrive (and be held) before anything is answered.
    for _ in 0..2 {
        let ev = rx.blocking_recv().unwrap();
        a.on_event(ev);
    }
    assert_eq!(a.held().len(), 2);
    person(&mut a, &mut rx, 3, |a| match a.modal() {
        Some(Modal::Question { .. }) => KeyCode::Char('1'),
        _ => KeyCode::Enter,
    });
    assert_eq!(first.join().unwrap(), Reply::Once(None));
    assert_eq!(second.join().unwrap(), Some(vec![vec!["Yes".to_string()]]));
    assert_eq!(third.join().unwrap(), Reply::Once(None));
}

// Bounded stress: many asks at once from many threads, permissions and
// questions mixed. Every one is shown once and gets exactly the answer the
// person gave it; none is refused unasked.
#[test]
fn many_concurrent_asks_are_each_answered_by_the_person() {
    const N: usize = 40;
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let p = Arc::new(ChanPrompter::new(tx));
    let mut threads = Vec::new();
    for i in 0..N {
        let p = p.clone();
        threads.push(std::thread::spawn(move || {
            if i % 3 == 0 {
                let a = Questioner::ask(&*p, &question(&format!("q{i}")));
                (i, format!("{a:?}"))
            } else {
                let mut req = fetch(&format!("https://x/{i}"));
                req.save = vec![format!("WebFetch(domain:x{i})")];
                (i, format!("{:?}", Asker::ask(&*p, &req)))
            }
        }));
    }
    let mut a = App::new();
    // Odd URLs are allowed once, even ones always; every question gets
    // its second choice.
    person(&mut a, &mut rx, N, |a| match a.modal() {
        Some(Modal::Question { .. }) => KeyCode::Char('2'),
        Some(Modal::Permission { req, .. }) => {
            let n: usize = req.title.rsplit('/').next().unwrap().parse().unwrap();
            KeyCode::Char(if n % 2 == 1 { '1' } else { '2' })
        }
        _ => KeyCode::Null,
    });
    for t in threads {
        let (i, got) = t.join().unwrap();
        let want = if i % 3 == 0 {
            format!("{:?}", Some(vec![vec!["No".to_string()]]))
        } else if i % 2 == 1 {
            format!("{:?}", Reply::Once(None))
        } else {
            format!("{:?}", Reply::Always(None))
        };
        assert_eq!(got, want, "ask {i}");
    }
    assert!(a.modal().is_none() && a.held().is_empty());
}

// A prompt held behind a dialog that closed outside a key (a picker whose
// background read failed) shows as soon as another prompt comes, not at
// the next key; the newcomer waits behind it.
#[test]
fn held_prompts_show_at_once_when_nothing_is_open() {
    let mut a = App::new();
    let (qtx, mut qrx) = oneshot::channel();
    let (ptx, mut prx) = oneshot::channel();
    a.set_modal(Some(Modal::Help(0)));
    a.on_event(Ev::Question(question("Q?"), qtx));
    assert!(matches!(a.modal(), Some(Modal::Help(_))));
    // Closed by the runner, not by a key: nothing unholds it yet.
    a.set_modal(None);
    a.on_event(Ev::Permission(fetch("https://a"), ptx));
    assert!(
        matches!(a.modal(), Some(Modal::Question { .. })),
        "the held question shows at once"
    );
    assert!(a.permission_held());
    a.on_key(key(KeyCode::Char('1')));
    assert_eq!(qrx.try_recv().unwrap(), Some(vec![vec!["Yes".to_string()]]));
    a.on_key(key(KeyCode::Enter));
    assert_eq!(prx.try_recv().unwrap(), Reply::Once(None));
}

// The diff viewer's source chooser opens over a waiting prompt without
// refusing it (a dropped prompt is a deny + interrupt to Claude Code);
// the prompt shows again once the chooser closes.
#[test]
fn the_diff_source_chooser_keeps_a_waiting_prompt() {
    let mut a = App::new();
    let d = tempfile::tempdir().unwrap();
    a.toggle_diff(d.path().to_path_buf());
    let (tx, mut rx) = oneshot::channel();
    a.on_event(Ev::Permission(fetch("https://a"), tx));
    a.open_diff_source();
    assert!(matches!(a.modal(), Some(Modal::Picker(_))));
    assert!(rx.try_recv().is_err(), "not refused");
    assert!(!tx_closed_held(&a), "still waited for");
    a.on_key(key(KeyCode::Esc));
    assert!(matches!(a.modal(), Some(Modal::Permission { .. })));
    // A focused viewer keeps its keys beside a prompt: close it to answer.
    a.diff = None;
    a.on_key(key(KeyCode::Enter));
    assert_eq!(rx.try_recv().unwrap(), Reply::Once(None));
}

fn tx_closed_held(a: &App) -> bool {
    a.held().iter().all(|m| match m {
        Modal::Permission { reply: Some(r), .. } => r.is_closed(),
        _ => true,
    })
}
