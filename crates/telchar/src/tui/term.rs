//! What the UI tells the terminal outside its frames: the window title,
//! the summary printed on exit, and the program status (whether a session
//! is working or waiting for its user). Everything built from session
//! text (titles, messages) is stripped of control characters first, so a
//! title cannot end the escape sequence it is in and start another.

use std::fmt::Write as _;

/// The title shown with no session title.
pub const APP_TITLE: &str = "Telchar";

/// Text with every run of C0 and C1 control characters (newlines too)
/// replaced by a space, as OpenCode's `setTerminalTitle` does.
pub fn clean(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut run = false;
    for c in s.chars() {
        if c.is_control() {
            if !run {
                out.push(' ');
            }
            run = true;
        } else {
            out.push(c);
            run = false;
        }
    }
    out
}

/// The window title for a session titled `title`: `CS | <title>` (the
/// title cut to 40 characters), or `Telchar` while it has none.
pub fn window_title(title: Option<&str>) -> String {
    let Some(t) = title.map(str::trim).filter(|t| !t.is_empty()) else {
        return APP_TITLE.into();
    };
    let t = clean(t);
    if t.chars().count() > 40 {
        let cut: String = t.chars().take(37).collect();
        format!("CS | {cut}…")
    } else {
        format!("CS | {t}")
    }
}

/// The escape sequence that sets the window title (empty clears it).
pub fn set_title(title: &str) -> String {
    format!("\x1b]0;{}\x07", clean(title))
}

/// The escape sequence that puts `text` on the clipboard (`OSC 52`),
/// without NUL characters (which end a string in most clipboards), as
/// OpenCode writes it.
pub fn copy(text: &str) -> String {
    use base64::Engine;
    let text = text.replace('\0', "");
    let b64 = base64::engine::general_purpose::STANDARD.encode(text);
    format!("\x1b]52;c;{b64}\x07")
}

const RESET: &str = "\x1b[0m";
const BOLD: &str = "\x1b[1m";
const DIM: &str = "\x1b[90m";

/// What is printed after the UI closes, as OpenCode's `epilogue`: the
/// session and the command that continues it, and, after an update, that
/// the new version needs a restart. Nothing when there is neither.
pub fn epilogue(
    session: Option<(&str, &str)>,
    command: &str,
    updated: Option<&str>,
) -> Option<String> {
    if session.is_none() && updated.is_none() {
        return None;
    }
    let row = |label: &str, value: &str| format!("  {DIM}{label:<10}{RESET}{BOLD}{value}{RESET}");
    let mut out = vec![String::new()];
    if let Some(v) = updated {
        let v = clean(v);
        out.push(format!(
            "  {DIM}Run {RESET}{BOLD}telchar{RESET}{DIM} to use {RESET}{BOLD}{v}{RESET}"
        ));
        out.push(String::new());
    }
    if let Some((title, id)) = session {
        out.push(row("Session", &clean(title)));
        out.push(row("Continue", &format!("{command} -s {}", clean(id))));
        out.push(String::new());
    }
    Some(out.join("\n"))
}

/// The session states the program status reports.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Pending {
    Working,
    /// Waiting for its user: a permission or a question, and what it asks.
    Blocked {
        kind: Kind,
        message: Option<String>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Permission,
    Question,
}

impl Kind {
    fn key(self) -> &'static str {
        match self {
            Kind::Permission => "permission",
            Kind::Question => "question",
        }
    }
}

/// A session that is working or waiting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingSession {
    pub id: String,
    pub title: Option<String>,
    pub state: Pending,
}

/// One program status report, as OpenCode's `ProgramStatus`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Status {
    /// `idle`, `working`, `blocked` or `clear`.
    pub state: &'static str,
    pub kind: Option<&'static str>,
    pub id: Option<String>,
    pub app: Option<&'static str>,
    pub title: Option<String>,
    pub message: Option<String>,
}

const APP: &str = "telchar";
/// The root record's key.
pub const ROOT: &str = "";

/// Text on one line without control characters, cut to `bytes` bytes
/// (with an ellipsis, on a character boundary).
fn clip(input: Option<&str>, bytes: usize) -> Option<String> {
    let text = clean(input.unwrap_or(""));
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.is_empty() {
        return None;
    }
    if text.len() <= bytes {
        return Some(text);
    }
    let mut cut = bytes - 3;
    while !text.is_char_boundary(cut) {
        cut -= 1;
    }
    Some(format!("{}…", &text[..cut]))
}

/// A record ID within the protocol's rules (1 to 32 of `[A-Za-z0-9_.+-]`):
/// the session ID, or a hash of it.
fn record_id(id: &str) -> String {
    let ok = (1..=32).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'+' | b'-'));
    if ok {
        return id.to_string();
    }
    use sha2::{Digest, Sha256};
    let h = Sha256::digest(id.as_bytes());
    let mut hex = String::new();
    for b in &h[..8] {
        let _ = write!(hex, "{b:02x}");
    }
    format!("ses_{hex}")
}

fn record(s: &PendingSession, id: Option<String>) -> Status {
    let title = clip(s.title.as_deref(), 192);
    match &s.state {
        Pending::Working => Status {
            state: "working",
            id,
            app: Some(APP),
            title,
            ..Default::default()
        },
        Pending::Blocked { kind, message } => Status {
            state: "blocked",
            kind: Some(kind.key()),
            id,
            app: Some(APP),
            title,
            message: clip(message.as_deref(), 2048),
        },
    }
}

fn root(sessions: &[PendingSession]) -> Status {
    let blocked: Vec<&PendingSession> = sessions
        .iter()
        .filter(|s| matches!(s.state, Pending::Blocked { .. }))
        .collect();
    let working: Vec<&PendingSession> = sessions
        .iter()
        .filter(|s| s.state == Pending::Working)
        .collect();
    let kind = |s: &PendingSession| match &s.state {
        Pending::Blocked { kind, .. } => Some(*kind),
        Pending::Working => None,
    };
    match (blocked.len(), working.len()) {
        (1, _) => record(blocked[0], None),
        (n, _) if n > 1 => Status {
            state: "blocked",
            kind: blocked
                .iter()
                .all(|s| kind(s) == kind(blocked[0]))
                .then(|| kind(blocked[0]).map(Kind::key))
                .flatten(),
            app: Some(APP),
            message: Some(format!("{n} sessions need input")),
            ..Default::default()
        },
        (_, 1) => record(working[0], None),
        (_, n) if n > 1 => Status {
            state: "working",
            app: Some(APP),
            message: Some(format!("{n} sessions working")),
            ..Default::default()
        },
        _ => Status {
            state: "idle",
            app: Some(APP),
            ..Default::default()
        },
    }
}

/// The reports for `sessions`: the root summary first (key [`ROOT`]), then
/// one record per session, by record ID.
pub fn reports(sessions: &[PendingSession]) -> Vec<(String, Status)> {
    let mut out = vec![(ROOT.to_string(), root(sessions))];
    for s in sessions {
        let id = record_id(&s.id);
        if let Some(at) = out.iter().position(|(k, _)| *k == id) {
            out.remove(at);
        }
        out.push((id.clone(), record(s, Some(id))));
    }
    out
}

/// Program status as it was last sent, to send only what changed: a
/// record that went away is cleared, a changed one sent again.
#[derive(Debug, Default)]
pub struct ProgramStatus {
    sent: Vec<(String, Status)>,
}

impl ProgramStatus {
    /// What to send for the sessions pending now.
    pub fn update(&mut self, sessions: &[PendingSession]) -> Vec<Status> {
        let now = reports(sessions);
        let mut out = Vec::new();
        for (k, _) in &self.sent {
            if k != ROOT && !now.iter().any(|(n, _)| n == k) {
                out.push(Status {
                    state: "clear",
                    id: Some(k.clone()),
                    ..Default::default()
                });
            }
        }
        for (k, s) in &now {
            if self.sent.iter().find(|(o, _)| o == k).map(|(_, v)| v) != Some(s) {
                out.push(s.clone());
            }
        }
        self.sent = now;
        out
    }

    /// The UI is closing: clear the root.
    pub fn close(&mut self) -> Status {
        self.sent.clear();
        Status {
            state: "clear",
            ..Default::default()
        }
    }
}

/// The terminal's progress report (`OSC 9;4`) for the root status, which
/// the terminals that know it show on the tab or the taskbar: busy while
/// a session works, paused while one waits for its user. OpenCode's own
/// records (`OSC 7501`, through OpenTUI) have no published encoding, so
/// Telchar reports the root summary only, and only to terminals known
/// to read `OSC 9;4` (elsewhere `OSC 9` is a notification).
pub fn progress(s: &Status) -> Option<&'static str> {
    if s.id.is_some() {
        return None;
    }
    Some(match s.state {
        "working" => "\x1b]9;4;3;0\x07",
        "blocked" => "\x1b]9;4;4;100\x07",
        _ => "\x1b]9;4;0;0\x07",
    })
}

/// Whether the terminal reads `OSC 9;4` progress reports.
pub fn reads_progress(env: &dyn Fn(&str) -> Option<String>) -> bool {
    env("WT_SESSION").is_some()
        || env("ConEmuPID").is_some()
        || env("TERM_PROGRAM").is_some_and(|t| t.eq_ignore_ascii_case("ghostty"))
}

/// Bracketed paste on and off.
pub const PASTE_ON: &str = "\x1b[?2004h";
pub const PASTE_OFF: &str = "\x1b[?2004l";
/// Mouse reporting: presses, releases, drags and the wheel (`?1000`,
/// `?1002`), SGR-encoded (`?1006`, so columns past 223 work). Not
/// crossterm's `EnableMouseCapture`, which also asks for the old urxvt
/// encoding (`?1015`).
pub const MOUSE_ON: &str = "\x1b[?1000h\x1b[?1002h\x1b[?1006h";
/// Every move of the pointer too (`?1003`), while hover is on.
pub const HOVER_ON: &str = "\x1b[?1003h";
/// Every mouse mode Telchar turns on, turned off, the last one first.
pub const MOUSE_OFF: &str = "\x1b[?1003l\x1b[?1006l\x1b[?1002l\x1b[?1000l";

/// The input modes Telchar sets on the terminal while the UI has it:
/// bracketed paste always, and its own mouse modes while the mouse is on
/// (`tui.mouse`, `/mouse`). Every path that hands the terminal over
/// (`$EDITOR`, Ctrl+Z, a hand-off, a relaunch, exit, a panic) turns them
/// off with [`leave`](Modes::leave) and back on with
/// [`enter`](Modes::enter), so nothing else prints mouse reports.
///
/// Atomics, so the panic hook and the threads that hand the terminal over
/// read it without a lock. The methods return what to write; [`MODES`] is
/// the process's own, written with [`write`].
#[derive(Debug, Default)]
pub struct Modes {
    /// The mouse is wanted (`tui.mouse`, or `/mouse` since).
    mouse: AtomicBool,
    /// Hover is wanted (`tui.hover`): every move is reported.
    hover: AtomicBool,
    /// The UI has the terminal (between `enter` and `leave`).
    entered: AtomicBool,
    /// The terminal has the mouse modes on now.
    active: AtomicBool,
}

use std::sync::atomic::{AtomicBool, Ordering::SeqCst};

/// The process's modes.
pub static MODES: Modes = Modes::new();

impl Modes {
    pub const fn new() -> Modes {
        Modes {
            mouse: AtomicBool::new(false),
            hover: AtomicBool::new(false),
            entered: AtomicBool::new(false),
            active: AtomicBool::new(false),
        }
    }

    /// Set what is wanted (written at the next `enter`, or now with
    /// [`set_mouse`](Modes::set_mouse)).
    pub fn configure(&self, mouse: bool, hover: bool) {
        self.mouse.store(mouse, SeqCst);
        self.hover.store(hover, SeqCst);
    }

    /// Whether the mouse is wanted.
    pub fn mouse(&self) -> bool {
        self.mouse.load(SeqCst)
    }

    /// Whether the terminal has the mouse modes on now.
    pub fn active(&self) -> bool {
        self.active.load(SeqCst)
    }

    fn mouse_on(&self) -> String {
        self.active.store(true, SeqCst);
        if self.hover.load(SeqCst) {
            format!("{MOUSE_ON}{HOVER_ON}")
        } else {
            MOUSE_ON.to_string()
        }
    }

    /// Off, only when they are on: with the mouse off nothing is written.
    fn mouse_off(&self) -> &'static str {
        if self.active.swap(false, SeqCst) {
            MOUSE_OFF
        } else {
            ""
        }
    }

    /// The UI takes the terminal: bracketed paste, and the mouse modes
    /// when the mouse is wanted.
    pub fn enter(&self) -> String {
        self.entered.store(true, SeqCst);
        let mut out = PASTE_ON.to_string();
        if self.mouse() && !self.active() {
            out.push_str(&self.mouse_on());
        }
        out
    }

    /// The UI hands the terminal over (or exits, or panics): everything
    /// `enter` turned on, off again. Nothing when the UI did not have the
    /// terminal, so a second `leave` writes nothing.
    pub fn leave(&self) -> String {
        if !self.entered.swap(false, SeqCst) {
            return self.mouse_off().to_string();
        }
        format!("{}{PASTE_OFF}", self.mouse_off())
    }

    /// `/mouse`: want the mouse or not, written now while the UI has the
    /// terminal. What to write (nothing when nothing changes).
    pub fn set_mouse(&self, on: bool) -> String {
        self.mouse.store(on, SeqCst);
        if !self.entered.load(SeqCst) {
            return String::new();
        }
        match (on, self.active()) {
            (true, false) => self.mouse_on(),
            (false, true) => self.mouse_off().to_string(),
            _ => String::new(),
        }
    }
}

/// Write `seq` to the terminal now (nothing for an empty one).
pub fn write(seq: &str) {
    use std::io::Write as _;
    if seq.is_empty() {
        return;
    }
    let mut out = std::io::stdout().lock();
    let _ = out.write_all(seq.as_bytes());
    let _ = out.flush();
}

/// Clear the whole screen and make the next draw repaint every cell,
/// without asking the terminal anything (#376), for a full-screen
/// terminal taken back from a child or the shell.
///
/// `Terminal::clear` saves and restores the cursor, so it asks the
/// terminal where the cursor is (`ESC [6n`) whatever the viewport, and a
/// terminal that never answers (some multiplexers, serial consoles,
/// minimal terminals) fails it after two seconds, before anything is
/// cleared. Resizing to the terminal's own size clears the same way (the
/// whole screen, and the buffer the next draw compares against) knowing
/// only the size, which comes from the kernel, not from the terminal.
pub fn clear_screen<B: ratatui::backend::Backend>(
    t: &mut ratatui::Terminal<B>,
) -> Result<(), B::Error> {
    let size = t.size()?;
    t.resize(ratatui::layout::Rect::new(0, 0, size.width, size.height))
}

/// Once per process: a panic turns [`MODES`] off before the previous
/// hook runs (ratatui's, which leaves the alternate screen, then the
/// default one, which prints the message), so a crash doesn't leave the
/// terminal printing mouse reports on every move.
pub fn install_panic_hook() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            write(&MODES.leave());
            previous(info);
        }));
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn titles_lose_their_control_characters() {
        assert_eq!(set_title("a\x1b]0;evil\x07\nb"), "\x1b]0;a ]0;evil b\x07");
        assert_eq!(window_title(None), "Telchar");
        assert_eq!(window_title(Some("  ")), "Telchar");
        assert_eq!(window_title(Some("Demo session")), "CS | Demo session");
        let long = "x".repeat(41);
        assert_eq!(
            window_title(Some(&long)),
            format!("CS | {}…", "x".repeat(37))
        );
    }

    const ALL_ON: &str = "\x1b[?2004h\x1b[?1000h\x1b[?1002h\x1b[?1006h\x1b[?1003h";
    const ALL_OFF: &str = "\x1b[?1003l\x1b[?1006l\x1b[?1002l\x1b[?1000l\x1b[?2004l";

    #[test]
    fn the_modes_go_on_and_off_together() {
        let m = Modes::new();
        m.configure(true, true);
        assert_eq!(m.enter(), ALL_ON);
        assert!(m.active());
        assert_eq!(m.leave(), ALL_OFF);
        assert!(!m.active());
        // A second leave (a panic after exit) writes nothing.
        assert_eq!(m.leave(), "");
        // And it comes back on the same way (after $EDITOR, Ctrl+Z, …).
        assert_eq!(m.enter(), ALL_ON);
        assert_eq!(m.leave(), ALL_OFF);
    }

    #[test]
    fn without_hover_only_presses_and_drags_are_asked_for() {
        let m = Modes::new();
        m.configure(true, false);
        let on = m.enter();
        assert_eq!(on, "\x1b[?2004h\x1b[?1000h\x1b[?1002h\x1b[?1006h");
        assert!(!on.contains("1003"));
        // Off still clears every mode, in case another program set one.
        assert_eq!(m.leave(), ALL_OFF);
    }

    #[test]
    fn with_the_mouse_off_no_mouse_mode_is_ever_written() {
        let m = Modes::new();
        m.configure(false, true);
        let mut written = String::new();
        for _ in 0..3 {
            written.push_str(&m.enter());
            written.push_str(&m.leave());
        }
        written.push_str(&m.leave());
        assert_eq!(written, format!("{PASTE_ON}{PASTE_OFF}").repeat(3));
        assert!(!written.contains("?100"), "{written:?}");
    }

    #[test]
    fn mouse_toggles_now_while_the_ui_has_the_terminal() {
        let m = Modes::new();
        m.configure(true, true);
        // Before the UI starts: remembered, nothing written.
        assert_eq!(m.set_mouse(false), "");
        assert_eq!(m.enter(), PASTE_ON);
        assert_eq!(
            m.set_mouse(true),
            "\x1b[?1000h\x1b[?1002h\x1b[?1006h\x1b[?1003h"
        );
        // On again: nothing changes.
        assert_eq!(m.set_mouse(true), "");
        assert_eq!(m.set_mouse(false), MOUSE_OFF);
        assert_eq!(m.set_mouse(false), "");
        // Off when handed over: only paste goes off, and back on stays off.
        assert_eq!(m.leave(), PASTE_OFF);
        assert_eq!(m.enter(), PASTE_ON);
        m.set_mouse(true);
        assert_eq!(m.leave(), ALL_OFF);
        // Toggled while handed over (it can't be, but): written at enter.
        assert_eq!(m.set_mouse(false), "");
        assert_eq!(m.enter(), PASTE_ON);
    }

    // Bounded property: over random sequences of enter, leave and
    // toggles, what was written always leaves the terminal in the state
    // the modes report, and never turns a mouse mode on while the mouse
    // is not wanted.
    #[test]
    fn random_sequences_keep_the_terminal_in_step() {
        let mut seed: u64 = 0x9e37_79b9_7f4a_7c15;
        for _ in 0..200 {
            let m = Modes::new();
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            m.configure(seed.is_multiple_of(2), seed.is_multiple_of(3));
            let mut term_on = false;
            for _ in 0..40 {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                let out = match seed % 4 {
                    0 => m.enter(),
                    1 => m.leave(),
                    2 => m.set_mouse(true),
                    _ => m.set_mouse(false),
                };
                if out.contains("\x1b[?1000h") {
                    assert!(m.mouse(), "turned on while not wanted");
                    assert!(!term_on, "turned on twice: {out:?}");
                    term_on = true;
                }
                if out.contains("\x1b[?1000l") {
                    assert!(term_on, "turned off while off: {out:?}");
                    term_on = false;
                }
                assert_eq!(term_on, m.active());
            }
            m.leave();
            assert!(!m.active());
        }
    }

    // Stress: threads entering and leaving at once (the panic hook beside
    // a hand-off) never both turn the mouse off, nor leave it on.
    #[test]
    fn concurrent_leaves_turn_the_mouse_off_once() {
        for _ in 0..200 {
            let m = std::sync::Arc::new(Modes::new());
            m.configure(true, true);
            m.enter();
            let offs: Vec<String> = (0..4)
                .map(|_| {
                    let m = m.clone();
                    std::thread::spawn(move || m.leave())
                })
                .collect::<Vec<_>>()
                .into_iter()
                .map(|h| h.join().unwrap())
                .collect();
            assert_eq!(offs.iter().filter(|o| o.contains(MOUSE_OFF)).count(), 1);
            assert_eq!(offs.iter().filter(|o| o.contains(PASTE_OFF)).count(), 1);
            assert!(!m.active());
        }
    }

    #[test]
    fn progress_reports_only_the_root() {
        let root = Status {
            state: "working",
            ..Default::default()
        };
        assert_eq!(progress(&root), Some("\x1b]9;4;3;0\x07"));
        let rec = Status {
            state: "working",
            id: Some("a".into()),
            ..Default::default()
        };
        assert_eq!(progress(&rec), None);
        let env = |k: &str| (k == "TERM_PROGRAM").then(|| "ghostty".to_string());
        assert!(reads_progress(&env));
        assert!(!reads_progress(&|_| None));
    }

    use ratatui::backend::Backend;

    /// A terminal that never says where its cursor is: the query is an
    /// error, as crossterm's is when no answer comes in time.
    struct Mute(ratatui::backend::TestBackend);

    /// A test backend's result, which can't fail.
    fn ok<T>(r: Result<T, std::convert::Infallible>) -> std::io::Result<T> {
        Ok(r.unwrap_or_else(|e| match e {}))
    }

    impl Backend for Mute {
        type Error = std::io::Error;
        fn draw<'a, I>(&mut self, content: I) -> std::io::Result<()>
        where
            I: Iterator<Item = (u16, u16, &'a ratatui::buffer::Cell)>,
        {
            ok(self.0.draw(content))
        }
        fn hide_cursor(&mut self) -> std::io::Result<()> {
            ok(self.0.hide_cursor())
        }
        fn show_cursor(&mut self) -> std::io::Result<()> {
            ok(self.0.show_cursor())
        }
        fn get_cursor_position(&mut self) -> std::io::Result<ratatui::layout::Position> {
            Err(std::io::Error::other(
                "The cursor position could not be read within a normal duration",
            ))
        }
        fn set_cursor_position<P: Into<ratatui::layout::Position>>(
            &mut self,
            p: P,
        ) -> std::io::Result<()> {
            ok(self.0.set_cursor_position(p))
        }
        fn clear(&mut self) -> std::io::Result<()> {
            ok(self.0.clear())
        }
        fn clear_region(&mut self, c: ratatui::backend::ClearType) -> std::io::Result<()> {
            ok(self.0.clear_region(c))
        }
        fn size(&self) -> std::io::Result<ratatui::layout::Size> {
            ok(self.0.size())
        }
        fn window_size(&mut self) -> std::io::Result<ratatui::backend::WindowSize> {
            ok(self.0.window_size())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            ok(self.0.flush())
        }
    }

    /// #376: on a terminal that never answers where its cursor is,
    /// `clear_screen` still clears everything, including what a child
    /// wrote over the last frame, and the next draw repaints every cell,
    /// where `Terminal::clear` fails before clearing anything.
    #[test]
    fn clear_screen_never_asks_where_the_cursor_is() {
        use ratatui::widgets::Paragraph;
        let rows = |w: usize, lines: &[&str]| -> Vec<String> {
            lines.iter().map(|l| format!("{l:w$}")).collect()
        };
        let mut t =
            ratatui::Terminal::new(Mute(ratatui::backend::TestBackend::new(12, 3))).unwrap();
        t.draw(|f| f.render_widget(Paragraph::new("wizard"), f.area()))
            .unwrap();
        // A child (the installer, `claude setup-token`) writes over it.
        t.backend_mut().0.clear().unwrap();
        let cells = [(0, 1, &ratatui::buffer::Cell::new("x"))];
        t.backend_mut().0.draw(cells.into_iter()).unwrap();
        let e = t.clear().unwrap_err();
        assert!(e.to_string().contains("cursor position"), "{e}");
        clear_screen(&mut t).unwrap();
        t.backend().0.assert_buffer_lines(rows(12, &["", "", ""]));
        // The same frame again is drawn whole, not skipped as unchanged.
        t.draw(|f| f.render_widget(Paragraph::new("wizard"), f.area()))
            .unwrap();
        t.backend()
            .0
            .assert_buffer_lines(rows(12, &["wizard", "", ""]));
        // A terminal that grew between: the next frame fills it.
        t.backend_mut().0.resize(14, 4);
        clear_screen(&mut t).unwrap();
        t.draw(|f| f.render_widget(Paragraph::new("wizard"), f.area()))
            .unwrap();
        t.backend()
            .0
            .assert_buffer_lines(rows(14, &["wizard", "", "", ""]));
    }
}
