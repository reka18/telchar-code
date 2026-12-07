//! The pairing dialog in the terminal: the QR code, the link and a
//! countdown, then the confirmation when a phone claims the code.
//!
//! Everything is read from and written to the controlling terminal
//! (`/dev/tty`), never stdin or stdout: a piped `y` can't answer, and a
//! run with no terminal (the agent's own commands have none) refuses
//! before anything starts (P10, X3). The mouse is never captured.

use crate::pair_image;
pub use crate::pair_image::{Graphics, Size};
use std::io::{self, Write};
use std::os::fd::{AsRawFd, RawFd};
use std::time::{Duration, Instant};
use telchar_core::remote::control::{self, Answer, Asking, Frame, GrantAnswer};
use telchar_core::remote::key;
use tokio::sync::mpsc;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

/// A key the dialog understands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Key {
    Char(char),
    Enter,
    Backspace,
    Esc,
    /// Ctrl-C or Ctrl-D.
    Interrupt,
    /// Anything else (arrows, function keys): ignored.
    Other,
}

/// The controlling terminal, in raw mode while this lives.
pub struct Tty {
    file: std::fs::File,
    saved: Option<libc::termios>,
    pending: Vec<u8>,
}

impl Tty {
    /// The controlling terminal. Fails with no terminal, as in the agent's
    /// shell commands and anything started with no terminal.
    pub fn open() -> io::Result<Tty> {
        use std::os::unix::fs::OpenOptionsExt;
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(libc::O_CLOEXEC | libc::O_NOCTTY)
            .open("/dev/tty")?;
        Tty::from_file(file)
    }

    /// A terminal from an open file (a pseudo-terminal, in tests).
    pub fn from_file(file: std::fs::File) -> io::Result<Tty> {
        // SAFETY: isatty on a descriptor this process owns.
        if unsafe { libc::isatty(file.as_raw_fd()) } != 1 {
            return Err(io::Error::other("not a terminal"));
        }
        Ok(Tty {
            file,
            saved: None,
            pending: Vec::new(),
        })
    }

    /// Single keys, no echo, no signals; output still turns `\n` into
    /// `\r\n`.
    pub fn raw(&mut self) -> io::Result<()> {
        let fd = self.file.as_raw_fd();
        // SAFETY: termios calls on a terminal descriptor this process owns,
        // with a struct tcgetattr filled.
        unsafe {
            let mut t: libc::termios = std::mem::zeroed();
            if libc::tcgetattr(fd, &mut t) != 0 {
                return Err(io::Error::last_os_error());
            }
            if self.saved.is_none() {
                self.saved = Some(t);
            }
            t.c_lflag &= !(libc::ICANON | libc::ECHO | libc::ISIG | libc::IEXTEN);
            t.c_iflag &= !(libc::IXON | libc::ICRNL | libc::INLCR);
            t.c_cc[libc::VMIN] = 1;
            t.c_cc[libc::VTIME] = 0;
            if libc::tcsetattr(fd, libc::TCSANOW, &t) != 0 {
                return Err(io::Error::last_os_error());
            }
        }
        Ok(())
    }

    fn restore(&mut self) {
        if let Some(t) = self.saved.take() {
            // SAFETY: restoring the attributes tcgetattr returned.
            unsafe {
                libc::tcsetattr(self.file.as_raw_fd(), libc::TCSANOW, &t);
            }
        }
    }

    /// Drop whatever was typed ahead.
    pub fn flush_input(&mut self) {
        self.pending.clear();
        // SAFETY: tcflush on a terminal descriptor this process owns.
        unsafe {
            libc::tcflush(self.file.as_raw_fd(), libc::TCIFLUSH);
        }
    }

    pub fn writer(&self) -> io::Result<std::fs::File> {
        self.file.try_clone()
    }

    fn fill(&mut self, timeout: Duration) -> io::Result<bool> {
        if crate::cli::wait_readable(self.file.as_raw_fd(), timeout)? {
            let mut buf = [0u8; 256];
            let n = io::Read::read(&mut self.file, &mut buf)?;
            if n == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "the terminal closed",
                ));
            }
            self.pending.extend_from_slice(&buf[..n]);
            return Ok(true);
        }
        Ok(false)
    }

    /// The next key, or `None` when `timeout` passes first.
    pub fn key(&mut self, timeout: Duration) -> io::Result<Option<Key>> {
        if self.pending.is_empty() && !self.fill(timeout)? {
            return Ok(None);
        }
        // An escape alone is Esc; one followed at once by more is a
        // sequence (an arrow key), taken whole and ignored.
        if self.pending == [0x1b] {
            let _ = self.fill(Duration::from_millis(30))?;
        }
        Ok(Some(take_key(&mut self.pending)))
    }
}

impl Drop for Tty {
    fn drop(&mut self) {
        self.restore();
    }
}

/// The first key in `buf`, taken out of it (`buf` must not be empty).
pub fn take_key(buf: &mut Vec<u8>) -> Key {
    let b = buf[0];
    let (key, used) = match b {
        0x03 | 0x04 => (Key::Interrupt, 1),
        b'\r' | b'\n' => (Key::Enter, 1),
        0x7f | 0x08 => (Key::Backspace, 1),
        // Alone, or before a control character: Esc itself.
        0x1b if buf.len() == 1 || buf[1] < 0x20 || buf[1] == 0x7f => (Key::Esc, 1),
        0x1b => {
            // ESC [ … final, or ESC O x, or ESC x.
            let mut i = 1;
            if matches!(buf.get(1), Some(b'[') | Some(b'O')) {
                i = 2;
                while i < buf.len() && !(0x40..=0x7e).contains(&buf[i]) {
                    i += 1;
                }
                i = (i + 1).min(buf.len());
            } else {
                i += 1;
            }
            (Key::Other, i)
        }
        0x20..=0x7e => (Key::Char(b as char), 1),
        0x80.. => {
            let len = match b {
                0xc0..=0xdf => 2,
                0xe0..=0xef => 3,
                0xf0..=0xf7 => 4,
                _ => 1,
            };
            match buf.get(..len).and_then(|s| std::str::from_utf8(s).ok()) {
                Some(s) => (s.chars().next().map(Key::Char).unwrap_or(Key::Other), len),
                None => (Key::Other, len.min(buf.len())),
            }
        }
        _ => (Key::Other, 1),
    };
    buf.drain(..used.max(1).min(buf.len()));
    key
}

/// One line typed in raw mode.
#[derive(Debug, Default)]
pub struct LineEdit {
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Edit {
    Typing,
    Submit(String),
    Cancel,
    Interrupt,
}

impl LineEdit {
    pub fn feed(&mut self, key: &Key) -> Edit {
        match key {
            Key::Char(c) => {
                if self.text.chars().count() < 16 {
                    self.text.push(*c);
                }
                Edit::Typing
            }
            Key::Backspace => {
                self.text.pop();
                Edit::Typing
            }
            Key::Enter => Edit::Submit(std::mem::take(&mut self.text)),
            Key::Esc => Edit::Cancel,
            Key::Interrupt => Edit::Interrupt,
            Key::Other => Edit::Typing,
        }
    }
}

/// The answer to the confirmation: only `y` or `yes` allows; anything
/// else, Enter alone included, refuses (`a`, `all` and `w` too: there's no
/// all-sessions or watch-only answer, D62, D81).
pub fn allows(line: &str) -> bool {
    matches!(line.trim().to_ascii_lowercase().as_str(), "y" | "yes")
}

/// What the dialog offers: the session `/mobile` was typed in (D81).
#[derive(Debug, Clone, Default)]
pub struct Offer {
    pub session: String,
    pub title: Option<String>,
}

impl Offer {
    fn what(&self) -> String {
        match &self.title {
            Some(t) => format!(
                "to control \"{}\"",
                telchar_core::remote::link::printable(t)
            ),
            None => format!("to control session {}", self.session),
        }
    }

    /// The grant a yes gives: control of the session (D62).
    pub fn grant(&self) -> GrantAnswer {
        GrantAnswer::new(self.session.clone())
    }
}

/// The confirmation's answer keys.
pub const KEYS: &str = "[y] yes   [n] no";

/// The confirmation's lines (P8).
pub fn prompt_lines(offer: &Offer, device: &Asking, check: &str) -> Vec<String> {
    let name = telchar_core::remote::link::printable(&device.name);
    let platform = telchar_core::remote::link::printable(&device.platform);
    let paired = if device.paired {
        " (paired device)"
    } else {
        ""
    };
    vec![
        format!(
            "Allow \"{name}\" ({platform}, {}){paired} {}?",
            key::short(&device.id),
            offer.what()
        ),
        format!("Check code on the phone: {check}"),
        KEYS.to_string(),
    ]
}

/// The QR code for `text`, error correction L, drawn with half blocks in
/// black on white (whatever the terminal's colours) with a quiet zone of
/// `quiet` modules.
pub fn qr_lines(text: &str, quiet: usize) -> Option<Vec<String>> {
    use qrcode::{Color, EcLevel, QrCode};
    let code = QrCode::with_error_correction_level(text.as_bytes(), EcLevel::L).ok()?;
    let w = code.width();
    let colors = code.to_colors();
    let size = w + 2 * quiet;
    let dark = |x: usize, y: usize| -> bool {
        if x < quiet || y < quiet || x >= quiet + w || y >= quiet + w {
            return false;
        }
        colors[(y - quiet) * w + (x - quiet)] == Color::Dark
    };
    let mut out = Vec::new();
    let mut y = 0;
    while y < size {
        let mut line = String::new();
        for x in 0..size {
            let top = dark(x, y);
            let bottom = y + 1 < size && dark(x, y + 1);
            // Foreground is the top half, background the bottom.
            let fg = if top { 30 } else { 97 };
            let bg = if bottom { 40 } else { 107 };
            line.push_str(&format!("\x1b[{fg};{bg}m▀"));
        }
        line.push_str("\x1b[0m");
        out.push(line);
        y += 2;
    }
    Some(out)
}

/// The terminal's size, when it says; 80 columns and nothing else when it
/// doesn't.
fn size(fd: RawFd) -> Size {
    // SAFETY: TIOCGWINSZ fills a winsize.
    unsafe {
        let mut ws: libc::winsize = std::mem::zeroed();
        if libc::ioctl(fd, libc::TIOCGWINSZ, &mut ws) == 0 && ws.ws_col > 0 {
            return Size {
                cols: ws.ws_col as usize,
                rows: ws.ws_row as usize,
                xpixel: ws.ws_xpixel as usize,
                ypixel: ws.ws_ypixel as usize,
            };
        }
    }
    Size::cols(80)
}

/// How the dialog ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Paired {
        name: String,
        grant: Option<GrantAnswer>,
    },
    /// Closed here (`q`, Esc or Ctrl-C while no claim was asked).
    Closed,
    /// Another dialog took over.
    Replaced,
}

/// A key and when it was pressed.
pub type Pressed = (Instant, Key);

/// Read keys from `tty` on a thread of their own, until `stop` is set or
/// the receiver goes.
pub fn key_thread(
    mut tty: Tty,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
) -> (
    mpsc::UnboundedReceiver<Pressed>,
    std::thread::JoinHandle<()>,
) {
    let (tx, rx) = mpsc::unbounded_channel();
    let h = std::thread::spawn(move || {
        use std::sync::atomic::Ordering;
        while !stop.load(Ordering::SeqCst) {
            match tty.key(Duration::from_millis(100)) {
                Ok(Some(k)) => {
                    if tx.send((Instant::now(), k)).is_err() {
                        break;
                    }
                }
                Ok(None) => {}
                Err(_) => break,
            }
        }
        // `tty` drops here, putting the terminal back.
    });
    (rx, h)
}

/// Keys pressed sooner than this after a prompt appears answer nothing.
pub const SETTLE: Duration = Duration::from_millis(300);

enum Stage {
    /// Showing the code.
    Waiting {
        link: String,
        machine: String,
        expires: Instant,
        relay: Option<String>,
        relay_connected: bool,
    },
    /// Asking about a claim.
    Asking {
        id: u64,
        lines: Vec<String>,
        deadline: Instant,
        since: Instant,
        edit: LineEdit,
    },
}

/// Where to get the Telchar app (D84): the App Store's page for it.
pub const APP_STORE_URL: &str = "https://apps.apple.com/app/id6841624451";
/// Where to get the Telchar app (D84): Google Play's page for it.
pub const GOOGLE_PLAY_URL: &str =
    "https://play.google.com/store/apps/details?id=com.skepticdogsoftware.telchar";

/// The lines on the code screen saying where to get the app, for a
/// terminal `cols` wide: one line when it fits in `cols - 1` columns, else
/// a heading and a line per store, else each store's name with its link
/// on the line under it. A link is never cut or broken: one wider than
/// the terminal is printed whole on its own line, since it can still be
/// copied. Other text that doesn't fit is cut at its end.
fn app_lines(cols: usize) -> Vec<String> {
    const HEADING: &str = "No Telchar app yet?";
    let width = cols.saturating_sub(1).max(1);
    let fits = |s: &str| UnicodeWidthStr::width(s) <= width;
    let stores = [
        ("App Store:", APP_STORE_URL),
        ("Google Play:", GOOGLE_PLAY_URL),
    ];
    let one = format!(
        "{HEADING} {} {} · {} {}",
        stores[0].0, stores[0].1, stores[1].0, stores[1].1
    );
    if fits(&one) {
        return vec![one];
    }
    let mut lines = vec![clip_end(HEADING, width)];
    for (name, url) in stores {
        let line = format!("{name} {url}");
        if fits(&line) {
            lines.push(line);
        } else {
            lines.push(clip_end(name, width));
            lines.push(url.to_string());
        }
    }
    lines
}

fn mmss(d: Duration) -> String {
    let s = d.as_secs();
    format!("{}:{:02}", s / 60, s % 60)
}

/// Draw the code screen: the QR code as an image where `graphics` can show
/// one and it fits in `size`, as half blocks otherwise, then the lines
/// under it. The countdown goes on the line after.
fn draw_code(
    out: &mut dyn Write,
    offer: &Offer,
    stage: &Stage,
    size: Size,
    graphics: Graphics,
) -> io::Result<()> {
    let Stage::Waiting {
        link,
        machine,
        relay,
        relay_connected,
        ..
    } = stage
    else {
        return Ok(());
    };
    // The last code's image first: clearing the screen leaves kitty's.
    write!(out, "{}\x1b[2J\x1b[H", graphics.delete())?;
    let png = graphics
        .image_fits(size.cols)
        .then(|| pair_image::qr_png(link))
        .flatten();
    if let Some(png) = png {
        // The image starts at the top left of the cleared screen; the text
        // goes on the row under it, wherever the terminal left the cursor.
        write!(
            out,
            "{}\x1b[{};1H",
            graphics.show(&png),
            graphics.rows(size) + 1
        )?;
    } else {
        let quiet = if size.cols >= 90 { 4 } else { 2 };
        match qr_lines(link, quiet) {
            Some(lines) => {
                for l in lines {
                    writeln!(out, "{l}")?;
                }
            }
            None => writeln!(
                out,
                "(The link is too long for a QR code; copy it instead.)"
            )?,
        }
    }
    writeln!(out)?;
    writeln!(
        out,
        "Scan this with Telchar to pair it with {}.",
        telchar_core::remote::link::printable(machine)
    )?;
    for l in app_lines(size.cols) {
        writeln!(out, "{l}")?;
    }
    let s = &offer.session;
    match &offer.title {
        Some(t) => writeln!(
            out,
            "Session: {} ({s})",
            telchar_core::remote::link::printable(t)
        )?,
        None => writeln!(out, "Session: {s}")?,
    }
    writeln!(
        out,
        "The phone gets this session only; /mobile in another session adds that one."
    )?;
    match (relay, relay_connected) {
        (Some(r), true) => writeln!(out, "Relay: {r}")?,
        (Some(r), false) => writeln!(out, "Relay: {r} (not reached yet; the phone can still try)")?,
        (None, _) => writeln!(out, "Relay: none (direct addresses only)")?,
    }
    writeln!(out, "Link: {link}")?;
    writeln!(out)?;
    // The countdown goes on the next line.
    Ok(())
}

/// The countdown line for `stage`, no wider than `cols - 1` columns: it's
/// redrawn in place with `\r`, which only goes back to the start of the
/// screen row the cursor is on, so a line that wraps would leave a copy
/// behind on every tick.
fn countdown_line(stage: &Stage, now: Instant, cols: usize) -> String {
    let width = cols.saturating_sub(1).max(1);
    match stage {
        Stage::Waiting { expires, .. } => {
            let left = mmss(expires.saturating_duration_since(now));
            let choices = [
                format!("Code expires in {left}, then a new one shows.  [c] copy link   [q] close"),
                format!("Code expires in {left}.  [c] copy link  [q] close"),
                format!("Expires in {left}  [c] copy  [q] close"),
                format!("{left}  [c] [q]"),
            ];
            let last = choices.len() - 1;
            choices
                .into_iter()
                .enumerate()
                .find(|(i, c)| *i == last || UnicodeWidthStr::width(c.as_str()) <= width)
                .map(|(_, c)| clip_end(&c, width))
                .unwrap_or_default()
        }
        Stage::Asking {
            deadline,
            edit,
            since,
            ..
        } => {
            let left = mmss(deadline.saturating_duration_since(now));
            if now < *since + SETTLE {
                // Keys answer nothing yet; say so by not asking.
                return clip_end(&format!("({left} left)"), width);
            }
            let prefix = format!("({left} left) Answer: ");
            let room = width.saturating_sub(UnicodeWidthStr::width(prefix.as_str()));
            if room == 0 {
                return clip_end(&prefix, width);
            }
            // What's typed keeps its end, where the cursor is.
            format!("{prefix}{}", clip_start(&edit.text, room))
        }
    }
}

/// `s` cut to `width` columns at its end.
fn clip_end(s: &str, width: usize) -> String {
    let mut out = String::new();
    let mut used = 0;
    for ch in s.chars() {
        let w = UnicodeWidthChar::width(ch).unwrap_or(0);
        if used + w > width {
            break;
        }
        used += w;
        out.push(ch);
    }
    out
}

/// `s` cut to `width` columns at its start, with `…` showing the cut.
fn clip_start(s: &str, width: usize) -> String {
    if UnicodeWidthStr::width(s) <= width {
        return s.to_string();
    }
    let mut kept: Vec<char> = Vec::new();
    let mut used = 1; // the ellipsis
    for ch in s.chars().rev() {
        let w = UnicodeWidthChar::width(ch).unwrap_or(0);
        if used + w > width {
            break;
        }
        used += w;
        kept.push(ch);
    }
    kept.reverse();
    let mut out = String::from("…");
    out.extend(kept);
    out
}

fn draw_countdown(out: &mut dyn Write, stage: &Stage, cols: usize) -> io::Result<()> {
    write!(
        out,
        "\r\x1b[2K{}",
        countdown_line(stage, Instant::now(), cols)
    )?;
    out.flush()
}

fn draw_asking(out: &mut dyn Write, stage: &Stage, graphics: Graphics) -> io::Result<()> {
    let Stage::Asking { lines, .. } = stage else {
        return Ok(());
    };
    write!(out, "{}\x1b[2J\x1b[H", graphics.delete())?;
    for l in lines {
        writeln!(out, "{l}")?;
    }
    writeln!(out)?;
    Ok(())
}

/// Copy `text` to the clipboard with OSC 52, where the terminal allows it.
fn copy(out: &mut dyn Write, text: &str) -> io::Result<()> {
    use base64::Engine;
    let b = base64::engine::general_purpose::STANDARD.encode(text);
    write!(out, "\x1b]52;c;{b}\x07")?;
    out.flush()
}

/// Run the dialog on `conn` (a `pair` connection), reading `keys` and
/// drawing on `out` (a terminal of `size` that can show `graphics`),
/// until a phone is paired or the dialog closes. However it ends (an
/// error, a panic, or the future dropped), the QR code's image is taken
/// off the screen.
pub async fn run(
    conn: &mut control::Conn,
    offer: &Offer,
    keys: &mut mpsc::UnboundedReceiver<Pressed>,
    out: &mut (dyn Write + Send),
    size: Size,
    graphics: Graphics,
) -> anyhow::Result<Outcome> {
    let guard = Unshow { out, graphics };
    dialog(conn, offer, keys, &mut *guard.out, size, graphics).await
}

/// Takes the QR code's image off the screen when dropped, so it goes on
/// every way out of the dialog, a panic included.
struct Unshow<'a> {
    out: &'a mut (dyn Write + Send),
    graphics: Graphics,
}

impl Drop for Unshow<'_> {
    fn drop(&mut self) {
        let gone = self.graphics.delete();
        if !gone.is_empty() {
            let _ = write!(self.out, "{gone}");
            let _ = self.out.flush();
        }
    }
}

async fn dialog(
    conn: &mut control::Conn,
    offer: &Offer,
    keys: &mut mpsc::UnboundedReceiver<Pressed>,
    out: &mut (dyn Write + Send),
    size: Size,
    graphics: Graphics,
) -> anyhow::Result<Outcome> {
    let mut stage: Option<Stage> = None;
    let mut tick = tokio::time::interval(Duration::from_secs(1));
    let mut note: Option<String> = None;
    loop {
        let (deadline, settle) = match &stage {
            Some(Stage::Asking {
                deadline, since, ..
            }) => (
                Some(*deadline),
                (Instant::now() < *since + SETTLE).then_some(*since + SETTLE),
            ),
            _ => (None, None),
        };
        let far = Instant::now() + Duration::from_secs(3600);
        tokio::select! {
            f = conn.next() => {
                let Some(f) = f? else {
                    anyhow::bail!("the gateway closed the pairing");
                };
                match f {
                    Frame::Code { link, machine, expires_in_ms, relay, relay_connected, .. } => {
                        let s = Stage::Waiting {
                            link,
                            machine,
                            expires: Instant::now() + Duration::from_millis(expires_in_ms),
                            relay,
                            relay_connected,
                        };
                        draw_code(out, offer, &s, size, graphics)?;
                        if let Some(n) = note.take() {
                            writeln!(out, "{n}")?;
                        }
                        draw_countdown(out, &s, size.cols)?;
                        stage = Some(s);
                    }
                    Frame::Confirm { id, device, check, expires_in_ms } => {
                        let now = Instant::now();
                        let s = Stage::Asking {
                            id,
                            lines: prompt_lines(offer, &device, &check),
                            deadline: now + Duration::from_millis(expires_in_ms),
                            since: now,
                            edit: LineEdit::default(),
                        };
                        write!(out, "\x07")?;
                        draw_asking(out, &s, graphics)?;
                        draw_countdown(out, &s, size.cols)?;
                        stage = Some(s);
                    }
                    Frame::Paired { device, grant } => {
                        return Ok(Outcome::Paired { name: device.name, grant });
                    }
                    Frame::Refused { reason } => {
                        note = Some(format!("Not paired: {reason}."));
                        stage = None;
                    }
                    Frame::Replaced => return Ok(Outcome::Replaced),
                    Frame::Error { message } => anyhow::bail!(message),
                    Frame::Ok | Frame::Status(_) | Frame::Shared { .. } => {}
                }
            }
            k = keys.recv() => {
                let Some((at, k)) = k else {
                    anyhow::bail!("the terminal closed");
                };
                match &mut stage {
                    None => {
                        if k == Key::Interrupt {
                            return Ok(Outcome::Closed);
                        }
                    }
                    Some(s @ Stage::Waiting { .. }) => match k {
                        Key::Char('c') | Key::Char('C') => {
                            if let Stage::Waiting { link, .. } = &*s {
                                copy(out, link)?;
                            }
                            write!(out, "\r\x1b[2KLink copied (where the terminal allows it).")?;
                            out.flush()?;
                        }
                        Key::Char('q') | Key::Char('Q') | Key::Esc | Key::Interrupt => {
                            return Ok(Outcome::Closed);
                        }
                        _ => {}
                    },
                    Some(Stage::Asking { id, since, edit, .. }) => {
                        // A key pressed as the prompt appeared answers nothing.
                        if at < *since + SETTLE {
                            continue;
                        }
                        let id = *id;
                        let refuse = Answer { id, allow: false, grant: None };
                        let send = match edit.feed(&k) {
                            Edit::Typing => None,
                            Edit::Cancel => Some(refuse),
                            Edit::Interrupt => {
                                conn.send(&refuse).await?;
                                return Ok(Outcome::Closed);
                            }
                            Edit::Submit(line) if allows(&line) => Some(Answer {
                                id,
                                allow: true,
                                grant: Some(offer.grant()),
                            }),
                            Edit::Submit(_) => Some(refuse),
                        };
                        match send {
                            Some(a) => {
                                // One answer per prompt: wait for the gateway's word.
                                conn.send(&a).await?;
                                stage = None;
                                write!(out, "\r\x1b[2K")?;
                                out.flush()?;
                            }
                            None => {
                                if let Some(s) = &stage {
                                    draw_countdown(out, s, size.cols)?;
                                }
                            }
                        }
                    }
                }
            }
            _ = tokio::time::sleep_until(settle.unwrap_or(far).into()) => {
                // Settled: now it asks.
                if let Some(s) = &stage {
                    draw_countdown(out, s, size.cols)?;
                }
            }
            _ = tick.tick() => {
                if let Some(s) = &stage {
                    draw_countdown(out, s, size.cols)?;
                }
            }
            _ = tokio::time::sleep_until(deadline.unwrap_or(far).into()) => {
                // Out of time here too: stop asking, and leave the refusal
                // to the gateway's own timeout. Answering "no" here would be
                // recorded as "refused at the terminal" when nobody answered
                // (on a busy machine this clock can fire first).
                if matches!(stage, Some(Stage::Asking { .. })) {
                    stage = None;
                    write!(out, "\r\x1b[2K")?;
                    out.flush()?;
                }
            }
        }
    }
}

/// The terminal's size.
pub fn tty_size(t: &std::fs::File) -> Size {
    size(t.as_raw_fd())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pair_image::BOX_ROWS;

    fn keys(bytes: &[u8]) -> Vec<Key> {
        let mut b = bytes.to_vec();
        let mut out = vec![];
        while !b.is_empty() {
            out.push(take_key(&mut b));
        }
        out
    }

    #[test]
    fn bytes_become_keys() {
        assert_eq!(
            keys(b"y\r\x7f\x1b\x03"),
            [
                Key::Char('y'),
                Key::Enter,
                Key::Backspace,
                Key::Esc,
                Key::Interrupt
            ]
        );
        // An arrow key is one ignored key, not an Esc and letters.
        assert_eq!(keys(b"\x1b[A"), [Key::Other]);
        assert_eq!(keys(b"\x1b[1;5Cy"), [Key::Other, Key::Char('y')]);
        assert_eq!(keys("é".as_bytes()), [Key::Char('é')]);
        assert_eq!(keys(b"\xff"), [Key::Other]);
        assert_eq!(keys(b"\x01"), [Key::Other]);
    }

    /// A pseudo-terminal's two ends: the master to type into, the slave
    /// as the dialog's terminal.
    fn pty() -> (std::fs::File, Tty) {
        use std::os::fd::FromRawFd;
        let (mut m, mut s) = (0, 0);
        // SAFETY: openpty fills two descriptors this test then owns.
        let r = unsafe {
            libc::openpty(
                &mut m,
                &mut s,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        assert_eq!(r, 0);
        // SAFETY: fresh descriptors from openpty.
        let (m, s) = unsafe { (std::fs::File::from_raw_fd(m), std::fs::File::from_raw_fd(s)) };
        let mut t = Tty::from_file(s).unwrap();
        t.raw().unwrap();
        (m, t)
    }

    /// Regression: macOS's `poll` doesn't work on terminals, so a lone Esc
    /// waited for the next key and was eaten with it, and no wait timed
    /// out.
    #[test]
    fn a_real_terminal_gives_a_lone_esc_and_times_out() {
        let (mut m, mut t) = pty();
        let start = Instant::now();
        assert_eq!(t.key(Duration::from_millis(100)).unwrap(), None);
        assert!(start.elapsed() < Duration::from_secs(2));
        m.write_all(b"\x1b").unwrap();
        assert_eq!(t.key(Duration::from_secs(5)).unwrap(), Some(Key::Esc));
        m.write_all(b"y\r\x1b[A").unwrap();
        assert_eq!(t.key(Duration::from_secs(5)).unwrap(), Some(Key::Char('y')));
        assert_eq!(t.key(Duration::from_secs(5)).unwrap(), Some(Key::Enter));
        assert_eq!(t.key(Duration::from_secs(5)).unwrap(), Some(Key::Other));
        // Typed ahead, then flushed: gone.
        m.write_all(b"yes\r").unwrap();
        std::thread::sleep(Duration::from_millis(50));
        t.flush_input();
        assert_eq!(t.key(Duration::from_millis(100)).unwrap(), None);
    }

    #[test]
    fn a_file_that_isnt_a_terminal_is_refused() {
        let f = tempfile::tempfile().unwrap();
        assert!(Tty::from_file(f).is_err());
    }

    #[test]
    fn only_y_or_yes_allows() {
        for y in ["y", "Y", "yes", " YES "] {
            assert!(allows(y), "{y}");
        }
        for n in ["", "n", "no", "yy", "ye", "yes please", "1", "true", "ok"] {
            assert!(!allows(n), "{n:?}");
        }
        // D62, D81: `w` was watch only and `a` all sessions; now they're
        // anything else, so they refuse.
        for w in [
            "w", "W", "watch", " watch ", "w y", "yw", "a", "A", "all", " ALL ", "a y",
        ] {
            assert!(!allows(w), "{w:?}");
        }
    }

    #[test]
    fn line_editing() {
        let mut e = LineEdit::default();
        assert_eq!(e.feed(&Key::Char('y')), Edit::Typing);
        assert_eq!(e.feed(&Key::Char('x')), Edit::Typing);
        assert_eq!(e.feed(&Key::Backspace), Edit::Typing);
        assert_eq!(e.feed(&Key::Other), Edit::Typing);
        assert_eq!(e.feed(&Key::Enter), Edit::Submit("y".into()));
        assert_eq!(e.feed(&Key::Enter), Edit::Submit(String::new()));
        assert_eq!(e.feed(&Key::Esc), Edit::Cancel);
        assert_eq!(e.feed(&Key::Interrupt), Edit::Interrupt);
        for _ in 0..100 {
            e.feed(&Key::Char('a'));
        }
        assert_eq!(e.text.len(), 16, "bounded");
    }

    /// D81: a yes grants the session `/mobile` was typed in, nothing more.
    #[test]
    fn a_yes_grants_the_session_alone() {
        let s = Offer {
            session: "ses_1".into(),
            title: Some("t".into()),
        };
        assert_eq!(s.grant(), GrantAnswer::new("ses_1"));
    }

    #[test]
    fn the_prompt_shows_name_platform_short_id_session_and_check_code() {
        let o = Offer {
            session: "ses_1".into(),
            title: Some("fix-the-login-page".into()),
        };
        let d = Asking {
            id: "f8820d751e90d88eca3b848440efc98ae226f1552a6fb5c76c7ad09c96832dc6".into(),
            name: "My iPhone".into(),
            platform: "ios".into(),
            paired: false,
        };
        let l = prompt_lines(&o, &d, "779 852 318 371");
        assert_eq!(
            l[0],
            "Allow \"My iPhone\" (ios, f8820d751e) to control \"fix-the-login-page\"?"
        );
        assert_eq!(l[1], "Check code on the phone: 779 852 318 371");
        assert_eq!(l[2], "[y] yes   [n] no");
        assert!(
            !l.iter().any(|l| l.contains("watch") || l.contains("all")),
            "D62, D81: {l:?}"
        );
        let paired = Asking {
            paired: true,
            ..d.clone()
        };
        assert!(prompt_lines(&o, &paired, "x")[0].contains("(paired device)"));
        // A hostile name can't move the cursor or reorder the text.
        let evil = Asking {
            name: "\u{1b}[2J\u{202e}x".into(),
            ..d
        };
        let l = prompt_lines(&o, &evil, "x");
        assert!(
            !l[0].contains('\u{1b}') && !l[0].contains('\u{202e}'),
            "{}",
            l[0]
        );
    }

    #[test]
    fn the_qr_code_is_square_with_a_quiet_zone() {
        let link = "telchar://pair?v=1&n=aa980150be84faa3788d7d170f02984f084bcaeb6871fe1fe7805ff2505a375c&m=mini&c=pn00cOpwBxfLmPR62H1EaQ";
        let lines = qr_lines(link, 4).unwrap();
        let cells = |l: &str| l.matches('▀').count();
        let w = cells(&lines[0]);
        assert!(lines.iter().all(|l| cells(l) == w));
        assert_eq!(lines.len(), w.div_ceil(2));
        // The quiet zone is light: the first row is light on light.
        assert!(lines[0]
            .split('▀')
            .all(|c| c.is_empty() || c.contains("97;107m") || c.contains("\x1b[0m")));
        // A version with error correction L.
        let code = qrcode::QrCode::with_error_correction_level(link, qrcode::EcLevel::L).unwrap();
        assert_eq!(code.error_correction_level(), qrcode::EcLevel::L);
        assert_eq!(w, code.width() + 8);
    }

    const LINK: &str = "telchar://pair?v=1&n=aa980150be84faa3788d7d170f02984f084bcaeb6871fe1fe7805ff2505a375c&m=mini&c=pn00cOpwBxfLmPR62H1EaQ";

    fn waiting(link: &str) -> Stage {
        Stage::Waiting {
            link: link.into(),
            machine: "mini".into(),
            expires: Instant::now() + Duration::from_secs(180),
            relay: None,
            relay_connected: false,
        }
    }

    fn drawn(link: &str, cols: usize, g: Graphics) -> String {
        let offer = Offer {
            session: "ses_1".into(),
            title: Some("fix it".into()),
        };
        let mut out = Vec::new();
        draw_code(&mut out, &offer, &waiting(link), Size::cols(cols), g).unwrap();
        draw_countdown(&mut out, &waiting(link), cols).unwrap();
        String::from_utf8(out).unwrap()
    }

    /// The screen a terminal shows for `s` (the terminal turns `\n` into
    /// `\r\n`; images are invisible to vt100).
    fn screen(s: &str, cols: u16) -> vt100::Parser {
        let mut p = vt100::Parser::new(60, cols, 0);
        p.process(s.replace('\n', "\r\n").as_bytes());
        p
    }

    fn row(p: &vt100::Parser, r: u16) -> String {
        let cols = p.screen().size().1;
        p.screen().contents_between(r, 0, r, cols)
    }

    #[test]
    fn an_image_terminal_gets_the_image_and_the_text_under_its_box() {
        for g in [Graphics::Kitty, Graphics::Iterm] {
            let s = drawn(LINK, 100, g);
            // Cleared (kitty's last image deleted first), then the image at
            // the top left, then the cursor under the box.
            let start = format!("{}\x1b[2J\x1b[H", g.delete());
            assert!(s.starts_with(&start), "{g:?}");
            let png = pair_image::qr_png(LINK).unwrap();
            let show = g.show(&png);
            assert_eq!(s[start.len()..].find(&show), Some(0), "{g:?}");
            assert!(s[start.len() + show.len()..].starts_with("\x1b[13;1H"));
            // No half blocks, and one image.
            assert!(!s.contains('▀'));
            let marker = match g {
                Graphics::Kitty => "a=T,",
                _ => "]1337;File=",
            };
            assert_eq!(s.matches(marker).count(), 1);
            // On screen: the box's rows are empty, the text below.
            let p = screen(&s, 100);
            for r in 0..BOX_ROWS as u16 {
                assert_eq!(row(&p, r).trim(), "", "{g:?} row {r}");
            }
            assert_eq!(row(&p, BOX_ROWS as u16).trim(), "");
            assert!(row(&p, BOX_ROWS as u16 + 1)
                .starts_with("Scan this with Telchar to pair it with mini."));
            // Where to get the app (D84), a line per store at 100 columns.
            assert_eq!(row(&p, BOX_ROWS as u16 + 2), "No Telchar app yet?");
            assert_eq!(
                row(&p, BOX_ROWS as u16 + 3),
                format!("App Store: {APP_STORE_URL}")
            );
            assert_eq!(
                row(&p, BOX_ROWS as u16 + 4),
                format!("Google Play: {GOOGLE_PLAY_URL}")
            );
            assert_eq!(row(&p, BOX_ROWS as u16 + 5), "Session: fix it (ses_1)");
            assert_eq!(
                row(&p, BOX_ROWS as u16 + 6),
                "The phone gets this session only; /mobile in another session adds that one."
            );
            assert!(row(&p, BOX_ROWS as u16 + 7).starts_with("Relay: none"));
            assert_eq!(
                row(&p, BOX_ROWS as u16 + 8),
                format!("Link: {LINK}")
                    .chars()
                    .take(100)
                    .collect::<String>()
            );
            let all = p.screen().contents();
            assert!(
                all.contains("Code expires in 2:5") || all.contains("Code expires in 3:00"),
                "{all}"
            );
            // The mouse is never captured.
            assert!(
                !s.contains("\x1b[?1000") && !s.contains("\x1b[?1002") && !s.contains("\x1b[?1006")
            );
        }
    }

    #[test]
    fn a_text_terminal_keeps_the_half_blocks() {
        let s = drawn(LINK, 100, Graphics::Text);
        assert!(s.starts_with("\x1b[2J\x1b[H"));
        assert!(s.contains('▀'));
        assert!(!s.contains("\x1b_G") && !s.contains("1337;File"));
        let rows = qr_lines(LINK, 4).unwrap().len() as u16;
        let p = screen(&s, 100);
        assert!(row(&p, rows + 1).starts_with("Scan this with Telchar"));
    }

    #[test]
    fn a_terminal_narrower_than_the_box_gets_text() {
        for g in [Graphics::Kitty, Graphics::Iterm] {
            let s = drawn(LINK, pair_image::BOX_COLS - 1, g);
            assert!(s.contains('▀'), "{g:?}");
            assert!(!s.contains("a=T,") && !s.contains("1337;File"), "{g:?}");
            // Exactly the box's width is enough.
            let s = drawn(LINK, pair_image::BOX_COLS, g);
            assert!(!s.contains('▀'), "{g:?}");
        }
    }

    #[test]
    fn a_link_too_long_for_a_qr_code_says_so_in_every_terminal() {
        let long = format!("telchar://pair?c={}", "x".repeat(3000));
        for g in [Graphics::Text, Graphics::Kitty, Graphics::Iterm] {
            let s = drawn(&long, 100, g);
            assert!(s.contains("(The link is too long for a QR code; copy it instead.)"));
            assert!(!s.contains('▀') && !s.contains("a=T,") && !s.contains("1337;File"));
            assert!(s.contains(&format!("Link: {long}")));
        }
    }

    #[test]
    fn redrawing_leaves_one_image() {
        // Three codes in a row, as the countdown renews them: kitty's old
        // image is deleted before each clear; iTerm2's goes with the text.
        let mut all = String::new();
        for i in 0..3 {
            all.push_str(&drawn(&format!("{LINK}{i}"), 100, Graphics::Kitty));
        }
        let del = Graphics::Kitty.delete();
        assert_eq!(all.matches(&format!("{del}\x1b[2J")).count(), 3);
        assert_eq!(all.matches("\x1b[2J").count(), 3);
        assert_eq!(all.matches("a=T,").count(), 3);
        // Every image comes after a delete and a clear.
        let mut last_clear = 0;
        for (i, _) in all.match_indices("a=T,") {
            let clear = all[..i].rfind(&format!("{del}\x1b[2J")).unwrap();
            assert!(clear >= last_clear);
            last_clear = clear + 1;
        }
    }

    #[test]
    fn the_confirmation_takes_kittys_image_away() {
        let stage = Stage::Asking {
            id: 1,
            lines: vec!["Allow?".into()],
            deadline: Instant::now() + Duration::from_secs(60),
            since: Instant::now(),
            edit: LineEdit::default(),
        };
        let mut out = Vec::new();
        draw_asking(&mut out, &stage, Graphics::Kitty).unwrap();
        let s = String::from_utf8(out).unwrap();
        assert!(s.starts_with(&format!("{}\x1b[2J\x1b[H", Graphics::Kitty.delete())));
        let mut out = Vec::new();
        draw_asking(&mut out, &stage, Graphics::Iterm).unwrap();
        assert!(String::from_utf8(out).unwrap().starts_with("\x1b[2J\x1b[H"));
    }

    /// kitty is sent only the width; the text goes under as many rows as
    /// the square image covers for the terminal's cell shape.
    #[test]
    fn the_text_goes_under_kittys_image_by_the_cell_shape() {
        let offer = Offer::default();
        for (size, rows) in [
            // 10x20 cells: 12 rows.
            (
                Size {
                    cols: 100,
                    rows: 40,
                    xpixel: 1000,
                    ypixel: 800,
                },
                12,
            ),
            // 8x20 cells: 10 rows.
            (
                Size {
                    cols: 100,
                    rows: 40,
                    xpixel: 800,
                    ypixel: 800,
                },
                10,
            ),
            // No pixels reported: 12.
            (Size::cols(100), 12),
        ] {
            let mut out = Vec::new();
            draw_code(&mut out, &offer, &waiting(LINK), size, Graphics::Kitty).unwrap();
            let s = String::from_utf8(out).unwrap();
            assert!(!s.contains(",r="), "never a row count");
            assert!(s.contains(&format!("\x1b\\\x1b[{};1H", rows + 1)), "{rows}");
            let p = screen(&s, 100);
            assert!(row(&p, rows as u16 + 1).starts_with("Scan this with Telchar"));
        }
        // iTerm2 keeps its 12-row box whatever the cells.
        let size = Size {
            cols: 100,
            rows: 40,
            xpixel: 800,
            ypixel: 800,
        };
        let mut out = Vec::new();
        draw_code(&mut out, &offer, &waiting(LINK), size, Graphics::Iterm).unwrap();
        assert!(String::from_utf8(out).unwrap().contains("\x07\x1b[13;1H"));
    }

    /// The guard deletes kitty's image when dropped by a panic too.
    #[test]
    fn a_panic_still_deletes_kittys_image() {
        let mut out: Vec<u8> = Vec::new();
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let g = Unshow {
                out: &mut out,
                graphics: Graphics::Kitty,
            };
            write!(g.out, "drawn").unwrap();
            panic!("mid-dialog");
        }));
        assert!(r.is_err());
        let s = String::from_utf8(out).unwrap();
        assert_eq!(s, format!("drawn{}", Graphics::Kitty.delete()));
        // Other protocols write nothing.
        for g in [Graphics::Iterm, Graphics::Text] {
            let mut out: Vec<u8> = Vec::new();
            drop(Unshow {
                out: &mut out,
                graphics: g,
            });
            assert!(out.is_empty());
        }
    }

    fn asking(text: &str) -> Stage {
        let now = Instant::now();
        Stage::Asking {
            id: 1,
            lines: Vec::new(),
            deadline: now + Duration::from_secs(120),
            since: now - SETTLE - Duration::from_secs(1),
            edit: LineEdit { text: text.into() },
        }
    }

    fn cells(s: &str) -> usize {
        UnicodeWidthStr::width(s)
    }

    /// The links are the stores' own pages, written once, and the docs
    /// give the same ones.
    #[test]
    fn the_store_links_are_the_apps_pages_and_the_docs_match() {
        assert_eq!(APP_STORE_URL, "https://apps.apple.com/app/id6841624451");
        assert_eq!(
            GOOGLE_PLAY_URL,
            "https://play.google.com/store/apps/details?id=com.skepticdogsoftware.telchar"
        );
        for url in [APP_STORE_URL, GOOGLE_PLAY_URL] {
            assert!(url.starts_with("https://"), "{url}");
            assert!(url.chars().all(|c| c.is_ascii_graphic()), "{url}");
        }
        let doc = include_str!("../../../docs/remote.md");
        assert!(doc.contains(APP_STORE_URL) && doc.contains(GOOGLE_PLAY_URL));
    }

    #[test]
    fn the_app_line_is_one_line_when_it_fits() {
        let one = format!(
            "No Telchar app yet? App Store: {APP_STORE_URL} · Google Play: {GOOGLE_PLAY_URL}"
        );
        let need = cells(&one) + 1;
        assert_eq!(app_lines(500), app_lines(need));
        assert_eq!(app_lines(need), [one]);
        // One column less: a line per store.
        assert_eq!(
            app_lines(need - 1),
            [
                "No Telchar app yet?".to_string(),
                format!("App Store: {APP_STORE_URL}"),
                format!("Google Play: {GOOGLE_PLAY_URL}"),
            ]
        );
    }

    #[test]
    fn a_narrow_terminal_gets_each_link_whole_on_its_own_line() {
        // 80 columns: the App Store's line fits, Google Play's link goes
        // under its name.
        assert_eq!(
            app_lines(80),
            [
                "No Telchar app yet?".to_string(),
                format!("App Store: {APP_STORE_URL}"),
                "Google Play:".to_string(),
                GOOGLE_PLAY_URL.to_string(),
            ]
        );
        // 40 columns: both links on their own lines; Google Play's is
        // wider than the terminal and still printed whole.
        assert_eq!(
            app_lines(40),
            [
                "No Telchar app yet?".to_string(),
                "App Store:".to_string(),
                APP_STORE_URL.to_string(),
                "Google Play:".to_string(),
                GOOGLE_PLAY_URL.to_string(),
            ]
        );
        // Narrower than the heading: the words are cut, the links never.
        let lines = app_lines(8);
        assert_eq!(lines[0], "No Telc");
        assert!(lines.contains(&APP_STORE_URL.to_string()));
        assert!(lines.contains(&GOOGLE_PLAY_URL.to_string()));
        // Unknown width (0) behaves like the narrowest.
        assert_eq!(app_lines(0), app_lines(1));
    }

    /// Bounded property: at every width, each line fits in `cols - 1`
    /// columns unless it's a link alone, and each link shows exactly once,
    /// whole, on one line.
    #[test]
    fn at_any_width_only_a_whole_link_is_wider_than_the_terminal() {
        for cols in 0..=400usize {
            let width = cols.saturating_sub(1).max(1);
            let lines = app_lines(cols);
            for l in &lines {
                assert!(
                    cells(l) <= width || l == APP_STORE_URL || l == GOOGLE_PLAY_URL,
                    "{cols}: {l}"
                );
                assert!(!l.contains('\n') && !l.contains('\r'), "{cols}: {l:?}");
            }
            for url in [APP_STORE_URL, GOOGLE_PLAY_URL] {
                let on = lines.iter().filter(|l| l.contains(url)).count();
                assert_eq!(on, 1, "{cols}: {url}");
                assert_eq!(lines.concat().matches(url).count(), 1, "{cols}");
            }
            assert!((1..=5).contains(&lines.len()), "{cols}");
        }
    }

    /// On screen, in a terminal of every kind and width: the app lines sit
    /// right under "Scan this…", none wraps except a link wider than the
    /// terminal, and each link reads whole (across the rows it wraps onto).
    #[test]
    fn the_code_screen_shows_the_links_at_wide_and_narrow_widths() {
        for g in [Graphics::Text, Graphics::Kitty, Graphics::Iterm] {
            for cols in [30usize, 40, 60, 80, 90, 100, 162, 163, 200] {
                let s = drawn(LINK, cols, g);
                // The raw output: the lines between "Scan this…" and
                // "Session:" are exactly app_lines, so no link is broken.
                let raw: Vec<&str> = s.split('\n').collect();
                let scan = raw
                    .iter()
                    .position(|l| l.starts_with("Scan this with Telchar"))
                    .unwrap();
                let session = raw.iter().position(|l| l.starts_with("Session:")).unwrap();
                let want = app_lines(cols);
                assert_eq!(raw[scan + 1..session], want[..], "{g:?} {cols}");
                // On screen (tall enough for the half blocks), each app
                // line starts a row, after the "Scan this…" rows, in order;
                // it takes more than one row only when it's a link wider
                // than the terminal, and its rows joined read it whole.
                let p = {
                    let mut p = vt100::Parser::new(200, cols as u16, 0);
                    p.process(s.replace('\n', "\r\n").as_bytes());
                    p
                };
                let mut r = (0..200u16)
                    .find(|&r| row(&p, r).starts_with("Scan this with Telchar"))
                    .unwrap();
                while p.screen().row_wrapped(r) {
                    r += 1;
                }
                r += 1;
                for l in &want {
                    let mut whole = row(&p, r);
                    let mut n = 1;
                    while p.screen().row_wrapped(r) {
                        r += 1;
                        whole.push_str(&row(&p, r));
                        n += 1;
                    }
                    assert_eq!(&whole, l, "{g:?} {cols}");
                    if n > 1 {
                        let is_url = l == APP_STORE_URL || l == GOOGLE_PLAY_URL;
                        assert!(is_url && cells(l) > cols, "{g:?} {cols}: {l} wrapped");
                    }
                    r += 1;
                }
                assert!(row(&p, r).starts_with("Session:"), "{g:?} {cols}");
            }
        }
    }

    #[test]
    fn the_countdown_is_the_full_sentence_when_it_fits() {
        let s = waiting("telchar://pair?v=1");
        let line = countdown_line(&s, Instant::now(), 100);
        assert!(line.starts_with("Code expires in "), "{line}");
        assert!(
            line.ends_with("then a new one shows.  [c] copy link   [q] close"),
            "{line}"
        );
    }

    #[test]
    fn the_countdown_gets_shorter_on_a_narrow_terminal_and_never_wraps() {
        let s = waiting("telchar://pair?v=1");
        let now = Instant::now();
        // A phone over ssh is about 60 columns wide.
        let line = countdown_line(&s, now, 60);
        assert!(cells(&line) <= 59, "{line}");
        assert!(
            line.contains("[c] copy link") && line.contains("[q] close"),
            "{line}"
        );
        let line = countdown_line(&s, now, 40);
        assert!(cells(&line) <= 39 && line.contains("[q] close"), "{line}");
        let line = countdown_line(&s, now, 20);
        assert!(cells(&line) <= 19 && line.contains("[q]"), "{line}");
        for cols in 0..=200 {
            let line = countdown_line(&s, now, cols);
            assert!(
                cells(&line) <= cols.saturating_sub(1).max(1),
                "{cols}: {line}"
            );
        }
    }

    /// The bug this fixes: a countdown wider than the terminal wrapped, and
    /// `\r` went back only to the wrapped row, so every tick left a line.
    #[test]
    fn ticking_on_a_narrow_terminal_redraws_one_line_in_place() {
        for cols in [20u16, 30, 45, 60, 79, 80, 120] {
            let s = waiting("telchar://pair?v=1&n=abc&c=xyz");
            let mut out = Vec::new();
            for _ in 0..12 {
                draw_countdown(&mut out, &s, cols as usize).unwrap();
            }
            let p = screen(&String::from_utf8(out).unwrap(), cols);
            let shown = (0..60)
                .map(|r| row(&p, r))
                .filter(|l| l.contains("[q]") || l.contains("xpires"))
                .count();
            assert_eq!(shown, 1, "{cols} columns");
            assert_eq!(p.screen().cursor_position().0, 0, "{cols} columns");
        }
    }

    #[test]
    fn a_long_answer_keeps_its_end_and_fits() {
        let typed = "a".repeat(30) + "the end";
        let line = countdown_line(&asking(&typed), Instant::now(), 40);
        assert!(cells(&line) <= 39, "{line}");
        assert!(
            line.contains("Answer: …") && line.ends_with("the end"),
            "{line}"
        );
        // Short answers are shown whole.
        let line = countdown_line(&asking("yes"), Instant::now(), 40);
        assert!(line.ends_with("Answer: yes"), "{line}");
        // Wider than the prompt itself: the prompt is cut, nothing typed shows.
        let line = countdown_line(&asking("all"), Instant::now(), 12);
        assert!(cells(&line) <= 11, "{line}");
    }

    #[test]
    fn wide_characters_count_as_two_columns() {
        let typed = "日本語の答え🙂🙂🙂";
        for cols in [10, 20, 25, 30, 80] {
            let line = countdown_line(&asking(typed), Instant::now(), cols);
            assert!(cells(&line) < cols, "{cols}: {line}");
        }
        assert_eq!(clip_end("日本語", 5), "日本");
        assert_eq!(clip_start("日本語", 5), "…本語");
        assert_eq!(clip_start("日本語", 4), "…語");
        assert_eq!(clip_start("abc", 3), "abc");
        assert_eq!(clip_end("", 0), "");
    }

    /// Bounded property: any typed text at any width fits, and its last
    /// character is still shown when there's room for one.
    #[test]
    fn any_answer_at_any_width_fits() {
        let pool: Vec<char> = "ab yes all 日本 🙂 é\u{301}".chars().collect();
        let mut x: u64 = 0x9e37_79b9_7f4a_7c15;
        for _ in 0..2000 {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            let len = (x % 60) as usize;
            let cols = (x >> 8) as usize % 130;
            let typed: String = (0..len)
                .map(|i| pool[((x >> (i % 50)) as usize + i) % pool.len()])
                .collect();
            let line = countdown_line(&asking(&typed), Instant::now(), cols);
            assert!(
                cells(&line) <= cols.saturating_sub(1).max(1),
                "{cols} {typed:?}: {line}"
            );
        }
    }
}

/// The dialog against a real gateway (in process, loopback, relays off)
/// and a fake phone, with keys fed in as a terminal would send them.
#[cfg(test)]
mod dialog_tests {
    use super::*;
    use std::sync::{Arc, Mutex};
    use telchar_core::remote::gateway::{self, Options};
    use telchar_core::remote::phone::{self, Phone};
    use telchar_core::remote::settings::Relay;

    const WAIT: Duration = Duration::from_secs(20);

    /// What the dialog draws, and how far the test has read it.
    #[derive(Clone, Default)]
    struct Screen(Arc<Mutex<(String, usize)>>);

    impl Write for Screen {
        fn write(&mut self, b: &[u8]) -> io::Result<usize> {
            self.0
                .lock()
                .unwrap()
                .0
                .push_str(&String::from_utf8_lossy(b));
            Ok(b.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl Screen {
        /// Wait for `text` after what was read so far, and read past it.
        async fn until(&self, text: &str) {
            let deadline = tokio::time::Instant::now() + WAIT;
            loop {
                {
                    let mut g = self.0.lock().unwrap();
                    let (s, pos) = &mut *g;
                    if let Some(i) = s[*pos..].find(text) {
                        *pos += i + text.len();
                        return;
                    }
                }
                assert!(
                    tokio::time::Instant::now() < deadline,
                    "{text:?} never showed: {}",
                    {
                        let g = self.0.lock().unwrap();
                        g.0[g.1..].to_string()
                    }
                );
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }

        /// The newest link drawn.
        fn link(&self) -> Option<String> {
            let g = self.0.lock().unwrap();
            let i = g.0.rfind("Link: ")?;
            let rest = &g.0[i + 6..];
            Some(rest[..rest.find('\n')?].trim().to_string())
        }
    }

    struct World {
        _tmp: tempfile::TempDir,
        db: std::path::PathBuf,
        ready: gateway::Ready,
        keys: mpsc::UnboundedSender<Pressed>,
        screen: Screen,
        dialog: tokio::task::JoinHandle<anyhow::Result<Outcome>>,
        code: Arc<Mutex<Option<String>>>,
    }

    async fn world(offer: Offer, confirm: Duration) -> World {
        let tmp = tempfile::tempdir_in("/tmp").unwrap();
        let base = tmp.path().canonicalize().unwrap();
        let mut o = Options::new(base.join("run"), Relay::None);
        o.key = base.join("remote-key");
        o.db = base.join("remote.db");
        let db = o.db.clone();
        o.config_dir = None;
        o.loopback = true;
        o.online_wait = Duration::ZERO;
        o.confirm_timeout = confirm;
        let dir = o.dir.clone();
        let (tx, rx) = tokio::sync::oneshot::channel();
        tokio::spawn(gateway::serve(o, Some(tx)));
        let ready = rx.await.unwrap();
        let mut conn = control::connect(
            &dir,
            control::Request::Pair(control::PairRequest {
                session: Some(offer.session.clone()),
                title: offer.title.clone(),
            }),
        )
        .await
        .unwrap();
        let (keys, mut rx) = mpsc::unbounded_channel();
        let screen = Screen::default();
        let mut out = screen.clone();
        let code = Arc::new(Mutex::new(None));
        let dialog = tokio::spawn(async move {
            run(
                &mut conn,
                &offer,
                &mut rx,
                &mut out,
                Size::cols(100),
                Graphics::Text,
            )
            .await
        });
        World {
            _tmp: tmp,
            db,
            ready,
            keys,
            screen,
            dialog,
            code,
        }
    }

    impl World {
        fn store(&self) -> telchar_core::remote::store::Store {
            telchar_core::remote::store::Store::open(&self.db).unwrap()
        }

        /// The code in the newest link on the screen.
        async fn code(&self) -> String {
            let deadline = tokio::time::Instant::now() + WAIT;
            let link = loop {
                if let Some(l) = self.screen.link() {
                    break l;
                }
                assert!(tokio::time::Instant::now() < deadline, "no link");
                tokio::time::sleep(Duration::from_millis(10)).await;
            };
            let c = telchar_core::remote::link::Link::parse(&link).unwrap().code;
            *self.code.lock().unwrap() = Some(c.clone());
            c
        }

        fn type_(&self, text: &str) {
            let mut b = text.as_bytes().to_vec();
            while !b.is_empty() {
                let k = take_key(&mut b);
                self.keys.send((Instant::now(), k)).unwrap();
            }
        }

        /// A phone claims the live code; the answer is typed once asked.
        async fn claim(&self, phone: &Phone, answers: &[&str]) -> u16 {
            let code = self.code().await;
            let conn = phone
                .connect(
                    &self.ready.node_id,
                    &self.ready.addrs,
                    telchar_core::remote::PAIR_ALPN,
                )
                .await
                .unwrap();
            let body =
                serde_json::json!({"code": code, "device": {"name": "P", "platform": "ios"}});
            let claim = tokio::spawn(async move { phone::claim(&conn, &body).await.unwrap() });
            self.screen.until("Check code on the phone: ").await;
            for a in answers {
                self.screen.until("Answer: ").await;
                self.type_(a);
            }
            tokio::time::timeout(WAIT, claim)
                .await
                .unwrap()
                .unwrap()
                .status
        }
    }

    fn offer() -> Offer {
        Offer {
            session: "ses_1".into(),
            title: Some("t".into()),
        }
    }

    /// When the terminal's own countdown runs out before the gateway's (a
    /// busy machine can wake the gateway's timer late), the terminal stops
    /// asking but sends no answer: an answer would be reported as "refused
    /// at the terminal" when nobody answered. The gateway's timeout says
    /// "no answer in time", and that's what shows.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_terminal_running_out_of_time_answers_nothing() {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
        let (ours, theirs) = tokio::net::UnixStream::pair().unwrap();
        let (r, w) = ours.into_split();
        let mut conn = control::Conn {
            reader: BufReader::new(r),
            writer: w,
            registration: control::Registration {
                pid: 1,
                protocol: control::PROTOCOL,
                version: "0".into(),
                token: "t".into(),
                node_id: "n".into(),
                started: 0,
            },
        };
        let (keys, mut rx) = mpsc::unbounded_channel::<Pressed>();
        let screen = Screen::default();
        let mut out = screen.clone();
        let offer = offer();
        let dialog = tokio::spawn(async move {
            run(
                &mut conn,
                &offer,
                &mut rx,
                &mut out,
                Size::cols(100),
                Graphics::Text,
            )
            .await
        });
        let (gr, mut gw) = theirs.into_split();
        let mut gr = BufReader::new(gr);
        let send = |f: Frame| format!("{}\n", serde_json::to_string(&f).unwrap());
        let code = |link: &str| Frame::Code {
            link: link.into(),
            code: "c".into(),
            expires_in_ms: 60_000,
            machine: "m".into(),
            relay: None,
            relay_connected: false,
        };
        gw.write_all(send(code("telchar://pair?v=1")).as_bytes())
            .await
            .unwrap();
        gw.write_all(
            send(Frame::Confirm {
                id: 7,
                device: Asking {
                    id: "d".repeat(64),
                    name: "P".into(),
                    platform: "ios".into(),
                    paired: false,
                },
                check: "123456789012".into(),
                // Past SETTLE, so it asks before its time runs out.
                expires_in_ms: 600,
            })
            .as_bytes(),
        )
        .await
        .unwrap();
        screen.until("Answer: ").await;
        // Well past the terminal's 600 ms: it must have sent nothing.
        let mut line = String::new();
        let sent = tokio::time::timeout(Duration::from_millis(1800), gr.read_line(&mut line)).await;
        assert!(sent.is_err(), "the terminal answered on its own: {line:?}");
        // A key now answers nothing either.
        keys.send((Instant::now(), Key::Char('y'))).unwrap();
        keys.send((Instant::now(), Key::Enter)).unwrap();
        let sent = tokio::time::timeout(Duration::from_millis(300), gr.read_line(&mut line)).await;
        assert!(
            sent.is_err(),
            "a key after the time ran out answered: {line:?}"
        );
        // The gateway's own refusal is what the terminal shows.
        gw.write_all(
            send(Frame::Refused {
                reason: "no answer in time".into(),
            })
            .as_bytes(),
        )
        .await
        .unwrap();
        gw.write_all(send(code("telchar://pair?v=2")).as_bytes())
            .await
            .unwrap();
        screen.until("Not paired: no answer in time.").await;
        drop(gw);
        let _ = tokio::time::timeout(WAIT, dialog).await;
    }

    /// With kitty's protocol, through a whole dialog (codes renewed, a
    /// claim asked and refused, a new code, then closed): each code is one
    /// image drawn after the last one is deleted, the confirmation deletes
    /// it, and closing deletes it last of all.
    #[tokio::test(flavor = "multi_thread")]
    async fn kittys_image_is_deleted_on_every_redraw_and_at_the_end() {
        use tokio::io::{AsyncWriteExt, BufReader};
        let (ours, theirs) = tokio::net::UnixStream::pair().unwrap();
        let (r, w) = ours.into_split();
        let mut conn = control::Conn {
            reader: BufReader::new(r),
            writer: w,
            registration: control::Registration {
                pid: 1,
                protocol: control::PROTOCOL,
                version: "0".into(),
                token: "t".into(),
                node_id: "n".into(),
                started: 0,
            },
        };
        let (keys, mut rx) = mpsc::unbounded_channel::<Pressed>();
        let screen = Screen::default();
        let mut out = screen.clone();
        let offer = offer();
        let dialog = tokio::spawn(async move {
            run(
                &mut conn,
                &offer,
                &mut rx,
                &mut out,
                Size::cols(100),
                Graphics::Kitty,
            )
            .await
        });
        let (_gr, mut gw) = theirs.into_split();
        let send = |f: Frame| format!("{}\n", serde_json::to_string(&f).unwrap());
        let code = |link: &str| Frame::Code {
            link: link.into(),
            code: "c".into(),
            expires_in_ms: 60_000,
            machine: "m".into(),
            relay: None,
            relay_connected: false,
        };
        for v in 1..=2 {
            gw.write_all(send(code(&format!("telchar://pair?v={v}"))).as_bytes())
                .await
                .unwrap();
            screen.until(&format!("Link: telchar://pair?v={v}")).await;
        }
        gw.write_all(
            send(Frame::Confirm {
                id: 7,
                device: Asking {
                    id: "d".repeat(64),
                    name: "P".into(),
                    platform: "ios".into(),
                    paired: false,
                },
                check: "123456789012".into(),
                expires_in_ms: 60_000,
            })
            .as_bytes(),
        )
        .await
        .unwrap();
        screen.until("Check code on the phone").await;
        gw.write_all(
            send(Frame::Refused {
                reason: "no".into(),
            })
            .as_bytes(),
        )
        .await
        .unwrap();
        gw.write_all(send(code("telchar://pair?v=3")).as_bytes())
            .await
            .unwrap();
        screen.until("Link: telchar://pair?v=3").await;
        keys.send((Instant::now(), Key::Char('q'))).unwrap();
        let outcome = tokio::time::timeout(WAIT, dialog)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(outcome, Outcome::Closed);
        let all = screen.0.lock().unwrap().0.clone();
        let del = Graphics::Kitty.delete();
        // Three codes, three images; four clears, each after a delete.
        assert_eq!(all.matches("a=T,").count(), 3);
        assert_eq!(all.matches("\x1b[2J").count(), 4);
        assert_eq!(all.matches(&format!("{del}\x1b[2J")).count(), 4);
        // Closing deletes the image last.
        assert!(
            all.ends_with(&del),
            "{:?}",
            &all[all.len().saturating_sub(80)..]
        );
        // The confirmation's screen starts with a delete, and shows no
        // image.
        let ask = all.find("Check code on the phone").unwrap();
        let clear = all[..ask].rfind("\x1b[2J").unwrap();
        assert!(all[..clear].ends_with(&del));
        assert!(!all[clear..ask].contains("a=T,"));
    }

    /// A dialog with kitty's protocol over a scripted connection, showing
    /// one code: the gateway's writer, the screen and the dialog.
    async fn kitty_dialog_showing_a_code() -> (
        tokio::net::unix::OwnedWriteHalf,
        tokio::net::unix::OwnedReadHalf,
        mpsc::UnboundedSender<Pressed>,
        Screen,
        tokio::task::JoinHandle<anyhow::Result<Outcome>>,
    ) {
        use tokio::io::{AsyncWriteExt, BufReader};
        let (ours, theirs) = tokio::net::UnixStream::pair().unwrap();
        let (r, w) = ours.into_split();
        let mut conn = control::Conn {
            reader: BufReader::new(r),
            writer: w,
            registration: control::Registration {
                pid: 1,
                protocol: control::PROTOCOL,
                version: "0".into(),
                token: "t".into(),
                node_id: "n".into(),
                started: 0,
            },
        };
        let (keys, mut rx) = mpsc::unbounded_channel::<Pressed>();
        let screen = Screen::default();
        let mut out = screen.clone();
        let offer = offer();
        let dialog = tokio::spawn(async move {
            run(
                &mut conn,
                &offer,
                &mut rx,
                &mut out,
                Size::cols(100),
                Graphics::Kitty,
            )
            .await
        });
        let (gr, mut gw) = theirs.into_split();
        let f = Frame::Code {
            link: "telchar://pair?v=1".into(),
            code: "c".into(),
            expires_in_ms: 60_000,
            machine: "m".into(),
            relay: None,
            relay_connected: false,
        };
        gw.write_all(format!("{}\n", serde_json::to_string(&f).unwrap()).as_bytes())
            .await
            .unwrap();
        screen.until("Link: telchar://pair?v=1").await;
        (gw, gr, keys, screen, dialog)
    }

    /// The gateway going away is an error out of the dialog, and the image
    /// still goes.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_gateway_dropping_the_connection_still_deletes_kittys_image() {
        let (gw, gr, _keys, screen, dialog) = kitty_dialog_showing_a_code().await;
        drop(gw);
        drop(gr);
        let r = tokio::time::timeout(WAIT, dialog).await.unwrap().unwrap();
        assert!(r.is_err());
        let all = screen.0.lock().unwrap().0.clone();
        assert_eq!(all.matches("a=T,").count(), 1);
        assert!(all.ends_with(&Graphics::Kitty.delete()));
    }

    /// The dialog's future dropped part way (its task aborted) runs the
    /// guard too.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_dropped_dialog_still_deletes_kittys_image() {
        let (_gw, _gr, _keys, screen, dialog) = kitty_dialog_showing_a_code().await;
        dialog.abort();
        assert!(tokio::time::timeout(WAIT, dialog)
            .await
            .unwrap()
            .unwrap_err()
            .is_cancelled());
        let all = screen.0.lock().unwrap().0.clone();
        assert!(all.ends_with(&Graphics::Kitty.delete()));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn every_answer_but_yes_refuses_and_yes_pairs() {
        let w = world(offer(), Duration::from_millis(1500)).await;
        let p = Phone::new().await.unwrap();
        for answers in [
            &["n\r"][..],
            &["\r"],
            &["\x1b"],
            &["yy\r"],
            // D62, D81: `w` (watch only) and `a`/`all` (every session) are
            // anything else now: they refuse, with no second question.
            &["w\r"],
            &["W\r"],
            &["watch\r"],
            &["a\r"],
            &["A\r"],
            &["all\r"],
            &["ALL\r"],
            &[],
        ] {
            assert_eq!(w.claim(&p, answers).await, 403, "{answers:?}");
            w.screen.until("Not paired").await;
            assert!(
                !w.store().is_paired(&p.id()).unwrap(),
                "{answers:?} paired it"
            );
        }
        assert_eq!(w.claim(&p, &["y\r"]).await, 200);
        match tokio::time::timeout(WAIT, w.dialog)
            .await
            .unwrap()
            .unwrap()
            .unwrap()
        {
            Outcome::Paired { grant, .. } => assert_eq!(grant, Some(GrantAnswer::new("ses_1"))),
            o => panic!("{o:?}"),
        }
    }
}
