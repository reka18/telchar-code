//! Dialogs that open while a prompt is open (#204): none may replace it,
//! since a dropped prompt reads to its asker as the user's refusal (and to
//! Claude Code as an interrupt). A dialog a person opens covers the prompt,
//! which shows again once the dialog closes; one a background load
//! finished waits behind the prompt. The dialog slot is private to the app
//! module, so code elsewhere can only use these ways in.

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
        a.on_key(key(KeyCode::Char('y')));
        assert_eq!(rx.try_recv().unwrap(), Reply::Once, "{name}");
        assert!(a.modal().is_none() && a.held.is_empty(), "{name}");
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
    assert_eq!(a.held.len(), 2, "the second dialog replaces the first only");
    a.on_key(key(KeyCode::Esc));
    a.on_key(key(KeyCode::Char('y')));
    assert_eq!(rx1.try_recv().unwrap(), Reply::Once);
    assert!(rx2.try_recv().is_err());
    a.on_key(key(KeyCode::Char('n')));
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
    a.on_key(key(KeyCode::Char('y')));
    assert_eq!(rx.try_recv().unwrap(), Reply::Once);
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
    a.on_key(key(KeyCode::Char('y')));
    assert_eq!(rx1.try_recv().unwrap(), Reply::Once);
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
    assert!(a.held.is_empty());
}

// Edge: a prompt held behind a dialog (a question behind a picker) also
// keeps a loaded dialog waiting, behind it.
#[test]
fn a_loaded_dialog_waits_behind_a_held_prompt_too() {
    let mut a = App::new();
    let (qtx, mut qrx) = oneshot::channel();
    a.open(Modal::Help(0));
    a.on_event(Ev::Question(question("Q?"), qtx));
    a.open_after_prompts(picker(Pick::ContextMode, "Import"));
    assert!(matches!(a.modal(), Some(Modal::Help(_))));
    a.on_key(key(KeyCode::Esc));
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
    a.on_key(key(KeyCode::Char('y')));
    assert_eq!(rx.try_recv().unwrap(), Reply::Once);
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

// The guard (#204): in the app module, only the functions that keep
// prompts put a dialog in the slot. Everywhere else the slot is private,
// so the compiler refuses a direct assignment.
#[test]
fn only_the_prompt_keeping_functions_fill_the_dialog_slot() {
    let src = include_str!("app.rs");
    let code = src.split("#[cfg(test)]\nmod tests {").next().unwrap();
    let allowed = [
        "prompt",
        "cover",
        "open_after_prompts",
        "unhold",
        "set_modal",
    ];
    let mut fns: Vec<(usize, &str)> = Vec::new();
    for (i, line) in code.lines().enumerate() {
        if let Some(at) = line.find("fn ") {
            let rest = &line[at + 3..];
            let name = rest.split(['(', '<']).next().unwrap_or("").trim();
            if !name.is_empty() && name.chars().all(|c| c.is_alphanumeric() || c == '_') {
                fns.push((i, name));
            }
        }
        let fills = [
            "self.modal.replace(",
            "self.modal.insert(",
            "self.modal.get_or_insert",
        ]
        .iter()
        .any(|p| line.contains(p))
            || line
                .split("self.modal = ")
                .nth(1)
                .is_some_and(|r| !r.starts_with("None"));
        if fills {
            let inside = fns.last().map(|f| f.1).unwrap_or("");
            assert!(
                allowed.contains(&inside),
                "app.rs:{}: `{}` fills the dialog slot in fn {inside}; open dialogs with \
                 open(), open_after_prompts() or prompt(), which keep an open prompt",
                i + 1,
                line.trim()
            );
        }
    }
    assert!(
        fns.iter().any(|f| f.1 == "cover"),
        "the scan sees the functions"
    );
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

// Bounded property: random interleavings of prompts arriving, dialogs
// opened by a person or by a background load, dialogs closed from outside
// a key, Esc and answers. No prompt is ever refused or dismissed without
// the person's answer, and once the person works through what is open,
// each prompt got exactly the answer given it.
#[test]
fn random_dialogs_and_prompts_never_drop_a_prompt() {
    for seed in 1..=200u64 {
        let mut r = Rng(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
        let mut a = App::new();
        let mut asked: Vec<(usize, Asked)> = Vec::new();
        let mut n = 0usize;
        let dialog = |r: &mut Rng| match r.below(4) {
            0 => Modal::Help(0),
            1 => picker(Pick::Theme, "Themes"),
            2 => Modal::Swap(super::super::swap::SwapView::new("omlx", "qwen")),
            _ => Modal::Mcp(super::super::mcp_view::McpView::new(vec![])),
        };
        for _ in 0..40 {
            match r.below(7) {
                0 => {
                    let (tx, rx) = oneshot::channel();
                    a.on_event(Ev::Permission(fetch(&format!("https://x/{n}")), tx));
                    asked.push((n, Asked::Perm(rx)));
                    n += 1;
                }
                1 => {
                    let (tx, rx) = oneshot::channel();
                    a.on_event(Ev::Question(question(&format!("q{n}")), tx));
                    asked.push((n, Asked::Question(rx)));
                    n += 1;
                }
                2 => a.open(dialog(&mut r)),
                3 => a.open_after_prompts(dialog(&mut r)),
                4 => a.close_dialog(),
                5 if !a.prompting() => {
                    a.on_key(key(KeyCode::Esc));
                }
                _ => {}
            }
            // Nothing was answered: every asker still waits.
            for (i, q) in asked.iter_mut() {
                use oneshot::error::TryRecvError::Empty;
                let waiting = match q {
                    Asked::Perm(rx) => matches!(rx.try_recv(), Err(Empty)),
                    Asked::Question(rx) => matches!(rx.try_recv(), Err(Empty)),
                };
                assert!(waiting, "seed {seed}: prompt {i} closed unanswered");
            }
        }
        // The person works through it: Esc on dialogs, yes to prompts.
        for _ in 0..(4 * n + 200) {
            match a.modal() {
                None if a.held.is_empty() => break,
                None => a.unhold(),
                Some(Modal::Permission { .. }) => {
                    a.on_key(key(KeyCode::Char('y')));
                }
                Some(Modal::Question { .. }) => {
                    a.on_key(key(KeyCode::Char('1')));
                }
                Some(_) => {
                    a.on_key(key(KeyCode::Esc));
                }
            }
        }
        assert!(a.modal().is_none() && a.held.is_empty(), "seed {seed}");
        for (i, q) in asked {
            match q {
                Asked::Perm(mut rx) => {
                    assert_eq!(rx.try_recv().ok(), Some(Reply::Once), "seed {seed}: {i}")
                }
                Asked::Question(mut rx) => {
                    assert_eq!(rx.try_recv().ok(), Some(yes()), "seed {seed}: {i}")
                }
            }
        }
    }
}
