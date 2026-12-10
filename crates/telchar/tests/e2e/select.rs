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

/// The text of every OSC 52 copy written in `raw`, decoded.
fn osc52(raw: &str) -> Vec<String> {
    use base64::Engine;
    let mut out = Vec::new();
    let mut rest = raw;
    while let Some(i) = rest.find("\x1b]52;c;") {
        rest = &rest[i + 7..];
        let end = rest.find('\x07').unwrap_or(rest.len());
        let b = base64::engine::general_purpose::STANDARD
            .decode(&rest[..end])
            .unwrap_or_default();
        out.push(String::from_utf8_lossy(&b).into_owned());
        rest = &rest[end..];
    }
    out
}

/// Wait until the copy file holds text that `ok` accepts.
async fn copied_where(e: &Env, ok: impl Fn(&str) -> bool) -> String {
    let path = e.root.join("clipboard.txt");
    let start = Instant::now();
    loop {
        let got = std::fs::read_to_string(&path).unwrap_or_default();
        if ok(&got) {
            return got;
        }
        assert!(start.elapsed() < Duration::from_secs(20), "copied {got:?}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// This build's version as the notice shows it (`1.0.0 (abc…)`).
fn version() -> String {
    let out = std::process::Command::new(crate::harness::BIN)
        .arg("--version")
        .env("TELCHAR_NO_SPLIT_CHECK", "1")
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout)
        .trim()
        .trim_start_matches("telchar ")
        .to_string()
}

/// A new session (no prompt) whose PATH also holds another `telchar`, so
/// the "installed twice" notice shows under the welcome line. The model
/// answers "say it".
async fn twice(e: &Env) -> Option<(Ui, String)> {
    let m = Model::start(Script::new().titled("T").always(
        "answer",
        M::tools().and(M::prompt("say it")),
        Reply::text("Alpha beta gamma"),
    ))
    .await;
    e.config(&m.url, json!({}));
    std::mem::forget(m);
    let other = e.root.join("otherbin");
    std::fs::create_dir_all(&other).unwrap();
    let fake = other.join("telchar");
    telchar_test_support::write_executable(&fake, "#!/bin/sh\necho 'telchar 0.0.1'\n");
    let mine = std::path::Path::new(crate::harness::BIN).parent().unwrap();
    let path = format!("{}:{}:/usr/bin:/bin", mine.display(), other.display());
    let mut ui = Ui::start_env(e, "", &[("PATH", &path)], &["TELCHAR_NO_SPLIT_CHECK"])?;
    // Where the notice wraps depends on the paths in it (the checkout,
    // the target folder, TMPDIR), so nothing waits on text past its start.
    ui.wait_for("Telchar is installed twice").await;
    let me = std::path::Path::new(crate::harness::BIN)
        .canonicalize()
        .unwrap();
    // The other copy is in a folder no installer owns, so the notice says
    // how to upgrade or remove it by hand (#261), quoting it as a shell
    // word when it needs quoting.
    let other = fake.canonicalize().unwrap().display().to_string();
    let word = if other
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || "/._-+~:@,".contains(c))
    {
        other.clone()
    } else {
        format!("'{}'", other.replace('\'', "'\\''"))
    };
    let notice = format!(
        "Telchar is installed twice: this is {} ({}), and PATH also has {other} (0.0.1; install.sh or by hand: `{word} upgrade`, or `rm {word}`). `telchar` runs this one; remove the one you don't use.",
        me.display(),
        version(),
    );
    Some((ui, notice))
}

/// The last cell of the notice that starts at `start`, however it
/// wrapped: the last character of the last row before a blank one.
async fn notice_end(ui: &mut Ui, start: (u16, u16)) -> (u16, u16) {
    ui.wait_still(Duration::from_millis(300)).await;
    let screen = ui.term.screen();
    let (rows, _) = screen.size();
    let row_text = |r: u16| screen.contents_between(r, 0, r, 200);
    let mut last = start.1;
    while last + 1 < rows && !row_text(last + 1).trim().is_empty() {
        last += 1;
    }
    let text = row_text(last);
    let end = text.trim_end().chars().count() as u16;
    assert!(end > 0, "{}", screen.contents());
    (end - 1, last)
}

/// The last cell of `text` on screen: its column and row.
async fn find_end(ui: &mut Ui, text: &str) -> (u16, u16) {
    let (c, r) = find(ui, text).await;
    (c + text.chars().count() as u16 - 1, r)
}

/// A drag from one cell to another, let go there.
async fn drag(ui: &mut Ui, from: (u16, u16), to: (u16, u16)) {
    ui.send(&mouse("down", from.0, from.1)).await;
    ui.send(&mouse("drag", from.0 + 1, from.1)).await;
    ui.send(&mouse("drag", to.0, to.1)).await;
    ui.send(&mouse("up", to.0, to.1)).await;
}

// The maintainer, 2026-12-09: dragging over the "installed twice" notice
// copied nothing. It copies the notice's exact text, its soft wraps
// joined, through OSC 52 too.
#[tokio::test(flavor = "multi_thread")]
async fn a_drag_over_the_installed_twice_notice_copies_its_text() {
    let e = Env::new();
    let Some((mut ui, notice)) = twice(&e).await else {
        return;
    };
    let start = find(&mut ui, "Telchar is installed twice").await;
    let end = notice_end(&mut ui, start).await;
    // The notice is longer than the 100-column screen whatever its paths
    // (its words alone are), so it always wraps here.
    assert!(notice.chars().count() > 100);
    assert!(end.1 > start.1, "the notice wraps");
    let from = ui.screen.len();
    drag(&mut ui, start, end).await;
    copied(&e, &notice).await;
    ui.wait_for("Copied").await;
    assert_eq!(osc52(&ui.screen[from..]), vec![notice.clone()]);
    ui.quit_reading().await;
}

// A drag that reaches Telchar without its press (the terminal kept the
// click that focused its window) still selects, from where it starts.
#[tokio::test(flavor = "multi_thread")]
async fn a_drag_without_its_press_still_selects() {
    let e = Env::new();
    let Some((mut ui, _)) = twice(&e).await else {
        return;
    };
    let (c, r) = find(&mut ui, "Telchar is installed twice").await;
    ui.send(&mouse("drag", c, r)).await;
    ui.send(&mouse("drag", c + 6, r)).await;
    ui.send(&mouse("up", c + 6, r)).await;
    copied(&e, "Telchar").await;
    ui.quit_reading().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_drag_over_the_welcome_line_copies_it() {
    let e = Env::new();
    let Some((mut ui, _)) = twice(&e).await else {
        return;
    };
    let welcome = format!("Telchar {} · /help for commands", env!("CARGO_PKG_VERSION"));
    let start = find(&mut ui, &welcome).await;
    let end = find_end(&mut ui, &welcome).await;
    drag(&mut ui, start, end).await;
    copied(&e, &welcome).await;
    ui.wait_for("Copied").await;
    ui.quit_reading().await;
}

// One selection from the notice down into the conversation below it.
#[tokio::test(flavor = "multi_thread")]
async fn a_drag_spans_the_notice_and_the_transcript() {
    let e = Env::new();
    let Some((mut ui, notice)) = twice(&e).await else {
        return;
    };
    ui.send(b"say it\r").await;
    ui.wait_for("Alpha beta gamma").await;
    ui.wait_idle().await;
    let start = find(&mut ui, "Telchar is installed twice").await;
    let end = find_end(&mut ui, "Alpha beta").await;
    drag(&mut ui, start, end).await;
    let got = copied_where(&e, |t| t.ends_with("Alpha beta")).await;
    assert!(got.starts_with(&format!("{notice}\n")), "{got:?}");
    assert!(got.contains("say it"), "{got:?}");
    ui.quit_reading().await;
}

// The header is text too: a drag over it copies what it shows.
#[tokio::test(flavor = "multi_thread")]
async fn a_drag_over_the_header_copies_it() {
    let e = Env::new();
    let Some((mut ui, _)) = twice(&e).await else {
        return;
    };
    let start = find(&mut ui, "new session").await;
    let end = find_end(&mut ui, "new session").await;
    drag(&mut ui, start, end).await;
    copied(&e, "new session").await;
    ui.wait_for("Copied 11 characters").await;
    ui.quit_reading().await;
}
