//! The interactive UI in a pseudo-terminal, through `script(1)` (no pty
//! crate needed): `--prompt` sends a message as the UI opens, the scripted
//! answer is drawn, the turn is stored, and Ctrl+D on the empty prompt quits.
//! Skipped where `script` is missing; the UI's own tests cover its parts.

use crate::harness::{user_texts, Env, BIN};
use crate::model::{Model, Reply, Script, M};
use serde_json::json;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

#[tokio::test(flavor = "multi_thread")]
async fn the_ui_answers_a_prompt_and_quits() {
    if !std::path::Path::new("/usr/bin/script").exists() {
        eprintln!("skipped: script(1) is not installed");
        return;
    }
    let e = Env::new();
    let m = Model::start(Script::new().titled("Greeting").then(
        "hello",
        M::tools().and(M::prompt("say hello")),
        Reply::text("Hello from the scripted model."),
    ))
    .await;
    e.config(&m.url, json!({}));
    let inner = format!("stty rows 30 cols 100; exec '{BIN}' --prompt 'say hello'");
    let args: Vec<&str> = if cfg!(target_os = "macos") {
        vec!["-q", "/dev/null", "sh", "-c", &inner]
    } else {
        vec!["-qfec", &inner, "/dev/null"]
    };
    let mut cmd = tokio::process::Command::new("/usr/bin/script");
    cmd.args(&args)
        .current_dir(&e.project)
        .env_clear()
        .envs(e.vars())
        .env("TERM", "xterm-256color")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    let mut child = cmd.spawn().unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = child.stdout.take().unwrap();
    let mut screen = String::new();
    let mut buf = [0u8; 8192];
    let seen = tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            let n = stdout.read(&mut buf).await.unwrap();
            if n == 0 {
                return false;
            }
            screen.push_str(&String::from_utf8_lossy(&buf[..n]));
            // Settled: the answer is drawn and the turn's usage is shown.
            let text = plain(&screen);
            if text.contains("Hello from the scripted model.") && text.contains("110 tokens") {
                return true;
            }
        }
    })
    .await;
    assert_eq!(
        seen,
        Ok(true),
        "the answer was not drawn:\n{}",
        plain(&screen)
    );
    assert!(plain(&screen).contains("› say hello"));
    // Quit with Ctrl+D on the empty prompt, pressed twice (D109).
    stdin.write_all(b"\x04\x04").await.unwrap();
    stdin.flush().await.unwrap();
    let status = tokio::time::timeout(Duration::from_secs(20), child.wait())
        .await
        .expect("the UI did not quit")
        .unwrap();
    assert!(status.success(), "{status:?}");
    let list = e.store().list(None, false).unwrap();
    assert_eq!(list.len(), 1, "the session was saved");
    assert_eq!(user_texts(&e.history(&list[0].id)), ["say hello"]);
    m.assert_done();
}

/// The screen's text: escape sequences become spaces, runs of spaces one.
pub(crate) fn plain(raw: &str) -> String {
    let mut out = String::new();
    let mut chars = raw.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            if chars.peek() == Some(&'[') {
                chars.next();
                for d in chars.by_ref() {
                    if d.is_ascii_alphabetic() || d == '~' {
                        break;
                    }
                }
            } else {
                chars.next();
            }
            out.push(' ');
        } else {
            out.push(c);
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// How long what a test found on the screen stays put before it clicks
/// there: longer than the gaps between the redraws of one change (the
/// turn's end, the title) on a busy CI runner.
pub(crate) const SETTLE: Duration = Duration::from_millis(500);

/// The UI running in a pseudo-terminal, read and typed into.
pub(crate) struct Ui {
    child: tokio::process::Child,
    stdin: tokio::process::ChildStdin,
    stdout: tokio::process::ChildStdout,
    /// Everything read so far.
    pub(crate) screen: String,
    /// Where the chunk that held the last `wait_for` match starts, so the
    /// next wait also sees text that arrived in that same chunk.
    since: usize,
    /// The terminal as drawn: diff-based redraws split text in the byte
    /// stream, so waits also look at the screen itself.
    pub(crate) term: vt100::Parser,
    /// The steps taken and how long each took, kept by [`Self::traced`].
    trace: Option<Trace>,
}

/// What a traced [`Ui`] did, printed when its test fails.
struct Trace {
    started: std::time::Instant,
    steps: Vec<String>,
}

impl Drop for Ui {
    /// A traced UI whose test failed prints its steps (when each began,
    /// how long it took) and everything it wrote, so a failure on a busy
    /// runner explains itself in the log.
    fn drop(&mut self) {
        if std::thread::panicking() {
            if let Some(t) = &self.trace {
                eprintln!("{}", self.history(t));
            }
        }
    }
}

impl Ui {
    /// Keep a log of the steps taken (waits, keys sent, the end), printed
    /// with the whole screen history if the test fails.
    pub(crate) fn traced(mut self) -> Ui {
        self.trace = Some(Trace {
            started: std::time::Instant::now(),
            steps: Vec::new(),
        });
        self
    }

    /// Record `what`, begun at `began`.
    fn step(&mut self, began: std::time::Instant, what: String) {
        if let Some(t) = &mut self.trace {
            let at = began.duration_since(t.started).as_secs_f64();
            let took = began.elapsed().as_secs_f64();
            t.steps.push(format!("  +{at:7.2}s  ({took:6.2}s)  {what}"));
        }
    }

    fn history(&self, t: &Trace) -> String {
        format!(
            "--- steps (start since the UI started, time taken), {:.2}s in all:\n{}\n\
             --- everything the UI wrote, escapes as spaces:\n{}\n\
             --- the terminal as drawn last:\n{}",
            t.started.elapsed().as_secs_f64(),
            t.steps.join("\n"),
            plain(&self.screen),
            self.term.screen().contents()
        )
    }

    /// The UI with `args`, or `None` where `script(1)` is missing.
    pub(crate) fn start(e: &Env, args: &str) -> Option<Ui> {
        Self::start_with(e, args, &[])
    }

    /// [`start`](Self::start) with more environment variables.
    pub(crate) fn start_with(e: &Env, args: &str, vars: &[(&str, &str)]) -> Option<Ui> {
        Self::start_env(e, args, vars, &[])
    }

    /// [`start_with`](Self::start_with), with some of the world's own
    /// variables (`unset`) left out.
    pub(crate) fn start_env(
        e: &Env,
        args: &str,
        vars: &[(&str, &str)],
        unset: &[&str],
    ) -> Option<Ui> {
        if !std::path::Path::new("/usr/bin/script").exists() {
            eprintln!("skipped: script(1) is not installed");
            return None;
        }
        let inner = format!("stty rows 30 cols 100; exec '{BIN}' {args}");
        let script_args: Vec<&str> = if cfg!(target_os = "macos") {
            vec!["-q", "/dev/null", "sh", "-c", &inner]
        } else {
            vec!["-qfec", &inner, "/dev/null"]
        };
        let mut cmd = tokio::process::Command::new("/usr/bin/script");
        cmd.args(&script_args)
            .current_dir(&e.project)
            .env_clear()
            .envs(
                e.vars()
                    .into_iter()
                    .filter(|(k, _)| !unset.contains(&k.as_str())),
            )
            .env("TERM", "xterm-256color")
            .envs(vars.iter().copied())
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true);
        let mut child = cmd.spawn().unwrap();
        Some(Ui {
            stdin: child.stdin.take().unwrap(),
            stdout: child.stdout.take().unwrap(),
            child,
            screen: String::new(),
            since: 0,
            term: vt100::Parser::new(30, 100, 0),
            trace: None,
        })
    }

    /// Read output until `text` is drawn (after what was read before).
    ///
    /// It also matches older text still on the terminal as drawn (an
    /// earlier prompt with the same words, not yet scrolled away), so it
    /// can return before the expected step has drawn anything: wait for
    /// text only that step draws, such as its last row with its prompt
    /// (#363). A traced UI's log says where each wait matched.
    pub(crate) async fn wait_for(&mut self, text: &str) {
        let began = std::time::Instant::now();
        let mut buf = [0u8; 8192];
        // Text read before this wait but after the previous match's chunk
        // began counts too: two expected texts often arrive in one read.
        let before = self.since;
        let mut fresh = self.screen.split_off(before);
        // Where the chunk read last starts in `fresh`: the next wait looks
        // again from there.
        let mut last = 0;
        let stdout = &mut self.stdout;
        let term = &mut self.term;
        let on_screen = |term: &vt100::Parser| {
            let shown = term.screen().contents();
            shown
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                .contains(text)
        };
        // Where it was found: in what was written since the last match,
        // or only on the terminal as drawn (which still shows older text,
        // such as an earlier prompt with the same words).
        let seen = tokio::time::timeout(Duration::from_secs(30), async {
            loop {
                if plain(&fresh).contains(text) {
                    return Some("in the new output");
                }
                if on_screen(term) {
                    return Some("on the terminal as drawn");
                }
                let n = stdout.read(&mut buf).await.unwrap();
                if n == 0 {
                    return None;
                }
                term.process(&buf[..n]);
                last = fresh.len();
                fresh.push_str(&String::from_utf8_lossy(&buf[..n]));
            }
        })
        .await;
        self.since = before + last;
        self.screen.push_str(&fresh);
        let how = match seen {
            Ok(Some(how)) => format!("found {how}"),
            Ok(None) => "NOT FOUND: the output ended".into(),
            Err(_) => "NOT FOUND: gave up after 30 seconds".into(),
        };
        self.step(began, format!("wait for {text:?}: {how}"));
        assert!(
            matches!(seen, Ok(Some(_))),
            "{text:?} was not drawn:\n{}",
            plain(&fresh)
        );
    }

    /// Wait until `raw` (escape sequences included, e.g. a window-title
    /// OSC) appears anywhere the UI has written. Unlike `wait_for`, it
    /// searches the whole accumulated output, because an escape sequence
    /// like the window title is interleaved with other writes and may have
    /// arrived before the previous match's marker.
    pub(crate) async fn wait_for_raw(&mut self, raw: &str) {
        let mut buf = [0u8; 8192];
        let stdout = &mut self.stdout;
        let term = &mut self.term;
        let screen = &mut self.screen;
        let seen = tokio::time::timeout(Duration::from_secs(30), async {
            loop {
                if screen.contains(raw) {
                    return true;
                }
                let n = stdout.read(&mut buf).await.unwrap();
                if n == 0 {
                    return false;
                }
                term.process(&buf[..n]);
                screen.push_str(&String::from_utf8_lossy(&buf[..n]));
            }
        })
        .await;
        assert_eq!(seen, Ok(true), "{raw:?} was not written:\n{screen:?}");
    }

    /// Read until `done` holds for everything written so far (escape
    /// sequences included), or fail saying `what` never happened.
    /// Wait until `text` is on the screen as drawn now (not just somewhere
    /// in what was written before, as [`Self::wait_for`] can match).
    pub(crate) async fn wait_on_screen(&mut self, text: &str) {
        let mut buf = [0u8; 8192];
        let (stdout, term, screen) = (&mut self.stdout, &mut self.term, &mut self.screen);
        let seen = tokio::time::timeout(Duration::from_secs(30), async {
            loop {
                if term.screen().contents().contains(text) {
                    return true;
                }
                let n = stdout.read(&mut buf).await.unwrap_or(0);
                if n == 0 {
                    return term.screen().contents().contains(text);
                }
                term.process(&buf[..n]);
                screen.push_str(&String::from_utf8_lossy(&buf[..n]));
            }
        })
        .await;
        assert_eq!(
            seen,
            Ok(true),
            "{text:?} is not on the screen:\n{}",
            term.screen().contents()
        );
    }

    pub(crate) async fn wait_until(&mut self, what: &str, done: impl Fn(&str) -> bool) {
        let mut buf = [0u8; 8192];
        let (stdout, term, screen) = (&mut self.stdout, &mut self.term, &mut self.screen);
        let seen = tokio::time::timeout(Duration::from_secs(30), async {
            loop {
                if done(screen) {
                    return true;
                }
                let n = stdout.read(&mut buf).await.unwrap();
                if n == 0 {
                    return done(screen);
                }
                term.process(&buf[..n]);
                screen.push_str(&String::from_utf8_lossy(&buf[..n]));
            }
        })
        .await;
        assert_eq!(seen, Ok(true), "{what}:\n{screen:?}");
    }

    /// Read until `text` is no longer on the screen as drawn (a picker
    /// closed), so keys sent next can't arrive with the ones before.
    /// Wait until no turn is running: the input's "… to interrupt" hint
    /// is gone. A reply on screen isn't the end of its turn, and a prompt
    /// typed before the end is refused ("A turn is still running"), so a
    /// test types its next prompt after this.
    pub(crate) async fn wait_idle(&mut self) {
        self.wait_gone("to interrupt").await;
    }

    pub(crate) async fn wait_gone(&mut self, text: &str) {
        let mut buf = [0u8; 8192];
        let (stdout, term, screen) = (&mut self.stdout, &mut self.term, &mut self.screen);
        let gone = tokio::time::timeout(Duration::from_secs(30), async {
            loop {
                if !term.screen().contents().contains(text) {
                    return true;
                }
                let n = stdout.read(&mut buf).await.unwrap();
                if n == 0 {
                    return false;
                }
                term.process(&buf[..n]);
                screen.push_str(&String::from_utf8_lossy(&buf[..n]));
            }
        })
        .await;
        assert_eq!(
            gone,
            Ok(true),
            "{text:?} stayed on the screen:\n{}",
            self.term.screen().contents()
        );
    }

    /// Whether the UI is still running.
    pub(crate) fn running(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }

    /// Read until the screen as drawn has stayed the same for `quiet`, so
    /// what a test finds on it (a row to click) is still there when its
    /// keys or mouse events arrive.
    pub(crate) async fn wait_still(&mut self, quiet: Duration) {
        let mut buf = [0u8; 8192];
        let (stdout, term, screen) = (&mut self.stdout, &mut self.term, &mut self.screen);
        let still = tokio::time::timeout(Duration::from_secs(30), async {
            let mut shown = term.screen().contents();
            let mut since = tokio::time::Instant::now();
            loop {
                let left = quiet.saturating_sub(since.elapsed());
                if left.is_zero() {
                    return true;
                }
                match tokio::time::timeout(left, stdout.read(&mut buf)).await {
                    Err(_) => {}
                    Ok(Ok(0)) | Ok(Err(_)) => return false,
                    Ok(Ok(n)) => {
                        term.process(&buf[..n]);
                        screen.push_str(&String::from_utf8_lossy(&buf[..n]));
                        let now = term.screen().contents();
                        if now != shown {
                            shown = now;
                            since = tokio::time::Instant::now();
                        }
                    }
                }
            }
        })
        .await;
        assert_eq!(
            still,
            Ok(true),
            "the screen never settled:\n{}",
            self.term.screen().contents()
        );
    }

    /// Where `text` is on the screen as drawn (its column and row, 0-based,
    /// on one row), once it has stayed there for [`SETTLE`]: a test that
    /// clicks or drags there acts where the text is. A row read while the
    /// screen still changes (the turn's end puts the title in the header
    /// and a footer under the reply) can hold other text by the time the
    /// mouse events arrive (#178). The column counts cells, so a wide
    /// character before the text counts as two.
    pub(crate) async fn locate(&mut self, text: &str) -> (u16, u16) {
        let at = |screen: &vt100::Screen| {
            let (rows, cols) = screen.size();
            (0..rows).find_map(|r| {
                // The row's text, and the cell each byte of it came from.
                let (mut line, mut from) = (String::new(), Vec::new());
                for c in 0..cols {
                    let Some(cell) = screen.cell(r, c) else { break };
                    if cell.is_wide_continuation() {
                        continue;
                    }
                    let mut shown = cell.contents().to_string();
                    if shown.is_empty() {
                        shown.push(' ');
                    }
                    line.push_str(&shown);
                    from.extend(std::iter::repeat_n(c, shown.len()));
                }
                line.find(text).map(|i| (from[i], r))
            })
        };
        self.settled(&format!("{text:?} on one row"), at).await
    }

    /// The first row (0-based) of the screen as drawn whose text `want`
    /// accepts, read once the screen has settled, as [`Self::locate`].
    pub(crate) async fn locate_row(&mut self, what: &str, want: impl Fn(&str) -> bool) -> u16 {
        let at = |screen: &vt100::Screen| {
            let (rows, cols) = screen.size();
            (0..rows).find(|&r| want(&screen.contents_between(r, 0, r, cols)))
        };
        self.settled(what, at).await
    }

    /// `at` on the screen once its answer has stayed the same, through
    /// every redraw, for [`SETTLE`]: read until it has, for at most 30 s.
    /// Only the answer has to stay: a turn still running animates the
    /// input's title, so the whole screen never stays the same then.
    async fn settled<T: Clone + PartialEq>(
        &mut self,
        what: &str,
        at: impl Fn(&vt100::Screen) -> Option<T>,
    ) -> T {
        let mut buf = [0u8; 8192];
        let (stdout, term, screen) = (&mut self.stdout, &mut self.term, &mut self.screen);
        let found = tokio::time::timeout(Duration::from_secs(30), async {
            let mut now = at(term.screen());
            let mut since = tokio::time::Instant::now();
            loop {
                let left = SETTLE.saturating_sub(since.elapsed());
                if let Some(found) = now.as_ref().filter(|_| left.is_zero()) {
                    return Some(found.clone());
                }
                let wait = if now.is_some() { left } else { SETTLE };
                match tokio::time::timeout(wait, stdout.read(&mut buf)).await {
                    Err(_) => {}
                    Ok(Ok(0)) | Ok(Err(_)) => return None,
                    Ok(Ok(n)) => {
                        term.process(&buf[..n]);
                        screen.push_str(&String::from_utf8_lossy(&buf[..n]));
                        let next = at(term.screen());
                        if next != now {
                            now = next;
                            since = tokio::time::Instant::now();
                        }
                    }
                }
            }
        })
        .await;
        match found {
            Ok(Some(found)) => found,
            _ => panic!(
                "{what} is not on the screen, or never stayed put:\n{}",
                self.term.screen().contents()
            ),
        }
    }

    /// How the UI exited, after `read_to_end`.
    pub(crate) async fn status(&mut self) -> std::process::ExitStatus {
        tokio::time::timeout(Duration::from_secs(20), self.child.wait())
            .await
            .expect("the UI did not exit")
            .unwrap()
    }

    pub(crate) async fn send(&mut self, bytes: &[u8]) {
        let began = std::time::Instant::now();
        self.stdin.write_all(bytes).await.unwrap();
        self.stdin.flush().await.unwrap();
        self.step(began, format!("send {:?}", String::from_utf8_lossy(bytes)));
    }

    /// Read all the UI writes until it exits.
    pub(crate) async fn read_to_end(&mut self) {
        let began = std::time::Instant::now();
        let mut buf = [0u8; 8192];
        let (stdout, term, screen) = (&mut self.stdout, &mut self.term, &mut self.screen);
        let ended = tokio::time::timeout(Duration::from_secs(20), async {
            loop {
                match stdout.read(&mut buf).await {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        term.process(&buf[..n]);
                        screen.push_str(&String::from_utf8_lossy(&buf[..n]));
                    }
                }
            }
        })
        .await;
        let read = began.elapsed().as_secs_f64();
        let exited = tokio::time::timeout(Duration::from_secs(20), self.child.wait()).await;
        let output = match ended {
            Ok(()) => format!("the output ended after {read:.2}s"),
            Err(_) => "the output was STILL OPEN after 20 seconds".into(),
        };
        let exit = match exited {
            Ok(Ok(status)) => format!("it exited ({status})"),
            Ok(Err(e)) => format!("waiting for it failed: {e}"),
            Err(_) => "it was STILL RUNNING 20 seconds later".into(),
        };
        self.step(began, format!("read to the end: {output}; {exit}"));
    }

    /// Quit with Ctrl+D on the empty prompt, pressed twice (D109).
    pub(crate) async fn quit(mut self) {
        self.quit_reading().await;
    }

    /// Quit, reading (into `screen` and `term`) all the UI writes until it
    /// exits.
    pub(crate) async fn quit_reading(&mut self) {
        // Two presses: the first only says a second quits (D109).
        self.quit_sending(b"\x04\x04").await;
    }

    /// Send `bytes`, which make the UI quit, in one write, then read all
    /// it writes until it exits.
    pub(crate) async fn quit_sending(&mut self, bytes: &[u8]) {
        self.send(bytes).await;
        let mut buf = [0u8; 8192];
        let (stdout, term, screen) = (&mut self.stdout, &mut self.term, &mut self.screen);
        let _ = tokio::time::timeout(Duration::from_secs(20), async {
            loop {
                match stdout.read(&mut buf).await {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        term.process(&buf[..n]);
                        screen.push_str(&String::from_utf8_lossy(&buf[..n]));
                    }
                }
            }
        })
        .await;
        let status = tokio::time::timeout(Duration::from_secs(20), self.child.wait())
            .await
            .expect("the UI did not quit")
            .unwrap();
        assert!(status.success(), "{status:?}");
    }
}

// Interrupting (Ctrl+C) while the turn waits for a permission answer: the
// session reloads only once the turn has stopped and recorded the declined
// call, so the next prompt does not answer that call a second time.
#[tokio::test(flavor = "multi_thread")]
async fn interrupting_a_permission_prompt_answers_the_call_once() {
    let e = Env::new();
    e.write("victim.txt", "keep me\n");
    let m = Model::start(
        Script::new()
            .titled("T")
            .always(
                "delete",
                M::tools().and(M::prompt("delete the victim")),
                Reply::call(
                    "shell",
                    json!({"command": "rm victim.txt", "description": "Delete"}),
                ),
            )
            .always(
                "next",
                M::tools().and(M::prompt("carry on")),
                Reply::text("Carried on fine."),
            ),
    )
    .await;
    e.config(
        &m.url,
        json!({"permissions": [{"action": "shell", "resource": "*", "effect": "ask"}]}),
    );
    for round in 1..=3 {
        let Some(mut ui) = Ui::start(&e, "--prompt 'delete the victim'") else {
            return;
        };
        ui.wait_for("Do you want to proceed?").await;
        // Keys are handled in order, so the prompt is sent once the
        // interrupt is through.
        ui.send(b"\x03carry on\r").await;
        ui.wait_for("Carried on fine.").await;
        ui.quit().await;
        let list = e.store().list(None, false).unwrap();
        assert_eq!(list.len(), round);
        for info in &list {
            let h = e.history(&info.id);
            let ids: Vec<String> = crate::harness::tool_results(&h)
                .iter()
                .map(|p| p["id"].as_str().unwrap().to_string())
                .collect();
            assert_eq!(ids.len(), 1, "one result for the one call: {h:#?}");
        }
    }
    assert_eq!(e.read("victim.txt"), "keep me\n");
    for body in m.by("next") {
        let tool: Vec<&serde_json::Value> = body["messages"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|m| m["role"] == "tool")
            .collect();
        assert_eq!(tool.len(), 1, "{body:#}");
    }
}

// A reply on screen isn't the end of its turn: a prompt typed after the
// reply but before the turn ends is refused and stays in the input. Made
// deterministic with a reply whose stream never ends. (Typing right after
// a reply is what made `agent_asks::bus_cancel_calls_off_only_the_models_
// own_request` flaky; tests now wait with `wait_idle`.)
#[tokio::test(flavor = "multi_thread")]
async fn a_reply_on_screen_is_not_the_end_of_its_turn() {
    let e = Env::new();
    let m = Model::start(
        Script::new()
            .titled("T")
            .always(
                "first",
                M::tools().and(M::prompt("first job")),
                Reply::text("Partly answered.").then_stall(),
            )
            .always(
                "second",
                M::tools().and(M::prompt("second job")),
                Reply::text("Second done."),
            ),
    )
    .await;
    e.config(&m.url, json!({}));
    let Some(mut ui) = Ui::start(&e, "") else {
        return;
    };
    ui.wait_for("/help for commands").await;
    ui.send(b"first job\r").await;
    ui.wait_for("Partly answered.").await;
    ui.send(b"second job\r").await;
    ui.wait_for("A turn is still running").await;
    assert!(m.by("second").is_empty(), "the second prompt was sent");
    // Once the turn is over, the prompt kept in the input goes.
    ui.send(b"\x1b").await;
    ui.wait_idle().await;
    ui.send(b"\r").await;
    ui.wait_for("Second done.").await;
    assert_eq!(m.by("second").len(), 1);
    ui.quit().await;
}

// `/agent` is saved with the session, so `-s` resumes with it.
#[tokio::test(flavor = "multi_thread")]
async fn a_switched_agent_is_kept_for_resuming() {
    let e = Env::new();
    let m = Model::start(Script::new().titled("Resumable Chat").always(
        "hello",
        M::tools().and(M::prompt("say hello")),
        Reply::text("Hello there."),
    ))
    .await;
    e.config(&m.url, json!({}));
    let Some(mut ui) = Ui::start(&e, "--prompt 'say hello'") else {
        return;
    };
    // The header shows the title once the turn is over (only changed
    // cells are redrawn, so its first letters may already be on screen).
    ui.wait_for("sumable Chat").await;
    ui.send(b"/agent plan\r/model fake/other\r").await;
    ui.quit().await;
    let list = e.store().list(None, false).unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].agent, "plan");
    assert_eq!(list[0].model, "fake/other");
}

// #370: an interrupt rebuilds the session, and records nothing: a model
// another process on the same session switched to stays the stored one
// (this one keeps running with its own). A switch made here records it.
#[tokio::test(flavor = "multi_thread")]
async fn a_rebuild_keeps_the_model_switched_elsewhere() {
    let e = Env::new();
    let m = Model::start(
        Script::new()
            .titled("T")
            .always(
                "delete",
                M::tools().and(M::prompt("delete the victim")),
                Reply::call(
                    "shell",
                    json!({"command": "rm victim.txt", "description": "Delete"}),
                ),
            )
            .always(
                "next",
                M::tools().and(M::prompt("carry on")),
                Reply::text("Carried on fine."),
            ),
    )
    .await;
    e.write("victim.txt", "keep me\n");
    e.config(
        &m.url,
        json!({"permissions": [{"action": "shell", "resource": "*", "effect": "ask"}]}),
    );
    let Some(mut ui) = Ui::start(&e, "-m fake/m --prompt 'delete the victim'") else {
        return;
    };
    ui.wait_for("Do you want to proceed?").await;
    let stored = || {
        let list = e.store().list(None, false).unwrap();
        assert_eq!(list.len(), 1);
        (list[0].id.clone(), list[0].model.clone())
    };
    let (id, _) = stored();
    // Another process switches the session's model.
    e.store().set_selection(&id, "build", "fake/other").unwrap();
    ui.send(b"\x03carry on\r").await;
    ui.wait_for("Carried on fine.").await;
    assert_eq!(stored().1, "fake/other");
    // A reply on screen isn't the end of its turn: `/model` waits for
    // the idle prompt, or it is refused.
    ui.wait_idle().await;
    // This one's own switch records it.
    ui.send(b"/model fake/m\r").await;
    ui.wait_for("model: fake/m").await;
    ui.quit().await;
    assert_eq!(stored().1, "fake/m");
}

// #370: `-m` on a continued session is the user's choice, recorded at
// startup as the picker records it, so a plain `-s` comes back on it; a
// plain `-s` records nothing. `telchar run -s -m` records it too.
#[tokio::test(flavor = "multi_thread")]
async fn a_model_given_with_s_is_kept_for_resuming() {
    let e = Env::new();
    let m = Model::start(Script::new().titled("Kept").always(
        "hello",
        M::tools(),
        Reply::text("Hello there."),
    ))
    .await;
    e.config(&m.url, json!({}));
    e.run(&["run", "say hello"]).await.ok();
    let stored = || {
        let list = e.store().list(None, false).unwrap();
        assert_eq!(list.len(), 1);
        (list[0].id.clone(), list[0].model.clone())
    };
    let (id, model) = stored();
    assert_eq!(model, "fake/m");
    let Some(mut ui) = Ui::start(&e, &format!("-s {id} -m fake/other")) else {
        return;
    };
    ui.wait_on_screen("fake/other").await;
    ui.quit().await;
    assert_eq!(stored().1, "fake/other");
    // A plain `-s` comes back on it, and records nothing.
    e.store().set_selection(&id, "build", "fake/other").unwrap();
    let Some(mut ui) = Ui::start(&e, &format!("-s {id}")) else {
        return;
    };
    ui.wait_on_screen("fake/other").await;
    // Meanwhile another process switches: the plain `-s` doesn't put
    // its own back.
    e.store().set_selection(&id, "build", "fake/m").unwrap();
    ui.quit().await;
    assert_eq!(stored().1, "fake/m");
    // `telchar run -s ID -m` records it, a plain `run -s` doesn't.
    e.run(&["run", "-s", &id, "-m", "fake/other", "say hello"])
        .await
        .ok();
    assert_eq!(stored().1, "fake/other");
    e.store().set_selection(&id, "build", "fake/m").unwrap();
    e.run(&["run", "-s", &id, "say hello"]).await.ok();
    assert_eq!(stored().1, "fake/m");
}

// context/local-selection.test.tsx: "a manual agent switch supersedes the
// CLI agent after its commit". (adapted) The session is opened again from
// `/sessions` rather than through a home route; the agent a request ran
// with is told by its Plan mode reminders.
#[tokio::test(flavor = "multi_thread")]
async fn oc_a_manual_agent_switch_supersedes_the_cli_agent_after_its_commit() {
    let e = Env::new();
    let m = Model::start(
        Script::new()
            .titled("Switched")
            .always(
                "hello",
                M::tools().and(M::prompt("say hello")),
                Reply::text("Hello there."),
            )
            .always(
                "first",
                M::tools().and(M::prompt("first plan")),
                Reply::text("First done."),
            )
            .always(
                "second",
                M::tools().and(M::prompt("second plan")),
                Reply::text("Second done."),
            ),
    )
    .await;
    e.config(&m.url, json!({"tui": {"tabs": {"mode": "off"}}}));
    let Some(mut ui) = Ui::start(&e, "--agent build --prompt 'say hello'") else {
        return;
    };
    // The answer, then the idle prompt's hints (a running turn shows
    // "esc to interrupt" there instead): it is over. The header names the
    // agent and model too, so they alone don't tell.
    ui.wait_for("Hello there.").await;
    ui.wait_for("tab → Plan").await;
    ui.send(b"/agent plan\r").await;
    ui.wait_for("agent: plan").await;
    ui.send(b"first plan\r").await;
    ui.wait_for("First done.").await;
    // The turn ends just after its answer (the screen still shows the
    // first turn's footer, so there is nothing new to wait for).
    tokio::time::sleep(Duration::from_secs(1)).await;
    // Keys are handled in order, and picking opens the session at once.
    ui.send(b"/sessions\r\r").await;
    ui.send(b"second plan\r").await;
    ui.wait_for("Second done.").await;
    // Opened again: the transcript was replayed from the store, without
    // the switch's notice.
    let shown = ui.term.screen().contents();
    assert!(
        shown.contains("first plan") && !shown.contains("agent: plan"),
        "{shown}"
    );
    ui.quit().await;
    // The request's last reminder: entering Plan mode, or leaving it.
    let in_plan = |label: &str| {
        let bodies = m.by(label);
        assert_eq!(bodies.len(), 1, "{label}");
        let text = serde_json::to_string(&bodies[0]["messages"]).unwrap();
        match (
            text.rfind("You are in Plan mode"),
            text.rfind("NO LONGER in Plan mode"),
        ) {
            (Some(enter), Some(leave)) => enter > leave,
            (enter, _) => enter.is_some(),
        }
    };
    assert!(!in_plan("hello"), "the CLI's build agent");
    assert!(in_plan("first"), "plan after the switch");
    assert!(in_plan("second"), "plan after opening the session again");
    let list = e.store().list(None, false).unwrap();
    assert_eq!(list[0].agent, "plan");
}

// The model starts a background command and answers, so the turn ends;
// when the command finishes the idle UI resumes the session by itself (as OpenCode does) with its result.
#[tokio::test(flavor = "multi_thread")]
async fn a_finished_background_command_resumes_the_idle_ui() {
    let e = Env::new();
    let ask = M::tools().and(M::prompt("build it"));
    let notified = M::last("<shell id=\"shell_1\"");
    let m = Model::start(
        Script::new()
            .titled("Build")
            .then(
                "start",
                ask.clone().and(M::step(0)),
                Reply::call(
                    "shell",
                    json!({"command": "sleep 3; echo built-ok", "description": "build", "background": true}),
                ),
            )
            .then(
                "answer",
                ask.clone().and(M::step(1)).and(notified.clone().not()),
                Reply::text("The build is running."),
            )
            .then(
                "resumed",
                M::tools().and(notified),
                Reply::text("The build finished fine."),
            ),
    )
    .await;
    e.config(&m.url, json!({}));
    let Some(mut ui) = Ui::start(&e, "--auto --prompt 'build it'") else {
        return;
    };
    // The turn is over (the idle prompt's title is back) before the
    // command finishes; the status line's count is checked by the view's
    // own tests, as only changed cells are redrawn here.
    ui.wait_for("tab → Plan").await;
    ui.wait_for("background command shell_1 finished").await;
    ui.wait_for("The build finished fine.").await;
    ui.quit().await;
    let last = crate::model::messages(&m.by("resumed")[0])
        .last()
        .cloned()
        .unwrap();
    assert!(crate::model::content(&last).contains("built-ok"), "{last}");
    m.assert_done();
}

// A prompt sent while the UI waits for a background command runs at once
// and reports the command itself; the session is not resumed for it again.
#[tokio::test(flavor = "multi_thread")]
async fn a_prompt_while_the_ui_waits_reports_the_command_once() {
    let e = Env::new();
    let shell = "<shell id=\"shell_1\"";
    let m = Model::start(
        Script::new()
            .titled("Build")
            .then(
                "start",
                M::tools().and(M::prompt("build it")).and(M::step(0)),
                Reply::call(
                    "shell",
                    json!({"command": "sleep 3; echo built-ok", "description": "build", "background": true}),
                ),
            )
            .then(
                "answer",
                M::tools().and(M::prompt("build it")).and(M::step(1)),
                Reply::text("The build is running."),
            )
            .then(
                "check",
                M::tools().and(M::prompt("check on it")).and(M::step(0)),
                Reply::call("shell", json!({"command": "sleep 4", "description": "wait"})),
            )
            .then(
                "notified",
                M::tools().and(M::last(shell)),
                Reply::text("It built after all."),
            ),
    )
    .await;
    e.config(&m.url, json!({}));
    let Some(mut ui) = Ui::start(&e, "--auto --prompt 'build it'") else {
        return;
    };
    // The turn is over once the idle prompt's title is back.
    ui.wait_for("tab → Plan").await;
    ui.send(b"check on it\r").await;
    ui.wait_for("It built after all.").await;
    // Nothing is resumed afterwards.
    tokio::time::sleep(Duration::from_millis(1500)).await;
    ui.quit().await;
    let dones = m.by("notified");
    assert_eq!(dones.len(), 1);
    let reported = crate::model::messages(&dones[0])
        .iter()
        .filter(|m| crate::model::content(m).contains(shell))
        .count();
    assert_eq!(reported, 1, "{:#}", dones[0]);
    assert!(m.unmatched().is_empty(), "{:#?}", m.unmatched());
    m.assert_done();
}

// Fixed: an interrupt of a later turn, `/agent`, `/model` and `/undo`
// rebuilt the session and stopped its background commands with the old
// one, so they were never reported. As in OpenCode they keep running; the
// idle UI resumes the session when the command finishes.
#[tokio::test(flavor = "multi_thread")]
async fn background_commands_survive_an_interrupt_switches_and_undo() {
    let e = Env::new();
    let notified = M::last("<shell id=\"shell_1\"");
    let m = Model::start(
        Script::new()
            .titled("Build")
            .then(
                "resumed",
                M::tools().and(notified),
                Reply::text("The build finished fine."),
            )
            .then(
                "start",
                M::tools().and(M::prompt("build it")).and(M::step(0)),
                Reply::call(
                    "shell",
                    json!({"command": "sleep 6; echo built-ok", "description": "build", "background": true}),
                ),
            )
            .then(
                "answer",
                M::tools().and(M::prompt("build it")).and(M::step(1)),
                Reply::text("The build is running."),
            )
            .then(
                "wait",
                M::tools().and(M::prompt("wait a bit")).and(M::step(0)),
                Reply::call("shell", json!({"command": "sleep 30", "description": "wait"})),
            ),
    )
    .await;
    // At medium verbosity the running command has its own row (at low it
    // is in a tool group, "Running a command…").
    e.config(&m.url, json!({"tui": {"session": {"verbosity": "medium"}}}));
    let Some(mut ui) = Ui::start(&e, "--auto --prompt 'build it'") else {
        return;
    };
    ui.wait_for("tab → Plan").await;
    ui.send(b"wait a bit\r").await;
    ui.wait_for("sleep 30").await;
    // Interrupted once the idle prompt's title is back.
    ui.send(b"\x03").await;
    ui.wait_for("tab → Plan").await;
    ui.send(b"/agent plan\r/model fake/other\r/undo\r").await;
    ui.wait_for("the latest turn").await;
    ui.wait_for("The build finished fine.").await;
    ui.quit().await;
    let last = crate::model::messages(&m.by("resumed")[0])
        .last()
        .cloned()
        .unwrap();
    assert!(crate::model::content(&last).contains("built-ok"), "{last}");
    m.assert_done();
}

// Fixed: an interrupt reloaded the session and the idle UI resumed it at
// once for background commands that had already finished, so a turn the
// user stopped (a resume waiting for another process's turn too) started
// again by itself. Those commands now wait for the next prompt.
#[tokio::test(flavor = "multi_thread")]
async fn an_interrupt_does_not_resume_for_commands_already_finished() {
    let e = Env::new();
    let shell = "<shell id=\"shell_1\"";
    let m = Model::start(
        Script::new()
            .titled("Build")
            .then(
                "start",
                M::tools().and(M::prompt("build it")).and(M::step(0)),
                Reply::call(
                    "shell",
                    json!({"command": "sleep 1; echo built-ok", "description": "build", "background": true}),
                ),
            )
            .then(
                "wait",
                M::tools().and(M::prompt("build it")).and(M::step(1)),
                Reply::call("shell", json!({"command": "sleep 30", "description": "wait"})),
            )
            .then(
                "next",
                M::tools().and(M::prompt("what happened")),
                Reply::text("It built fine."),
            ),
    )
    .await;
    // At medium verbosity the running command has its own row (at low it
    // is in a tool group, "Running a command…").
    e.config(&m.url, json!({"tui": {"session": {"verbosity": "medium"}}}));
    let Some(mut ui) = Ui::start(&e, "--auto --prompt 'build it'") else {
        return;
    };
    ui.wait_for("sleep 30").await;
    // The background command ends while the foreground one still runs.
    tokio::time::sleep(Duration::from_millis(2500)).await;
    ui.send(b"\x03").await;
    // Interrupted once the idle prompt's title is back.
    ui.wait_for("tab → Plan").await;
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert!(m.unmatched().is_empty(), "resumed: {:#?}", m.unmatched());
    ui.send(b"what happened\r").await;
    ui.wait_for("It built fine.").await;
    ui.quit().await;
    let next = &m.by("next")[0];
    let reported = crate::model::messages(next)
        .iter()
        .filter(|m| crate::model::content(m).contains(shell))
        .count();
    assert_eq!(reported, 1, "{next:#}");
    m.assert_done();
}

/// A background command that writes its pid to `cmd.pid` in the project
/// and runs until stopped, longer than any wait (#219).
fn pid_command() -> serde_json::Value {
    json!({"command": "echo $$ > cmd.pid; exec sleep 120", "description": "server", "background": true})
}

/// The pid the background command wrote, once written.
async fn command_pid(e: &Env) -> u32 {
    let file = e.project.join("cmd.pid");
    let read = tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            if let Some(pid) = std::fs::read_to_string(&file)
                .ok()
                .and_then(|s| s.trim().parse().ok())
            {
                return pid;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await;
    read.expect("the background command never wrote its pid")
}

/// Whether process `pid` runs (a zombie waiting to be reaped doesn't).
fn alive(pid: u32) -> bool {
    std::process::Command::new("ps")
        .args(["-o", "stat=", "-p", &pid.to_string()])
        .output()
        .map(|o| {
            let stat = String::from_utf8_lossy(&o.stdout);
            let stat = stat.trim();
            !stat.is_empty() && !stat.starts_with('Z')
        })
        .unwrap_or(false)
}

/// Wait until process `pid` is gone, or fail.
async fn wait_stopped(pid: u32) {
    let gone = tokio::time::timeout(Duration::from_secs(30), async {
        while alive(pid) {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await;
    assert!(gone.is_ok(), "the background command {pid} ran on");
}

/// A script whose "build it" starts the background command of
/// [`pid_command`], with `rest` first.
fn pid_script(rest: Script) -> Script {
    rest.then(
        "start",
        M::tools().and(M::prompt("build it")).and(M::step(0)),
        Reply::call("shell", pid_command()),
    )
    .then(
        "answer",
        M::tools().and(M::prompt("build it")).and(M::step(1)),
        Reply::text("The server is running."),
    )
}

// With tabs off, `/new` ends the current session: while its background
// commands run it asks first, as closing a tab does (D109, Q3, #219); going
// ahead stops them (the UI shows and wakes one session only).
#[tokio::test(flavor = "multi_thread")]
async fn without_tabs_a_new_session_asks_then_stops_the_old_ones_background_commands() {
    let e = Env::new();
    let m = Model::start(pid_script(Script::new().titled("Build"))).await;
    e.config(&m.url, json!({"tui": {"tabs": {"mode": "off"}}}));
    let Some(mut ui) = Ui::start(&e, "--auto --prompt 'build it'") else {
        return;
    };
    ui.wait_for("The server is running.").await;
    ui.wait_idle().await;
    let pid = command_pid(&e).await;
    ui.send(b"/new\r").await;
    ui.wait_on_screen("Leave this session? 1 background command is running in it.")
        .await;
    assert!(alive(pid), "asking stopped nothing");
    // New (the first choice): the session is left, its command stopped.
    ui.send(b"\r").await;
    ui.wait_for("new session").await;
    wait_stopped(pid).await;
    ui.quit().await;
    assert!(m.unmatched().is_empty(), "{:#?}", m.unmatched());
    m.assert_done();
}

// #219: with tabs off, every way of leaving the session for another in
// the same tab (`/new`, another session picked, `/fork`) asks while its
// background commands run, and Stay keeps the session and its command (a
// fork isn't even made). With nothing running, leaving asks nothing; going
// ahead with another session opens it and stops the command.
#[tokio::test(flavor = "multi_thread")]
async fn without_tabs_every_way_of_leaving_a_session_asks_and_stay_keeps_it() {
    let e = Env::new();
    let m = Model::start(pid_script(Script::new().titled("Work").always(
        "hello",
        M::tools().and(M::prompt("say hello")),
        Reply::text("Hello there."),
    )))
    .await;
    e.config(&m.url, json!({"tui": {"tabs": {"mode": "off"}}}));
    let Some(mut ui) = Ui::start(&e, "--auto --prompt 'say hello'") else {
        return;
    };
    ui.wait_for("Hello there.").await;
    ui.wait_idle().await;
    // Nothing runs: `/new` leaves at once, as before.
    ui.send(b"/new\r").await;
    ui.wait_for("new session").await;
    assert!(!ui.term.screen().contents().contains("Leave this session?"));
    ui.send(b"build it\r").await;
    ui.wait_for("The server is running.").await;
    ui.wait_idle().await;
    let pid = command_pid(&e).await;
    let question = "Leave this session? 1 background command is running in it.";
    // Stay (the second choice).
    async fn stay(ui: &mut Ui) {
        ui.send(b"\x1b[B\r").await;
        ui.wait_gone("Leave this session?").await;
    }
    // `/new`.
    ui.send(b"/new\r").await;
    ui.wait_on_screen(question).await;
    stay(&mut ui).await;
    // Another session picked (the list is newest first: this one, then
    // the hello one).
    ui.send(b"/sessions\r").await;
    ui.wait_on_screen("Sessions").await;
    ui.send(b"\x1b[B\r").await;
    ui.wait_on_screen(question).await;
    stay(&mut ui).await;
    // `/fork`, the whole session.
    ui.send(b"/fork\r").await;
    ui.wait_on_screen("the whole session").await;
    ui.send(b"\r").await;
    ui.wait_on_screen(question).await;
    stay(&mut ui).await;
    // Still this session, its command still running.
    let shown = ui.term.screen().contents();
    assert!(
        shown.contains("The server is running.") && !shown.contains("Hello there."),
        "{shown}"
    );
    assert!(alive(pid), "Stay stopped the command");
    // Going ahead this time: the hello session opens, the command stops.
    ui.send(b"/sessions\r").await;
    ui.wait_on_screen("Sessions").await;
    ui.send(b"\x1b[B\r").await;
    ui.wait_on_screen(question).await;
    ui.send(b"\r").await;
    ui.wait_on_screen("Hello there.").await;
    wait_stopped(pid).await;
    ui.quit_reading().await;
    assert!(
        !ui.screen.contains("forked the session"),
        "Stay made a fork"
    );
    assert!(m.unmatched().is_empty(), "{:#?}", m.unmatched());
    m.assert_done();
}

// #219: with tabs off, `/fork` going ahead while a background command
// runs forks, opens the fork and stops the command.
#[tokio::test(flavor = "multi_thread")]
async fn without_tabs_a_fork_asks_then_stops_the_old_ones_background_commands() {
    let e = Env::new();
    let m = Model::start(pid_script(Script::new().titled("Build"))).await;
    e.config(&m.url, json!({"tui": {"tabs": {"mode": "off"}}}));
    let Some(mut ui) = Ui::start(&e, "--auto --prompt 'build it'") else {
        return;
    };
    ui.wait_for("The server is running.").await;
    ui.wait_idle().await;
    let pid = command_pid(&e).await;
    ui.send(b"/fork\r").await;
    ui.wait_on_screen("the whole session").await;
    ui.send(b"\r").await;
    ui.wait_on_screen("Leave this session? 1 background command is running in it.")
        .await;
    // Fork (the first choice).
    ui.send(b"\r").await;
    ui.wait_for("forked the session").await;
    wait_stopped(pid).await;
    ui.quit().await;
    assert!(m.unmatched().is_empty(), "{:#?}", m.unmatched());
    m.assert_done();
}

// #219: the MCP view's investigation starts a new session with a draft.
// With tabs off and a background command running, `/new` asks first:
// Stay keeps the session, and the draft isn't left in its input; going
// ahead puts the draft in the new session's input.
#[tokio::test(flavor = "multi_thread")]
async fn without_tabs_an_investigation_draft_goes_only_to_the_new_session() {
    let e = Env::new();
    let m = Model::start(pid_script(Script::new().titled("Build"))).await;
    e.config(
        &m.url,
        json!({
            "tui": {"tabs": {"mode": "off"}, "keybinds": {"mcp.list": "f6"}},
            "mcp": {"servers": {"broken": {"type": "local", "command": ["/usr/bin/false"]}}}
        }),
    );
    let Some(mut ui) = Ui::start(&e, "--auto --prompt 'build it'") else {
        return;
    };
    ui.wait_for("The server is running.").await;
    ui.wait_idle().await;
    let pid = command_pid(&e).await;
    let question = "Leave this session? 1 background command is running in it.";
    // A line of the draft that stays in view in the input (its first
    // scrolls away); the MCP view itself is closed by then.
    let draft = "Configuration: mcp.servers.broken";
    async fn investigate(ui: &mut Ui) {
        ui.send(b"\x1b[17~").await;
        ui.wait_on_screen("Failed").await;
        ui.send(b"\r").await;
        ui.wait_on_screen("investigate").await;
        ui.send(b"i").await;
    }
    investigate(&mut ui).await;
    ui.wait_on_screen(question).await;
    // Stay: no draft in the kept session's input.
    ui.send(b"\x1b[B\r").await;
    ui.wait_gone("Leave this session?").await;
    ui.wait_still(Duration::from_millis(500)).await;
    let shown = ui.term.screen().contents();
    assert!(
        !shown.contains(draft),
        "the draft was left behind:\n{shown}"
    );
    assert!(alive(pid), "Stay stopped the command");
    // New: the draft is in the new session's input.
    investigate(&mut ui).await;
    ui.wait_on_screen(question).await;
    ui.send(b"\r").await;
    ui.wait_for("new session").await;
    ui.wait_on_screen(draft).await;
    wait_stopped(pid).await;
    // ctrl+c clears the draft, so the quit keys quit.
    ui.send(b"\x03").await;
    ui.wait_on_screen("Ask anything").await;
    ui.quit().await;
    assert!(m.unmatched().is_empty(), "{:#?}", m.unmatched());
}

// #219, the maintainer's decision: Telchar restarting in another folder
// (the open menu chose a session there) asks about the background commands
// it would stop, not only agents. Stay keeps them; going ahead stops them
// and opens the session there.
#[tokio::test(flavor = "multi_thread")]
async fn a_restart_in_another_folder_asks_about_background_commands() {
    let e = Env::new();
    let m = Model::start(pid_script(
        Script::new()
            .always(
                "title-elsewhere",
                M::title().and(M::prompt("say hi")),
                Reply::text("Elsewhere Chat"),
            )
            .titled("Here Build")
            .always(
                "hi",
                M::tools().and(M::prompt("say hi")),
                Reply::text("Hi from elsewhere."),
            ),
    ))
    .await;
    e.config(&m.url, json!({"tui": {"tabs": {"mode": "off"}}}));
    let other = e.root.join("other");
    std::fs::create_dir_all(&other).unwrap();
    e.git_in(&other, &["init", "-q", "-b", "main"]);
    e.run_in(&other, &["run", "say hi"]).await.ok();
    let Some(mut ui) = Ui::start(&e, "--auto --prompt 'build it'") else {
        return;
    };
    ui.wait_for("The server is running.").await;
    ui.wait_idle().await;
    let pid = command_pid(&e).await;
    // It continues the session there: a move.
    let question = "This restarts Telchar, which stops 1 background command. Move anyway?";
    async fn open_elsewhere(ui: &mut Ui) {
        ui.send(b"\x18o").await;
        ui.wait_on_screen("Elsewhere Chat").await;
        ui.wait_still(Duration::from_millis(300)).await;
        let shown = ui.term.screen().contents();
        // The menu lists the newest first: step to the other folder's.
        let here = shown.find("Here Build");
        let there = shown.find("Elsewhere Chat");
        if let (Some(h), Some(t)) = (here, there) {
            if h < t {
                ui.send(b"\x1b[B").await;
            }
        }
        ui.send(b"\r").await;
    }
    open_elsewhere(&mut ui).await;
    ui.wait_on_screen(question).await;
    // Stay: still here, the command still running.
    ui.send(b"\x1b[B\r").await;
    ui.wait_gone("Move anyway?").await;
    assert!(alive(pid), "Stay stopped the command");
    // Go: Telchar restarts there, and the command stops.
    open_elsewhere(&mut ui).await;
    ui.wait_on_screen(question).await;
    ui.send(b"\r").await;
    ui.wait_for("Hi from elsewhere.").await;
    wait_stopped(pid).await;
    ui.quit().await;
}

// At the default (low) verbosity a run of tool calls is one tool group's
// line, worded by what the calls did; ctrl+o opens it.
#[tokio::test(flavor = "multi_thread")]
async fn a_run_of_tool_calls_is_summed_up_and_opens_with_ctrl_o() {
    let e = Env::new();
    let m = Model::start(
        Script::new()
            .titled("Grouped")
            .then(
                "run",
                M::tools().and(M::prompt("check it")).and(M::step(0)),
                Reply::call(
                    "shell",
                    json!({"command": "echo grouped-output", "description": "check"}),
                ),
            )
            .then(
                "answer",
                M::tools().and(M::prompt("check it")).and(M::step(1)),
                Reply::text("Checked it."),
            ),
    )
    .await;
    e.config(&m.url, json!({}));
    let Some(mut ui) = Ui::start(&e, "--auto --prompt 'check it'") else {
        return;
    };
    // Read off the screen: the line was "Running a command…".
    ui.wait_for("Ran a command").await;
    ui.wait_for("Checked it.").await;
    // (Its output may have been drawn as it ran, below the summary.)
    ui.send(b"\x0f").await;
    ui.wait_for("grouped-output").await;
    ui.quit().await;
    m.assert_done();
}

// A running command's output is drawn as it prints, in the call's row (as
// OpenCode's shell rows show it), and the result replaces it at the end.
#[tokio::test(flavor = "multi_thread")]
async fn a_running_command_shows_its_output_as_it_prints() {
    let e = Env::new();
    let m = Model::start(
        Script::new()
            .titled("Live")
            .then(
                "run",
                M::tools().and(M::prompt("run it")).and(M::step(0)),
                Reply::call(
                    "shell",
                    json!({"command": "echo first-chunk; sleep 2; x=second; echo $x-chunk", "description": "print"}),
                ),
            )
            .then(
                "answer",
                M::tools().and(M::prompt("run it")).and(M::step(1)),
                Reply::text("It printed twice."),
            ),
    )
    .await;
    e.config(&m.url, json!({}));
    let Some(mut ui) = Ui::start(&e, "--auto --prompt 'run it'") else {
        return;
    };
    // Live rows are marked `│`; the finished row's output `→`.
    ui.wait_for("│ first-chunk").await;
    // Drawn while the command still runs: its second line is not out yet.
    assert!(!plain(&ui.screen).contains("second-chunk"));
    ui.wait_for("It printed twice.").await;
    ui.quit().await;
    m.assert_done();
}

// A subagent's run is drawn in the row of the call that runs it, as
// OpenCode's subagent rows are: `General Subagent — <description>`, its
// calls as they run, and how it ended. Its permission prompt says which
// subagent asks.
#[tokio::test(flavor = "multi_thread")]
async fn a_subagents_activity_is_drawn_in_its_row() {
    use telchar::core::tool::subagent::PREAMBLE;
    let e = Env::new();
    let parent = M::tools()
        .and(M::prompt("delegate it"))
        .and(M::prompt(PREAMBLE).not());
    let child = M::tools().and(M::prompt(PREAMBLE));
    let m = Model::start(
        Script::new()
            .titled("Delegated")
            .then(
                "delegate",
                parent.clone().and(M::step(0)),
                Reply::call(
                    "subagent",
                    json!({"agent": "general", "description": "Run the check", "prompt": "Run the check."}),
                ),
            )
            .then(
                "child-run",
                child.clone().and(M::step(0)),
                Reply::call(
                    "shell",
                    json!({"command": "echo child-ran", "description": "Check"}),
                ),
            )
            .then(
                "child-answer",
                child.and(M::step(1)),
                Reply::text("The check ran."),
            )
            .then(
                "answer",
                parent.and(M::step(1)),
                Reply::text("Delegated fine."),
            ),
    )
    .await;
    e.config(
        &m.url,
        // Medium verbosity: at the default (low) the finished row folds into
        // its group's summary, so its ending may never be drawn.
        json!({
            "permissions": [{"action": "shell", "resource": "*", "effect": "ask"}],
            "tui": {"session": {"verbosity": "medium"}}
        }),
    );
    let Some(mut ui) = Ui::start(&e, "--prompt 'delegate it'") else {
        return;
    };
    ui.wait_for("asked by the general subagent · Run the check")
        .await;
    // The row can sit above the ask's rows on a short screen: look for
    // it once the ask is answered.
    ui.wait_for("Do you want to proceed?").await;
    ui.send(b"\r").await;
    ui.wait_for("General Subagent — Run the check").await;
    ui.wait_for("Delegated fine.").await;
    // The row's ending is usually drawn before the answer, but under load
    // it can land in a later frame: wait for it if it isn't there yet.
    if !plain(&ui.screen).contains("completed") {
        ui.wait_for("completed").await;
    }
    // Expanded, its calls and its text are shown.
    ui.send(b"\x0f").await;
    ui.wait_for("The check ran.").await;
    assert!(plain(&ui.screen).contains("shell"));
    ui.quit().await;
    m.assert_done();
}

// `!command` runs the command as the user (OpenCode's shell mode): drawn as
// a shell row, recorded for the model's next step, no model call.
#[tokio::test(flavor = "multi_thread")]
async fn a_bang_prompt_runs_a_shell_command_without_the_model() {
    let e = Env::new();
    let m = Model::start(Script::new()).await;
    e.config(&m.url, json!({}));
    let Some(mut ui) = Ui::start(&e, "--prompt '!echo user-shell-output'") else {
        return;
    };
    ui.wait_for("Ran a command").await;
    ui.send(b"\x0f").await;
    ui.wait_for("user-shell-output").await;
    ui.quit().await;
    assert!(m.steps().is_empty(), "no model call");
    let id = e.store().list(None, false).unwrap()[0].id.clone();
    let h = e.history(&id);
    assert_eq!(h.len(), 1);
    assert!(h[0].to_string().contains("user-shell-output"));
}

/// Alt+Up and Alt+Shift+Down: the previous tab, and the next tab that is
/// unread or waiting for its user.
const PREVIOUS_TAB: &[u8] = b"\x1b[1;3A";
const NEXT_UNREAD_TAB: &[u8] = b"\x1b[1;4B";

// With tabs (on by default, as in OpenCode), `/new` opens a tab of its own
// and the first session goes on in the background: its command finishes,
// it resumes by itself, and its tab is marked unread. The tabs are kept
// for the next start, where the first loads when it is shown.
#[tokio::test(flavor = "multi_thread")]
async fn a_background_tab_keeps_its_commands_and_resumes_by_itself() {
    let e = Env::new();
    let notified = M::last("<shell id=\"shell_1\"");
    let m = Model::start(
        Script::new()
            .titled("Build")
            .then(
                "start",
                M::tools().and(M::prompt("build it")).and(M::step(0)),
                Reply::call(
                    "shell",
                    json!({"command": "sleep 3; touch ended", "description": "build", "background": true}),
                ),
            )
            .then(
                "answer",
                M::tools()
                    .and(M::prompt("build it"))
                    .and(M::step(1))
                    .and(notified.clone().not()),
                Reply::text("The build is running."),
            )
            .then(
                "resumed",
                M::tools().and(notified),
                Reply::text("The build finished fine."),
            ),
    )
    .await;
    e.config(&m.url, json!({}));
    let Some(mut ui) = Ui::start(&e, "--auto --prompt 'build it'") else {
        return;
    };
    ui.wait_for("tab → Plan").await;
    ui.send(b"/new\r").await;
    ui.wait_for("new session").await;
    // The first tab resumes in the background and is marked unread.
    ui.wait_for("\u{2022} Build").await;
    assert!(e.project.join("ended").exists(), "the command was stopped");
    assert_eq!(m.by("resumed").len(), 1);
    ui.send(PREVIOUS_TAB).await;
    ui.wait_for("The build finished fine.").await;
    ui.quit().await;
    let kept = std::fs::read_to_string(e.data.join("telchar/tui-tabs.json")).unwrap();
    assert!(kept.contains("\"title\": \"Build\""), "{kept}");

    // Kept for the next start: the tab is in the strip, and its session
    // loads when it is shown.
    let Some(mut ui) = Ui::start(&e, "--auto") else {
        return;
    };
    ui.wait_for("Build + New session").await;
    ui.send(PREVIOUS_TAB).await;
    ui.wait_for("The build finished fine.").await;
    ui.quit().await;
    m.assert_done();
}

// A permission request from a background tab: the tab is marked `!`, the
// shown one says so, and the next-unread key goes to it.
#[tokio::test(flavor = "multi_thread")]
async fn a_background_tabs_permission_request_is_surfaced() {
    let e = Env::new();
    let m = Model::start(
        Script::new()
            .titled("Touch")
            .then(
                "wait",
                M::tools().and(M::prompt("touch it")).and(M::step(0)),
                Reply::call(
                    "shell",
                    json!({"command": "sleep 2", "description": "wait"}),
                ),
            )
            .then(
                "touch",
                M::tools().and(M::prompt("touch it")).and(M::step(1)),
                Reply::call(
                    "shell",
                    json!({"command": "touch done", "description": "touch"}),
                ),
            )
            .then(
                "answer",
                M::tools().and(M::prompt("touch it")).and(M::step(2)),
                Reply::text("Touched it."),
            ),
    )
    .await;
    e.config(
        &m.url,
        json!({"permissions": [
            {"action": "shell", "resource": "sleep *", "effect": "allow"},
            {"action": "shell", "resource": "touch *", "effect": "ask"}
        ]}),
    );
    let Some(mut ui) = Ui::start(&e, "--prompt 'touch it'") else {
        return;
    };
    // `/new` while the turn runs: it goes on in its tab.
    ui.wait_for("Running a command").await;
    ui.send(b"/new\r").await;
    ui.wait_for("new session").await;
    ui.wait_for("needs your permission").await;
    // Titled when its turn ends.
    ui.wait_for("! New session + New session").await;
    assert!(!e.project.join("done").exists());
    ui.send(NEXT_UNREAD_TAB).await;
    ui.wait_for("Do you want to proceed?").await;
    ui.send(b"\r").await;
    ui.wait_for("Touched it.").await;
    ui.quit().await;
    assert!(e.project.join("done").exists());
    m.assert_done();
}

/// The first row of the screen: the tab strip.
fn strip(ui: &Ui) -> String {
    let shown = ui.term.screen().contents();
    let first = shown.lines().next().unwrap_or("");
    first.split_whitespace().collect::<Vec<_>>().join(" ")
}

// OpenCode's "keeps each visited session open", "tracks a temporary new
// session tab across close and creation" and "lists closed tabs newest
// first and reopens" (adapted: keys rather than a route and a menu). Each
// session gets a tab, the new session page becomes one once something is
// sent, closing a tab shows the one before it and reopening puts it back
// where it was; the tabs are kept for the next start.
#[tokio::test(flavor = "multi_thread")]
async fn oc_keeps_each_visited_session_open() {
    let e = Env::new();
    let m = Model::start(
        Script::new()
            .always(
                "title alpha",
                M::title().and(M::last("alpha")),
                Reply::text("Alpha chat"),
            )
            .always(
                "title beta",
                M::title().and(M::last("beta")),
                Reply::text("Beta chat"),
            )
            .always(
                "alpha",
                M::tools().and(M::prompt("alpha")),
                Reply::text("Answered alpha."),
            )
            .always(
                "beta",
                M::tools().and(M::prompt("beta")),
                Reply::text("Answered beta."),
            ),
    )
    .await;
    e.config(&m.url, json!({}));
    let Some(mut ui) = Ui::start(&e, "--auto --prompt 'alpha'") else {
        return;
    };
    ui.wait_for("Answered alpha.").await;
    ui.wait_for("Alpha chat").await;
    ui.send(b"/new\r").await;
    ui.wait_for("Alpha chat + New session").await;
    ui.send(b"beta\r").await;
    ui.wait_for("Answered beta.").await;
    ui.wait_for("Alpha chat Beta chat").await;
    // Ctrl+X w closes the shown tab: the one shown before it comes back.
    ui.send(b"\x18w").await;
    ui.wait_for("Answered alpha.").await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(strip(&ui), "Alpha chat");
    // Ctrl+X Shift+T reopens it where it was.
    ui.send(b"\x18T").await;
    ui.wait_for("Answered beta.").await;
    ui.wait_for("Alpha chat Beta chat").await;
    // Ctrl+X 1 goes to the first tab.
    ui.send(b"\x181").await;
    ui.wait_for("Answered alpha.").await;
    ui.quit().await;

    let Some(mut ui) = Ui::start(&e, "--auto") else {
        return;
    };
    ui.wait_for("Alpha chat Beta chat + New session").await;
    ui.quit().await;
    assert!(m.unmatched().is_empty(), "{:#?}", m.unmatched());
}

/// A server that answers every request with the model list `ids`, counting
/// the requests.
async fn model_list_server(
    ids: &'static [&'static str],
) -> (String, std::sync::Arc<std::sync::atomic::AtomicUsize>) {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    let hits = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let count = hits.clone();
    tokio::spawn(async move {
        while let Ok((mut s, _)) = l.accept().await {
            count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            tokio::spawn(async move {
                let mut buf = [0u8; 4096];
                let _ = s.read(&mut buf).await;
                let data: Vec<_> = ids.iter().map(|id| json!({"id": id})).collect();
                let body = json!({ "data": data }).to_string();
                let _ = s
                    .write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes())
                    .await;
            });
        }
    });
    (format!("http://{addr}/v1"), hits)
}

// The provider picker lists what the local servers serve (as `telchar
// models` does), asking them each time it opens; switching to one, the
// model picker lists its models and asks again.
#[tokio::test(flavor = "multi_thread")]
async fn the_pickers_list_discovered_local_models() {
    let e = Env::new();
    let m = Model::start(Script::new()).await;
    let (url, hits) = model_list_server(&["qwen-discovered"]).await;
    // The built-in local providers are marked not local, so nothing else on
    // this machine is asked.
    let off = json!({"local": false});
    e.config(
        &m.url,
        json!({"providers": {
            "fake": {
                "protocol": "openai-chat",
                "settings": {"baseURL": m.url, "apiKey": "test-key"},
                "models": {"m": {"limit": {"context": 100000}}}
            },
            "omlx": {"name": "oMLX", "settings": {"baseURL": url, "discovery": "openai"}},
            "lmstudio": off, "ollama": off, "vllm": off, "llamacpp": off,
        }}),
    );
    let Some(mut ui) = Ui::start(&e, "") else {
        return;
    };
    let hits_at_least = |n: usize| {
        let hits = hits.clone();
        async move {
            tokio::time::timeout(Duration::from_secs(5), async {
                while hits.load(std::sync::atomic::Ordering::SeqCst) < n {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            })
            .await
            .is_ok()
        }
    };
    ui.wait_for("fake/m").await;
    // The provider picker asks the server, then shows what it serves.
    ui.send(b"/provider\r").await;
    ui.wait_for("local · 1 model").await;
    assert!(
        hits_at_least(1).await,
        "opening the provider picker did not ask"
    );
    // Esc closes the picker (alone, not as the start of a sequence).
    ui.send(b"\x1b").await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    // Switching provider picks its model; the model picker lists it.
    ui.send(b"/provider omlx\r").await;
    ui.wait_for("model: omlx/qwen-discovered").await;
    let before = hits.load(std::sync::atomic::Ordering::SeqCst);
    ui.send(b"/model\r").await;
    ui.wait_for("Models · oMLX").await;
    ui.wait_for("omlx/qwen-discovered").await;
    assert!(
        hits_at_least(before + 1).await,
        "opening the model picker did not ask again"
    );
    ui.send(b"\x1b").await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    ui.quit().await;
}

// app-lifecycle.test.tsx: "boots on the simulation renderer with the
// terminal title enabled", "session lifecycle updates the terminal title
// and prints the epilogue after cleanup" and "session title generated
// while an untitled session is loading remains visible" (adapted: the
// title comes with the turn that generated it; the window title follows
// it and never goes back, then is cleared on exit, before the summary).
#[tokio::test(flavor = "multi_thread")]
async fn oc_the_terminal_title_follows_the_session_and_the_exit_prints_the_summary() {
    let e = Env::new();
    let m = Model::start(Script::new().titled("Greeting").then(
        "hello",
        M::tools().and(M::prompt("say hello")),
        Reply::text("Hello from the scripted model."),
    ))
    .await;
    e.config(&m.url, json!({}));
    let Some(mut ui) = Ui::start(&e, "--prompt 'say hello'") else {
        return;
    };
    ui.wait_for("Hello from the scripted model.").await;
    ui.wait_for("110 tokens").await;
    // The title comes from its own request, which can finish after the
    // reply on a loaded machine: wait for the window title it sets.
    ui.wait_for_raw("\x1b]0;CS | Greeting\x07").await;
    ui.quit_reading().await;
    let raw = ui.screen.clone();
    let boot = raw.find("\x1b]0;Telchar\x07").expect("the boot title");
    let titled = raw
        .find("\x1b]0;CS | Greeting\x07")
        .expect("the session title");
    let cleared = raw.rfind("\x1b]0;\x07").expect("the title cleared on exit");
    assert!(boot < titled && titled < cleared, "{raw:?}");
    assert!(!raw[titled..].contains("\x1b]0;Telchar\x07"), "{raw:?}");
    let id = e.store().list(None, false).unwrap()[0].id.clone();
    let after = plain(&raw[cleared..]);
    assert!(after.contains("Session Greeting"), "{after}");
    assert!(
        after.contains(&format!("Continue telchar -s {id}")),
        "{after}"
    );
    m.assert_done();
}

// app-lifecycle.test.tsx: "SIGHUP clears title and disposes scoped
// resources once" (adapted: the UI closes as on exit).
#[tokio::test(flavor = "multi_thread")]
async fn oc_sighup_clears_the_title_and_closes_the_ui() {
    let e = Env::new();
    let m = Model::start(Script::new()).await;
    e.config(&m.url, json!({}));
    let Some(mut ui) = Ui::start(&e, "") else {
        return;
    };
    ui.wait_for("/help for commands").await;
    let script = ui.child.id().unwrap();
    // `script` runs the UI as its child.
    let out = tokio::time::timeout(
        Duration::from_secs(10),
        tokio::process::Command::new("pgrep")
            .args(["-P", &script.to_string()])
            .kill_on_drop(true)
            .output(),
    )
    .await
    .unwrap()
    .unwrap();
    let pid: i32 = String::from_utf8_lossy(&out.stdout)
        .lines()
        .next()
        .and_then(|l| l.trim().parse().ok())
        .expect("the UI's process");
    // SAFETY: signalling a process this test started.
    unsafe {
        libc::kill(pid, libc::SIGHUP);
    }
    ui.read_to_end().await;
    assert!(ui.screen.contains("\x1b]0;\x07"), "{:?}", ui.screen);
}

// editor.test.ts: "returns the edited prompt and resumes the renderer", in
// the UI: `/editor` hands the terminal to `$EDITOR`, takes it back, and
// the edited prompt is sent as usual.
#[tokio::test(flavor = "multi_thread")]
async fn the_external_editor_edits_the_prompt() {
    let e = Env::new();
    let m = Model::start(Script::new().titled("Edited").then(
        "edited",
        M::tools().and(M::prompt("say edited")),
        Reply::text("Edited prompt answered."),
    ))
    .await;
    e.config(&m.url, json!({}));
    let script = e.project.join("editor.sh");
    telchar_test_support::write_executable(&script, "#!/bin/sh\nprintf 'say edited\\n' > \"$1\"\n");
    let editor = script.to_str().unwrap().to_string();
    let Some(mut ui) = Ui::start_with(&e, "", &[("EDITOR", &editor)]) else {
        return;
    };
    ui.wait_for("/help for commands").await;
    ui.send(b"/editor\r").await;
    ui.wait_for("say edited").await;
    ui.send(b"\r").await;
    ui.wait_for("› say edited").await;
    ui.wait_for("Edited prompt answered.").await;
    ui.quit().await;
    m.assert_done();
}

/// A command that reads the terminal: it must fail at once (no
/// controlling terminal, so `/dev/tty` does not open) rather than stop
/// as a background job of the UI's terminal or wait for a key.
const READS_TTY: &str =
    "if read x < /dev/tty; then echo got-\"\"tty; else echo tty-refused; fi; echo > /dev/tty || echo tty-unwritable";

// A command the model runs has no controlling terminal: reading or
// writing `/dev/tty` fails at once, so a credential prompt (git, ssh,
// sudo) cannot stop the command or draw over the UI. Without its own
// session the command is a background job of the UI's terminal and is
// stopped (SIGTTIN) until the call's timeout moves it to the background.
#[tokio::test(flavor = "multi_thread")]
async fn a_command_that_reads_the_terminal_fails_at_once() {
    let e = Env::new();
    let m = Model::start(
        Script::new()
            .titled("Tty")
            .then(
                "run",
                M::tools().and(M::prompt("read the tty")).and(M::step(0)),
                Reply::call(
                    "shell",
                    json!({"command": READS_TTY, "description": "read tty", "timeout": 8000}),
                ),
            )
            .then(
                "answer",
                M::tools().and(M::prompt("read the tty")).and(M::step(1)),
                Reply::text("The terminal answered."),
            ),
    )
    .await;
    e.config(&m.url, json!({}));
    let Some(mut ui) = Ui::start(&e, "--auto --prompt 'read the tty'") else {
        return;
    };
    let started = std::time::Instant::now();
    ui.wait_for("The terminal answered.").await;
    let took = started.elapsed();
    ui.quit().await;
    m.assert_done();
    let id = e.store().list(None, false).unwrap()[0].id.clone();
    let results = crate::harness::tool_results(&e.history(&id));
    let out = results
        .iter()
        .map(|r| r.to_string())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        out.contains("tty-refused") && out.contains("tty-unwritable"),
        "{out}"
    );
    assert!(!out.contains("got-tty"), "{out}");
    assert!(took < Duration::from_secs(8), "took {took:?}: {out}");
}

// A `!command` is run the same way: its output goes to the session, not
// the terminal, so it is not interactive either, and a prompt for the
// terminal fails at once instead of fighting the UI for the keyboard.
#[tokio::test(flavor = "multi_thread")]
async fn a_bang_command_that_reads_the_terminal_fails_at_once() {
    let e = Env::new();
    let m = Model::start(Script::new()).await;
    e.config(&m.url, json!({}));
    let Some(mut ui) = Ui::start(&e, &format!("--prompt '!{}'", READS_TTY.replace('\'', "")))
    else {
        return;
    };
    ui.wait_for("Ran a command").await;
    ui.send(b"\x0f").await;
    ui.wait_for("tty-refused").await;
    ui.quit().await;
    let id = e.store().list(None, false).unwrap()[0].id.clone();
    let h = e
        .history(&id)
        .iter()
        .map(|m| m.to_string())
        .collect::<String>();
    assert!(
        h.contains("tty-refused") && h.contains("tty-unwritable"),
        "{h}"
    );
    // The command line itself spells it `got-""tty`.
    assert!(!h.contains("got-tty"), "{h}");
}

/// No `claude` where the sign-in tests look (they must never run a real
/// one): `PATH` is only the system folders.
pub(crate) fn no_claude_path() -> Option<(&'static str, &'static str)> {
    let dirs = ["/usr/bin", "/bin"];
    if dirs
        .iter()
        .any(|d| std::path::Path::new(d).join("claude").exists())
    {
        eprintln!("skipped: a claude binary is in the system folders");
        return None;
    }
    Some(("PATH", "/usr/bin:/bin"))
}

const PICKED_KEY: &str = "fw-picker-secret-7f3a9c";

// `/login`: a key typed into the sign-in picker is saved to the auth store
// (owner-only) and never drawn; the provider then shows as signed in, and
// signing out removes the saved key.
#[tokio::test(flavor = "multi_thread")]
async fn the_sign_in_picker_saves_a_masked_key_and_signs_out() {
    let Some(path) = no_claude_path() else {
        return;
    };
    let e = Env::new();
    e.config("http://127.0.0.1:9/v1", json!({}));
    let Some(mut ui) = Ui::start_with(&e, "", &[path]) else {
        return;
    };
    ui.wait_for("fake/m").await;
    ui.send(b"/login\r").await;
    ui.wait_for("type to filter").await;
    ui.send(b"fireworks").await;
    ui.wait_for("Fireworks AI not signed in").await;
    ui.send(b"\r").await;
    ui.wait_for("Paste an API key").await;
    ui.send(b"\r").await;
    ui.wait_for("API key for Fireworks AI").await;
    ui.send(PICKED_KEY.as_bytes()).await;
    ui.send(b"\r").await;
    ui.wait_for("Saved a key for fireworks").await;
    let auth = e.data.join("telchar/auth.json");
    let saved: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&auth).unwrap()).unwrap();
    assert_eq!(saved["fireworks"]["key"], PICKED_KEY);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&auth).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    ui.send(b"\r").await;
    ui.wait_for("signed in · saved key").await;
    ui.send(b"\r").await;
    ui.wait_for("Sign out").await;
    // Down twice: past the key page to signing out.
    ui.send(b"\x1b[B\x1b[B\r").await;
    ui.wait_for("Removed the saved key for fireworks").await;
    let saved: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&auth).unwrap()).unwrap();
    assert!(saved.get("fireworks").is_none(), "{saved}");
    assert!(!ui.screen.contains(PICKED_KEY), "the key was drawn");
    assert!(!ui.term.screen().contents().contains(PICKED_KEY));
    // Dropping the UI hangs up its terminal, which closes it.
}

// The sign-in picker with no Claude Code installed: picking Claude asks
// the API or a subscription (D114), and Esc goes back.
#[tokio::test(flavor = "multi_thread")]
async fn the_sign_in_picker_asks_the_api_or_a_subscription_without_claude_code() {
    let Some(path) = no_claude_path() else {
        return;
    };
    let e = Env::new();
    e.config("http://127.0.0.1:9/v1", json!({}));
    let Some(mut ui) = Ui::start_with(&e, "", &[path]) else {
        return;
    };
    ui.wait_for("fake/m").await;
    ui.send(b"/login\r").await;
    ui.wait_for("type to filter").await;
    ui.send(b"claude").await;
    ui.wait_for("Claude Pro/Max (Claude Code)").await;
    ui.send(b"\r").await;
    ui.wait_for("How do you want to use Claude?").await;
    ui.wait_for("Use your Claude subscription").await;
    ui.wait_for("Use the API").await;
    // Esc alone, or the terminal reads it with the next key as alt+key.
    ui.send(b"\x1b").await;
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    // Back in the list (its keys say so), with nothing installed.
    ui.wait_on_screen("close esc").await;
    assert!(!e.home.join(".local/bin/claude").exists());
}

// `telchar auth login` in a terminal, without a provider: the numbered
// list, then the provider's key read without echo.
#[tokio::test(flavor = "multi_thread")]
async fn auth_login_without_a_provider_picks_one_in_the_terminal() {
    let Some(path) = no_claude_path() else {
        return;
    };
    let e = Env::new();
    let Some(mut ui) = Ui::start_with(&e, "auth login", &[path]) else {
        return;
    };
    ui.wait_for("Provider to sign in to").await;
    ui.send(b"fireworks\r").await;
    ui.wait_for("Create a key at https://app.fireworks.ai/settings/users/api-keys")
        .await;
    ui.wait_for("Open it in the browser?").await;
    ui.send(b"n\r").await;
    ui.wait_for("API key for fireworks:").await;
    ui.send(PICKED_KEY.as_bytes()).await;
    ui.send(b"\r").await;
    ui.wait_for("Saved a key for fireworks").await;
    ui.read_to_end().await;
    let saved: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(e.data.join("telchar/auth.json")).unwrap())
            .unwrap();
    assert_eq!(saved["fireworks"]["key"], PICKED_KEY);
    assert!(!ui.screen.contains(PICKED_KEY), "the key was echoed");
}

// `/provider` lists the providers with their state, and `/model` lists the
// current provider's models with a row back to the providers.
#[tokio::test(flavor = "multi_thread")]
async fn the_provider_and_model_pickers_list_by_provider() {
    let e = Env::new();
    let m = Model::start(Script::new()).await;
    e.config(&m.url, json!({}));
    let Some(mut ui) = Ui::start(&e, "") else {
        return;
    };
    ui.wait_for("tab → Plan").await;
    ui.send(b"/provider\r").await;
    ui.wait_for("Providers").await;
    ui.wait_for("ready · configured · 2 models").await;
    // Esc alone, or the terminal reads it with the next key as alt+key.
    ui.send(b"\x1b").await;
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    ui.send(b"/model\r").await;
    ui.wait_for("Models · fake").await;
    ui.wait_for("fake/other").await;
    ui.wait_for("Switch provider").await;
    ui.send(b"\x1b").await;
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    ui.send(b"/provider fake\r").await;
    ui.wait_for("provider: fake").await;
    ui.quit().await;
}

/// `/effort` offers the levels the provider's API listed for the model
/// (kept in `live-models.json`), and says so for a model without any.
#[tokio::test(flavor = "multi_thread")]
async fn the_effort_picker_offers_the_levels_the_api_listed() {
    let e = Env::new();
    let m = Model::start(Script::new()).await;
    let key = "sk-ant-e2e-effort";
    e.config(
        &m.url,
        json!({
            "model": "anthropic/claude-future-9",
            "providers": {
                "fake": {"protocol": "openai-chat", "settings": {"baseURL": m.url, "apiKey": "k"},
                         "models": {"m": {}}},
                "anthropic": {"settings": {"baseURL": m.url, "apiKey": key}}
            }
        }),
    );
    let data = e.data.join("telchar");
    std::fs::create_dir_all(&data).unwrap();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    std::fs::write(
        data.join("live-models.json"),
        json!({"anthropic": {
            "account": telchar_core::providers::hosted::account(Some(key)),
            "baseURL": m.url,
            "fetched": now,
            "models": [
                {"id": "claude-future-9", "kind": "chat", "reasoning": true,
                 "efforts": ["low", "high", "xhigh"]},
                {"id": "claude-plain", "kind": "chat", "reasoning": false}
            ]
        }})
        .to_string(),
    )
    .unwrap();
    let Some(mut ui) = Ui::start(&e, "") else {
        return;
    };
    ui.wait_for("tab → Plan").await;
    ui.send(b"/effort\r").await;
    ui.wait_for("Effort · anthropic/claude-future-9").await;
    ui.wait_for("the provider's default").await;
    ui.wait_for("very thorough").await;
    ui.send(b"\x1b").await;
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    ui.send(b"/effort xhigh\r").await;
    ui.wait_for("model: anthropic/claude-future-9#xhigh").await;
    ui.send(b"/effort max\r").await;
    ui.wait_for("it offers low, high, xhigh, or default").await;
    ui.send(b"/model anthropic/claude-plain\r").await;
    ui.wait_for("model: anthropic/claude-plain").await;
    ui.send(b"/effort\r").await;
    ui.wait_for("has no effort levels").await;
    ui.quit().await;
}

/// Regression: an untested provider is no longer warned about, at start
/// or on switching models on it.
#[tokio::test(flavor = "multi_thread")]
async fn an_untested_provider_is_not_warned_about() {
    let e = Env::new();
    let m = Model::start(Script::new()).await;
    e.config(&m.url, json!({}));
    let Some(mut ui) = Ui::start(&e, "") else {
        return;
    };
    ui.wait_for("/help for commands").await;
    ui.send(b"/model fake/other\r").await;
    ui.wait_for("model: fake/other").await;
    // The notice came right after the welcome line, before any key was
    // read: by now it would be on screen.
    let shown = ui.term.screen().contents();
    let text: String = shown.lines().map(str::trim_end).collect();
    assert!(!text.contains("hasn't been tested"), "{shown}");
    assert!(!text.contains("provider-verified"), "{shown}");
    ui.quit().await;
}

// --- The local bus ---

/// A request from another session that makes a rule ask: the prompt says
/// who asks, and "allow for this session" is saved nowhere.
#[tokio::test(flavor = "multi_thread")]
async fn a_peers_permission_prompt_says_who_and_allows_for_the_session_only() {
    let e = Env::new();
    let m = Model::start(
        Script::new()
            .always("title", M::title(), Reply::text("Worker"))
            .then(
                "send",
                M::tools().and(M::prompt("ask the worker")).and(M::step(0)),
                Reply::call("bus_send", json!({"to": "worker", "body": "run the tests"})),
            )
            .then(
                "wait",
                M::tools().and(M::prompt("ask the worker")).and(M::step(1)),
                Reply::call("bus_wait", json!({"timeout": 60})),
            )
            .always(
                "report",
                M::tools().and(M::prompt("ask the worker")).and(M::step(2)),
                Reply::text("The worker answered."),
            )
            .then(
                "shell",
                M::tools().and(M::prompt("run the tests")).and(M::step(0)),
                Reply::call(
                    "shell",
                    json!({"command": "echo ran", "description": "run"}),
                ),
            )
            .always(
                "done",
                M::tools().and(M::prompt("run the tests")).and(M::step(1)),
                Reply::text("Tests ran."),
            ),
    )
    .await;
    e.config(
        &m.url,
        json!({"permissions": [{"action": "shell", "resource": "*", "effect": "ask"}]}),
    );
    let Some(mut ui) = Ui::start(&e, "") else {
        return;
    };
    ui.wait_for("/help for commands").await;
    ui.send(b"/bus name worker\r").await;
    ui.wait_for("now worker on the bus").await;
    let run = {
        let mut c = e.command(&["run", "--format", "json", "ask the worker"]);
        let child = c.spawn().unwrap();
        tokio::spawn(crate::harness::finish(child))
    };
    ui.wait_for("requested by").await;
    ui.wait_for("Yes, for this session").await;
    ui.send(b"2").await;
    let o = run.await.unwrap();
    o.ok();
    assert_eq!(o.text(), "The worker answered.");
    let results = crate::model::results(&m.by("report")[0]);
    assert!(results[1].contains("Tests ran."), "{results:?}");
    ui.quit().await;
    // Nothing was saved for the project.
    let list = e.run(&["permissions", "list"]).await;
    list.ok();
    assert!(!list.stdout.contains("echo"), "{}", list.both());
}

/// Regression (D101): `/bus share` and `/bus unshare` went with tailbus's
/// bridges: `/bus` says it has no such command and shows its help.
#[tokio::test(flavor = "multi_thread")]
async fn bus_share_and_unshare_are_unknown_bus_commands() {
    let e = Env::new();
    let m = Model::start(Script::new().titled("T")).await;
    e.config(&m.url, json!({}));
    let Some(mut ui) = Ui::start(&e, "") else {
        return;
    };
    ui.wait_for("/help for commands").await;
    ui.send(b"/bus share reviewer\r").await;
    ui.wait_for("/bus has no \"share\" command").await;
    ui.send(b"/bus unshare\r").await;
    ui.wait_for("/bus has no \"unshare\" command").await;
    assert!(!ui.screen.contains("Shared as"), "{}", ui.screen);
    // And `/bus` itself still answers.
    ui.send(b"/bus\r").await;
    ui.wait_for("On the bus as").await;
    ui.quit().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_run_asks_a_ui_session_over_the_bus_and_waits_for_its_answer() {
    let e = Env::new();
    let m = Model::start(
        Script::new()
            .always("title", M::title(), Reply::text("Title"))
            .then(
                "send",
                M::tools()
                    .and(M::prompt("ask the reviewer"))
                    .and(M::step(0)),
                Reply::call(
                    "bus_send",
                    json!({"to": "reviewer", "body": "please review add.sh"}),
                ),
            )
            .then(
                "wait",
                M::tools()
                    .and(M::prompt("ask the reviewer"))
                    .and(M::step(1)),
                Reply::call("bus_wait", json!({"timeout": 30})),
            )
            .always(
                "report",
                M::tools()
                    .and(M::prompt("ask the reviewer"))
                    .and(M::step(2)),
                Reply::text("The reviewer answered."),
            )
            .always(
                "review",
                M::tools().and(M::prompt("please review add.sh")),
                Reply::text("LGTM, ship it."),
            ),
    )
    .await;
    e.config(&m.url, json!({}));
    let Some(mut ui) = Ui::start(&e, "") else {
        return;
    };
    ui.wait_for("/help for commands").await;
    ui.send(b"/bus name reviewer\r").await;
    ui.wait_for("now reviewer on the bus").await;
    let o = e
        .run(&["run", "--format", "json", "ask the reviewer"])
        .await;
    o.ok();
    assert_eq!(o.text(), "The reviewer answered.");
    // What the run's tools said first: the scripted model answers the
    // same whether or not the run was on the bus, so a run that never sent
    // (#312: it gave up joining) shows here, not as a UI that drew nothing.
    let reported = m.by("report");
    let results = crate::model::results(&reported[0]);
    assert!(
        results.first().is_some_and(|r| r.contains("delivered")),
        "the run didn't deliver its request: {results:?}\n{}",
        o.both()
    );
    // A send's status is a snapshot, and the model is told where to look
    // again (#408).
    assert!(
        results
            .first()
            .is_some_and(|r| r.contains("look up its current state with bus_inbox with its id")),
        "{results:?}"
    );
    assert!(
        results.get(1).is_some_and(|r| r.contains("LGTM, ship it.")),
        "the run got no answer: {results:?}\n{}",
        o.both()
    );
    ui.wait_for("LGTM, ship it.").await;
    // The plan agent may look but not send.
    let plan = Model::start(
        Script::new()
            .always("title", M::title(), Reply::text("T"))
            .always(
                "look",
                M::tools().and(M::prompt("look around")),
                Reply::text("ok"),
            ),
    )
    .await;
    e.config(&plan.url, json!({}));
    let o = e
        .run(&["run", "--agent", "plan", "--format", "json", "look around"])
        .await;
    o.ok();
    let tools = crate::model::tools(&plan.by("look")[0]);
    assert!(tools.contains(&"bus_peers".to_string()), "{tools:?}");
    assert!(!tools.contains(&"bus_send".to_string()), "{tools:?}");
    ui.quit().await;
}

/// Regression (#407): answers already waiting when `bus_wait` ran were
/// returned by it and then each started a turn of its own, as duplicates.
/// Three requests, all three answers in before the first wait: the waits
/// return each once, and no answer starts a turn.
#[tokio::test(flavor = "multi_thread")]
async fn answers_bus_wait_returned_start_no_turn_of_their_own() {
    use telchar::core::bus::{client, Kind, SessionKind};
    let e = Env::new();
    let ready = e.root.join("answers-sent");
    let prompt = "collect the answers";
    let asks = ["q-one", "q-two", "q-three"];
    let mut script = Script::new().titled("Boss");
    for (i, q) in asks.iter().enumerate() {
        script = script.then(
            &format!("send-{i}"),
            M::tools().and(M::prompt(prompt)).and(M::step(i)),
            Reply::call("bus_send", json!({"to": "worker", "body": q})),
        );
    }
    // No wait runs until every answer was sent (bounded: 30 s).
    let hold = format!(
        "for i in $(seq 300); do [ -f '{}' ] && break; sleep 0.1; done",
        ready.display()
    );
    script = script.then(
        "hold",
        M::tools().and(M::prompt(prompt)).and(M::step(3)),
        Reply::call("shell", json!({"command": hold, "description": "wait"})),
    );
    for i in 0..asks.len() {
        script = script.then(
            &format!("wait-{i}"),
            M::tools().and(M::prompt(prompt)).and(M::step(4 + i)),
            Reply::call("bus_wait", json!({"timeout": 30})),
        );
    }
    let m = Model::start(
        script
            .always(
                "collected",
                M::tools().and(M::prompt(prompt)).and(M::step(7)),
                Reply::text("Collected all three."),
            )
            .always(
                "again",
                M::tools().and(M::prompt("answer to q-")),
                Reply::text("A second copy."),
            ),
    )
    .await;
    e.config(&m.url, json!({}));
    let Some(mut ui) = Ui::start(&e, "") else {
        return;
    };
    ui.wait_for("/help for commands").await;
    ui.send(b"/bus name boss\r").await;
    ui.wait_for("now boss on the bus").await;
    let worker = crate::headless::member(&e, "ses_worker", Some(SessionKind::Interactive)).await;
    worker
        .update(client::Change {
            name: Some("worker".into()),
            ..Default::default()
        })
        .await
        .unwrap();
    let mut rx = worker.incoming().unwrap();
    let answering = {
        let worker = worker.clone();
        let ready = ready.clone();
        tokio::spawn(async move {
            let mut got = Vec::new();
            while got.len() < 3 {
                let r = tokio::time::timeout(Duration::from_secs(60), rx.recv())
                    .await
                    .expect("three requests in time")
                    .expect("open");
                if r.kind == Kind::Request {
                    got.push(r);
                }
            }
            for r in &got {
                worker
                    .send(
                        "",
                        Kind::Response,
                        &format!("answer to {}", r.body),
                        Some(&r.id),
                        0,
                    )
                    .await
                    .unwrap();
                worker.ack(&r.id).await.unwrap();
            }
            // Delivered to the boss's session as they were sent.
            tokio::time::sleep(Duration::from_millis(500)).await;
            std::fs::write(&ready, "").unwrap();
        })
    };
    ui.send(format!("{prompt}\r").as_bytes()).await;
    // The hold is a plain loop, checked command by command: nothing asks.
    ui.wait_for("Collected all three.").await;
    tokio::time::timeout(Duration::from_secs(60), answering)
        .await
        .expect("answered in time")
        .unwrap();
    // Each answer reached the model once, through the waits.
    let results = crate::model::results(&m.by("collected")[0]).join("\n");
    for q in asks {
        let a = format!("answer to {q}");
        assert_eq!(results.matches(&a).count(), 1, "{a}: {results}");
    }
    // And none starts a turn afterwards.
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert!(
        m.by("again").is_empty(),
        "an answer bus_wait returned started a turn: {:?}",
        m.by("again")
            .iter()
            .map(crate::model::prompt)
            .collect::<Vec<_>>()
    );
    assert!(!ui.screen.contains("A second copy."), "{}", ui.screen);
    ui.quit().await;
}

/// #512: the local bus follows the tab shown, also to a tab already
/// open; a turn ending in a tab not shown leaves it there; and it goes on
/// taking messages once the tab Telchar started in is closed. A request
/// to the shown tab's name starts its turn there, and is answered.
#[tokio::test(flavor = "multi_thread")]
async fn the_bus_follows_the_tab_shown_after_the_first_tab_closes() {
    let e = Env::new();
    let job = |name: &str, prompt: &str, reply: &str| {
        (
            name.to_string(),
            M::tools().and(M::prompt(prompt)),
            Reply::text(reply),
        )
    };
    let mut script = Script::new()
        .titled("T")
        .always(
            "check",
            M::tools().and(M::prompt("run the check")).and(M::step(0)),
            Reply::call(
                "shell",
                json!({"command": "cat gate.fifo", "description": "Check"}),
            ),
        )
        .always(
            "checked",
            M::tools().and(M::prompt("run the check")).and(M::step(1)),
            Reply::text("Check ran."),
        );
    for (name, when, reply) in [
        job("hi", "say hi", "Hi there."),
        job("yo", "say yo", "Yo there."),
        job("first", "first job", "First job done."),
        job("second", "second job", "Second job done."),
        job("third", "third job", "Third job done."),
    ] {
        script = script.always(&name, when, reply);
    }
    let m = Model::start(script).await;
    e.config(
        &m.url,
        json!({"permissions": [{"action": "shell", "resource": "*", "effect": "allow"}]}),
    );
    // The check's turn waits on its command reading this until the test
    // writes to it.
    let gate = e.project.join("gate.fifo");
    let made = std::process::Command::new("mkfifo")
        .arg(&gate)
        .status()
        .unwrap();
    assert!(made.success());
    let Some(mut ui) = Ui::start(&e, "") else {
        return;
    };
    ui.wait_for("/help for commands").await;
    ui.send(b"say hi\r").await;
    ui.wait_for("Hi there.").await;
    ui.wait_idle().await;
    ui.send(b"/bus name first\r").await;
    ui.wait_for("now first on the bus").await;
    ui.send(b"/new\r").await;
    ui.wait_for("new session").await;
    ui.send(b"say yo\r").await;
    ui.wait_for("Yo there.").await;
    ui.wait_idle().await;
    ui.send(b"/bus name second\r").await;
    ui.wait_for("now second on the bus").await;
    let sender = crate::headless::member(
        &e,
        "ses_sender",
        Some(telchar::core::bus::SessionKind::Interactive),
    )
    .await;
    let ask = |sender: &telchar::core::bus::Bus, to: &'static str, body: &'static str| {
        let sender = sender.clone();
        async move {
            let id = crate::headless::send(&sender, to, body).await;
            crate::headless::response(&sender, &id).await
        }
    };
    // Back to the first tab (Ctrl+X 1): the bus follows it there.
    ui.send(b"\x181").await;
    ui.wait_on_screen("Hi there.").await;
    ui.wait_gone("Yo there.").await;
    assert_eq!(ask(&sender, "first", "first job").await, "First job done.");
    ui.wait_on_screen("First job done.").await;
    ui.wait_idle().await;
    // A turn of the first tab ends while the second is shown (Ctrl+X 2):
    // the bus stays on the second.
    ui.send(b"run the check\r").await;
    ui.wait_for("Running a command").await;
    ui.send(b"\x182").await;
    ui.wait_on_screen("Yo there.").await;
    let opened = tokio::time::timeout(
        Duration::from_secs(30),
        tokio::task::spawn_blocking(move || std::fs::write(gate, "go\n")),
    )
    .await;
    assert!(
        matches!(opened, Ok(Ok(Ok(())))),
        "the command never read the gate"
    );
    // The first tab is marked unread: its turn ended.
    ui.wait_on_screen("•").await;
    assert_eq!(
        ask(&sender, "second", "second job").await,
        "Second job done."
    );
    ui.wait_on_screen("Second job done.").await;
    ui.wait_idle().await;
    // Close the first tab (Ctrl+X 1, Ctrl+X w): the second is shown, and
    // the bus is on it.
    ui.send(b"\x181").await;
    ui.wait_on_screen("Check ran.").await;
    ui.send(b"\x18w").await;
    ui.wait_on_screen("Second job done.").await;
    assert_eq!(ask(&sender, "second", "third job").await, "Third job done.");
    ui.wait_on_screen("Third job done.").await;
    ui.quit().await;
}

/// A fifo in the project that a scripted `cat gate.fifo` waits on.
fn gate(e: &Env) -> std::path::PathBuf {
    let gate = e.project.join("gate.fifo");
    let made = std::process::Command::new("mkfifo")
        .arg(&gate)
        .status()
        .unwrap();
    assert!(made.success());
    gate
}

/// Let whatever reads `gate` go, without waiting for a reader: nothing
/// happens when nobody reads it.
fn release_gate(gate: &std::path::Path) {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    #[cfg(target_os = "macos")]
    const NONBLOCK: i32 = 0x0004;
    #[cfg(not(target_os = "macos"))]
    const NONBLOCK: i32 = 0o4000;
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .write(true)
        .custom_flags(NONBLOCK)
        .open(gate)
    {
        let _ = f.write_all(b"go\n");
    }
}

/// Let the command waiting on `gate` go: opening it for writing waits
/// for the command to read it.
async fn open_gate(gate: std::path::PathBuf) {
    let opened = tokio::time::timeout(
        Duration::from_secs(30),
        tokio::task::spawn_blocking(move || std::fs::write(gate, "go\n")),
    )
    .await;
    assert!(
        matches!(opened, Ok(Ok(Ok(())))),
        "the command never read the gate"
    );
}

/// Two tabs, named `first` (the tab Telchar started in) and `second` on
/// the bus, the second shown, with `script`'s `say hi` and `say yo`.
async fn two_bus_tabs(e: &Env) -> Option<Ui> {
    let mut ui = Ui::start(e, "")?;
    ui.wait_for("/help for commands").await;
    ui.send(b"say hi\r").await;
    ui.wait_for("Hi there.").await;
    ui.wait_idle().await;
    ui.send(b"/bus name first\r").await;
    ui.wait_for("now first on the bus").await;
    ui.send(b"/new\r").await;
    ui.wait_for("new session").await;
    ui.send(b"say yo\r").await;
    ui.wait_for("Yo there.").await;
    ui.wait_idle().await;
    ui.send(b"/bus name second\r").await;
    ui.wait_for("now second on the bus").await;
    Some(ui)
}

/// `say hi` and `say yo` for [`two_bus_tabs`], with `more`.
fn two_bus_tabs_script(more: Script) -> Script {
    more.titled("T")
        .always(
            "hi",
            M::tools().and(M::prompt("say hi")),
            Reply::text("Hi there."),
        )
        .always(
            "yo",
            M::tools().and(M::prompt("say yo")),
            Reply::text("Yo there."),
        )
}

/// #512: a bus request whose turn runs in the second tab is answered once,
/// though you switch to the first tab while it runs: the member stays on
/// the second tab's session until that turn ends, since the broker takes
/// an answer only from the session asked. A request to the first tab sent
/// meanwhile waits, and runs there once the member has moved.
#[tokio::test(flavor = "multi_thread")]
async fn a_bus_request_running_in_a_tab_left_is_answered_once() {
    let e = Env::new();
    let m = Model::start(two_bus_tabs_script(
        Script::new()
            .always(
                "check",
                M::tools().and(M::prompt("run the check")).and(M::step(0)),
                Reply::call(
                    "shell",
                    json!({"command": "cat gate.fifo", "description": "Check"}),
                ),
            )
            .always(
                "checked",
                M::tools().and(M::prompt("run the check")).and(M::step(1)),
                Reply::text("Check ran."),
            )
            .always(
                "first",
                M::tools().and(M::prompt("first job")),
                Reply::text("First job done."),
            ),
    ))
    .await;
    e.config(
        &m.url,
        json!({"permissions": [{"action": "shell", "resource": "*", "effect": "allow"}]}),
    );
    let gate = gate(&e);
    let Some(mut ui) = two_bus_tabs(&e).await else {
        return;
    };
    let sender = crate::headless::member(
        &e,
        "ses_sender",
        Some(telchar::core::bus::SessionKind::Interactive),
    )
    .await;
    let check = crate::headless::send(&sender, "second", "run the check").await;
    ui.wait_for("Running a command").await;
    // To the first tab (Ctrl+X 1) while the request's turn runs.
    ui.send(b"\x181").await;
    ui.wait_on_screen("Hi there.").await;
    ui.wait_gone("Yo there.").await;
    let first = crate::headless::send(&sender, "first", "first job").await;
    open_gate(gate).await;
    assert_eq!(
        crate::headless::response(&sender, &check).await,
        "Check ran."
    );
    assert_eq!(
        crate::headless::response(&sender, &first).await,
        "First job done."
    );
    ui.wait_on_screen("First job done.").await;
    ui.wait_idle().await;
    ui.quit().await;
    // Answered once: nothing more came for it.
    assert!(
        sender
            .wait(Duration::from_secs(2), Some(&check))
            .await
            .is_none(),
        "a second answer to the request"
    );
    assert_eq!(m.by("first").len(), 1, "the first tab's request ran once");
}

/// #512: a turn's `bus_send` and `bus_wait` go as its own session though
/// another tab is shown meanwhile: the request goes from the second tab,
/// and its answer reaches that turn's wait, not a turn in the first tab.
/// A turn in the first tab meanwhile, whose session the member isn't on,
/// is refused the bus rather than sending as the second tab.
#[tokio::test(flavor = "multi_thread")]
async fn a_turn_in_a_tab_left_sends_and_waits_as_its_session() {
    let e = Env::new();
    let ready = e.root.join("ready");
    let m = Model::start(two_bus_tabs_script(
        Script::new()
            .always(
                "hold",
                M::tools().and(M::prompt("ask the worker")).and(M::step(0)),
                Reply::call(
                    "shell",
                    json!({"command": "cat gate.fifo", "description": "Hold"}),
                ),
            )
            .always(
                "send",
                M::tools().and(M::prompt("ask the worker")).and(M::step(1)),
                Reply::call("bus_send", json!({"to": "worker", "body": "the numbers"})),
            )
            .always(
                "wait",
                M::tools().and(M::prompt("ask the worker")).and(M::step(2)),
                Reply::call("bus_wait", json!({"timeout": 20})),
            )
            .always(
                "report",
                M::tools().and(M::prompt("ask the worker")).and(M::step(3)),
                Reply::text("The worker answered."),
            )
            .always(
                "stray",
                M::tools().and(M::prompt("answer to the numbers")),
                Reply::text("A turn for the answer."),
            )
            .always(
                "here",
                M::tools().and(M::prompt("send from here")).and(M::step(0)),
                Reply::call(
                    "bus_send",
                    json!({"to": "worker", "body": "from the first tab"}),
                ),
            )
            .always(
                "here-done",
                M::tools().and(M::prompt("send from here")).and(M::step(1)),
                Reply::text("Tried to send."),
            ),
    ))
    .await;
    e.config(
        &m.url,
        json!({"permissions": [{"action": "shell", "resource": "*", "effect": "allow"}]}),
    );
    let gate = gate(&e);
    let Some(mut ui) = two_bus_tabs(&e).await else {
        return;
    };
    let answering = bus_worker(&e, 1, ready).await;
    ui.send(b"ask the worker\r").await;
    ui.wait_for("Running a command").await;
    // To the first tab (Ctrl+X 1); the second tab's turn goes on.
    ui.send(b"\x181").await;
    ui.wait_on_screen("Hi there.").await;
    ui.wait_gone("Yo there.").await;
    ui.send(b"send from here\r").await;
    ui.wait_for("Tried to send.").await;
    ui.wait_idle().await;
    let tried = crate::model::results(&m.by("here-done")[0]);
    assert!(
        tried
            .first()
            .is_some_and(|r| r.contains("isn't on the local bus right now")),
        "{tried:?}"
    );
    open_gate(gate).await;
    tokio::time::timeout(Duration::from_secs(60), answering)
        .await
        .expect("the worker answered in time")
        .unwrap();
    // The second tab is marked unread once its turn ended.
    ui.wait_on_screen("•").await;
    ui.quit().await;
    let reported = m.by("report");
    assert_eq!(reported.len(), 1, "the turn ended once");
    let results = crate::model::results(&reported[0]);
    assert!(
        results.iter().any(|r| r.contains("answer to the numbers")),
        "the wait didn't get the answer: {results:?}"
    );
    assert!(
        m.by("stray").is_empty(),
        "the answer started a turn elsewhere"
    );
}

/// The script lines for a bus request `run the check` that holds its turn
/// on the gate, and `second job`, with `more`.
fn held_request_script(more: Script) -> Script {
    two_bus_tabs_script(
        more.always(
            "check",
            M::tools().and(M::prompt("run the check")).and(M::step(0)),
            Reply::call(
                "shell",
                json!({"command": "cat gate.fifo", "description": "Check"}),
            ),
        )
        .always(
            "checked",
            M::tools().and(M::prompt("run the check")).and(M::step(1)),
            Reply::text("Check ran."),
        )
        .always(
            "second",
            M::tools().and(M::prompt("second job")),
            Reply::text("Second job done."),
        )
        .always(
            "first",
            M::tools().and(M::prompt("first job")),
            Reply::text("First job done."),
        ),
    )
}

/// [`two_bus_tabs`] with a sender on the bus, which has sent the second
/// tab `run the check`, whose turn holds there on the gate, and the first
/// tab shown: the request's id, the sender and the UI.
async fn held_in_second_tab(e: &Env) -> Option<(Ui, telchar::core::bus::Bus, String)> {
    let mut ui = two_bus_tabs(e).await?;
    let sender = crate::headless::member(
        e,
        "ses_sender",
        Some(telchar::core::bus::SessionKind::Interactive),
    )
    .await;
    let check = crate::headless::send(&sender, "second", "run the check").await;
    ui.wait_for("Running a command").await;
    ui.send(b"\x181").await;
    ui.wait_on_screen("Hi there.").await;
    ui.wait_gone("Yo there.").await;
    Some((ui, sender, check))
}

/// The config for these tests: the shell allowed.
fn shell_allowed(e: &Env, m: &Model) {
    e.config(
        &m.url,
        json!({"permissions": [{"action": "shell", "resource": "*", "effect": "allow"}]}),
    );
}

/// #512, the review's case: a request to the second tab's session, sent
/// while that tab's turn holds the member and the first tab is shown,
/// isn't lost: it's kept for the second tab, and runs there once that tab
/// is shown again and its turn is over, answered once.
#[tokio::test(flavor = "multi_thread")]
async fn a_request_to_a_tab_left_waits_for_it() {
    let e = Env::new();
    let m = Model::start(held_request_script(Script::new())).await;
    shell_allowed(&e, &m);
    let gate = gate(&e);
    let Some((mut ui, sender, check)) = held_in_second_tab(&e).await else {
        return;
    };
    let second = crate::headless::send(&sender, "second", "second job").await;
    // Kept for the second tab, while its turn still holds the member.
    ui.wait_for("(request) waits, for tab").await;
    ui.send(b"\x182").await;
    ui.wait_on_screen("Yo there.").await;
    open_gate(gate).await;
    assert_eq!(
        crate::headless::response(&sender, &check).await,
        "Check ran."
    );
    ui.wait_on_screen("Second job done.").await;
    assert_eq!(
        crate::headless::response(&sender, &second).await,
        "Second job done."
    );
    ui.wait_idle().await;
    ui.quit().await;
    assert_eq!(m.by("second").len(), 1, "it ran once");
}

/// #512: a cancel of a bus request whose turn runs in a tab not shown stops
/// that turn at once, as a tailbus cancel does (#510).
#[tokio::test(flavor = "multi_thread")]
async fn a_cancel_stops_a_bus_turn_in_a_tab_left() {
    let e = Env::new();
    let m = Model::start(held_request_script(Script::new())).await;
    shell_allowed(&e, &m);
    let gate = gate(&e);
    let Some((mut ui, sender, check)) = held_in_second_tab(&e).await else {
        return;
    };
    sender.cancel(&check).await.unwrap();
    ui.wait_for("called off its request; stopping its turn")
        .await;
    // Let the command go, if anything still reads the gate: a turn that
    // went on would end now, with its second step.
    release_gate(&gate);
    ui.send(b"\x182").await;
    ui.wait_on_screen("Yo there.").await;
    ui.wait_idle().await;
    ui.quit().await;
    assert!(m.by("checked").is_empty(), "the turn went on");
}

/// The test's own bus broker (`e`'s bus folder, never the user's), stopped
/// until dropped: a broker slow to answer.
struct Paused(i32);

impl Paused {
    fn broker(e: &Env) -> Paused {
        let dir = e.root.join("bus");
        let reg: serde_json::Value =
            serde_json::from_slice(&std::fs::read(dir.join("bus.json")).unwrap()).unwrap();
        let pid = reg["pid"].as_i64().unwrap() as i32;
        assert!(pid > 1, "{reg}");
        // Only the broker this test started.
        let cmd = std::process::Command::new("ps")
            .args(["-o", "command=", "-p", &pid.to_string()])
            .output()
            .unwrap();
        let cmd = String::from_utf8_lossy(&cmd.stdout);
        assert!(
            cmd.contains("__busd") && cmd.contains(&*dir.to_string_lossy()),
            "{cmd}"
        );
        // If this test is killed while the broker is stopped, a safety
        // net outside it lets the broker go after 15 seconds, if that pid
        // is still the same process (same start time).
        let started = std::process::Command::new("ps")
            .args(["-o", "lstart=", "-p", &pid.to_string()])
            .output()
            .unwrap();
        let started = String::from_utf8_lossy(&started.stdout).trim().to_string();
        assert!(!started.is_empty());
        {
            use std::os::unix::process::CommandExt;
            let mut net = std::process::Command::new("/bin/sh");
            net.args([
                "-c",
                r#"sleep 15; [ "$(ps -o lstart= -p "$1" | sed 's/^ *//;s/ *$//')" = "$2" ] && kill -CONT "$1""#,
                "sh",
                &pid.to_string(),
                &started,
            ])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
            // SAFETY: setsid is async-signal-safe. Its own session, so a
            // signal to the test's process group doesn't end it.
            unsafe {
                net.pre_exec(|| {
                    libc::setsid();
                    Ok(())
                });
            }
            let child = net.spawn().unwrap();
            // Reaped when it ends, if the test is still here.
            std::thread::spawn(move || {
                let mut child = child;
                let _ = child.wait();
            });
        }
        // SAFETY: a signal to the test's own child process.
        assert_eq!(unsafe { libc::kill(pid, libc::SIGSTOP) }, 0);
        Paused(pid)
    }
}

impl Drop for Paused {
    fn drop(&mut self) {
        // SAFETY: as above.
        unsafe { libc::kill(self.0, libc::SIGCONT) };
    }
}

/// #520: Esc on a turn that sent headless agents requests, and a switch
/// of tab at once: the stop lets the bus go to the tab switched to, but
/// every one of the turn's requests is called off, as the stopped tab's
/// session, ahead of the move. Before, the cancels went on their own, and
/// those after the move went as the other tab, which the bus refused, so
/// the agent kept working on them.
#[tokio::test(flavor = "multi_thread")]
async fn a_stop_then_a_switch_calls_off_all_the_turns_requests() {
    use telchar::core::bus::{client, Kind, SessionKind};
    const JOBS: usize = 6;
    let mut script = Script::new();
    for step in 0..JOBS {
        script = script.always(
            &format!("send-{step}"),
            M::tools().and(M::prompt("run the jobs")).and(M::step(step)),
            Reply::call(
                "bus_send",
                json!({"to": "worker", "body": format!("job {step}")}),
            ),
        );
    }
    let script = script
        .always(
            "hold",
            M::tools().and(M::prompt("run the jobs")).and(M::step(JOBS)),
            Reply::call(
                "shell",
                json!({"command": "cat gate.fifo", "description": "Hold"}),
            ),
        )
        .always(
            "held",
            M::tools()
                .and(M::prompt("run the jobs"))
                .and(M::step(JOBS + 1)),
            Reply::text("Jobs ran."),
        );
    let e = Env::new();
    let m = Model::start(two_bus_tabs_script(script)).await;
    shell_allowed(&e, &m);
    let gate = gate(&e);
    let Some(mut ui) = two_bus_tabs(&e).await else {
        return;
    };
    let worker = crate::headless::member(&e, "ses_worker", Some(SessionKind::Headless)).await;
    worker
        .update(client::Change {
            name: Some("worker".into()),
            ..Default::default()
        })
        .await
        .unwrap();
    let mut rx = worker.incoming().unwrap();
    ui.send(b"run the jobs\r").await;
    let mut jobs = Vec::new();
    while jobs.len() < JOBS {
        let r = tokio::time::timeout(Duration::from_secs(30), rx.recv())
            .await
            .expect("the jobs in time")
            .expect("open");
        if r.kind == Kind::Request {
            jobs.push(r.id);
        }
    }
    ui.wait_for("running a command").await;
    // Esc, and straight to the first tab (Ctrl+X 1), while the broker is
    // slow (stopped for a moment): the cancels and the move both wait for
    // it, and reach it in the order they were sent.
    {
        let _slow = Paused::broker(&e);
        ui.send(b"\x1b\x181").await;
        ui.wait_on_screen("Hi there.").await;
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    let mut called = Vec::new();
    while called.len() < jobs.len() {
        let Ok(Some(c)) = tokio::time::timeout(Duration::from_secs(15), rx.recv()).await else {
            break;
        };
        if c.kind == Kind::Cancel {
            called.extend(c.reply_to);
        }
    }
    called.sort();
    jobs.sort();
    assert_eq!(called, jobs, "not every request was called off");
    release_gate(&gate);
    ui.quit().await;
    assert!(m.by("held").is_empty(), "the turn went on");
}

/// #527: closing a tab whose turn is running calls off the requests that
/// turn sent headless agents, as Esc does, as that tab's session, before
/// the bus moves to the tab shown; an earlier turn's request goes on.
/// Before, the turn stopped and the agent kept working for nobody.
#[tokio::test(flavor = "multi_thread")]
async fn closing_a_tab_calls_off_its_running_turns_requests() {
    use telchar::core::bus::{client, Kind, SessionKind};
    let script = Script::new()
        .always(
            "early-send",
            M::tools().and(M::prompt("send early")).and(M::step(0)),
            Reply::call("bus_send", json!({"to": "worker", "body": "early job"})),
        )
        .always(
            "early-sent",
            M::tools().and(M::prompt("send early")).and(M::step(1)),
            Reply::text("Early sent."),
        )
        .always(
            "send",
            M::tools().and(M::prompt("run the job")).and(M::step(0)),
            Reply::call("bus_send", json!({"to": "worker", "body": "job now"})),
        )
        .always(
            "hold",
            M::tools().and(M::prompt("run the job")).and(M::step(1)),
            Reply::call(
                "shell",
                json!({"command": "cat gate.fifo", "description": "Hold"}),
            ),
        )
        .always(
            "held",
            M::tools().and(M::prompt("run the job")).and(M::step(2)),
            Reply::text("Job ran."),
        );
    let e = Env::new();
    let m = Model::start(two_bus_tabs_script(script)).await;
    shell_allowed(&e, &m);
    let gate = gate(&e);
    let Some(mut ui) = two_bus_tabs(&e).await else {
        return;
    };
    let worker = crate::headless::member(&e, "ses_worker", Some(SessionKind::Headless)).await;
    worker
        .update(client::Change {
            name: Some("worker".into()),
            ..Default::default()
        })
        .await
        .unwrap();
    let mut rx = worker.incoming().unwrap();
    async fn request(
        rx: &mut tokio::sync::mpsc::UnboundedReceiver<telchar::core::bus::Message>,
    ) -> telchar::core::bus::Message {
        loop {
            let r = tokio::time::timeout(Duration::from_secs(30), rx.recv())
                .await
                .expect("the request in time")
                .expect("open");
            if r.kind == Kind::Request {
                return r;
            }
        }
    }
    ui.send(b"send early\r").await;
    let early = request(&mut rx).await;
    assert_eq!(early.body, "early job");
    ui.wait_for("Early sent.").await;
    ui.wait_idle().await;
    ui.send(b"run the job\r").await;
    let now = request(&mut rx).await;
    assert_eq!(now.body, "job now");
    ui.wait_for("running a command").await;
    // Close it (Ctrl+X w): the first tab is shown at once.
    ui.send(b"\x18w").await;
    ui.wait_on_screen("Hi there.").await;
    let mut called = Vec::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    // Every cancel that comes, until a second after the first.
    while let Ok(Some(c)) = tokio::time::timeout_at(deadline, rx.recv()).await {
        if c.kind == Kind::Cancel {
            called.extend(c.reply_to);
            let _ = tokio::time::timeout(Duration::from_secs(1), async {
                while let Some(c) = rx.recv().await {
                    if c.kind == Kind::Cancel {
                        called.extend(c.reply_to.clone());
                    }
                }
            })
            .await;
            break;
        }
    }
    assert_eq!(
        called,
        std::slice::from_ref(&now.id),
        "the running turn's request alone"
    );
    ui.wait_for("cancelled the closed tab's request to headless agents")
        .await;
    release_gate(&gate);
    ui.quit().await;
    assert!(m.by("held").is_empty(), "the turn went on");
}

/// #512: a bus turn its request's sender cancelled stops without holding
/// what waits behind it: the next request starts at once, with no `/bus
/// resume`, as only a stop of your own holds them.
#[tokio::test(flavor = "multi_thread")]
async fn a_bus_cancel_holds_nothing_back() {
    let e = Env::new();
    let m = Model::start(held_request_script(Script::new())).await;
    shell_allowed(&e, &m);
    let _gate = gate(&e);
    let Some(mut ui) = two_bus_tabs(&e).await else {
        return;
    };
    let sender = crate::headless::member(
        &e,
        "ses_sender",
        Some(telchar::core::bus::SessionKind::Interactive),
    )
    .await;
    let check = crate::headless::send(&sender, "second", "run the check").await;
    ui.wait_for("Running a command").await;
    let second = crate::headless::send(&sender, "second", "second job").await;
    sender.cancel(&check).await.unwrap();
    assert_eq!(
        crate::headless::response(&sender, &second).await,
        "Second job done."
    );
    ui.wait_idle().await;
    ui.quit_reading().await;
    assert!(!ui.screen.contains("/bus resume"), "it held what waited");
}

/// #512: an agent serving a request a background tab's turn sent asks now,
/// in the tab shown, saying which tab's request it's about; the answer goes
/// back, and that turn gets the agent's answer.
#[tokio::test(flavor = "multi_thread")]
async fn an_ask_about_a_tab_lefts_request_is_shown_now() {
    use telchar::core::bus::{client, Kind, SessionKind};
    let e = Env::new();
    let m = Model::start(two_bus_tabs_script(
        Script::new()
            .always(
                "hold",
                M::tools().and(M::prompt("ask the worker")).and(M::step(0)),
                Reply::call(
                    "shell",
                    json!({"command": "cat gate.fifo", "description": "Hold"}),
                ),
            )
            .always(
                "send",
                M::tools().and(M::prompt("ask the worker")).and(M::step(1)),
                Reply::call("bus_send", json!({"to": "worker", "body": "deploy it"})),
            )
            .always(
                "wait",
                M::tools().and(M::prompt("ask the worker")).and(M::step(2)),
                Reply::call("bus_wait", json!({"timeout": 30})),
            )
            .always(
                "report",
                M::tools().and(M::prompt("ask the worker")).and(M::step(3)),
                Reply::text("The worker answered."),
            ),
    ))
    .await;
    shell_allowed(&e, &m);
    let gate = gate(&e);
    let Some(mut ui) = two_bus_tabs(&e).await else {
        return;
    };
    let worker = crate::headless::member(&e, "ses_worker", Some(SessionKind::Headless)).await;
    worker
        .update(client::Change {
            name: Some("worker".into()),
            ..Default::default()
        })
        .await
        .unwrap();
    let mut rx = worker.incoming().unwrap();
    let serving = tokio::spawn(async move {
        let r = loop {
            let r = tokio::time::timeout(Duration::from_secs(60), rx.recv())
                .await
                .expect("the request in time")
                .expect("open");
            if r.kind == Kind::Request {
                break r;
            }
        };
        let body = json!({"type": "permission", "action": "shell",
                          "resources": ["make deploy"], "title": "Run make deploy"});
        let sent = worker
            .send("", Kind::Ask, &body.to_string(), Some(&r.id), 0)
            .await
            .unwrap();
        let ask = sent[0]["id"].as_str().unwrap().to_string();
        let answer = worker
            .wait(Duration::from_secs(60), Some(&ask))
            .await
            .expect("an answer to the ask");
        worker
            .send("", Kind::Response, "deployed", Some(&r.id), 0)
            .await
            .unwrap();
        worker.ack(&r.id).await.unwrap();
        answer.body
    });
    ui.send(b"ask the worker\r").await;
    ui.wait_for("Running a command").await;
    ui.send(b"\x181").await;
    ui.wait_on_screen("Hi there.").await;
    ui.wait_gone("Yo there.").await;
    open_gate(gate).await;
    ui.wait_for("asks you something about the request, for tab")
        .await;
    // The prompt itself says which work it's about.
    ui.wait_for("working on the request of tab").await;
    ui.wait_for("Run make deploy").await;
    ui.send(b"\r").await;
    let answer = tokio::time::timeout(Duration::from_secs(60), serving)
        .await
        .expect("the worker done in time")
        .unwrap();
    assert!(answer.contains("once"), "{answer}");
    ui.wait_on_screen("•").await;
    ui.quit().await;
    let reported = m.by("report");
    assert_eq!(reported.len(), 1, "the turn ended once");
    let results = crate::model::results(&reported[0]);
    assert!(
        results.iter().any(|r| r.contains("deployed")),
        "{results:?}"
    );
}

/// #512: a request waiting for a tab that is then closed goes back to the
/// bus, and comes again with its session: reopened, the tab runs it, once.
#[tokio::test(flavor = "multi_thread")]
async fn a_request_for_a_closed_tab_comes_again_with_it() {
    let e = Env::new();
    let m = Model::start(held_request_script(Script::new())).await;
    shell_allowed(&e, &m);
    let _gate = gate(&e);
    let Some((mut ui, sender, check)) = held_in_second_tab(&e).await else {
        return;
    };
    let second = crate::headless::send(&sender, "second", "second job").await;
    // Back to the second tab, and close it (Ctrl+X 2, Ctrl+X w): its turn
    // stops, and its request is told so.
    ui.send(b"\x182").await;
    ui.wait_on_screen("Yo there.").await;
    ui.send(b"\x18w").await;
    ui.wait_on_screen("Hi there.").await;
    assert_eq!(
        crate::headless::response(&sender, &check).await,
        "The session's user stopped this request before it finished."
    );
    // The bus is on the first tab once the closed tab's turn has stopped:
    // a request to it is answered.
    assert_eq!(
        crate::headless::request(&sender, "first", "first job").await,
        "First job done."
    );
    ui.wait_idle().await;
    // Reopen it (Ctrl+X Shift+T): the request waiting for it runs there.
    ui.send(b"\x18T").await;
    ui.wait_on_screen("Second job done.").await;
    assert_eq!(
        crate::headless::response(&sender, &second).await,
        "Second job done."
    );
    ui.wait_idle().await;
    ui.quit().await;
    assert_eq!(m.by("second").len(), 1, "it ran once");
}

/// The session ids of the open tabs Telchar keeps, in order.
fn kept_sessions(e: &Env) -> Vec<String> {
    let text = std::fs::read_to_string(e.data.join("telchar/tui-tabs.json")).unwrap_or_default();
    text.split("\"sessionID\"")
        .skip(1)
        .filter_map(|r| r.split('"').nth(1).map(str::to_string))
        .collect()
}

/// A session on the world's bus as `session`, which doesn't come back
/// once its broker has gone.
async fn impostor(e: &Env, session: &str) -> telchar::core::bus::Bus {
    use telchar::core::bus::{self as lbus, client};
    let m = client::session_member(
        session,
        Some("other"),
        "/elsewhere",
        "build",
        "fake/m",
        true,
    );
    let b = lbus::Bus::join(
        m,
        client::Options {
            start: false,
            reconnect: false,
            dir: Some(e.root.join("bus")),
            ..Default::default()
        },
    );
    assert!(
        matches!(b.ready(Duration::from_secs(30)).await, lbus::Joined::On(_)),
        "the impostor couldn't join"
    );
    b
}

/// The UI's bus member's move to the second tab, refused while another
/// Telchar has that session on the bus: the UI says so and stays on the
/// first tab's session. Then the session is free again. Either the
/// impostor leaves, and a request to the first tab sent meanwhile has
/// waited for it, and the next switch moves the member; or
/// (`kill_broker`) the broker goes, as when a newer Telchar replaces it,
/// and on the new one the UI moves at once, with no switch.
async fn refused_move(kill_broker: bool) {
    let e = Env::new();
    let m = Model::start(held_request_script(Script::new())).await;
    shell_allowed(&e, &m);
    let Some(mut ui) = two_bus_tabs(&e).await else {
        return;
    };
    let second_session = kept_sessions(&e)[1].clone();
    let sender = crate::headless::member(
        &e,
        "ses_sender",
        Some(telchar::core::bus::SessionKind::Interactive),
    )
    .await;
    // To the first tab: the member follows it there.
    ui.send(b"\x181").await;
    ui.wait_on_screen("Hi there.").await;
    ui.wait_gone("Yo there.").await;
    assert_eq!(
        crate::headless::request(&sender, "first", "first job").await,
        "First job done."
    );
    ui.wait_idle().await;
    // Another Telchar takes the second tab's session onto the bus, and the
    // move back there is refused.
    let other = impostor(&e, &second_session).await;
    ui.send(b"\x182").await;
    ui.wait_on_screen("Yo there.").await;
    ui.wait_for("couldn't take Telchar's place on the bus")
        .await;
    if kill_broker {
        let reg = std::fs::read_to_string(e.root.join("bus/bus.json")).unwrap();
        let pid = serde_json::from_str::<serde_json::Value>(&reg).unwrap()["pid"]
            .as_i64()
            .unwrap() as i32;
        extern "C" {
            fn kill(pid: i32, sig: i32) -> i32;
        }
        unsafe { kill(pid, 9) };
        drop(other);
    } else {
        // A request to the first tab waits for it, and runs there once
        // it's shown.
        let first = crate::headless::send(&sender, "first", "first job").await;
        ui.wait_for("(request) waits, for tab").await;
        ui.send(b"\x181").await;
        ui.wait_on_screen("Hi there.").await;
        assert_eq!(
            crate::headless::response(&sender, &first).await,
            "First job done."
        );
        ui.wait_idle().await;
        drop(other);
        // Once the broker has seen it go: a switch before that is refused
        // again, and the next try is 30 seconds later.
        tokio::time::timeout(Duration::from_secs(10), async {
            while sender
                .peers()
                .await
                .unwrap()
                .iter()
                .any(|p| p.session == second_session)
            {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the other session left the bus");
        // Back to the second tab: the move is made.
        ui.send(b"\x182").await;
        ui.wait_on_screen("Yo there.").await;
    }
    // The second tab's messages come (the sender may need a moment on a
    // new broker), well before the wait for a refused move is over.
    let start = std::time::Instant::now();
    let second = loop {
        match sender
            .send(
                "second",
                telchar::core::bus::Kind::Request,
                "second job",
                None,
                0,
            )
            .await
        {
            Ok(sent) => break sent[0]["id"].as_str().unwrap().to_string(),
            Err(e) => {
                assert!(start.elapsed() < Duration::from_secs(10), "{e}");
                let _ = sender.ready(Duration::from_secs(1)).await;
            }
        }
    };
    let answered = tokio::time::timeout(
        Duration::from_secs(15),
        crate::headless::response(&sender, &second),
    )
    .await
    .expect("the second tab got its request in time");
    assert_eq!(answered, "Second job done.");
    ui.wait_on_screen("Second job done.").await;
    ui.wait_idle().await;
    ui.quit().await;
}

/// #512: a move of the bus member the broker refuses (another Telchar has
/// the session on the bus) leaves the UI where the member really is: the
/// first tab's messages come, the refusal is said, and the move is made on
/// the next switch once the session is free.
#[tokio::test(flavor = "multi_thread")]
async fn a_refused_move_leaves_the_bus_where_it_is() {
    refused_move(false).await;
}

/// #512: a move made while the broker has gone (a newer Telchar replacing
/// it) fails; once the UI is on a new broker, the move is made, and the
/// tab shown gets its messages.
#[tokio::test(flavor = "multi_thread")]
async fn a_new_broker_lets_a_failed_move_go() {
    refused_move(true).await;
}

/// A member named `worker` that answers `n` requests with "answer to
/// BODY", then writes `ready` (#407, #410).
async fn bus_worker(e: &Env, n: usize, ready: std::path::PathBuf) -> tokio::task::JoinHandle<()> {
    use telchar::core::bus::{client, Kind, SessionKind};
    let worker = crate::headless::member(e, "ses_worker", Some(SessionKind::Interactive)).await;
    worker
        .update(client::Change {
            name: Some("worker".into()),
            ..Default::default()
        })
        .await
        .unwrap();
    let mut rx = worker.incoming().unwrap();
    tokio::spawn(async move {
        let mut got = Vec::new();
        while got.len() < n {
            let r = tokio::time::timeout(Duration::from_secs(60), rx.recv())
                .await
                .expect("the requests in time")
                .expect("open");
            if r.kind == Kind::Request {
                got.push(r);
            }
        }
        for r in &got {
            worker
                .send(
                    "",
                    Kind::Response,
                    &format!("answer to {}", r.body),
                    Some(&r.id),
                    0,
                )
                .await
                .unwrap();
            worker.ack(&r.id).await.unwrap();
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
        std::fs::write(&ready, "").unwrap();
    })
}

/// Script lines: given `prompt`, send each of `asks` to `worker`, then
/// hold (a loop the shell's rules ask about) until `ready` exists, at
/// most 30 s. Steps 0 to `asks.len()`.
fn bus_sends_then_hold(
    script: Script,
    prompt: &str,
    asks: &[&str],
    ready: &std::path::Path,
) -> Script {
    let mut script = script;
    for (i, q) in asks.iter().enumerate() {
        script = script.then(
            &format!("send-{i}"),
            M::tools().and(M::prompt(prompt)).and(M::step(i)),
            Reply::call("bus_send", json!({"to": "worker", "body": q})),
        );
    }
    let hold = format!(
        "for i in $(seq 300); do [ -f '{}' ] && break; sleep 0.1; done",
        ready.display()
    );
    script.then(
        "hold",
        M::tools().and(M::prompt(prompt)).and(M::step(asks.len())),
        Reply::call("shell", json!({"command": hold, "description": "wait"})),
    )
}

/// #410: replies a step's `bus_wait`s returned reach the model only with
/// the step's results. Stopped during the last of three waits in one
/// step, the two it had returned are unhandled again: each starts its own
/// turn once the bus resumes, and reaches the model there, once.
#[tokio::test(flavor = "multi_thread")]
async fn replies_a_stopped_step_read_start_their_own_turns_once() {
    let e = Env::new();
    let ready = e.root.join("answers-sent");
    let prompt = "collect the answers";
    let script = bus_sends_then_hold(
        Script::new().titled("Boss"),
        prompt,
        &["q-one", "q-two"],
        &ready,
    );
    let m = Model::start(
        script
            .then(
                "waits",
                M::tools().and(M::prompt(prompt)).and(M::step(3)),
                Reply::call("bus_wait", json!({"timeout": 5}))
                    .and_call("bus_wait", json!({"timeout": 5}))
                    .and_call("bus_wait", json!({"timeout": 60})),
            )
            .always(
                "again",
                M::tools().and(M::prompt("answer to q-")),
                Reply::text("Took it in its own turn."),
            ),
    )
    .await;
    e.config(&m.url, json!({}));
    let Some(mut ui) = Ui::start(&e, "") else {
        return;
    };
    ui.wait_for("/help for commands").await;
    ui.send(b"/bus name boss\r").await;
    ui.wait_for("now boss on the bus").await;
    let answering = bus_worker(&e, 2, ready).await;
    ui.send(format!("{prompt}\r").as_bytes()).await;
    tokio::time::timeout(Duration::from_secs(60), answering)
        .await
        .expect("answered in time")
        .unwrap();
    let start = std::time::Instant::now();
    while m.by("waits").is_empty() {
        assert!(
            start.elapsed() < Duration::from_secs(30),
            "the waits never ran"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    // The first two return at once; the third waits.
    tokio::time::sleep(Duration::from_secs(2)).await;
    ui.send(b"\x03").await;
    ui.wait_for("/bus resume to take them").await;
    ui.send(b"/bus resume\r").await;
    let start = std::time::Instant::now();
    while m.by("again").len() < 2 {
        assert!(
            start.elapsed() < Duration::from_secs(30),
            "{:?}",
            m.by("again").len()
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    ui.wait_idle().await;
    tokio::time::sleep(Duration::from_secs(2)).await;
    // Each answer reached the model once: as its own turn's prompt, never
    // as a result of the stopped step.
    for q in ["q-one", "q-two"] {
        let a = format!("answer to {q}");
        let prompts = m
            .seen()
            .iter()
            .filter(|s| s.body.get("tools").is_some())
            .filter(|s| crate::model::prompt(&s.body).contains(&a))
            .count();
        assert!(prompts >= 1, "{a}");
        assert_eq!(
            m.by("again")
                .iter()
                .filter(|b| crate::model::prompt(b).contains(&a))
                .count(),
            1,
            "{a}"
        );
        for b in m.steps() {
            assert!(
                !crate::model::results(&b).iter().any(|r| r.contains(&a)),
                "{a} was a tool result too"
            );
        }
    }
    ui.quit().await;
}

/// #410: replies the model read are handled even when a later step of the
/// turn is stopped: their copies hold nothing up, so the bus isn't paused
/// for them, and none starts a turn.
#[tokio::test(flavor = "multi_thread")]
async fn a_stop_after_reading_replies_holds_nothing_up() {
    let e = Env::new();
    let ready = e.root.join("answers-sent");
    let prompt = "collect then wait";
    let asks = ["q-one", "q-two"];
    let mut script = bus_sends_then_hold(Script::new().titled("Boss"), prompt, &asks, &ready);
    for i in 0..asks.len() {
        script = script.then(
            &format!("wait-{i}"),
            M::tools().and(M::prompt(prompt)).and(M::step(3 + i)),
            Reply::call("bus_wait", json!({"timeout": 30})),
        );
    }
    let m = Model::start(
        script
            .then(
                "block",
                M::tools().and(M::prompt(prompt)).and(M::step(5)),
                Reply::call("bus_wait", json!({"reply_to": "01NOTHING", "timeout": 60})),
            )
            .always(
                "again",
                M::tools().and(M::prompt("answer to q-")),
                Reply::text("A second copy."),
            ),
    )
    .await;
    e.config(&m.url, json!({}));
    let Some(mut ui) = Ui::start(&e, "") else {
        return;
    };
    ui.wait_for("/help for commands").await;
    ui.send(b"/bus name boss\r").await;
    ui.wait_for("now boss on the bus").await;
    let answering = bus_worker(&e, 2, ready).await;
    ui.send(format!("{prompt}\r").as_bytes()).await;
    tokio::time::timeout(Duration::from_secs(60), answering)
        .await
        .expect("answered in time")
        .unwrap();
    let start = std::time::Instant::now();
    while m.by("block").is_empty() {
        assert!(
            start.elapsed() < Duration::from_secs(30),
            "never got to the block"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let results = crate::model::results(&m.by("block")[0]).join("\n");
    for q in asks {
        assert_eq!(
            results.matches(&format!("answer to {q}")).count(),
            1,
            "{results}"
        );
    }
    tokio::time::sleep(Duration::from_millis(500)).await;
    ui.send(b"\x03").await;
    ui.wait_idle().await;
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert!(
        !ui.screen.contains("/bus resume to take them"),
        "{}",
        ui.screen
    );
    assert!(m.by("again").is_empty(), "a read reply started a turn");
    ui.quit().await;
}

/// Regression (iTerm2, resuming with `-c`): the terminal's answer to the
/// color query came after Telchar stopped waiting and was typed into the
/// prompt (`11;rgb:0000/0000/0000`). Late replies are dropped, at start
/// and when resuming, whole or in two parts; typing after them works.
#[tokio::test(flavor = "multi_thread")]
async fn a_late_terminal_color_reply_never_reaches_the_prompt() {
    let e = Env::new();
    let m = Model::start(Script::new().titled("Colors").then(
        "hello",
        M::tools().and(M::prompt("say hello")),
        Reply::text("Hello from the scripted model."),
    ))
    .await;
    e.config(&m.url, json!({}));
    // A fresh start with a turn (so there is a session), then resuming it.
    for args in ["--prompt 'say hello'", "-c"] {
        let Some(mut ui) = Ui::start(&e, args) else {
            return;
        };
        ui.wait_for("Hello from the scripted model.").await;
        ui.send(b"\x1b]11;rgb:0000/0000/0000\x07").await;
        ui.send(b"\x1b]10;rgb:ffff/ffff/ffff\x1b\\").await;
        ui.send(b"\x1b").await;
        ui.send(b"]4;1;rgb:cdcd/0000/0000\x07").await;
        ui.send(b"x]y").await;
        ui.wait_for("x]y").await;
        let shown = ui.term.screen().contents();
        assert!(!shown.contains("rgb:"), "{args:?}: {shown}");
        assert!(!shown.contains("11;"), "{args:?}: {shown}");
        ui.send(b"\x15").await;
        ui.quit_reading().await;
    }
}

// D106 in the terminal: an artifact the agent makes is a card with when it
// goes and, as the session's first item, the one-time note; `/artifacts
// save` copies it into the project's `artifacts/`, a second save asks
// before replacing the file ("Keep it" is selected), and the save is
// recorded on the item; `/artifacts open` shows it rendered; a session
// opened again shows the card where it was made.
#[tokio::test(flavor = "multi_thread")]
async fn an_artifact_is_a_card_saved_into_the_project_and_opened() {
    let e = Env::new();
    let m = Model::start(
        Script::new()
            .titled("Notes")
            .then(
                "make",
                M::tools().and(M::prompt("write notes")).and(M::step(0)),
                Reply::call(
                    "artifact",
                    json!({"type": "markdown", "title": "Release notes", "content": "# Big heading\n\nThe body.\n"}),
                ),
            )
            .then(
                "answer",
                M::tools().and(M::prompt("write notes")).and(M::step(1)),
                Reply::text("Made the release notes."),
            ),
    )
    .await;
    e.config(&m.url, json!({}));
    let Some(mut ui) = Ui::start(&e, "--auto --prompt 'write notes'") else {
        return;
    };
    ui.wait_for("Made the release notes.").await;
    ui.wait_on_screen("Release notes").await;
    ui.wait_for("kept until").await;
    ui.wait_for("30 days after this session was last used")
        .await;
    ui.wait_for("Save one to keep it for good").await;
    let store = e.store();
    let id = store.list(None, false).unwrap()[0].id.clone();
    let buckets = telchar::core::session_bucket::Buckets::beside(&e.db);
    let items = telchar::core::artifact::list(&store, &buckets, &id);
    assert_eq!(items.len(), 1, "{items:?}");
    let aid = items[0].id.clone();
    ui.wait_for(&aid).await;
    // Saved into the project.
    ui.send(format!("/artifacts save {aid}\r").as_bytes()).await;
    ui.wait_for("A saved copy never expires.").await;
    let dest = e.project.join("artifacts/release-notes.md");
    assert_eq!(
        std::fs::read_to_string(&dest).unwrap(),
        "# Big heading\n\nThe body.\n"
    );
    // Again: it asks, and Enter keeps the file.
    std::fs::write(&dest, "mine").unwrap();
    ui.send(format!("/artifacts save {aid}\r").as_bytes()).await;
    ui.wait_for("Replace it with artifact").await;
    ui.send(b"\r").await;
    ui.wait_for("is unchanged").await;
    assert_eq!(std::fs::read_to_string(&dest).unwrap(), "mine");
    // Replace it.
    ui.send(format!("/artifacts save {aid}\r").as_bytes()).await;
    ui.wait_for("Replace it with artifact").await;
    ui.send(b"\x1b[B").await;
    ui.send(b"\r").await;
    ui.wait_for("A saved copy never expires.").await;
    assert!(std::fs::read_to_string(&dest)
        .unwrap()
        .contains("The body."));
    // Outside the project: refused.
    ui.send(format!("/artifacts save {aid} ../../out.md\r").as_bytes())
        .await;
    ui.wait_for("must be inside the project").await;
    assert!(!e.root.join("out.md").exists());
    // Opened: rendered, with when it goes.
    ui.send(format!("/artifacts open {aid}\r").as_bytes()).await;
    ui.wait_on_screen("Big heading").await;
    ui.wait_on_screen("esc close").await;
    // Esc closes it and Ctrl+D quits (pressed twice, D109), sent in one write: the two bytes are
    // also what a terminal sends for Ctrl+Alt+D, and they are two keys
    // (D107, issue #196).
    ui.quit_sending(b"\x1b\x04\x04").await;
    m.assert_done();
    let (rec, _) = telchar::core::artifact::get(&store, &buckets, &id, &aid).unwrap();
    assert_eq!(rec.saved.len(), 2, "{:?}", rec.saved);
    assert!(!rec.unsaved());
    // Opened again: the card is where it was made.
    let Some(mut ui) = Ui::start(&e, &format!("-s {id}")) else {
        return;
    };
    ui.wait_for("Made the release notes.").await;
    ui.wait_on_screen("Release notes").await;
    ui.wait_on_screen(&aid).await;
    ui.quit().await;
}

// D107, through crossterm's own parser in a terminal: Esc then a control
// byte in one write is two keys, Esc then a printable key, Enter or
// Backspace is still Alt with it, Ctrl+Alt with an arrow or PgUp is
// itself, and Esc then BEL (Ctrl+G) gets past the reply filter.
#[tokio::test(flavor = "multi_thread")]
async fn esc_then_a_control_byte_in_one_write_is_two_keys() {
    let e = Env::new();
    let m = Model::start(Script::new()).await;
    e.config(&m.url, json!({}));
    let log = e.root.join("keys.log");
    let log_var = log.display().to_string();
    let Some(mut ui) = Ui::start_with(&e, "", &[("TELCHAR_KEY_LOG", &log_var)]) else {
        return;
    };
    ui.wait_for("/help for commands").await;
    let mut want: Vec<&str> = vec![];
    for (bytes, keys) in [
        (&b"\x1b\x15"[..], &["esc", "ctrl+u"][..]),
        (b"\x1b\x00", &["esc", "ctrl+space"]),
        (b"\x1bb", &["alt+b"]),
        (b"\x1b\r", &["alt+enter"]),
        (b"\x1b\x7f", &["alt+backspace"]),
        (b"\x1b[1;7A", &["ctrl+alt+↑"]),
        (b"\x1b[5;7~", &["ctrl+alt+pgup"]),
        (b"\x1b\x07", &["esc", "ctrl+g"]),
    ] {
        ui.send(bytes).await;
        want.extend(keys);
        let deadline = std::time::Instant::now() + Duration::from_secs(20);
        loop {
            let got = std::fs::read_to_string(&log).unwrap_or_default();
            if got.lines().count() >= want.len() {
                assert_eq!(got.lines().collect::<Vec<_>>(), want, "after {bytes:?}");
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "after {bytes:?}: {got:?}"
            );
            ui.wait_still(Duration::from_millis(50)).await;
        }
    }
    // Esc clears the prompt and Ctrl+D quits (pressed twice, D109),
    // though sent together (#196).
    ui.quit_sending(b"\x1b\x04\x04").await;
    let got = std::fs::read_to_string(&log).unwrap();
    want.extend(["esc", "ctrl+d", "ctrl+d"]);
    assert_eq!(got.lines().collect::<Vec<_>>(), want);
}

// D106: a session whose unsaved artifacts expire within 7 days is listed
// on the start screen once a day, with the command that opens it, and
// flagged in the session picker.
#[tokio::test(flavor = "multi_thread")]
async fn sessions_whose_artifacts_expire_soon_are_listed_once_a_day() {
    use telchar::core::artifact::{self, Ask};
    use telchar::core::session_bucket::{Buckets, KEEP_MS};
    let e = Env::new();
    let m = Model::start(Script::new()).await;
    e.config(&m.url, json!({}));
    let store = e.store();
    let id = "ses_0123456789abcdef0";
    store
        .create(&telchar::core::store::Info {
            id: id.into(),
            directory: e.project.display().to_string(),
            title: Some("Quarterly report".into()),
            agent: "build".into(),
            model: "p/m".into(),
            parent_id: None,
            created: 1,
            updated: 1,
            usage: Default::default(),
        })
        .unwrap();
    let buckets = Buckets::beside(&e.db);
    let a = Ask::parse(&json!({"type": "text", "title": "Figures", "content": "1,2"})).unwrap();
    artifact::make(&store, &buckets, id, id, &a, None, "c").unwrap();
    // Last used 25 days ago: it goes in 5.
    let used = telchar::core::store::now() - KEEP_MS + 5 * 24 * 3600 * 1000;
    std::fs::write(
        buckets.dir(id).unwrap().join("bucket.json"),
        format!("{{\"last_used\": {used}}}\n"),
    )
    .unwrap();
    let Some(mut ui) = Ui::start(&e, "") else {
        return;
    };
    ui.wait_for("Artifacts expire soon in these sessions.")
        .await;
    ui.wait_for("Quarterly report · 1 artifact expires on")
        .await;
    ui.wait_for(&format!("telchar -s {id}")).await;
    ui.send(b"/sessions\r").await;
    // The picker lists it too ("1 artifact expires on" is also the
    // notice's). Esc closes it and Ctrl+D quits, in one write (D107).
    ui.wait_on_screen("type to filter").await;
    ui.wait_on_screen(&format!("{id} · 1 artifact expires on"))
        .await;
    ui.quit_sending(b"\x1b\x04\x04").await;
    let today = chrono::Local::now().format("%Y-%m-%d").to_string();
    assert_eq!(
        std::fs::read_to_string(e.data.join("telchar/artifacts-warned")).unwrap(),
        today,
        "shown once today"
    );
}

// D120: at a step limit the user set, the terminal asks "Keep going?":
// Yes goes on in the same turn (the model is never told), No runs the
// summary step, and Esc stops the turn with no summary step.
#[tokio::test(flavor = "multi_thread")]
async fn at_the_step_limit_the_ui_asks_to_keep_going() {
    let e = Env::new();
    let fin = M::last(telchar::core::runner::MAX_STEPS_PROMPT);
    let long = M::tools().and(M::prompt("long job")).and(fin.clone().not());
    let again = M::tools().and(M::prompt("again")).and(fin.clone().not());
    let glob = |p: &str| Reply::call("glob", json!({"pattern": p}));
    let m = Model::start(
        Script::new()
            .titled("T")
            .then("long-0", long.clone().and(M::step(0)), glob("a*"))
            .then("long-1", long.and(M::step(1)), glob("b*"))
            .then(
                "summary",
                M::prompt("long job").and(fin.clone()),
                Reply::text("Summed up the long job."),
            )
            .then("again-0", again.and(M::step(0)), glob("d*"))
            .always(
                "no-summary",
                M::prompt("again").and(fin),
                Reply::text("Should not be asked."),
            ),
    )
    .await;
    e.config(&m.url, json!({"agents": {"build": {"steps": 2}}}));
    let Some(mut ui) = Ui::start(&e, "--prompt 'long job'") else {
        return;
    };
    ui.wait_for("Keep going?").await;
    assert!(plain(&ui.screen).contains("Reached the step limit (2 steps)."));
    assert!(plain(&ui.screen).contains("1. Yes, 2 more steps"));
    ui.send(b"\r").await;
    ui.wait_for("Kept going: 2 more steps").await;
    // The next block's end asks again: No this time.
    ui.wait_for("Keep going?").await;
    ui.send(b"2").await;
    ui.wait_for("Summed up the long job.").await;
    ui.wait_for("Stopped at the step limit: summarizing").await;
    // Yes added nothing to the history the model saw.
    let sent = &m.by("long-1")[0];
    assert!(!sent.to_string().contains("step limit"), "{sent:#}");
    ui.wait_idle().await;
    // Esc stops the turn there: no summary step is asked for.
    ui.send(b"again\r").await;
    ui.wait_for("Keep going?").await;
    ui.send(b"\x1b").await;
    ui.wait_idle().await;
    assert!(m.by("no-summary").is_empty(), "a summary step was sent");
    ui.quit().await;
}

/// #453: in a session with no bus, Telchar's own prompt for a fully
/// literal command whose folder is only known when it runs ("always"
/// saves nothing for it) offers "Yes, for this session" for the command
/// itself. Chosen, the identical command later in the session isn't
/// asked again (the turn runs it twice and ends); a different command is
/// asked; and the next session, started afresh, asks again.
#[tokio::test(flavor = "multi_thread")]
async fn the_terminal_allows_the_identical_command_for_the_session() {
    use crate::agent_asks::{runs_twice, session_command, shell_allowed, RUN_OTHER, RUN_TWICE};
    let e = Env::new();
    let command = session_command(&e);
    let m = Model::start(runs_twice(&command)).await;
    e.config(&m.url, shell_allowed());
    let Some(ui) = Ui::start(&e, &format!("--prompt '{RUN_TWICE}'")) else {
        return;
    };
    let mut ui = ui.traced();
    ui.wait_for("Yes, for this session: external_directory: HOME=")
        .await;
    ui.send(b"2").await;
    // Run twice in the turn, asked once: the turn ends.
    ui.wait_for("Built.").await;
    ui.wait_idle().await;
    ui.send(format!("{RUN_OTHER}\r").as_bytes()).await;
    ui.wait_on_screen("Do you want to proceed?").await;
    // Past the typing hold (D112) before answering.
    tokio::time::sleep(Duration::from_millis(1300)).await;
    ui.send(b"2").await;
    ui.wait_idle().await;
    ui.quit().await;
    // Both turns ran their command twice and ended.
    assert_eq!(turns_built(&m), 2);

    // A new session (Telchar restarted): nothing was saved, so it asks.
    let Some(ui) = Ui::start(&e, &format!("--prompt '{RUN_TWICE}'")) else {
        return;
    };
    let mut ui = ui.traced();
    ui.wait_for("Yes, for this session: external_directory: HOME=")
        .await;
    ui.send(b"2").await;
    ui.wait_for("Built.").await;
    ui.wait_idle().await;
    ui.quit().await;
    assert_eq!(turns_built(&m), 3);
}

/// How many of [`runs_twice`]'s turns ran their command twice and ended
/// ("Built.").
fn turns_built(m: &Model) -> usize {
    ["first-built", "other-built"]
        .iter()
        .map(|l| m.by(l).len())
        .sum()
}
