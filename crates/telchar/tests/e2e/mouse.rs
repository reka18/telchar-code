//! The mouse in the UI, phase 1 (docs/design/mouse.md): the modes it
//! writes, on every path that hands the terminal over, read from the raw
//! output and from a `vt100` screen; and the wheel, fed as SGR sequences.

use crate::harness::Env;
use crate::model::{Model, Reply, Script, M};
use crate::tui::Ui;
use serde_json::json;
use vt100::{MouseProtocolEncoding, MouseProtocolMode};

/// Presses, drags and the wheel, SGR-encoded.
const ON: &str = "\x1b[?1000h\x1b[?1002h\x1b[?1006h";
/// Every move too.
const HOVER: &str = "\x1b[?1003h";
const OFF: &str = "\x1b[?1003l\x1b[?1006l\x1b[?1002l\x1b[?1000l";
/// The note older builds showed when a session opened with the mouse on.
const NOTE: &str = "The mouse is on: drag to select and copy";

/// Whether the last mouse modes written (from byte `from` on) turned the
/// mouse on.
fn on_now(raw: &str, from: usize) -> bool {
    let raw = &raw[from..];
    match (raw.rfind(ON), raw.rfind(OFF)) {
        (Some(on), Some(off)) => on > off,
        (Some(_), None) => true,
        _ => false,
    }
}

/// From byte `from` on, the mouse went off and then on again.
fn off_then_on(raw: &str, from: usize) -> bool {
    let raw = &raw[from..];
    raw.find(OFF).is_some_and(|i| raw[i..].contains(ON))
}

/// Any mouse mode at all, on or off.
fn any_mouse_mode(raw: &str) -> bool {
    ["1000", "1002", "1003", "1006", "1015"]
        .iter()
        .any(|m| raw.contains(&format!("\x1b[?{m}h")) || raw.contains(&format!("\x1b[?{m}l")))
}

async fn world(tui: serde_json::Value) -> (Env, Model) {
    let e = Env::new();
    let m = Model::start(Script::new()).await;
    e.config(&m.url, json!({ "tui": tui }));
    (e, m)
}

/// An `$EDITOR` that says it started (a file), waits until the test lets
/// it go (another file), then writes `text`.
fn waiting_editor(e: &Env, text: &str) -> (String, std::path::PathBuf, std::path::PathBuf) {
    let started = e.root.join("editor-started");
    let release = e.root.join("editor-release");
    let script = e.root.join("editor.sh");
    telchar_test_support::write_executable(
        &script,
        format!(
            "#!/bin/sh\ntouch '{}'\nwhile [ ! -f '{}' ]; do sleep 0.02; done\nprintf '{text}' > \"$1\"\n",
            started.display(),
            release.display()
        ),
    );
    (script.display().to_string(), started, release)
}

/// Wait (up to a deadline) for `path` to exist.
async fn exists(path: &std::path::Path) {
    let until = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while !path.exists() {
        assert!(
            std::time::Instant::now() < until,
            "{} never appeared",
            path.display()
        );
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_mouse_is_on_with_hover_at_start_and_off_at_exit() {
    let (e, _m) = world(json!({})).await;
    let Some(mut ui) = Ui::start(&e, "") else {
        return;
    };
    ui.wait_for("/help for commands").await;
    ui.wait_for_raw(&format!("{ON}{HOVER}")).await;
    let s = ui.term.screen();
    assert_eq!(s.mouse_protocol_mode(), MouseProtocolMode::AnyMotion);
    assert_eq!(s.mouse_protocol_encoding(), MouseProtocolEncoding::Sgr);
    assert!(s.bracketed_paste());
    // Never the old urxvt encoding crossterm's capture asks for.
    assert!(!ui.screen.contains("\x1b[?1015h"));
    ui.quit_reading().await;
    assert!(!on_now(&ui.screen, 0), "{:?}", ui.screen);
    let s = ui.term.screen();
    assert_eq!(s.mouse_protocol_mode(), MouseProtocolMode::None);
    assert_eq!(s.mouse_protocol_encoding(), MouseProtocolEncoding::Default);
    assert!(!s.bracketed_paste());

    // Opening a session shows no note about the mouse, the first time or
    // after: no popup on start.
    assert!(
        !crate::tui::plain(&ui.screen).contains(NOTE),
        "{:?}",
        ui.screen
    );
    let Some(mut ui) = Ui::start(&e, "") else {
        return;
    };
    ui.wait_for("/help for commands").await;
    ui.wait_for_raw(ON).await;
    ui.quit_reading().await;
    assert!(
        !crate::tui::plain(&ui.screen).contains(NOTE),
        "{:?}",
        ui.screen
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn without_hover_only_presses_and_drags_are_reported() {
    let (e, _m) = world(json!({"hover": false})).await;
    let Some(mut ui) = Ui::start(&e, "") else {
        return;
    };
    ui.wait_for("/help for commands").await;
    ui.wait_for_raw(ON).await;
    assert!(!ui.screen.contains(HOVER), "{:?}", ui.screen);
    assert_eq!(
        ui.term.screen().mouse_protocol_mode(),
        MouseProtocolMode::ButtonMotion
    );
    assert_eq!(
        ui.term.screen().mouse_protocol_encoding(),
        MouseProtocolEncoding::Sgr
    );
    ui.quit_reading().await;
    assert_eq!(
        ui.term.screen().mouse_protocol_mode(),
        MouseProtocolMode::None
    );
}

// `tui.mouse: false`: not a single mouse mode is written, on or off, on
// any path: start, `$EDITOR`, Ctrl+Z, exit. Nor the note.
#[tokio::test(flavor = "multi_thread")]
async fn with_the_mouse_off_no_mouse_mode_is_ever_written() {
    let (e, _m) = world(json!({"mouse": false})).await;
    let (editor, started, release) = waiting_editor(&e, "typed in the editor");
    let Some(mut ui) = Ui::start_with(&e, "", &[("EDITOR", &editor)]) else {
        return;
    };
    ui.wait_for("/help for commands").await;
    ui.send(b"/editor\r").await;
    exists(&started).await;
    std::fs::write(&release, "").unwrap();
    ui.wait_for("typed in the editor").await;
    let at = ui.screen.len();
    ui.send(b"\x1a").await;
    // Back from Ctrl+Z: bracketed paste is turned off and on again.
    ui.wait_until("bracketed paste off and on around Ctrl+Z", |s| {
        s[at..]
            .find("\x1b[?2004l")
            .is_some_and(|i| s[at + i..].contains("\x1b[?2004h"))
    })
    .await;
    // Clear the prompt, then quit.
    ui.send(b"\x03").await;
    ui.quit_reading().await;
    assert!(!any_mouse_mode(&ui.screen), "{:?}", ui.screen);
    assert!(!ui.screen.contains("Shift-drag"), "no note");
    assert_eq!(
        ui.term.screen().mouse_protocol_mode(),
        MouseProtocolMode::None
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn slash_mouse_and_a_bound_key_turn_it_off_and_on() {
    let (e, _m) = world(json!({"keybinds": {"tui.mouse.toggle": "f6"}})).await;
    let Some(mut ui) = Ui::start(&e, "") else {
        return;
    };
    ui.wait_for("/help for commands").await;
    ui.wait_for_raw(ON).await;
    ui.send(b"/mouse\r").await;
    ui.wait_for("Mouse off").await;
    ui.wait_until("off after /mouse", |s| !on_now(s, 0)).await;
    assert_eq!(
        ui.term.screen().mouse_protocol_mode(),
        MouseProtocolMode::None
    );
    // Paste stays on: only the mouse went.
    assert!(ui.term.screen().bracketed_paste());
    ui.send(b"/mouse on\r").await;
    ui.wait_for("Mouse on").await;
    ui.wait_until("on after /mouse on", |s| on_now(s, 0)).await;
    assert_eq!(
        ui.term.screen().mouse_protocol_mode(),
        MouseProtocolMode::AnyMotion
    );
    // F6, bound to tui.mouse.toggle.
    ui.send(b"\x1b[17~").await;
    ui.wait_until("off after the bound key", |s| !on_now(s, 0))
        .await;
    ui.send(b"\x1b[17~").await;
    ui.wait_until("on after the bound key", |s| on_now(s, 0))
        .await;
    ui.send(b"/mouse sideways\r").await;
    ui.wait_for("/mouse takes on or off").await;
    ui.quit_reading().await;
    assert!(!on_now(&ui.screen, 0));
}

#[tokio::test(flavor = "multi_thread")]
async fn the_mouse_is_off_while_the_editor_runs() {
    let (e, _m) = world(json!({})).await;
    let (editor, started, release) = waiting_editor(&e, "from the editor");
    let Some(mut ui) = Ui::start_with(&e, "", &[("EDITOR", &editor)]) else {
        return;
    };
    ui.wait_for("/help for commands").await;
    ui.wait_for_raw(ON).await;
    ui.send(b"/editor\r").await;
    exists(&started).await;
    // The editor has the terminal: the mouse and paste are off.
    ui.wait_until("off while the editor runs", |s| !on_now(s, 0))
        .await;
    assert_eq!(
        ui.term.screen().mouse_protocol_mode(),
        MouseProtocolMode::None
    );
    assert!(!ui.term.screen().bracketed_paste());
    std::fs::write(&release, "").unwrap();
    ui.wait_for("from the editor").await;
    ui.wait_until("on again after the editor", |s| on_now(s, 0))
        .await;
    assert_eq!(
        ui.term.screen().mouse_protocol_mode(),
        MouseProtocolMode::AnyMotion
    );
    ui.send(b"\x03").await;
    ui.quit_reading().await;
    assert!(!on_now(&ui.screen, 0));
}

// Ctrl+Z: the modes go off before the stop and back on at `fg`. (Under
// `script(1)` the UI's process group is orphaned, so the stop itself is
// discarded and the UI goes on at once.)
#[tokio::test(flavor = "multi_thread")]
async fn ctrl_z_turns_the_mouse_off_and_back_on() {
    let (e, _m) = world(json!({})).await;
    let Some(mut ui) = Ui::start(&e, "") else {
        return;
    };
    ui.wait_for("/help for commands").await;
    ui.wait_for_raw(ON).await;
    let at = ui.screen.len();
    ui.send(b"\x1a").await;
    ui.wait_until("off then on around Ctrl+Z", |s| off_then_on(s, at))
        .await;
    assert!(on_now(&ui.screen, 0));
    ui.quit_reading().await;
    assert!(!on_now(&ui.screen, 0));
}

// A hand-off (here `/mobile status`; pairing goes the same way): the
// mouse is off while `telchar remote …` has the terminal.
// It needs remote access built in: without it, `/mobile` hands nothing off.
#[cfg(feature = "remote")]
#[tokio::test(flavor = "multi_thread")]
async fn the_mouse_is_off_while_the_terminal_is_handed_off() {
    let (e, _m) = world(json!({})).await;
    let Some(mut ui) = Ui::start(&e, "") else {
        return;
    };
    ui.wait_for("/help for commands").await;
    ui.wait_for_raw(ON).await;
    let at = ui.screen.len();
    ui.send(b"/mobile status\r").await;
    ui.wait_until("the hand-off asks for Enter", |s| {
        s[at..].contains("Press Enter to go back to Telchar")
    })
    .await;
    assert!(!on_now(&ui.screen, 0), "{:?}", &ui.screen[at..]);
    assert_eq!(
        ui.term.screen().mouse_protocol_mode(),
        MouseProtocolMode::None
    );
    ui.send(b"\r").await;
    ui.wait_until("on again after the hand-off", |s| on_now(s, at))
        .await;
    ui.quit_reading().await;
    assert!(!on_now(&ui.screen, 0));
}

// A crash leaves no mouse reporting behind: the panic hook turns the modes
// off (debug builds panic on `TELCHAR_TEST_PANIC`).
#[tokio::test(flavor = "multi_thread")]
async fn a_panic_turns_the_mouse_off() {
    if !cfg!(debug_assertions) {
        return;
    }
    let (e, _m) = world(json!({})).await;
    let Some(mut ui) = Ui::start_with(&e, "", &[("TELCHAR_TEST_PANIC", "1")]) else {
        return;
    };
    ui.read_to_end().await;
    let status = ui.status().await;
    assert!(!status.success(), "{status:?}");
    assert!(ui.screen.contains(ON), "it was on: {:?}", ui.screen);
    assert!(!on_now(&ui.screen, 0), "{:?}", ui.screen);
    assert!(ui.screen.contains("TELCHAR_TEST_PANIC is set"));
    let s = ui.term.screen();
    assert_eq!(s.mouse_protocol_mode(), MouseProtocolMode::None);
    assert!(!s.bracketed_paste());
}

// …and with the mouse off, a crash writes no mouse mode either.
#[tokio::test(flavor = "multi_thread")]
async fn a_panic_with_the_mouse_off_writes_no_mouse_mode() {
    if !cfg!(debug_assertions) {
        return;
    }
    let (e, _m) = world(json!({"mouse": false})).await;
    let Some(mut ui) = Ui::start_with(&e, "", &[("TELCHAR_TEST_PANIC", "1")]) else {
        return;
    };
    ui.read_to_end().await;
    assert!(ui.screen.contains("TELCHAR_TEST_PANIC is set"));
    assert!(!any_mouse_mode(&ui.screen), "{:?}", ui.screen);
}

// A relaunch (the open menu chose a session in another folder): off as
// the UI closes, on again as it starts there.
#[tokio::test(flavor = "multi_thread")]
async fn a_relaunch_turns_the_mouse_off_and_on_again() {
    let e = Env::new();
    let m = Model::start(Script::new().titled("Elsewhere Chat").always(
        "hi",
        M::tools().and(M::prompt("say hi")),
        Reply::text("Hi from elsewhere."),
    ))
    .await;
    e.config(&m.url, json!({"tui": {"tabs": {"mode": "off"}}}));
    let other = e.root.join("other");
    std::fs::create_dir_all(&other).unwrap();
    e.git_in(&other, &["init", "-q", "-b", "main"]);
    let out = e.run_in(&other, &["run", "say hi"]).await;
    out.ok();
    let Some(mut ui) = Ui::start(&e, "") else {
        return;
    };
    ui.wait_for("/help for commands").await;
    ui.wait_for_raw(ON).await;
    ui.send(b"\x18o").await;
    ui.wait_for("Elsewhere Chat").await;
    let at = ui.screen.len();
    ui.send(b"\r").await;
    ui.wait_for("Hi from elsewhere.").await;
    ui.wait_until("off then on around the relaunch", |s| off_then_on(s, at))
        .await;
    assert!(on_now(&ui.screen, 0));
    ui.quit_reading().await;
    assert!(!on_now(&ui.screen, 0));
}

/// An SGR wheel notch at 1-based `(col, row)`.
fn wheel(up: bool, col: u16, row: u16) -> Vec<u8> {
    format!("\x1b[<{};{col};{row}M", if up { 64 } else { 65 }).into_bytes()
}

#[tokio::test(flavor = "multi_thread")]
async fn the_wheel_scrolls_the_transcript_three_rows_a_notch() {
    let e = Env::new();
    let long: String = (0..120).map(|i| format!("Answer line {i}.\n\n")).collect();
    let m = Model::start(Script::new().titled("Long").then(
        "long",
        M::tools().and(M::prompt("be long")),
        Reply::text(&long),
    ))
    .await;
    e.config(&m.url, json!({"tui": {"tabs": {"mode": "off"}}}));
    let Some(mut ui) = Ui::start(&e, "--prompt 'be long'") else {
        return;
    };
    ui.wait_for("Answer line 119.").await;
    ui.send(&wheel(true, 20, 10)).await;
    ui.send(&wheel(true, 20, 10)).await;
    ui.wait_for("scrolled 6").await;
    ui.send(&wheel(false, 20, 10)).await;
    ui.wait_for("scrolled 3").await;
    // Over the status line: nothing scrolls; then down to following.
    ui.send(&wheel(true, 20, 30)).await;
    ui.send(&wheel(false, 20, 10)).await;
    // Keys still work after the notches sent before them.
    ui.send(b"/thinking\r").await;
    ui.wait_for("reasoning shown").await;
    // Following again. The notice is drawn above the status line, and a
    // frame can arrive in more than one read, so the screen when the
    // notice shows may still hold the status line of the frame before:
    // wait for it to go rather than read it at once.
    ui.wait_gone("scrolled").await;
    ui.quit_reading().await;
    m.assert_done();
}

// The wheel over a permission prompt scrolls; it never answers it.
#[tokio::test(flavor = "multi_thread")]
async fn the_wheel_never_answers_a_permission_prompt() {
    let e = Env::new();
    e.write("victim.txt", "keep me\n");
    let m = Model::start(
        Script::new()
            .titled("T")
            .then(
                "delete",
                M::tools().and(M::prompt("delete the victim")),
                Reply::call(
                    "shell",
                    json!({"command": "rm victim.txt", "description": "Delete"}),
                ),
            )
            .always("after", M::tools(), Reply::text("Left it alone.")),
    )
    .await;
    e.config(
        &m.url,
        json!({
            "permissions": [{"action": "shell", "resource": "*", "effect": "ask"}],
            "tui": {"tabs": {"mode": "off"}}
        }),
    );
    let Some(mut ui) = Ui::start(&e, "--prompt 'delete the victim'") else {
        return;
    };
    ui.wait_for("Do you want to proceed?").await;
    for i in 0..60u16 {
        ui.send(&wheel(i % 2 == 0, 1 + (i * 7) % 100, 1 + (i * 3) % 30))
            .await;
    }
    // Sent after the notches, so handled after them: Tab opens the ask's
    // comment, and what is typed lands there, only if it is still asking.
    // On No (↓ ↓), so Enter then refuses with the comment as the reason.
    ui.send(b"\x1b[B\x1b[B\twheelcheck").await;
    ui.wait_for("> wheelcheck").await;
    let shown = ui.term.screen().contents();
    assert!(shown.contains("Enter to send"), "{shown}");
    assert_eq!(e.read("victim.txt"), "keep me\n");
    ui.send(b"\r").await;
    ui.wait_for("Left it alone.").await;
    assert_eq!(e.read("victim.txt"), "keep me\n");
    ui.quit_reading().await;
}

// D112: the ask is drawn inline, under the transcript; a comment on Yes
// reaches the model beside the call's result; the record stays in the
// transcript; and a click on an option answers it.
#[tokio::test(flavor = "multi_thread")]
async fn an_inline_ask_takes_a_comment_and_a_click() {
    let e = Env::new();
    let m = Model::start(
        Script::new()
            .titled("T")
            .then(
                "first",
                M::tools().and(M::prompt("count the files")).and(M::step(0)),
                Reply::call("shell", json!({"command": "ls", "description": "List"})),
            )
            .then(
                "second",
                M::tools().and(M::step(1)),
                Reply::call("shell", json!({"command": "pwd", "description": "Where"})),
            )
            .always("after", M::tools(), Reply::text("Counted them.")),
    )
    .await;
    e.config(
        &m.url,
        json!({
            "permissions": [{"action": "shell", "resource": "*", "effect": "ask"}],
            "tui": {"tabs": {"mode": "off"}}
        }),
    );
    let Some(mut ui) = Ui::start(&e, "--prompt 'count the files'") else {
        return;
    };
    ui.wait_for("Do you want to proceed?").await;
    let shown = crate::tui::plain(&ui.screen);
    assert!(shown.contains("Shell command"), "{shown}");
    assert!(
        shown.contains("count the files"),
        "the prompt stays above: {shown}"
    );
    assert!(!shown.contains("Permission required"), "no box: {shown}");
    ui.send(b"\tlist hidden ones too").await;
    ui.wait_for("> list hidden ones too").await;
    ui.send(b"\r").await;
    ui.wait_for("Allowed once").await;
    // The second ask: a click on "No" (row found on the drawn screen).
    ui.wait_for("$ pwd").await;
    ui.wait_for("Do you want to proceed?").await;
    let row = ui
        .term
        .screen()
        .contents()
        .lines()
        .position(|l| l.trim_end().ends_with(". No"))
        .expect("the No row") as u16;
    ui.send(format!("\x1b[<0;6;{}M\x1b[<0;6;{}m", row + 1, row + 1).as_bytes())
        .await;
    ui.wait_for("Declined").await;
    // A plain No stops the turn; the second call's request carries the
    // first call's result with the comment.
    ui.wait_for("you declined a tool call").await;
    let after = m.by("second");
    let results = crate::model::results(&after[0]);
    assert!(
        results
            .iter()
            .any(|r| r.contains("The user approved this and said: list hidden ones too")),
        "{results:?}"
    );
    ui.quit().await;
}
