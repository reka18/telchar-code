//! How long a model request waits: for its response headers, and for the
//! next event once the response streams (D130, following Claude Code's
//! streaming idle watchdogs). A request past a limit fails with
//! [`Error::Timeout`], which says whether the caller may send it again.
//! Claude Code's own provider has its own watchdogs and gets none of these.

use crate::{Error, Event, EventStream, Request};
use std::time::Duration;

/// How a response that broke part way, and was kept, is marked (Claude
/// Code's words, #525).
pub const INCOMPLETE: &str = "The response above may be incomplete.";

/// A note is due once this long passes without data, or halfway to the
/// limit when that comes sooner.
pub const NOTE_AFTER: Duration = Duration::from_secs(20);
/// The same on a gateway or a server of the user's own, which take longer
/// to start answering (Claude Code's 45 seconds behind a gateway).
pub const NOTE_AFTER_SLOW: Duration = Duration::from_secs(45);
/// The longest wait for response headers, a re-send's (Claude Code's
/// `API_TIMEOUT_MS`).
pub const HEADERS: Duration = Duration::from_secs(600);
/// A first attempt's wait for headers on the Anthropic API.
pub const FIRST_HEADERS_ANTHROPIC: Duration = Duration::from_secs(180);
/// A first attempt's wait for headers elsewhere.
pub const FIRST_HEADERS: Duration = Duration::from_secs(300);
/// The longest silence within a Claude model's stream, which sends pings
/// or thinking as it goes (Claude Code's).
pub const SILENCE: Duration = Duration::from_secs(300);
/// The same for any other model, which may reason for longer with nothing
/// to show (OpenAI's SDKs wait 10 minutes by default).
pub const SILENCE_OTHER: Duration = Duration::from_secs(600);
/// A local server's limits: reading a long prompt can take it many minutes
/// before the first byte.
pub const LOCAL: Duration = Duration::from_secs(600);
/// A first attempt waits a second more per this many bytes of request.
const BODY_STEP: usize = 32 * 1024;

/// Where a provider's requests go, for its default limits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reach {
    /// The Anthropic API itself.
    AnthropicApi,
    /// A hosted provider at its own address.
    Hosted,
    /// A hosted provider through a gateway or an address of the user's.
    Gateway,
    /// A server on this machine or a private network.
    Local,
}

/// A provider's limits on waiting. The default has none (as before
/// D130); [`Limits::new`] gives a configured provider's.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Limits {
    /// A first attempt's wait for headers, before its allowance for a large
    /// request.
    pub first_headers: Option<Duration>,
    /// A re-send's wait for headers, and the cap on every attempt's.
    pub headers: Option<Duration>,
    /// The longest silence within a stream.
    pub silence: Option<Duration>,
    /// After how much silence [`Event::Waiting`] is due.
    pub note: Duration,
    /// How much longer than `silence` bytes without an event (keep-alive
    /// pings) can keep a stream going ([`PINGS_EXTRA`]).
    pub pings_extra: Duration,
    /// Whether a request that timed out may be sent again (never to a
    /// local server, which would only start reading the prompt anew).
    pub retry: bool,
}

/// Which wait ran out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    /// No response headers came.
    Headers,
    /// The stream went silent.
    Silence,
}

/// A request that waited past its limit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Timeout {
    pub stage: Stage,
    /// How long it waited: for headers, or since the stream's last event.
    pub waited: Duration,
    /// Some of the answer had arrived: text, a tool call or media
    /// (reasoning alone doesn't count). It is never sent again then.
    pub answered: bool,
    /// The provider's limits allow a re-send ([`Limits::retry`]).
    pub retry: bool,
}

impl Timeout {
    /// Whether sending the request again may help: allowed, and nothing of
    /// the answer had arrived.
    pub fn retryable(&self) -> bool {
        self.retry && !self.answered
    }
}

impl std::fmt::Display for Timeout {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let w = words(self.waited);
        match (self.stage, self.answered) {
            (Stage::Headers, _) => write!(f, "No response from the provider (waited {w})."),
            (Stage::Silence, false) => write!(
                f,
                "The response stalled before a response was produced (nothing new for {w})."
            ),
            (Stage::Silence, true) => write!(
                f,
                "The response stopped arriving (nothing new for {w}). {INCOMPLETE}"
            ),
        }
    }
}

/// `d` in words: `45s`, `5m`, `2m 30s`, `300ms`.
pub fn words(d: Duration) -> String {
    let s = d.as_secs();
    if s == 0 {
        return format!("{}ms", d.as_millis());
    }
    match (s / 60, s % 60) {
        (0, s) => format!("{s}s"),
        (m, 0) => format!("{m}m"),
        (m, s) => format!("{m}m {s}s"),
    }
}

/// A setting in milliseconds as a limit: `0` is none.
fn ms(v: u64) -> Option<Duration> {
    (v > 0).then(|| Duration::from_millis(v))
}

impl Limits {
    /// The limits for `model`'s requests that go to `reach`: [`Limits::new`],
    /// with [`SILENCE_OTHER`] for a model that isn't Claude (or can't be
    /// told), unless `chunkTimeout` says otherwise.
    pub fn for_model(
        reach: Reach,
        model: &str,
        header_timeout: Option<u64>,
        chunk_timeout: Option<u64>,
    ) -> Limits {
        let mut l = Limits::new(reach, header_timeout, chunk_timeout);
        if chunk_timeout.is_none() && !is_claude(model) {
            l.silence = l.silence.map(|s| s.max(SILENCE_OTHER));
        }
        l
    }

    /// The limits for a Claude model's requests that go to `reach`, with
    /// the provider's `headerTimeout` and `chunkTimeout` (milliseconds, `0`
    /// for no limit) in place of the defaults when set.
    pub fn new(reach: Reach, header_timeout: Option<u64>, chunk_timeout: Option<u64>) -> Limits {
        let (first, headers, silence) = match reach {
            Reach::AnthropicApi => (FIRST_HEADERS_ANTHROPIC, HEADERS, SILENCE),
            Reach::Hosted | Reach::Gateway => (FIRST_HEADERS, HEADERS, SILENCE),
            Reach::Local => (LOCAL, LOCAL, LOCAL),
        };
        let headers = header_timeout.map_or(Some(headers), ms);
        Limits {
            // A local server is never sent the request again: its one
            // attempt waits the whole limit.
            first_headers: headers.map(|h| match reach {
                Reach::Local => h,
                _ => first.min(h),
            }),
            headers,
            silence: chunk_timeout.map_or(Some(silence), ms),
            note: match reach {
                Reach::AnthropicApi | Reach::Hosted => NOTE_AFTER,
                Reach::Gateway | Reach::Local => NOTE_AFTER_SLOW,
            },
            retry: reach != Reach::Local,
            pings_extra: PINGS_EXTRA,
        }
    }

    /// How long `req` waits for its response headers: a re-send the whole
    /// limit, a first attempt its own, a second longer per 32KB of request.
    pub fn header_wait(&self, req: &Request) -> Option<Duration> {
        let all = self.headers?;
        if req.headers_retry {
            return Some(all);
        }
        let first = self.first_headers.unwrap_or(all);
        let more = Duration::from_secs((size(req) / BODY_STEP) as u64);
        Some((first + more).min(all))
    }

    /// When a note that nothing has come is due, for a wait of `limit`:
    /// after [`Limits::note`], or halfway to the limit when sooner.
    pub fn note_after(&self, limit: Option<Duration>) -> Duration {
        match limit {
            Some(l) => self.note.min(l / 2),
            None => self.note,
        }
    }

    fn timeout(&self, stage: Stage, waited: Duration, answered: bool) -> Error {
        Error::Timeout(Timeout {
            stage,
            waited,
            answered,
            retry: self.retry,
        })
    }

    /// Wait for `send` (a request's response headers) at most as long as
    /// `req` may.
    pub async fn headers<F>(&self, req: &Request, send: F) -> Result<EventStream, Error>
    where
        F: std::future::Future<Output = Result<EventStream, Error>>,
    {
        match self.header_wait(req) {
            None => send.await,
            Some(limit) => tokio::time::timeout(limit, send)
                .await
                .unwrap_or_else(|_| Err(self.timeout(Stage::Headers, limit, false))),
        }
    }

    /// Wait for `call`, a request answered all at once (not streamed), at
    /// most the header limit.
    pub async fn whole<T, F>(&self, call: F) -> Result<T, Error>
    where
        F: std::future::Future<Output = Result<T, Error>>,
    {
        match self.headers {
            None => call.await,
            Some(limit) => tokio::time::timeout(limit, call)
                .await
                .unwrap_or_else(|_| Err(self.timeout(Stage::Headers, limit, false))),
        }
    }

    /// `stream`, without bytes to go by: see [`Limits::watch_heard`].
    pub fn watch(self, stream: EventStream) -> EventStream {
        self.watch_heard(stream, None)
    }

    /// `stream`, failing once it has gone [`Limits::silence`] without an
    /// event, and with an [`Event::Waiting`] once nothing at all (no event,
    /// no byte) has come for a while. Bytes `heard` on the wire without an
    /// event (keep-alive pings, SSE comments) put the failure off, by at
    /// most [`PINGS_EXTRA`] past the limit, so a stream of only pings still
    /// ends (Claude Code's watchdogs). Silence after the finish ends the
    /// stream.
    pub fn watch_heard(self, stream: EventStream, heard: Option<Heard>) -> EventStream {
        use futures_util::StreamExt;
        if self.silence.is_none() && self.note.is_zero() {
            return stream;
        }
        let note = (!self.note.is_zero()).then(|| self.note_after(self.silence));
        let heard = heard.unwrap_or_default();
        async_stream::stream! {
            let mut stream = stream;
            let mut answered = false;
            let mut finished = false;
            loop {
                let event_at = tokio::time::Instant::now();
                // The last activity a note was given for.
                let mut noted: Option<tokio::time::Instant> = None;
                let next = loop {
                    let due = self.due(event_at, heard.last(), note, noted, finished);
                    let woke = match due.wake() {
                        None => Woke::Next(stream.next().await),
                        Some(at) => tokio::select! {
                            n = stream.next() => Woke::Next(n),
                            _ = tokio::time::sleep_until(at) => Woke::Time,
                        },
                    };
                    let Woke::Next(n) = woke else {
                        // Bytes may have come meanwhile: judge again.
                        let now = tokio::time::Instant::now();
                        let due = self.due(event_at, heard.last(), note, noted, finished);
                        if let Some(end) = due.end.filter(|e| *e <= now) {
                            let waited = end - event_at;
                            if !finished && heard.stopped() {
                                // Its stop reason came: the transport ends
                                // it as finished, with what it has (#525).
                                heard.give_up();
                                loop {
                                    match tokio::time::timeout(GIVE_UP, stream.next()).await {
                                        Ok(Some(ev)) => yield ev,
                                        Ok(None) => return,
                                        Err(_) => {
                                            yield Err(self.timeout(Stage::Silence, waited, answered));
                                            return;
                                        }
                                    }
                                }
                            }
                            if !finished {
                                yield Err(self.timeout(Stage::Silence, waited, answered));
                            }
                            return;
                        }
                        if let Some((_, activity)) = due.note.filter(|(at, _)| *at <= now) {
                            noted = Some(activity);
                            yield Ok(Event::Waiting {
                                quiet: now - activity,
                                limit: self.silence,
                            });
                        }
                        continue;
                    };
                    break n;
                };
                let Some(ev) = next else { return };
                if let Ok(ev) = &ev {
                    answered |= answers(ev);
                    finished |= matches!(ev, Event::Finish { .. });
                }
                let failed = ev.is_err();
                yield ev;
                if failed {
                    return;
                }
            }
        }
        .boxed()
    }

    /// When the stream fails and when a note is due, given the last event
    /// at `event_at`, the last byte heard, and the activity last noted.
    fn due(
        &self,
        event_at: tokio::time::Instant,
        byte_at: Option<tokio::time::Instant>,
        note: Option<Duration>,
        noted: Option<tokio::time::Instant>,
        finished: bool,
    ) -> Due {
        let activity = byte_at.map_or(event_at, |b| b.max(event_at));
        Due {
            end: self
                .silence
                .map(|s| (activity + s).min(event_at + s + self.pings_extra)),
            note: note
                .filter(|_| !finished && noted != Some(activity))
                .map(|n| (activity + n, activity)),
        }
    }
}

/// How long a transport asked to end a stopped response has to do it.
const GIVE_UP: Duration = Duration::from_secs(5);

/// How much longer than the silence limit bytes without an event can keep
/// a stream going (Claude Code's: about five minutes).
pub const PINGS_EXTRA: Duration = Duration::from_secs(300);

/// When bytes of a response last arrived, kept by the transport that reads
/// them ([`Heard::now`]) and read by the watchdog. Cheap to clone; clones
/// share the clock. One may follow another (a WebSocket's connection,
/// whose reader hears its pings).
#[derive(Debug, Clone, Default)]
pub struct Heard(std::sync::Arc<std::sync::Mutex<HeardState>>);

#[derive(Debug, Default)]
struct HeardState {
    last: Option<tokio::time::Instant>,
    follow: Option<Heard>,
    /// The response's stop reason came ([`Heard::stop`]).
    stopped: bool,
    /// Asks the transport to end a stopped response as finished.
    give_up: std::sync::Arc<tokio::sync::Notify>,
}

impl Heard {
    /// The response's stop reason came: what's left (usage, the stream's
    /// end) only closes it, so a silence from here ends it as finished
    /// rather than failing it (#525). Set by the transport.
    pub fn stop(&self) {
        self.0.lock().unwrap().stopped = true;
    }

    /// Whether the response's stop reason came.
    pub fn stopped(&self) -> bool {
        self.0.lock().unwrap().stopped
    }

    /// Ask the transport reading a stopped response to end it as finished,
    /// with what it has ([`Heard::given_up`]).
    pub fn give_up(&self) {
        self.0.lock().unwrap().give_up.notify_one();
    }

    /// What [`Heard::give_up`] signals, for the transport to wait on.
    pub fn given_up(&self) -> std::sync::Arc<tokio::sync::Notify> {
        self.0.lock().unwrap().give_up.clone()
    }
    /// Bytes arrived just now.
    pub fn now(&self) {
        self.0.lock().unwrap().last = Some(tokio::time::Instant::now());
    }

    /// When bytes last arrived, here or on the clock this one follows.
    pub fn last(&self) -> Option<tokio::time::Instant> {
        let (own, follow) = {
            let s = self.0.lock().unwrap();
            (s.last, s.follow.clone())
        };
        let other = follow.and_then(|f| f.last());
        own.max(other)
    }

    /// Count bytes `other` hears too.
    pub fn follow(&self, other: &Heard) {
        if !std::sync::Arc::ptr_eq(&self.0, &other.0) {
            self.0.lock().unwrap().follow = Some(other.clone());
        }
    }

    /// The clock of the request being sent in this task, if any
    /// ([`Heard::scope`]): a transport takes it as it starts reading.
    pub fn current() -> Option<Heard> {
        HEARD.try_with(Clone::clone).ok()
    }

    /// Run `send` (a request on its way) with `self` as [`Heard::current`].
    pub async fn scope<F: std::future::Future>(self, send: F) -> F::Output {
        HEARD.scope(self, send).await
    }
}

tokio::task_local! {
    static HEARD: Heard;
}

struct Due {
    end: Option<tokio::time::Instant>,
    /// When a note is due, and for which activity.
    note: Option<(tokio::time::Instant, tokio::time::Instant)>,
}

impl Due {
    fn wake(&self) -> Option<tokio::time::Instant> {
        match (self.end, self.note.map(|n| n.0)) {
            (Some(e), Some(n)) => Some(e.min(n)),
            (e, n) => e.or(n),
        }
    }
}

// Short-lived, on the stack: boxing the event would cost more.
#[allow(clippy::large_enum_variant)]
enum Woke {
    Next(Option<Result<Event, Error>>),
    Time,
}

/// Whether `model` (an id as sent: `claude-…`, `anthropic.claude-…`,
/// `org/claude-…`) is a Claude model.
pub fn is_claude(model: &str) -> bool {
    model.to_ascii_lowercase().contains("claude")
}

/// About how many bytes `req` sends, without building its body: its text,
/// tool calls, results and inline media, and its tools.
fn size(req: &Request) -> usize {
    use crate::Part;
    let parts: usize = req
        .messages
        .iter()
        .flat_map(|m| &m.parts)
        .map(|p| match p {
            Part::Text(t) => t.text.len(),
            Part::Reasoning(r) => r.text.len(),
            Part::ToolCall { name, input, .. } => name.len() + json_len(input),
            Part::ToolResult { content, media, .. } => {
                content.len() + media.iter().map(|m| m.inline_len()).sum::<usize>()
            }
            Part::Media(m) => m.inline_len(),
            _ => 0,
        })
        .sum();
    let tools: usize = req
        .tools
        .iter()
        .map(|t| t.name.len() + t.description.len() + json_len(&t.parameters))
        .sum();
    req.system.len() + parts + tools
}

/// About how long `v` is as JSON: its strings and keys, without writing it.
fn json_len(v: &serde_json::Value) -> usize {
    use serde_json::Value;
    match v {
        Value::String(s) => s.len() + 2,
        Value::Array(a) => a.iter().map(json_len).sum::<usize>() + a.len() + 2,
        Value::Object(o) => {
            o.iter()
                .map(|(k, v)| k.len() + 3 + json_len(v))
                .sum::<usize>()
                + 2
        }
        _ => 5,
    }
}

/// Whether `ev` is part of the answer: text, a tool call (started), media
/// or a hosted tool. Reasoning, and what only describes the response, is
/// not.
fn answers(ev: &Event) -> bool {
    match ev {
        Event::TextDelta(d) => !d.is_empty(),
        Event::ToolInputStart { .. }
        | Event::ToolCall { .. }
        | Event::HostedCall(_)
        | Event::HostedResult(_)
        | Event::Media(_) => true,
        _ => false,
    }
}

#[cfg(test)]
#[path = "wait_tests.rs"]
mod tests;
