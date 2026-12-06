//! Low detail (D63): what a phone on a poor or metered connection asks
//! for with `?detail=low`, on the event streams, the snapshot and
//! `/messages`. See `docs/remote-protocol.md` ("Low detail") and
//! requirements L1–L18.
//!
//! The owning process numbers a session's events once, for everyone. A
//! low stream is trimmed here, in the gateway, on its way to one device:
//! [`stream`] puts a [`Filter`] between the events the owners fan out and
//! the response. Nothing is renumbered, so a low stream is the full one
//! with events left out, cut or merged, and has holes in seq. Resuming is
//! the same in both details, since the replay comes through the same
//! filter.
//!
//! - **Left out:** `tool_output`, `tool_progress`, `agent_progress`
//!   (D109), `reasoning` and `child_reasoning`.
//! - **Thinking:** the first reasoning event of a block goes as
//!   `reasoning_start` (`child_reasoning_start`), with its seq and no text.
//! - **Text** is held up to [`TEXT_WINDOW`] per block and sent as one
//!   event, with the last seq and `merged_from`.
//! - **A tool's result** over [`CUT_OVER_LINES`] lines or
//!   [`CUT_OVER_BYTES`] bytes is cut to a head and a tail ([`cut`]), in a
//!   `tool_end` event and in a stored `tool_result`.
//!
//! - **A background agent's report** on a `notice` (D109) over
//!   [`REPORT_BYTES`] is cut to its start, with `report_truncated` and
//!   `report_bytes`; the stored history has it whole.
//!
//! Nothing a person decides on is trimmed: a permission request, its diff
//! and a question pass as they are (L18).

use super::http::{Request, Response};
use super::owners::{event_frame, parse_frame, Item};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};
use tokio::sync::mpsc;

/// A result with more lines than this is cut.
pub const CUT_OVER_LINES: usize = 40;
/// A result with more bytes than this is cut.
pub const CUT_OVER_BYTES: usize = 4 * 1024;
/// The lines kept from each end of a cut result.
pub const CUT_LINES: usize = 20;
/// The most bytes kept from each end.
pub const CUT_SIDE: usize = 2 * 1024;
/// The most of a recorded report's text a low `notice` carries (D109).
pub const REPORT_BYTES: usize = 2 * 1024;
/// How long a block's text is held to send as one event.
pub const TEXT_WINDOW: Duration = Duration::from_millis(500);
/// The most text one merged event carries: far under an event's limit
/// however it escapes, and far over what half a second of text is.
pub const MERGED_TEXT: usize = 128 * 1024;
/// Frames a low stream holds ready for its device. The stream's own queue
/// (from the owners) is what a slow device fills.
const READY: usize = 64;

/// Whether the request asks for low detail: `?detail=low`. Without
/// `detail` nothing changes; another value is 400.
pub fn wants_low(req: &Request) -> Result<bool, Response> {
    match req.param("detail") {
        None => Ok(false),
        Some("low") => Ok(true),
        Some(_) => Err(Response::error(
            400,
            "bad_request",
            "detail is \"low\" (or left out for everything)",
        )),
    }
}

/// The line between a cut text's head and tail.
pub fn cut_marker(left_out: usize) -> String {
    format!("[… {left_out} bytes not sent]")
}

/// `text` as low detail gives it (L8): its first and last [`CUT_LINES`]
/// lines, each side at most [`CUT_SIDE`] bytes and ending at a whole
/// character, with [`cut_marker`] on a line between. `None` when it's
/// within [`CUT_OVER_LINES`] and [`CUT_OVER_BYTES`], or when the cut
/// wouldn't be shorter.
pub fn cut(text: &str) -> Option<String> {
    if text.len() <= CUT_OVER_BYTES && text.lines().nth(CUT_OVER_LINES).is_none() {
        return None;
    }
    // The head: through the end of line CUT_LINES.
    let head_end = text
        .match_indices('\n')
        .nth(CUT_LINES - 1)
        .map_or(text.len(), |(i, _)| i + 1);
    let mut h = head_end.min(CUT_SIDE);
    while !text.is_char_boundary(h) {
        h -= 1;
    }
    // The tail: from the start of the CUT_LINES-th line from the end. A
    // final newline ends the last line; it doesn't start another.
    let body = text.strip_suffix('\n').unwrap_or(text);
    let tail_start = body
        .rmatch_indices('\n')
        .nth(CUT_LINES - 1)
        .map_or(0, |(i, _)| i + 1);
    let mut t = tail_start.max(text.len().saturating_sub(CUT_SIDE));
    while !text.is_char_boundary(t) {
        t += 1;
    }
    if t <= h {
        return None;
    }
    let (head, tail) = (&text[..h], &text[t..]);
    let mut out = String::with_capacity(head.len() + tail.len() + 48);
    out.push_str(head);
    if !head.is_empty() && !head.ends_with('\n') {
        out.push('\n');
    }
    out.push_str(&cut_marker(t - h));
    out.push('\n');
    out.push_str(tail);
    (out.len() < text.len()).then_some(out)
}

/// A message, in a snapshot's format, as low detail gives it (L16): each
/// tool result's text cut ([`cut`]) with `truncated` and `full_bytes`, and
/// each reasoning part as its size alone, without its text or the
/// provider's state.
pub fn trim_message(m: &mut Value) {
    let Some(parts) = m.get_mut("parts").and_then(Value::as_array_mut) else {
        return;
    };
    for p in parts {
        match p["type"].as_str() {
            Some("tool_result") => {
                let d = &mut p["data"];
                let short = d["content"].as_str().and_then(|c| Some((cut(c)?, c.len())));
                if let Some((short, full)) = short {
                    d["content"] = json!(short);
                    d["truncated"] = json!(true);
                    d["full_bytes"] = json!(full);
                }
            }
            Some("reasoning") => {
                let bytes = match &p["data"] {
                    Value::String(s) => s.len(),
                    d => d["text"].as_str().map_or(0, str::len),
                };
                p["data"] = json!({"bytes": bytes});
            }
            _ => {}
        }
    }
}

/// [`trim_message`] for each message of an array (a page, a running
/// turn's `partial`).
pub fn trim_messages(messages: &mut Value) {
    for m in messages.as_array_mut().into_iter().flatten() {
        trim_message(m);
    }
}

/// Text of one block, held to send as one event.
struct Held {
    /// The event's type and the subagent it's from (empty for the
    /// session's own).
    block: (String, String),
    /// The event so far: the first one, with the later ones' deltas, seq
    /// and ts.
    ev: Value,
    /// The first seq it covers.
    first: u64,
    /// How many events it holds.
    pieces: usize,
    /// Its delta's size.
    text: usize,
    since: Instant,
}

impl Held {
    /// The event to send.
    fn out(mut self) -> Value {
        if self.pieces > 1 {
            self.ev["merged_from"] = json!(self.first);
        }
        super::mirror::fit(&mut self.ev, super::mirror::Limits::default().event_bytes);
        self.ev
    }
}

/// One low stream: what it sends for each event of the full stream.
#[derive(Default)]
pub struct Filter {
    /// The agents (a session and its subagent, empty for its own) in a
    /// block of reasoning whose marker went out.
    thinking: HashSet<(String, String)>,
    /// Each session's held text.
    held: HashMap<String, Held>,
}

impl Filter {
    /// The held text of `session`, to send before its next event.
    fn take(&mut self, session: &str) -> Vec<Value> {
        self.held
            .remove(session)
            .map(Held::out)
            .into_iter()
            .collect()
    }

    /// An event of the full stream, in its envelope: what the low stream
    /// sends for it, in order (nothing, for one it leaves out or holds).
    pub fn push(&mut self, mut ev: Value, now: Instant) -> Vec<Value> {
        let s = |k: &str| ev[k].as_str().unwrap_or("").to_string();
        let (kind, session, child) = (s("type"), s("session"), s("child"));
        let agent = (session.clone(), child.clone());
        match kind.as_str() {
            "tool_output" | "tool_progress" | "agent_progress" => vec![],
            "reasoning" | "child_reasoning" => {
                if !self.thinking.insert(agent) {
                    return vec![];
                }
                let mut marker = serde_json::Map::new();
                for k in ["v", "epoch", "seq", "session", "turn", "ts", "child"] {
                    if let Some(v) = ev.get(k) {
                        marker.insert(k.into(), v.clone());
                    }
                }
                marker.insert("type".into(), json!(format!("{kind}_start")));
                let mut out = self.take(&session);
                out.push(Value::Object(marker));
                out
            }
            "text" | "child_text"
                if ev["delta"].is_string() && ev["truncated"].as_bool() != Some(true) =>
            {
                self.thinking.remove(&agent);
                let block = (kind, child);
                let delta = ev["delta"].as_str().unwrap_or("");
                if let Some(h) = self.held.get_mut(&session) {
                    if h.block == block
                        && now.saturating_duration_since(h.since) < TEXT_WINDOW
                        && h.text + delta.len() <= MERGED_TEXT
                    {
                        if let Some(Value::String(d)) = h.ev.get_mut("delta") {
                            d.push_str(delta);
                        }
                        h.text += delta.len();
                        h.pieces += 1;
                        for k in ["seq", "ts", "turn"] {
                            h.ev[k] = ev[k].clone();
                        }
                        return vec![];
                    }
                }
                let out = self.take(&session);
                let first = ev["merged_from"]
                    .as_u64()
                    .or(ev["seq"].as_u64())
                    .unwrap_or(0);
                // One it already merged counts as merged, whatever joins it.
                let pieces = if ev.get("merged_from").is_some() {
                    2
                } else {
                    1
                };
                self.held.insert(
                    session,
                    Held {
                        block,
                        text: delta.len(),
                        ev,
                        first,
                        pieces,
                        since: now,
                    },
                );
                out
            }
            _ => {
                match kind.as_str() {
                    "tool_start" | "child_end" | "text" | "child_text" => {
                        self.thinking.remove(&agent);
                    }
                    "done" | "turn_start" => self.thinking.retain(|(s, _)| *s != session),
                    "notice" => {
                        let long = ev["report"]
                            .as_str()
                            .filter(|r| r.len() > REPORT_BYTES)
                            .map(|r| {
                                let mut end = REPORT_BYTES;
                                while !r.is_char_boundary(end) {
                                    end -= 1;
                                }
                                (r[..end].to_string(), r.len())
                            });
                        if let Some((short, full)) = long {
                            ev["report"] = json!(short);
                            ev["report_truncated"] = json!(true);
                            ev["report_bytes"] = json!(full);
                        }
                    }
                    "tool_end" => {
                        let short = ev["output"].as_str().and_then(|o| Some((cut(o)?, o.len())));
                        if let Some((short, full)) = short {
                            ev["output"] = json!(short);
                            ev["truncated"] = json!(true);
                            ev["full_bytes"] = json!(full);
                        }
                    }
                    _ => {}
                }
                let mut out = self.take(&session);
                out.push(ev);
                out
            }
        }
    }

    /// When the next held text is due.
    pub fn next_due(&self) -> Option<Instant> {
        self.held.values().map(|h| h.since + TEXT_WINDOW).min()
    }

    /// The held text whose time is up, oldest first.
    pub fn due(&mut self, now: Instant) -> Vec<Value> {
        let mut ready: Vec<(Instant, String)> = self
            .held
            .iter()
            .filter(|(_, h)| now.saturating_duration_since(h.since) >= TEXT_WINDOW)
            .map(|(s, h)| (h.since, s.clone()))
            .collect();
        ready.sort();
        ready.iter().flat_map(|(_, s)| self.take(s)).collect()
    }

    /// Everything held, oldest first: the stream is ending, or something
    /// that isn't an event is next.
    pub fn flush(&mut self) -> Vec<Value> {
        let mut all: Vec<(Instant, String)> = self
            .held
            .iter()
            .map(|(s, h)| (h.since, s.clone()))
            .collect();
        all.sort();
        all.iter().flat_map(|(_, s)| self.take(s)).collect()
    }
}

/// `rx` as a low stream: each event through a [`Filter`], held text sent
/// when its time is up. A frame without an id (a `reset`, a prompt sent
/// again when the stream opened) passes as it is, after anything held.
///
/// It reads `rx` only as fast as the device takes what it sends, so a
/// device that falls behind fills `rx`, is dropped by the owners like any
/// other, and resumes from its cursor.
pub fn stream(mut rx: mpsc::Receiver<Item>) -> mpsc::Receiver<Item> {
    let (tx, out) = mpsc::channel(READY);
    tokio::spawn(async move {
        let mut filter = Filter::default();
        loop {
            let wait = filter
                .next_due()
                .map(|d| d.saturating_duration_since(Instant::now()));
            let item = tokio::select! {
                item = rx.recv() => item,
                _ = tokio::time::sleep(wait.unwrap_or_default()), if wait.is_some() => {
                    for ev in filter.due(Instant::now()) {
                        if tx.send(Item::Frame(event_frame(&ev))).await.is_err() {
                            return;
                        }
                    }
                    continue;
                }
                // The device went.
                _ = tx.closed() => return,
            };
            let (events, next) = match item {
                Some(Item::Frame(f)) => match parse_frame(&f) {
                    Some(ev) => (filter.push(ev, Instant::now()), Next::Go),
                    None => (filter.flush(), Next::Pass(f)),
                },
                Some(Item::End) => (filter.flush(), Next::Stop(true)),
                None => (filter.flush(), Next::Stop(false)),
            };
            for ev in events {
                if tx.send(Item::Frame(event_frame(&ev))).await.is_err() {
                    return;
                }
            }
            match next {
                Next::Go => {}
                Next::Pass(f) => {
                    if tx.send(Item::Frame(f)).await.is_err() {
                        return;
                    }
                }
                Next::Stop(end) => {
                    if end {
                        let _ = tx.send(Item::End).await;
                    }
                    return;
                }
            }
        }
    });
    out
}

/// What [`stream`] does after sending an item's events.
enum Next {
    /// Read the next item.
    Go,
    /// Send this frame as it is.
    Pass(std::sync::Arc<String>),
    /// The stream is over: with its `End`, or because the owners dropped
    /// it.
    Stop(bool),
}

#[cfg(test)]
#[path = "low_tests.rs"]
pub(super) mod tests;
