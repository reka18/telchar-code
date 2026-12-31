//! How long a model request waits: for its response headers, and for the
//! next event once the response streams (D130, following Claude Code's
//! streaming idle watchdogs). A request past a limit fails with
//! [`Error::Timeout`], which says whether the caller may send it again.
//! Claude Code's own provider has its own watchdogs and gets none of these.

use crate::{Error, Event, EventStream, Request};
use std::time::Duration;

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
/// The longest silence within a stream.
pub const SILENCE: Duration = Duration::from_secs(300);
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
    /// How long it waited.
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
                "The response stalled before a response was produced (no data for {w})."
            ),
            (Stage::Silence, true) => write!(
                f,
                "The response stopped arriving (no data for {w}). The response above may be incomplete."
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
    /// The limits for requests that go to `reach`, with the provider's
    /// `headerTimeout` and `chunkTimeout` (milliseconds, `0` for no limit)
    /// in place of the defaults when set.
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
        let size = req.system.len()
            + serde_json::to_vec(&req.messages).map_or(0, |v| v.len())
            + serde_json::to_vec(&req.tools).map_or(0, |v| v.len());
        let more = Duration::from_secs((size / BODY_STEP) as u64);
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

    /// `stream`, failing once it is silent for longer than
    /// [`Limits::silence`], and with an [`Event::Waiting`] once it has been
    /// silent for a while. Silence after the finish ends the stream.
    pub fn watch(self, stream: EventStream) -> EventStream {
        use futures_util::StreamExt;
        if self.silence.is_none() && self.note.is_zero() {
            return stream;
        }
        let note = (!self.note.is_zero()).then(|| self.note_after(self.silence));
        async_stream::stream! {
            let mut stream = stream;
            let mut answered = false;
            let mut finished = false;
            loop {
                let start = tokio::time::Instant::now();
                let mut noted = false;
                let next = loop {
                    let note_at = note.filter(|_| !noted && !finished).map(|n| start + n);
                    let end_at = self.silence.map(|s| start + s);
                    let wake = match (note_at, end_at) {
                        (Some(n), Some(e)) if e <= n => Wake::End(e),
                        (Some(n), _) => Wake::Note(n),
                        (None, Some(e)) => Wake::End(e),
                        (None, None) => Wake::Never,
                    };
                    let woke = match wake {
                        Wake::Never => Woke::Next(stream.next().await),
                        Wake::Note(at) | Wake::End(at) => tokio::select! {
                            n = stream.next() => Woke::Next(n),
                            _ = tokio::time::sleep_until(at) => match wake {
                                Wake::Note(_) => Woke::Note,
                                _ => Woke::End,
                            },
                        },
                    };
                    match woke {
                        Woke::Next(n) => break n,
                        Woke::Note => {
                            noted = true;
                            yield Ok(Event::Waiting {
                                quiet: note.unwrap_or_default(),
                                limit: self.silence,
                            });
                        }
                        Woke::End => {
                            if !finished {
                                let waited = self.silence.unwrap_or_default();
                                yield Err(self.timeout(Stage::Silence, waited, answered));
                            }
                            return;
                        }
                    }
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
}

#[derive(Clone, Copy)]
enum Wake {
    Never,
    Note(tokio::time::Instant),
    End(tokio::time::Instant),
}

// Short-lived, on the stack: boxing the event would cost more.
#[allow(clippy::large_enum_variant)]
enum Woke {
    Next(Option<Result<Event, Error>>),
    Note,
    End,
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
