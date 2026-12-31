//! The limits on waiting (D130): their defaults and settings, the header
//! wait, and the stream watchdog, on paused time (no test waits minutes),
//! then against a real socket with millisecond limits.

use super::*;
use crate::{FinishReason, Message, Protocol, Provider, Reason, Usage};
use futures_util::StreamExt;
use std::future::pending;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const MIN: Duration = Duration::from_secs(60);

fn secs(n: u64) -> Duration {
    Duration::from_secs(n)
}

fn finish() -> Event {
    Event::Finish {
        reason: FinishReason::inferred(Reason::Stop),
        usage: Usage::default(),
        raw_usage: None,
    }
}

/// A stream of `events`, each after its gap, that then stays silent for
/// good.
fn paced(events: Vec<(Duration, Event)>) -> EventStream {
    async_stream::stream! {
        for (gap, ev) in events {
            tokio::time::sleep(gap).await;
            yield Ok(ev);
        }
        pending::<()>().await;
    }
    .boxed()
}

/// Everything `s` yields, with when (since the start).
async fn drain(mut s: EventStream) -> Vec<(Duration, Result<Event, Error>)> {
    let start = tokio::time::Instant::now();
    let mut out = Vec::new();
    while let Some(ev) = s.next().await {
        out.push((start.elapsed(), ev));
    }
    out
}

fn hosted() -> Limits {
    Limits::new(Reach::Hosted, None, None)
}

fn timeout_of(r: &Result<Event, Error>) -> Timeout {
    match r {
        Err(Error::Timeout(t)) => *t,
        other => panic!("not a timeout: {other:?}"),
    }
}

fn is_note(e: &Result<Event, Error>) -> bool {
    matches!(e, Ok(Event::Waiting { .. }))
}

#[test]
fn defaults_follow_claude_code_and_local_servers_get_ten_minutes_without_a_retry() {
    let api = Limits::new(Reach::AnthropicApi, None, None);
    assert_eq!(api.first_headers, Some(3 * MIN));
    assert_eq!(api.headers, Some(10 * MIN));
    assert_eq!(api.silence, Some(5 * MIN));
    assert_eq!(api.note, secs(20));
    assert!(api.retry);
    let h = hosted();
    assert_eq!(h.first_headers, Some(5 * MIN));
    assert_eq!(h.headers, Some(10 * MIN));
    assert_eq!(h.silence, Some(5 * MIN));
    assert_eq!(h.note, secs(20));
    assert!(h.retry);
    let g = Limits::new(Reach::Gateway, None, None);
    assert_eq!((g.first_headers, g.silence), (h.first_headers, h.silence));
    assert_eq!(g.note, secs(45));
    let l = Limits::new(Reach::Local, None, None);
    assert_eq!(l.first_headers, Some(10 * MIN));
    assert_eq!(l.headers, Some(10 * MIN));
    assert_eq!(l.silence, Some(10 * MIN));
    assert_eq!(l.note, secs(45));
    assert!(
        !l.retry,
        "a slow local server is never sent the prompt again"
    );
    // The provider without limits (tests, Claude Code's) waits as before.
    let none = Limits::default();
    assert_eq!(
        (none.first_headers, none.headers, none.silence),
        (None, None, None)
    );
}

#[test]
fn settings_replace_the_defaults_and_zero_means_no_limit() {
    let l = Limits::new(Reach::Hosted, Some(0), Some(0));
    assert_eq!((l.first_headers, l.headers, l.silence), (None, None, None));
    // A lower header limit caps the first attempt too.
    let l = Limits::new(Reach::Hosted, Some(60_000), Some(1_500));
    assert_eq!(l.first_headers, Some(MIN));
    assert_eq!(l.headers, Some(MIN));
    assert_eq!(l.silence, Some(Duration::from_millis(1_500)));
    // A higher one lengthens only the re-send's.
    let l = Limits::new(Reach::AnthropicApi, Some(1_800_000), None);
    assert_eq!(l.first_headers, Some(3 * MIN));
    assert_eq!(l.headers, Some(30 * MIN));
    // Local: one setting, both waits.
    let l = Limits::new(Reach::Local, Some(1_200_000), Some(0));
    assert_eq!(l.first_headers, Some(20 * MIN));
    assert_eq!(l.silence, None);
    assert!(!l.retry);
}

#[test]
fn a_first_attempt_waits_a_second_more_per_32kb_and_a_resend_the_whole_limit() {
    let l = hosted();
    let small = Request::default();
    assert_eq!(l.header_wait(&small), Some(5 * MIN));
    let big = Request {
        messages: vec![Message::user("x".repeat(64 * 1024))],
        ..Default::default()
    };
    assert_eq!(l.header_wait(&big), Some(5 * MIN + secs(2)));
    // Never past the header limit.
    let huge = Request {
        messages: vec![Message::user("x".repeat(40 * 1024 * 1024))],
        ..Default::default()
    };
    assert_eq!(l.header_wait(&huge), Some(10 * MIN));
    let resend = Request {
        headers_retry: true,
        ..Default::default()
    };
    assert_eq!(l.header_wait(&resend), Some(10 * MIN));
    assert_eq!(Limits::default().header_wait(&small), None);
}

#[test]
fn the_note_comes_after_twenty_seconds_or_halfway_to_a_shorter_limit() {
    let l = hosted();
    assert_eq!(l.note_after(Some(5 * MIN)), secs(20));
    assert_eq!(l.note_after(None), secs(20));
    assert_eq!(
        l.note_after(Some(Duration::from_millis(300))),
        Duration::from_millis(150)
    );
}

#[test]
fn the_errors_say_what_happened() {
    let t = |stage, answered| Timeout {
        stage,
        waited: 5 * MIN,
        answered,
        retry: true,
    };
    assert_eq!(
        Error::Timeout(t(Stage::Headers, false)).to_string(),
        "No response from the provider (waited 5m)."
    );
    assert_eq!(
        Error::Timeout(t(Stage::Silence, false)).to_string(),
        "The response stalled before a response was produced (nothing new for 5m)."
    );
    assert_eq!(
        Error::Timeout(t(Stage::Silence, true)).to_string(),
        "The response stopped arriving (nothing new for 5m). The response above may be incomplete."
    );
    assert!(Error::Timeout(t(Stage::Silence, false)).retryable());
    assert!(!Error::Timeout(t(Stage::Silence, true)).retryable());
    let local = Timeout {
        retry: false,
        ..t(Stage::Headers, false)
    };
    assert!(!Error::Timeout(local).retryable());
    assert_eq!(words(Duration::from_millis(250)), "250ms");
    assert_eq!(words(secs(45)), "45s");
    assert_eq!(words(secs(150)), "2m 30s");
    assert_eq!(words(10 * MIN), "10m");
}

#[tokio::test(start_paused = true)]
async fn a_silent_stream_gets_a_note_then_fails_at_its_limit() {
    let out = drain(hosted().watch(paced(vec![]))).await;
    assert_eq!(out.len(), 2, "{out:?}");
    assert_eq!(out[0].0, secs(20));
    assert!(matches!(
        out[0].1,
        Ok(Event::Waiting { quiet, limit: Some(l) }) if quiet == secs(20) && l == 5 * MIN
    ));
    assert_eq!(out[1].0, 5 * MIN);
    let t = timeout_of(&out[1].1);
    assert_eq!(t.stage, Stage::Silence);
    assert_eq!(t.waited, 5 * MIN);
    assert!(!t.answered);
    assert!(t.retryable());
}

#[tokio::test(start_paused = true)]
async fn reasoning_alone_is_not_the_answer() {
    let s = paced(vec![
        (secs(1), Event::ReasoningStart("r".into())),
        (secs(1), Event::ReasoningDelta("thinking".into())),
    ]);
    let out = drain(hosted().watch(s)).await;
    let t = timeout_of(&out.last().unwrap().1);
    assert!(!t.answered);
    assert!(t.retryable());
    // Measured from the last event, not from the start.
    assert_eq!(out.last().unwrap().0, secs(2) + 5 * MIN);
}

#[tokio::test(start_paused = true)]
async fn text_or_a_started_tool_call_is_the_answer_and_is_never_sent_again() {
    for ev in [
        Event::TextDelta("Hel".into()),
        Event::ToolInputStart {
            id: "c".into(),
            name: "read".into(),
        },
        Event::ToolCall {
            id: "c".into(),
            name: "read".into(),
            input: serde_json::json!({}),
        },
    ] {
        let out = drain(hosted().watch(paced(vec![(secs(1), ev.clone())]))).await;
        let t = timeout_of(&out.last().unwrap().1);
        assert!(t.answered, "{ev:?}");
        assert!(!t.retryable(), "{ev:?}");
    }
    // An empty delta isn't text yet.
    let out = drain(hosted().watch(paced(vec![(secs(1), Event::TextDelta(String::new()))]))).await;
    assert!(!timeout_of(&out.last().unwrap().1).answered);
}

#[tokio::test(start_paused = true)]
async fn events_keep_a_long_stream_alive() {
    // An event every four minutes for 40 minutes, then the finish: a note
    // in each silence past 20 seconds, never a failure.
    let mut evs: Vec<(Duration, Event)> = (0..10)
        .map(|_| (4 * MIN, Event::ReasoningDelta("…".into())))
        .collect();
    evs.push((secs(1), finish()));
    let out = drain(hosted().watch(paced(evs))).await;
    assert!(out.iter().all(|(_, e)| e.is_ok()), "{out:?}");
    assert_eq!(out.iter().filter(|(_, e)| is_note(e)).count(), 10);
}

#[tokio::test(start_paused = true)]
async fn silence_after_the_finish_ends_the_stream_without_an_error_or_a_note() {
    let s = paced(vec![
        (secs(1), Event::TextDelta("done".into())),
        (secs(1), finish()),
    ]);
    let out = drain(hosted().watch(s)).await;
    assert!(out.iter().all(|(_, e)| e.is_ok()), "{out:?}");
    assert!(matches!(out.last().unwrap().1, Ok(Event::Finish { .. })));
    assert!(!out.iter().any(|(_, e)| is_note(e)));
}

#[tokio::test(start_paused = true)]
async fn no_limit_waits_on_with_a_note_and_no_limits_passes_the_stream_through() {
    let l = Limits::new(Reach::Hosted, None, Some(0));
    let mut s = l.watch(paced(vec![]));
    let first = s.next().await.unwrap();
    assert!(matches!(first, Ok(Event::Waiting { limit: None, .. })));
    // Then nothing, however long.
    assert!(tokio::time::timeout(600 * MIN, s.next()).await.is_err());
    let mut s = Limits::default().watch(paced(vec![]));
    assert!(tokio::time::timeout(600 * MIN, s.next()).await.is_err());
}

#[tokio::test(start_paused = true)]
async fn an_error_in_the_stream_ends_it_as_it_was() {
    let s = async_stream::stream! {
        yield Ok(Event::TextDelta("a".into()));
        yield Err(Error::Transport("connection reset".into()));
        pending::<()>().await;
    }
    .boxed();
    let out = drain(hosted().watch(s)).await;
    assert_eq!(out.len(), 2);
    assert!(matches!(&out[1].1, Err(Error::Transport(m)) if m == "connection reset"));
}

#[tokio::test(start_paused = true)]
async fn no_headers_fails_the_first_attempt_at_its_own_limit_and_a_resend_at_the_whole() {
    let l = hosted();
    let never = || async { pending::<Result<EventStream, Error>>().await };
    let start = tokio::time::Instant::now();
    let Err(Error::Timeout(t)) = l.headers(&Request::default(), never()).await else {
        panic!("expected a timeout");
    };
    assert_eq!(
        (t.stage, t.waited, t.answered),
        (Stage::Headers, 5 * MIN, false)
    );
    assert_eq!(start.elapsed(), 5 * MIN);
    let resend = Request {
        headers_retry: true,
        ..Default::default()
    };
    let start = tokio::time::Instant::now();
    let Err(Error::Timeout(t)) = l.headers(&resend, never()).await else {
        panic!("expected a timeout");
    };
    assert_eq!(t.waited, 10 * MIN);
    assert_eq!(start.elapsed(), 10 * MIN);
    // Headers in time: the stream as it came.
    let ok = l
        .headers(&Request::default(), async {
            tokio::time::sleep(4 * MIN).await;
            Ok(paced(vec![]))
        })
        .await;
    assert!(ok.is_ok());
    // No limit: it waits on.
    let off = Limits::new(Reach::Hosted, Some(0), None);
    assert!(
        tokio::time::timeout(600 * MIN, off.headers(&Request::default(), never()))
            .await
            .is_err()
    );
    // A non-streamed answer waits the header limit.
    let whole: Result<(), Error> = l.whole(pending()).await;
    assert!(matches!(whole, Err(Error::Timeout(t)) if t.waited == 10 * MIN));
}

#[tokio::test(start_paused = true)]
async fn dropping_the_wait_ends_it_at_once() {
    // Esc and Ctrl-C drop the turn's future: nothing keeps waiting.
    let task = tokio::spawn(async { drain(hosted().watch(paced(vec![]))).await });
    tokio::time::sleep(secs(1)).await;
    task.abort();
    let start = tokio::time::Instant::now();
    assert!(task.await.unwrap_err().is_cancelled());
    assert_eq!(start.elapsed(), Duration::ZERO);
}

// --- Against a socket, with millisecond limits ---

/// A server that answers each connection with `reply` (raw bytes), then
/// holds it open for a minute without a word.
async fn server(reply: &'static str) -> String {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((mut s, _)) = l.accept().await {
            tokio::spawn(async move {
                let mut buf = [0u8; 65536];
                let _ = s.read(&mut buf).await;
                let _ = s.write_all(reply.as_bytes()).await;
                let _ = s.flush().await;
                tokio::time::sleep(MIN).await;
            });
        }
    });
    format!("http://{addr}/v1")
}

fn provider(base: String, limits: Limits) -> Provider {
    Provider {
        protocol: Protocol::OpenaiChat,
        base_url: base,
        api_key: Some("k".into()),
        limits,
        ..Default::default()
    }
}

fn short() -> Limits {
    Limits::new(Reach::Hosted, Some(300), Some(300))
}

fn request() -> Request {
    Request {
        model: "m".into(),
        messages: vec![Message::user("hi")],
        ..Default::default()
    }
}

#[tokio::test]
async fn a_server_that_never_answers_fails_the_request_instead_of_hanging() {
    let p = provider(server("").await, short());
    let client = reqwest::Client::new();
    let start = std::time::Instant::now();
    let Err(Error::Timeout(t)) = p.stream(&client, &request()).await else {
        panic!("expected a timeout");
    };
    assert_eq!(t.stage, Stage::Headers);
    assert!(start.elapsed() < secs(10));
}

const HEAD: &str =
    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n";

#[tokio::test]
async fn a_stream_that_goes_silent_keeps_what_came_and_fails() {
    const REPLY: &str = concat!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n",
        "data: {\"choices\":[{\"delta\":{\"content\":\"Hello\"}}]}\n\n"
    );
    let client = reqwest::Client::new();
    let p = provider(server(REPLY).await, short());
    let s = p.stream(&client, &request()).await.unwrap();
    let f = crate::assemble(s, |_| {}).await.unwrap_err();
    let Error::Timeout(t) = f.error else {
        panic!("expected a timeout: {:?}", f.error);
    };
    assert_eq!(t.stage, Stage::Silence);
    assert!(t.answered);
    assert_eq!(f.partial.unwrap().text(), "Hello");
    // Headers alone, then nothing: stalled before any answer.
    let p = provider(server(HEAD).await, short());
    let s = p.stream(&client, &request()).await.unwrap();
    let f = crate::assemble(s, |_| {}).await.unwrap_err();
    assert!(matches!(f.error, Error::Timeout(t) if t.stage == Stage::Silence && !t.answered));
}

// --- Bytes without events: keep-alive pings ---

/// A clock pinged every `gap` from `from` until `until` (since now).
fn pinging(gap: Duration, from: Duration, until: Duration) -> Heard {
    let heard = Heard::default();
    let h = heard.clone();
    tokio::spawn(async move {
        let start = tokio::time::Instant::now();
        tokio::time::sleep(from).await;
        while start.elapsed() < until {
            h.now();
            tokio::time::sleep(gap).await;
        }
    });
    heard
}

#[tokio::test(start_paused = true)]
async fn pings_keep_a_stream_alive_past_the_limit_but_pings_alone_still_end_it() {
    // Pings every 10 seconds for an hour, no event: the stream ends at the
    // silence limit plus five minutes, with no note (bytes keep arriving).
    let heard = pinging(secs(10), secs(1), 60 * MIN);
    let out = drain(hosted().watch_heard(paced(vec![]), Some(heard))).await;
    assert_eq!(out.len(), 1, "{out:?}");
    assert_eq!(out[0].0, 10 * MIN);
    let t = timeout_of(&out[0].1);
    assert_eq!(t.stage, Stage::Silence);
    assert_eq!(t.waited, 10 * MIN);
    assert!(!t.answered);
}

#[tokio::test(start_paused = true)]
async fn a_real_event_resets_both_limits() {
    // Pings throughout; an event at 8 minutes starts both limits again.
    let heard = pinging(secs(10), secs(1), 60 * MIN);
    let s = paced(vec![(8 * MIN, Event::ReasoningDelta("still here".into()))]);
    let out = drain(hosted().watch_heard(s, Some(heard))).await;
    assert!(out[0].1.is_ok());
    assert_eq!(out.last().unwrap().0, 8 * MIN + 10 * MIN);
    assert!(timeout_of(&out.last().unwrap().1).waited == 10 * MIN);
}

#[tokio::test(start_paused = true)]
async fn when_the_pings_stop_the_usual_limit_runs_from_the_last_one() {
    // Pings for the first two minutes, then nothing: a note 20 seconds
    // after the last byte, the end five minutes after it.
    let heard = pinging(secs(10), secs(10), 2 * MIN);
    let out = drain(hosted().watch_heard(paced(vec![]), Some(heard))).await;
    assert_eq!(out.len(), 2, "{out:?}");
    // Pings at 10s, 20s, … 110s.
    let last_ping = secs(110);
    assert_eq!(out[0].0, last_ping + secs(20));
    assert!(matches!(out[0].1, Ok(Event::Waiting { quiet, .. }) if quiet == secs(20)));
    assert_eq!(out[1].0, last_ping + 5 * MIN);
    // Reported as the time since the last event.
    assert_eq!(timeout_of(&out[1].1).waited, last_ping + 5 * MIN);
}

#[tokio::test(start_paused = true)]
async fn without_pings_a_clock_changes_nothing_and_no_limit_stays_no_limit() {
    let out = drain(hosted().watch_heard(paced(vec![]), Some(Heard::default()))).await;
    assert_eq!(out[0].0, secs(20));
    assert_eq!(out[1].0, 5 * MIN);
    // chunkTimeout 0: pings or not, it waits on.
    let off = Limits::new(Reach::Hosted, None, Some(0));
    let heard = pinging(secs(10), secs(1), 600 * MIN);
    let mut s = off.watch_heard(paced(vec![]), Some(heard));
    assert!(tokio::time::timeout(500 * MIN, s.next()).await.is_err());
}

#[test]
fn a_clock_counts_what_the_one_it_follows_hears() {
    let (a, b) = (Heard::default(), Heard::default());
    assert_eq!(a.last(), None);
    a.follow(&b);
    a.follow(&a); // never itself
    b.now();
    assert_eq!(a.last(), b.last());
    assert!(a.last().is_some());
}

#[tokio::test]
async fn sse_comments_on_the_wire_keep_the_stream_alive_until_the_outer_limit() {
    // A server that sends only `: ping` comments every 50ms: with a 300ms
    // limit and 600ms more for pings, it ends near 900ms, not at 300ms.
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((mut s, _)) = l.accept().await {
            tokio::spawn(async move {
                let mut buf = [0u8; 65536];
                let _ = s.read(&mut buf).await;
                let _ = s.write_all(HEAD.as_bytes()).await;
                for _ in 0..200 {
                    if s.write_all(b": ping\n\n").await.is_err() {
                        return;
                    }
                    let _ = s.flush().await;
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            });
        }
    });
    let limits = Limits {
        pings_extra: Duration::from_millis(600),
        ..short()
    };
    let p = provider(format!("http://{addr}/v1"), limits);
    let client = reqwest::Client::new();
    let start = std::time::Instant::now();
    let s = p.stream(&client, &request()).await.unwrap();
    let f = crate::assemble(s, |_| {}).await.unwrap_err();
    let took = start.elapsed();
    assert!(matches!(f.error, Error::Timeout(t) if t.stage == Stage::Silence));
    assert!(took >= Duration::from_millis(850), "{took:?}");
    assert!(took < secs(5), "{took:?}");
}

#[test]
fn claude_models_keep_five_minutes_and_others_get_ten() {
    for id in ["claude-x", "anthropic.claude-x-v1:0", "org/Claude-X"] {
        let l = Limits::for_model(Reach::Gateway, id, None, None);
        assert_eq!(l.silence, Some(5 * MIN), "{id}");
    }
    // Another family, or one that can't be told.
    for id in ["gpt-x", "reasoner", "m", ""] {
        let l = Limits::for_model(Reach::Hosted, id, None, None);
        assert_eq!(l.silence, Some(10 * MIN), "{id}");
        assert_eq!(l.pings_extra, PINGS_EXTRA, "{id}");
    }
    // A setting wins either way; local servers keep their 10 minutes.
    let l = Limits::for_model(Reach::Hosted, "gpt-x", None, Some(1_000));
    assert_eq!(l.silence, Some(secs(1)));
    let l = Limits::for_model(Reach::Hosted, "gpt-x", None, Some(0));
    assert_eq!(l.silence, None);
    let l = Limits::for_model(Reach::Local, "claude-x", None, None);
    assert_eq!(l.silence, Some(10 * MIN));
}

#[test]
fn the_size_is_estimated_from_what_the_request_carries() {
    let l = hosted();
    let tool = crate::ToolSpec {
        name: "t".into(),
        description: "d".repeat(64 * 1024),
        parameters: serde_json::json!({"type": "object"}),
        freeform: None,
    };
    let with_tool = Request {
        tools: vec![tool],
        ..Default::default()
    };
    assert_eq!(l.header_wait(&with_tool), Some(5 * MIN + secs(2)));
    let result = Request {
        messages: vec![crate::Message {
            role: crate::Role::User,
            parts: vec![crate::Part::ToolResult {
                id: "c".into(),
                name: "read".into(),
                content: "x".repeat(96 * 1024),
                is_error: false,
                media: vec![],
            }],
        }],
        ..Default::default()
    };
    assert_eq!(l.header_wait(&result), Some(5 * MIN + secs(3)));
}
