//! The wheel on a drawn screen (docs/design/mouse.md, "The wheel"): each
//! notch scrolls three rows of what is under the pointer, and never
//! answers or picks anything.

use super::app::{App, Modal, Pick, PickItem, Picker};
use super::view;
use ratatui::backend::TestBackend;
use ratatui::Terminal;

const W: u16 = 100;
const H: u16 = 30;

fn draw(a: &App) {
    let mut t = Terminal::new(TestBackend::new(W, H)).unwrap();
    t.draw(|f| view::draw(f, a)).unwrap();
}

/// A session of `n` notices, drawn.
fn long(n: usize) -> App {
    let mut a = App::new();
    for i in 0..n {
        a.notice(format!("line {i}"));
    }
    draw(&a);
    a
}

/// A notch, then the frame after it (which records where things are).
fn notch(a: &mut App, col: u16, row: u16, up: bool) -> Option<super::app::Action> {
    let out = a.wheel(col, row, up);
    draw(a);
    out
}

fn transcript_cell(a: &App) -> (u16, u16) {
    let r = a.areas.get().transcript.unwrap();
    (r.x + 5, r.y + 2)
}

fn prompt_cell(a: &App) -> (u16, u16) {
    let r = a.areas.get().prompt.unwrap();
    (r.x + 5, r.y + 1)
}

#[test]
fn a_notch_scrolls_the_transcript_three_rows() {
    let mut a = long(200);
    let (c, r) = transcript_cell(&a);
    notch(&mut a, c, r, true);
    assert_eq!(a.scroll, 3);
    notch(&mut a, c, r, true);
    assert_eq!(a.scroll, 6);
    notch(&mut a, c, r, false);
    assert_eq!(a.scroll, 3);
    for _ in 0..5 {
        notch(&mut a, c, r, false);
    }
    assert_eq!(a.scroll, 0, "down stops at the bottom (following)");
}

#[test]
fn the_wheel_stops_at_the_top_of_the_transcript() {
    // 40 rows of notices in a transcript about 24 rows tall.
    let mut a = long(40);
    let (c, r) = transcript_cell(&a);
    for _ in 0..100 {
        notch(&mut a, c, r, true);
    }
    // The whole transcript was laid out, so its top is known exactly.
    let top = a.areas.get().transcript_max;
    assert!(top > 3 && top < 100, "{top}");
    assert!((top..=top + 3).contains(&a.scroll), "{} {top}", a.scroll);
    // One notch down moves the view at once: nothing piled up past the top.
    notch(&mut a, c, r, false);
    assert_eq!(a.scroll, top - 3);
}

#[test]
fn the_header_status_line_and_off_screen_scroll_nothing() {
    let mut a = long(200);
    for (c, r) in [(5, 0), (5, H - 1), (W + 5, 5), (u16::MAX, u16::MAX)] {
        assert_eq!(notch(&mut a, c, r, true), None);
        assert_eq!(a.scroll, 0, "at {c},{r}");
    }
}

#[test]
fn a_short_prompt_passes_the_wheel_to_the_transcript() {
    let mut a = long(200);
    a.input.set("short".to_string());
    draw(&a);
    let (c, r) = prompt_cell(&a);
    notch(&mut a, c, r, true);
    assert_eq!(a.scroll, 3);
    assert_eq!(a.input.text(), "short");
}

#[test]
fn a_long_prompt_scrolls_itself_and_never_reaches_the_history() {
    let mut a = long(200);
    a.history.push("an older prompt".into());
    let text: String = (0..20).map(|i| format!("row {i}\n")).collect();
    a.input.set(text.clone());
    draw(&a);
    let at_end = a.input.cursor();
    let (c, r) = prompt_cell(&a);
    notch(&mut a, c, r, true);
    assert_eq!(a.scroll, 0, "the transcript stays");
    assert!(a.input.cursor() < at_end);
    for _ in 0..30 {
        notch(&mut a, c, r, true);
    }
    assert_eq!(a.input.text(), text, "the history is never stepped into");
    assert_eq!(a.input.cursor(), 0);
    for _ in 0..30 {
        notch(&mut a, c, r, false);
    }
    assert_eq!(a.input.text(), text);
}

fn permission(
    title: &str,
) -> (
    Modal,
    tokio::sync::oneshot::Receiver<telchar_core::permission::Reply>,
) {
    let (tx, rx) = tokio::sync::oneshot::channel();
    let m = Modal::Permission {
        req: telchar_core::permission::Request {
            action: "shell".into(),
            resources: vec!["x".into()],
            save: vec!["x *".into()],
            title: title.into(),
            access: None,
        },
        reply: Some(tx),
        cursor: crate::tui::ask::Pick::Once,
        comments: crate::tui::ask::Comments::Both,
        comment: None,
        diff: None,
        from: None,
        by: None,
        relayed: false,
        fits: std::cell::Cell::new(true),
        tag: None,
        countdown: None,
        step_limit: false,
        as_written: false,
    };
    (m, rx)
}

fn unanswered(rx: &mut tokio::sync::oneshot::Receiver<telchar_core::permission::Reply>) -> bool {
    matches!(
        rx.try_recv(),
        Err(tokio::sync::oneshot::error::TryRecvError::Empty)
    )
}

/// D112: an ask is inline, so the wheel anywhere scrolls what is under
/// it (the transcript, the ask's body with it) and never answers.
#[test]
fn the_wheel_never_answers_a_permission_ask() {
    let mut a = long(200);
    let long_title: String = (0..80).map(|i| format!("$ step {i}\n")).collect();
    let (m, mut rx) = permission(&long_title);
    a.set_modal(Some(m));
    draw(&a);
    assert_eq!(a.areas.get().dialog, None, "no box over the transcript");
    for i in 0..200u16 {
        let (c, r) = (i % W, (i * 7) % H);
        assert_eq!(notch(&mut a, c, r, i % 3 == 0), None);
    }
    assert!(
        matches!(a.modal(), Some(Modal::Permission { .. })),
        "still asking"
    );
    assert!(unanswered(&mut rx), "nothing was answered");
}

#[test]
fn the_wheel_scrolls_the_transcript_while_an_ask_waits() {
    let mut a = long(200);
    let (m, _rx) = permission("$ ls");
    a.set_modal(Some(m));
    draw(&a);
    let t = a.areas.get().transcript.unwrap();
    notch(&mut a, 5, t.y, true);
    assert_eq!(a.scroll, 3);
    assert!(matches!(a.modal(), Some(Modal::Permission { .. })));
}

/// The row of the drawn screen that holds `text`.
fn row_of(a: &App, text: &str) -> Option<u16> {
    let mut t = Terminal::new(TestBackend::new(W, H)).unwrap();
    t.draw(|f| view::draw(f, a)).unwrap();
    let buf = t.backend().buffer().clone();
    (0..H).find(|&y| {
        let row: String = (0..W).map(|x| buf[(x, y)].symbol().to_string()).collect();
        row.contains(text)
    })
}

/// D112, D22: a click on an option answers with it; a click elsewhere,
/// or on an option while the ask is held back as you type, answers
/// nothing.
#[test]
fn a_click_on_an_option_answers_with_it() {
    use super::select::Press;
    let now = std::time::Instant::now();
    for (label, want) in [
        ("1. Yes", telchar_core::permission::Reply::Once(None)),
        (
            "2. Yes, and don't ask again",
            telchar_core::permission::Reply::Always(None),
        ),
        ("3. No", telchar_core::permission::Reply::Reject(None)),
    ] {
        let mut a = long(20);
        let (m, mut rx) = permission("$ make");
        a.set_modal(Some(m));
        let y = row_of(&a, label).expect(label);
        // Outside the options: a transcript row, the prompt.
        a.select_event(Press::Down, 5, 3, now);
        a.select_event(Press::Up, 5, 3, now);
        assert!(unanswered(&mut rx), "{label}");
        a.select_event(Press::Down, 10, y, now);
        assert_eq!(rx.try_recv().unwrap(), want, "{label}");
        assert!(a.modal().is_none());
    }
}

#[test]
fn the_help_scrolls_and_stops_at_its_end() {
    let mut a = long(10);
    a.set_modal(Some(Modal::Help(0)));
    draw(&a);
    let d = a.areas.get().dialog.unwrap();
    let max = a.areas.get().dialog_max.unwrap();
    assert!(max > 3, "the help is taller than the screen: {max}");
    notch(&mut a, d.x + 2, d.y + 2, false);
    assert!(matches!(a.modal(), Some(Modal::Help(3))));
    for _ in 0..500 {
        notch(&mut a, d.x + 2, d.y + 2, false);
    }
    assert!(matches!(a.modal(), Some(Modal::Help(n)) if *n == max));
    // Back up at once: nothing piled up past the end.
    notch(&mut a, d.x + 2, d.y + 2, true);
    assert!(matches!(a.modal(), Some(Modal::Help(n)) if *n == max - 3));
}

#[test]
fn the_wheel_moves_a_pickers_selection_but_never_picks() {
    let mut a = long(10);
    let items = (0..30)
        .map(|i| PickItem {
            id: format!("m{i}"),
            label: format!("model {i}"),
            detail: String::new(),
            current: false,
        })
        .collect();
    a.set_modal(Some(Modal::Picker(Picker::new(
        Pick::Model,
        "Models",
        items,
    ))));
    draw(&a);
    let d = a.areas.get().dialog.unwrap();
    notch(&mut a, d.x + 2, d.y + 3, false);
    let Some(Modal::Picker(p)) = a.modal() else {
        panic!()
    };
    assert_eq!(p.sel, 3);
    for _ in 0..50 {
        assert_eq!(notch(&mut a, d.x + 2, d.y + 3, false), None);
    }
    let Some(Modal::Picker(p)) = a.modal() else {
        panic!("the picker closed")
    };
    assert_eq!(p.sel, 29, "stops at the last row");
    for _ in 0..50 {
        notch(&mut a, d.x + 2, d.y + 3, true);
    }
    let Some(Modal::Picker(p)) = a.modal() else {
        panic!()
    };
    assert_eq!(p.sel, 0);
}

#[test]
fn a_theme_picker_previews_what_the_wheel_moves_to() {
    let mut a = long(10);
    let items = ["one", "two", "three", "four", "five"]
        .iter()
        .map(|t| PickItem {
            id: t.to_string(),
            label: t.to_string(),
            detail: String::new(),
            current: false,
        })
        .collect();
    a.set_modal(Some(Modal::Picker(Picker::new(
        Pick::Theme,
        "Themes",
        items,
    ))));
    draw(&a);
    let d = a.areas.get().dialog.unwrap();
    assert_eq!(
        notch(&mut a, d.x + 2, d.y + 3, false),
        Some(super::app::Action::Preview(Pick::Theme, "four".into()))
    );
}

#[test]
fn the_wheel_over_the_diff_viewer_scrolls_its_patch() {
    use super::diff_source::{FileDiff, Source, Status};
    use super::diff_view::{Prefs, Response, Viewer};
    let patch: String = (0..200).map(|i| format!("+line {i}\n")).collect();
    let files = vec![FileDiff::from_patch(
        "src/a.rs",
        Status::Added,
        &format!("@@ -0,0 +1,200 @@\n{patch}"),
    )];
    let mut a = long(200);
    let mut v = Viewer::new(
        "/repo".into(),
        Some("main"),
        Source::Working,
        Prefs::default(),
    );
    v.reload(&a.diff_memory);
    let seq = v.requests.last().unwrap().seq;
    v.answer(Response::Diff {
        seq,
        lookup: None,
        base: None,
        files: Ok(Some(files)),
    });
    a.diff = Some(v);
    draw(&a);
    let d = a.areas.get().diff.expect("the viewer was drawn");
    notch(&mut a, d.x + 5, d.y + 10, false);
    assert_eq!(a.diff.as_ref().unwrap().scroll, 3);
    notch(&mut a, d.x + 5, d.y + 10, true);
    assert_eq!(a.diff.as_ref().unwrap().scroll, 0);
    // Docked: the session beside it scrolls on its own.
    if let Some(t) = a.areas.get().transcript {
        notch(&mut a, t.x + 2, t.y + 2, true);
        assert_eq!(a.scroll, 3);
        assert_eq!(a.diff.as_ref().unwrap().scroll, 0);
    }
}
