//! Dialogs that open while a prompt is open (#204): none may replace it,
//! since a dropped prompt reads to its asker as the user's refusal (and to
//! Claude Code as an interrupt). A dialog a person opens covers the prompt,
//! which shows again once the dialog closes; one a background load
//! finished waits behind a prompt that shows, or replaces the loading
//! dialog it finishes. The slot's insides are private to its own module
//! (`app_slot.rs`), so the compiler holds all other code to these ways in.

use super::*;
use ratatui::crossterm::event::{KeyEventKind, KeyEventState};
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
        options: ["Yes", "No"]
            .iter()
            .map(|l| Choice {
                label: l.to_string(),
                description: String::new(),
            })
            .collect(),
        multiple: false,
    }]
}

fn yes() -> Option<Vec<Vec<String>>> {
    Some(vec![vec!["Yes".to_string()]])
}

fn record() -> telchar_core::artifact::Record {
    telchar_core::artifact::Record {
        id: "a1".into(),
        source: "tool".into(),
        kind: "text".into(),
        mime: "text/plain".into(),
        language: None,
        title: "Notes".into(),
        name: "notes.txt".into(),
        size: 5,
        version: 1,
        versions: 1,
        path: None,
        created: 1,
        updated: 2,
        seq: None,
        call: None,
        session: "ses_root".into(),
        expires_at: None,
        first: false,
        saved: vec![],
        gone: false,
    }
}

fn picker(kind: Pick, title: &str) -> Modal {
    let items = vec![PickItem {
        id: "one".into(),
        label: "One".into(),
        detail: String::new(),
        current: false,
    }];
    Modal::Picker(Picker::new(kind, title, items))
}

/// Every dialog the runner and its hosts open, as they build it: the
/// pickers of `/artifacts`, `/context`, `/sessions` and the rest, the
/// artifact viewer, the swap view, the port, sign-in, MCP and export
/// dialogs, the help, the panel and a shell's output.
fn dialogs() -> Vec<(&'static str, Modal)> {
    let shell = super::super::panel::Shell {
        id: "sh1".into(),
        command: "ls".into(),
        file: std::path::PathBuf::from("/nonexistent/telchar-test/sh1.log"),
    };
    vec![
        (
            "artifacts picker",
            Modal::Picker(super::super::artifacts_host::picker(&[record()])),
        ),
        (
            "artifact overwrite",
            picker(Pick::ArtifactOverwrite, "x exists. Replace it?"),
        ),
        (
            "artifact viewer",
            Modal::Artifact(Box::new(super::super::artifacts::ArtifactView::new(
                record(),
                b"hello",
                false,
                false,
            ))),
        ),
        (
            "context stores",
            picker(Pick::ContextStore, "Import context from"),
        ),
        ("context sessions", picker(Pick::ContextSession, "sessions")),
        ("context mode", picker(Pick::ContextMode, "Reading")),
        ("context confirm", picker(Pick::ContextConfirm, "Send?")),
        (
            "shared overwrite",
            picker(Pick::SharedOverwrite, "Replace it?"),
        ),
        ("sessions", picker(Pick::Session, "Sessions")),
        ("fork", picker(Pick::Fork, "Fork")),
        ("agents", picker(Pick::Agent, "Agents")),
        ("effort", picker(Pick::Effort, "Effort")),
        ("models", picker(Pick::Model, "Models")),
        ("providers", picker(Pick::Provider, "Providers")),
        ("themes", picker(Pick::Theme, "Themes")),
        ("web search", picker(Pick::WebSearch, "Web search")),
        ("commands", picker(Pick::Command, "Commands")),
        (
            "swap",
            Modal::Swap(super::super::swap::SwapView::new("omlx", "qwen")),
        ),
        (
            "port",
            Modal::Port(Box::new(super::super::port_view::PortView::new(
                "omlx",
                "oMLX",
                "Nothing answers",
            ))),
        ),
        (
            "login",
            Modal::Login(Box::new(super::super::login_view::LoginView::new(
                vec![],
                Default::default(),
            ))),
        ),
        (
            "mcp",
            Modal::Mcp(super::super::mcp_view::McpView::new(vec![])),
        ),
        (
            "export",
            Modal::Export(Box::new(super::super::export_view::ExportView::new(
                "ses_1",
                std::path::Path::new("/nonexistent/telchar-test"),
                false,
            ))),
        ),
        ("help", Modal::Help(0)),
        ("panel", Modal::Panel(Default::default())),
        (
            "shell output",
            Modal::ShellOutput(Box::new(super::super::panel::ShellView::new(
                &shell,
                Some(Default::default()),
            ))),
        ),
    ]
}

/// Press Esc until the open dialog is a prompt again (a shell's output
/// goes back to the panel first), at most `n` times.
fn esc_to_prompt(a: &mut App, n: usize) {
    for _ in 0..n {
        if a.prompting() {
            return;
        }
        a.on_key(key(KeyCode::Esc));
    }
}

// Regression (#204): each dialog opened over an open permission request
// keeps it; once the dialog closes the request shows again and the
// person's answer reaches its asker.
#[test]
fn every_dialog_opened_over_a_permission_keeps_it() {
    for (name, d) in dialogs() {
        let mut a = App::new();
        let (tx, mut rx) = oneshot::channel();
        a.on_event(Ev::Permission(fetch("https://a"), tx));
        a.open(d);
        assert!(!a.prompting(), "{name}: the dialog shows");
        assert!(rx.try_recv().is_err(), "{name}: not refused");
        assert!(a.permission_held() && a.asking(), "{name}: still asked");
        esc_to_prompt(&mut a, 4);
        assert!(
            matches!(a.modal(), Some(Modal::Permission { .. })),
            "{name}: the request shows again"
        );
        a.on_key(key(KeyCode::Enter));
        assert_eq!(rx.try_recv().unwrap(), Reply::Once(None), "{name}");
        assert!(a.modal().is_none() && a.held().is_empty(), "{name}");
    }
}

// The same for a question: not dismissed, answered once it shows again.
#[test]
fn every_dialog_opened_over_a_question_keeps_it() {
    for (name, d) in dialogs() {
        let mut a = App::new();
        let (tx, mut rx) = oneshot::channel();
        a.on_event(Ev::Question(question("Q?"), tx));
        a.open(d);
        assert!(rx.try_recv().is_err(), "{name}: not dismissed");
        assert!(a.asking(), "{name}");
        esc_to_prompt(&mut a, 4);
        assert!(
            matches!(a.modal(), Some(Modal::Question { .. })),
            "{name}: the question shows again"
        );
        a.on_key(key(KeyCode::Char('1')));
        assert_eq!(rx.try_recv().unwrap(), yes(), "{name}");
    }
}

// Several prompts waiting: a dialog over them keeps all, in order.
#[test]
fn a_dialog_over_several_prompts_keeps_them_in_order() {
    let mut a = App::new();
    let (tx1, mut rx1) = oneshot::channel();
    let (tx2, mut rx2) = oneshot::channel();
    a.on_event(Ev::Permission(fetch("https://a"), tx1));
    a.on_event(Ev::Permission(fetch("https://b"), tx2));
    a.open(Modal::Help(0));
    a.open(picker(Pick::Theme, "Themes"));
    assert_eq!(
        a.held().len(),
        2,
        "the second dialog replaces the first only"
    );
    a.on_key(key(KeyCode::Esc));
    a.on_key(key(KeyCode::Enter));
    assert_eq!(rx1.try_recv().unwrap(), Reply::Once(None));
    assert!(rx2.try_recv().is_err());
    a.on_key(key(KeyCode::Esc));
    assert_eq!(rx2.try_recv().unwrap(), Reply::Reject(None));
}

// A dialog a background load finished (a context store's sessions read)
// waits behind an open prompt instead of covering it, so a key meant for
// the prompt can't pick in it; it shows once the prompt is answered.
#[test]
fn a_loaded_dialog_waits_behind_an_open_prompt() {
    let mut a = App::new();
    let (tx, mut rx) = oneshot::channel();
    a.on_event(Ev::Permission(fetch("https://a"), tx));
    a.open_after_prompts(picker(Pick::ContextSession, "sessions"));
    assert!(matches!(a.modal(), Some(Modal::Permission { .. })));
    assert!(a.asking());
    a.on_key(key(KeyCode::Enter));
    assert_eq!(rx.try_recv().unwrap(), Reply::Once(None));
    assert!(
        matches!(a.modal(), Some(Modal::Picker(p)) if p.kind == Pick::ContextSession),
        "the picker shows once the prompt is answered"
    );
    assert!(!a.asking(), "a queued dialog is not a prompt");
}

// Edge: a prompt that comes after a dialog was queued still goes before
// it; the dialog shows only once every prompt is answered.
#[test]
fn prompts_go_before_a_queued_dialog() {
    let mut a = App::new();
    let (tx1, mut rx1) = oneshot::channel();
    let (qtx, mut qrx) = oneshot::channel();
    a.on_event(Ev::Permission(fetch("https://a"), tx1));
    a.open_after_prompts(picker(Pick::ContextMode, "Import"));
    a.on_event(Ev::Question(question("Q?"), qtx));
    a.on_key(key(KeyCode::Enter));
    assert_eq!(rx1.try_recv().unwrap(), Reply::Once(None));
    assert!(matches!(a.modal(), Some(Modal::Question { .. })));
    a.on_key(key(KeyCode::Char('1')));
    assert_eq!(qrx.try_recv().unwrap(), yes());
    assert!(matches!(a.modal(), Some(Modal::Picker(_))));
}

// Edge: with no prompt open or held, a loaded dialog shows at once, over
// whatever dialog was open (the loading picker it replaces).
#[test]
fn a_loaded_dialog_shows_at_once_without_a_prompt() {
    let mut a = App::new();
    a.open(picker(Pick::ContextSession, "Reading…"));
    a.open_after_prompts(picker(Pick::ContextSession, "sessions"));
    assert!(matches!(a.modal(), Some(Modal::Picker(p)) if p.title == "sessions"));
    assert!(a.held().is_empty());
}

// Regression (review of #204): the loading picker a read replaces is
// swapped for the finished one in place, also while a question waits
// behind it; the question stays held and shows once the picker closes.
// Queuing the finished picker there left the empty "Reading…" one up.
#[test]
fn a_loaded_dialog_replaces_its_loading_picker_over_a_held_prompt() {
    for kind in [Pick::ContextSession, Pick::ContextMode] {
        let mut a = App::new();
        let (qtx, mut qrx) = oneshot::channel();
        a.open(picker(kind, "Reading…"));
        a.on_event(Ev::Question(question("Q?"), qtx));
        assert!(
            matches!(a.modal(), Some(Modal::Picker(_))),
            "held behind it"
        );
        a.open_after_prompts(picker(kind, "Loaded"));
        assert!(
            matches!(a.modal(), Some(Modal::Picker(p)) if p.title == "Loaded"),
            "{kind:?}: swapped in place"
        );
        assert_eq!(a.held().len(), 1, "{kind:?}: the question stays held");
        assert!(qrx.try_recv().is_err(), "{kind:?}: not dismissed");
        a.on_key(key(KeyCode::Esc));
        assert!(
            matches!(a.modal(), Some(Modal::Question { .. })),
            "{kind:?}"
        );
        a.on_key(key(KeyCode::Char('1')));
        assert_eq!(qrx.try_recv().unwrap(), yes(), "{kind:?}");
        assert!(a.modal().is_none() && a.held().is_empty(), "{kind:?}");
    }
}

// Edge: a prompt held with nothing open (a dialog closed outside a key)
// shows first, and the loaded dialog waits behind it.
#[test]
fn a_held_prompt_with_nothing_open_shows_before_a_loaded_dialog() {
    let mut a = App::new();
    let (qtx, mut qrx) = oneshot::channel();
    a.open(Modal::Help(0));
    a.on_event(Ev::Question(question("Q?"), qtx));
    a.set_modal(None);
    a.open_after_prompts(picker(Pick::ContextMode, "Import"));
    assert!(matches!(a.modal(), Some(Modal::Question { .. })));
    a.on_key(key(KeyCode::Char('1')));
    assert_eq!(qrx.try_recv().unwrap(), yes());
    assert!(matches!(a.modal(), Some(Modal::Picker(_))));
}

// Negative: closing "the dialog" from outside a key (a failed read, an
// answered port) never closes a prompt that is open instead.
#[test]
fn close_dialog_never_drops_a_prompt() {
    let mut a = App::new();
    let (tx, mut rx) = oneshot::channel();
    a.on_event(Ev::Permission(fetch("https://a"), tx));
    a.close_dialog();
    assert!(rx.try_recv().is_err(), "not refused");
    assert!(matches!(a.modal(), Some(Modal::Permission { .. })));
    // A dialog over it closes, and the prompt shows again at once.
    a.open(Modal::Port(Box::new(
        super::super::port_view::PortView::new("omlx", "oMLX", "why"),
    )));
    a.close_dialog();
    assert!(matches!(a.modal(), Some(Modal::Permission { .. })));
    a.on_key(key(KeyCode::Enter));
    assert_eq!(rx.try_recv().unwrap(), Reply::Once(None));
}

// A turn's stop refuses the prompts, not a dialog queued behind them:
// that shows.
#[test]
fn a_stop_refuses_prompts_and_keeps_a_queued_dialog() {
    let mut a = App::new();
    let (tx, mut rx) = oneshot::channel();
    a.on_event(Ev::Permission(fetch("https://a"), tx));
    a.open_after_prompts(picker(Pick::ContextSession, "sessions"));
    a.cancel_modal();
    assert_eq!(rx.try_recv().unwrap(), Reply::Reject(None));
    assert!(matches!(a.modal(), Some(Modal::Picker(_))));
    assert!(!a.asking());
}

// A prompt withdrawn while a dialog covers it goes, and the dialog stays.
#[test]
fn a_withdrawn_prompt_under_a_dialog_goes() {
    let mut a = App::new();
    let (tx, _rx) = oneshot::channel();
    a.tag = Some(7);
    a.on_event(Ev::Permission(fetch("https://a"), tx));
    a.tag = None;
    a.open(Modal::Help(0));
    a.prompt_withdrawn(7, "Claude Code");
    assert!(matches!(a.modal(), Some(Modal::Help(_))));
    assert!(!a.asking());
    a.on_key(key(KeyCode::Esc));
    assert!(a.modal().is_none());
}

// The guard (#204): the slot's insides are private to its module, so
// the compiler refuses a direct assignment anywhere else. What is left is
// a key path closing the open dialog: closing a prompt still waited on
// that way trips a debug assertion (and in a release build keeps it).
#[test]
#[should_panic(expected = "closing a prompt still waited on")]
fn closing_a_waiting_prompt_from_a_key_path_is_caught() {
    let mut a = App::new();
    let (tx, _rx) = oneshot::channel();
    a.on_event(Ev::Permission(fetch("https://a"), tx));
    a.slot.close();
}

// Closing an answered prompt from a key path is what key paths do.
#[test]
fn closing_an_answered_prompt_is_fine() {
    let mut a = App::new();
    let (tx, rx) = oneshot::channel();
    a.on_event(Ev::Permission(fetch("https://a"), tx));
    drop(rx);
    a.slot.close();
    assert!(a.modal().is_none());
}

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        // xorshift64*
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

enum Asked {
    Perm(oneshot::Receiver<Reply>),
    Question(oneshot::Receiver<Option<Vec<Vec<String>>>>),
}

/// Where a prompt of the property test stands.
enum Fate {
    /// Its asker waits: nothing may have reached it.
    Waiting(Asked),
    /// Refused by a turn's stop, withdrawn or left by its asker: no more
    /// checks.
    Done,
}

// Bounded property: random interleavings of prompts arriving, dialogs
// opened by a person or by a background load, dialogs closed from outside
// a key, Esc, a turn's stop, prompts withdrawn and prompts their asker
// left (answered elsewhere). No prompt is ever refused or dismissed but
// by the stop, which refuses each one waiting; once the person works
// through what is open, each other prompt got exactly the answer given.
#[test]
fn random_dialogs_and_prompts_never_drop_a_prompt() {
    use oneshot::error::TryRecvError::Empty;
    for seed in 1..=200u64 {
        let mut r = Rng(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
        let mut a = App::new();
        let mut asked: Vec<Fate> = Vec::new();
        let dialog = |r: &mut Rng| match r.below(5) {
            0 => Modal::Help(0),
            1 => picker(Pick::Theme, "Themes"),
            2 => Modal::Swap(super::super::swap::SwapView::new("omlx", "qwen")),
            3 => Modal::Port(Box::new(super::super::port_view::PortView::new(
                "omlx", "oMLX", "why",
            ))),
            _ => Modal::Mcp(super::super::mcp_view::McpView::new(vec![])),
        };
        for step in 0..40 {
            let n = asked.len();
            match r.below(11) {
                0 | 1 => {
                    let (tx, rx) = oneshot::channel();
                    a.tag = Some(n as u64);
                    a.on_event(Ev::Permission(fetch(&format!("https://x/{n}")), tx));
                    a.tag = None;
                    asked.push(Fate::Waiting(Asked::Perm(rx)));
                }
                2 => {
                    let (tx, rx) = oneshot::channel();
                    a.tag = Some(n as u64);
                    a.on_event(Ev::Question(question(&format!("q{n}")), tx));
                    a.tag = None;
                    asked.push(Fate::Waiting(Asked::Question(rx)));
                }
                3 => a.open(dialog(&mut r)),
                4 => a.open_after_prompts(dialog(&mut r)),
                5 => a.close_dialog(),
                6 if !a.prompting() => {
                    a.on_key(key(KeyCode::Esc));
                }
                7 if r.below(4) == 0 => {
                    // A turn's stop: every waiting prompt is refused.
                    a.cancel_modal();
                    for f in asked.iter_mut() {
                        if let Fate::Waiting(q) = std::mem::replace(f, Fate::Done) {
                            match q {
                                Asked::Perm(mut rx) => assert_eq!(
                                    rx.try_recv().ok(),
                                    Some(Reply::Reject(None)),
                                    "seed {seed} step {step}"
                                ),
                                Asked::Question(mut rx) => assert_eq!(
                                    rx.try_recv().ok(),
                                    Some(None),
                                    "seed {seed} step {step}"
                                ),
                            }
                        }
                    }
                    assert!(!a.asking(), "seed {seed} step {step}");
                }
                8 if n > 0 => {
                    // Its asker withdrew it.
                    let id = r.below(n as u64);
                    a.prompt_withdrawn(id, "Claude Code");
                    asked[id as usize] = Fate::Done;
                }
                9 if n > 0 => {
                    // Answered elsewhere: its asker no longer waits.
                    let id = r.below(n as u64) as usize;
                    asked[id] = Fate::Done;
                    a.prompt_closed("phone", None);
                }
                _ => {}
            }
            // Nothing was answered: every asker still waits.
            for (i, f) in asked.iter_mut().enumerate() {
                if let Fate::Waiting(q) = f {
                    let waiting = match q {
                        Asked::Perm(rx) => matches!(rx.try_recv(), Err(Empty)),
                        Asked::Question(rx) => matches!(rx.try_recv(), Err(Empty)),
                    };
                    assert!(
                        waiting,
                        "seed {seed} step {step}: prompt {i} closed unanswered"
                    );
                }
            }
        }
        // The person works through it: Esc on dialogs, yes to prompts.
        for _ in 0..(4 * asked.len() + 200) {
            match a.modal() {
                None if a.held().is_empty() => break,
                None => a.unhold(),
                Some(Modal::Permission { .. }) => {
                    a.on_key(key(KeyCode::Enter));
                }
                Some(Modal::Question { .. }) => {
                    a.on_key(key(KeyCode::Char('1')));
                }
                Some(_) => {
                    a.on_key(key(KeyCode::Esc));
                }
            }
        }
        assert!(a.modal().is_none() && a.held().is_empty(), "seed {seed}");
        for (i, f) in asked.into_iter().enumerate() {
            match f {
                Fate::Waiting(Asked::Perm(mut rx)) => {
                    assert_eq!(
                        rx.try_recv().ok(),
                        Some(Reply::Once(None)),
                        "seed {seed}: {i}"
                    )
                }
                Fate::Waiting(Asked::Question(mut rx)) => {
                    assert_eq!(rx.try_recv().ok(), Some(yes()), "seed {seed}: {i}")
                }
                Fate::Done => {}
            }
        }
    }
}
