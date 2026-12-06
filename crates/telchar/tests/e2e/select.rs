//! Selecting transcript text with the mouse on (D95): a drag copies when
//! it's let go, a double-click a word, a triple-click a line. Copies go to
//! the world's `clipboard.txt` (`TELCHAR_COPY_FILE`), never the real one.

use crate::harness::Env;
use crate::model::{Model, Reply, Script, M};
use crate::tui::Ui;
use serde_json::json;
use std::time::{Duration, Instant};

/// Where `text` is on the screen: its column and row (0-based), once the
/// screen has settled. A row found while it still changes (the turn's
/// end puts the title in the header and a footer under the reply) can
/// hold other text by the time the mouse events arrive (issue #178).
async fn find(ui: &mut Ui, text: &str) -> (u16, u16) {
    ui.wait_still(Duration::from_millis(300)).await;
    let screen = ui.term.screen();
    let (rows, _) = screen.size();
    for r in 0..rows {
        let line = screen.contents_between(r, 0, r, 200);
        if let Some(i) = line.find(text) {
            return (line[..i].chars().count() as u16, r);
        }
    }
    panic!("{text:?} not on screen:\n{}", screen.contents());
}

/// The SGR mouse sequence for a left-button event at a 0-based cell.
fn mouse(kind: &str, col: u16, row: u16) -> Vec<u8> {
    let (code, end) = match kind {
        "down" => (0, 'M'),
        "drag" => (32, 'M'),
        _ => (0, 'm'),
    };
    format!("\x1b[<{code};{};{}{end}", col + 1, row + 1).into_bytes()
}

async fn copied(e: &Env, want: &str) {
    let path = e.root.join("clipboard.txt");
    let start = Instant::now();
    loop {
        let got = std::fs::read_to_string(&path).unwrap_or_default();
        if got == want {
            return;
        }
        assert!(
            start.elapsed() < Duration::from_secs(20),
            "copied {got:?}, wanted {want:?}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

async fn started(e: &Env) -> Option<Ui> {
    let m = Model::start(Script::new().titled("T").always(
        "answer",
        M::tools().and(M::prompt("say it")),
        Reply::text("Alpha beta gamma\n\nDelta epsilon"),
    ))
    .await;
    e.config(&m.url, json!({}));
    std::mem::forget(m);
    let mut ui = Ui::start(e, "--prompt 'say it'")?;
    ui.wait_for("Delta epsilon").await;
    ui.wait_idle().await;
    Some(ui)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_drag_selects_and_copies_when_let_go() {
    let e = Env::new();
    let Some(mut ui) = started(&e).await else {
        return;
    };
    let (c, r) = find(&mut ui, "Alpha beta gamma").await;
    ui.send(&mouse("down", c, r)).await;
    ui.send(&mouse("drag", c + 5, r)).await;
    ui.send(&mouse("drag", c + 9, r)).await;
    ui.send(&mouse("up", c + 9, r)).await;
    copied(&e, "Alpha beta").await;
    ui.wait_for("Copied 10 characters").await;
    // Across rows: from "beta" to the end of "Delta".
    let (c, r) = find(&mut ui, "Alpha beta gamma").await;
    let (d, dr) = find(&mut ui, "Delta epsilon").await;
    ui.send(&mouse("down", c + 6, r)).await;
    ui.send(&mouse("drag", d + 4, dr)).await;
    ui.send(&mouse("up", d + 4, dr)).await;
    copied(&e, "beta gamma\n\nDelta").await;
    ui.quit_reading().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn double_click_copies_a_word_and_triple_click_a_line() {
    let e = Env::new();
    let Some(mut ui) = started(&e).await else {
        return;
    };
    let (c, r) = find(&mut ui, "beta").await;
    for _ in 0..2 {
        ui.send(&mouse("down", c + 1, r)).await;
        ui.send(&mouse("up", c + 1, r)).await;
    }
    copied(&e, "beta").await;
    let (d, dr) = find(&mut ui, "Delta epsilon").await;
    for _ in 0..3 {
        ui.send(&mouse("down", d + 2, dr)).await;
        ui.send(&mouse("up", d + 2, dr)).await;
    }
    copied(&e, "Delta epsilon").await;
    ui.quit_reading().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_plain_click_copies_nothing() {
    let e = Env::new();
    let Some(mut ui) = started(&e).await else {
        return;
    };
    let (c, r) = find(&mut ui, "Alpha").await;
    ui.send(&mouse("down", c, r)).await;
    ui.send(&mouse("up", c, r)).await;
    // Something to wait on, then nothing was copied.
    ui.send(b"/help\r").await;
    ui.wait_for("rebind them").await;
    assert!(!e.root.join("clipboard.txt").exists());
    ui.send(b"\x1b").await;
    ui.wait_gone("rebind them").await;
    ui.quit_reading().await;
}
