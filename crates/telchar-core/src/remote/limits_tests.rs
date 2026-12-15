//! A paired device's request limits (D124) end to end, in process: the
//! gateway on loopback iroh with relays off, fake device keys, and the
//! rate limit's clock moved by the test ([`gateway::TestClock`]), never a
//! sleep.

use super::control_tests::{ask_in_background, asker, edit, post, until, Owner};
use super::gateway::{Options, TestClock};
use super::phone::{self, Raw};
use super::ratelimit::Rate;
use super::share_tests::{begin_body, pdf, put, session_in};
use super::watch_tests::{get, instant, stream, subscribe, W, WAIT};
use super::{close, gwlog, http};
use crate::permission::Reply;
use serde_json::{json, Value};
use std::time::Duration;

const HOUR: Duration = Duration::from_secs(60 * 60);

/// The gateway's log, in a folder of its own that outlives the gateway's.
struct Log(tempfile::TempDir);

impl Log {
    fn path(&self) -> std::path::PathBuf {
        self.0.path().join("gateway.log")
    }
}

/// A gateway with `tweak` on its request limits, its own log, its rate
/// limit on `clock`, and no per-address limits (every test phone is on
/// 127.0.0.1).
async fn gateway(clock: &TestClock, tweak: impl FnOnce(&mut super::ratelimit::Limits)) -> (W, Log) {
    let clock = clock.clone();
    let log = Log(tempfile::tempdir().unwrap());
    let path = log.path();
    let w = W::start_with(instant(), move |o: &mut Options| {
        o.log = Some(path);
        o.guard.failures = u32::MAX;
        o.guard.per_minute = usize::MAX;
        o.clock_for_tests = Some(clock);
        tweak(&mut o.limits.requests);
    })
    .await;
    (w, log)
}

/// `method path` with no body, as it came back (its body as bytes).
async fn raw(c: &iroh::endpoint::Connection, method: &str, path: &str) -> Raw {
    tokio::time::timeout(WAIT, async {
        let (mut send, recv) = c.open_bi().await?;
        send.write_all(&http::request_bytes(method, path, &[], b""))
            .await?;
        send.finish()?;
        phone::answer(recv).await
    })
    .await
    .unwrap()
    .unwrap()
}

fn json_of(r: &Raw) -> Value {
    serde_json::from_slice(&r.body).unwrap()
}

/// Wait (polling, within [`WAIT`]) until `f` holds: a request's place in
/// flight is given back once its answer is acknowledged, a moment after
/// the phone has read it.
async fn eventually<F: std::future::Future<Output = bool>>(mut f: impl FnMut() -> F) {
    let deadline = tokio::time::Instant::now() + WAIT;
    while !f().await {
        assert!(tokio::time::Instant::now() < deadline, "never happened");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// The gateway's log lines of `event`.
fn lines(log: &Log, event: &str) -> Vec<gwlog::Entry> {
    gwlog::read_all(&log.path())
        .iter()
        .filter_map(|l| gwlog::parse(l))
        .filter(|e| e.event == event)
        .collect()
}

fn audited(w: &W, action: &str) -> Vec<Option<String>> {
    w.store()
        .log(None, 100_000)
        .unwrap()
        .into_iter()
        .filter(|a| a.action == action)
        .map(|a| a.detail)
        .collect()
}

/// Over a limit: 429 `rate_limited`, from the head alone, with the class
/// and when to try again in the body and `Retry-After` in whole seconds;
/// a `HEAD` gets the head alone.
#[tokio::test(flavor = "multi_thread")]
async fn over_a_limit_is_429_with_the_class_and_retry_after() {
    let clock = TestClock::default();
    let (w, _log) = gateway(&clock, |l| {
        l.read = Rate {
            burst: 3,
            every: HOUR,
        };
    })
    .await;
    w.stored("ses_a");
    let (_p, c) = w.phone(&["ses_a"]).await;
    for _ in 0..3 {
        assert_eq!(get(&c, "/v1/machine").await.status, 200);
    }
    let r = raw(&c, "GET", "/v1/machine").await;
    assert_eq!(r.status, 429);
    let e = &json_of(&r)["error"];
    assert_eq!(e["code"], "rate_limited");
    assert_eq!(e["class"], "read");
    // An hour from the first read, less the moments since; the header
    // and the message in whole seconds, rounded up.
    let ms = e["retry_after_ms"].as_u64().unwrap();
    assert!((3_590_000..=3_600_000).contains(&ms), "{ms}");
    let secs = ms.div_ceil(1000).to_string();
    assert_eq!(r.header("retry-after"), Some(secs.as_str()));
    assert_eq!(
        e["message"],
        format!("this device sent too many requests; try again in {secs} seconds")
    );
    // A file's HEAD is a read too: its head alone, with the header.
    let r = raw(&c, "HEAD", "/v1/sessions/ses_a/files/open?path=a.txt").await;
    assert_eq!(r.status, 429);
    assert_eq!(r.header("retry-after"), Some("3600"));
    assert!(r.body.is_empty(), "no body for a HEAD");
    // A route that isn't one costs a read as well.
    assert_eq!(raw(&c, "GET", "/v1/nothing").await.status, 429);
    // An hour on, a read goes again.
    clock.advance(HOUR);
    assert_eq!(get(&c, "/v1/machine").await.status, 200);
    w.stop().await;
}

/// A request refused from its head: the body is never read, and the
/// answer still arrives whole (as a 413 does).
#[tokio::test(flavor = "multi_thread")]
async fn an_action_over_its_limit_is_refused_before_its_body() {
    let clock = TestClock::default();
    let (w, _log) = gateway(&clock, |l| {
        l.action = Rate {
            burst: 1,
            every: Duration::from_secs(1),
        };
    })
    .await;
    w.stored("ses_a");
    let (_p, c) = w.phone(&["ses_a"]).await;
    let body = json!({"text": "x".repeat(60_000)});
    let first = post(&c, "/v1/sessions/ses_a/messages", body.clone()).await;
    assert_ne!(first.status, 429, "{:?}", first.body);
    let r = post(&c, "/v1/sessions/ses_a/messages", body).await;
    assert_eq!(r.status, 429);
    assert_eq!(r.body["error"]["class"], "action");
    let ms = r.body["error"]["retry_after_ms"].as_u64().unwrap();
    assert!((1..=1000).contains(&ms), "{ms}");
    w.stop().await;
}

/// The buckets are the device's, not the connection's: a reconnect, or a
/// second connection, starts with what the first left.
#[tokio::test(flavor = "multi_thread")]
async fn reconnecting_doesnt_reset_the_buckets() {
    let clock = TestClock::default();
    let (w, _log) = gateway(&clock, |l| {
        l.read = Rate {
            burst: 2,
            every: HOUR,
        };
    })
    .await;
    let (p, c) = w.phone(&[]).await;
    assert_eq!(get(&c, "/v1/machine").await.status, 200);
    let c2 = w.connect(&p).await;
    assert_eq!(get(&c2, "/v1/machine").await.status, 200);
    c.close(0u32.into(), b"bye");
    c2.close(0u32.into(), b"bye");
    let c3 = w.connect(&p).await;
    assert_eq!(get(&c3, "/v1/machine").await.status, 429);
    // Another device has its own.
    let (_q, d) = w.phone(&[]).await;
    assert_eq!(get(&d, "/v1/machine").await.status, 200);
    w.stop().await;
}

/// More than `flood` refusals in a minute: the device's connections are
/// closed with code 4, and new ones at once for 60 seconds. It stays
/// paired, with its grants; the log says so once, and the audit log has
/// one `rate_limited` row.
#[tokio::test(flavor = "multi_thread")]
async fn a_device_that_ignores_its_429s_is_closed_with_code_4_and_held_off() {
    let clock = TestClock::default();
    let (w, log) = gateway(&clock, |l| {
        l.read = Rate {
            burst: 2,
            every: Duration::from_secs(30),
        };
        l.flood = 5;
    })
    .await;
    w.stored("ses_a");
    let (p, c) = w.phone(&["ses_a"]).await;
    let other = w.connect(&p).await;
    assert_eq!(get(&c, "/v1/machine").await.status, 200);
    assert_eq!(get(&other, "/v1/machine").await.status, 200);
    for _ in 0..5 {
        assert_eq!(get(&c, "/v1/machine").await.status, 429);
    }
    // The sixth refusal is the flood: whatever its answer, both of the
    // device's connections close with code 4.
    let _ = phone::request(&c, "GET", "/v1/machine", &[], b"").await;
    for conn in [&c, &other] {
        let code = tokio::time::timeout(WAIT, phone::close_code(conn))
            .await
            .unwrap();
        assert_eq!(code, Some(close::FLOOD as u64));
    }
    // Still paired, with its grant.
    let d = w.store().device(&p.id()).unwrap().unwrap();
    assert!(d.revoked.is_none());
    assert_eq!(d.grants.len(), 1);
    // Held off: each new connection is closed at once with code 4, and
    // however many come, the log gets one `refused` line a minute for
    // them, never a `connect` and `disconnect` each.
    for _ in 0..6 {
        let again = w.connect(&p).await;
        let code = tokio::time::timeout(WAIT, phone::close_code(&again))
            .await
            .unwrap();
        assert_eq!(code, Some(close::FLOOD as u64));
    }
    // Another device isn't.
    let (_q, d2) = w.phone(&[]).await;
    assert_eq!(get(&d2, "/v1/machine").await.status, 200);
    // 60 seconds on, it's served again.
    clock.advance(Duration::from_secs(60));
    let back = w.connect(&p).await;
    assert_eq!(get(&back, "/v1/machine").await.status, 200);
    assert_eq!(get(&back, "/v1/sessions/ses_a").await.status, 200);
    let short = gwlog::short(&p.id());
    let refused: Vec<gwlog::Entry> = lines(&log, "refused")
        .into_iter()
        .filter(|e| e.get("id") == Some(short.as_str()))
        .collect();
    assert_eq!(refused.len(), 1, "one line for six held off");
    assert_eq!(refused[0].get("why"), Some("flood"));
    let connects = lines(&log, "connect")
        .iter()
        .filter(|e| e.get("id") == Some(short.as_str()))
        .count();
    assert_eq!(connects, 3, "the first two and the one served after");
    let closed = lines(&log, "closed");
    assert_eq!(closed.len(), 1, "one line for the flood");
    assert_eq!(closed[0].get("id"), Some(short.as_str()));
    assert_eq!(closed[0].get("why"), Some("flood"));
    assert_eq!(audited(&w, "rate_limited"), [Some("read".to_string())]);
    w.stop().await;
    let ends: Vec<String> = lines(&log, "disconnect")
        .iter()
        .filter(|e| e.get("id") == Some(short.as_str()))
        .filter_map(|e| e.get("end").map(String::from))
        .collect();
    assert_eq!(
        ends.iter().filter(|e| *e == "flood").count(),
        2,
        "the two the flood closed: {ends:?}"
    );
}

/// A device may have 8 connections open (here 2): the newest past that is
/// closed with code 0, "try again later"; the others go on.
#[tokio::test(flavor = "multi_thread")]
async fn too_many_connections_from_one_device_close_the_newest_with_code_0() {
    let clock = TestClock::default();
    let (w, log) = gateway(&clock, |l| l.connections = 2).await;
    let (p, c1) = w.phone(&[]).await;
    let c2 = w.connect(&p).await;
    assert_eq!(get(&c2, "/v1/machine").await.status, 200);
    for _ in 0..4 {
        let c3 = w.connect(&p).await;
        let code = tokio::time::timeout(WAIT, phone::close_code(&c3))
            .await
            .unwrap();
        assert_eq!(code, Some(close::STOPPING as u64));
    }
    // One `refused` line a minute, never a `connect` for each.
    let short = gwlog::short(&p.id());
    let mine = |event: &str| -> Vec<gwlog::Entry> {
        lines(&log, event)
            .into_iter()
            .filter(|e| e.get("id") == Some(short.as_str()))
            .collect()
    };
    let refused = mine("refused");
    assert_eq!(refused.len(), 1);
    assert_eq!(refused[0].get("why"), Some("too_many"));
    assert_eq!(mine("connect").len(), 2);
    assert_eq!(get(&c1, "/v1/machine").await.status, 200);
    assert_eq!(get(&c2, "/v1/machine").await.status, 200);
    // Another device isn't counted with it.
    let (_q, d) = w.phone(&[]).await;
    assert_eq!(get(&d, "/v1/machine").await.status, 200);
    w.stop().await;
}

/// At once: event streams (here 2) and requests in flight (here 1), each
/// on their own count; over either is 429 `at_once`.
#[tokio::test(flavor = "multi_thread")]
async fn streams_and_requests_in_flight_are_limited_at_once() {
    let clock = TestClock::default();
    let (w, _log) = gateway(&clock, |l| {
        l.streams = 2;
        l.in_flight = 1;
    })
    .await;
    let (p, c) = w.phone(&[]).await;
    let in_flight = w.ready.limiter_for_tests.in_flight.clone();
    let s1 = stream(&c, "/v1/events", None).await;
    let s2 = stream(&c, "/v1/events", None).await;
    assert_eq!((s1.status, s2.status), (200, 200));
    let s3 = stream(&c, "/v1/events", None).await;
    assert_eq!(s3.status, 429);
    assert_eq!(s3.body["error"]["class"], "at_once");
    // Streams aren't requests in flight.
    eventually(|| async { get(&c, "/v1/machine").await.status == 200 }).await;
    // A request whose body hasn't all come is in flight: once the machine
    // has its head, a read is refused at once.
    eventually(|| async { in_flight(&p.id()) == 0 }).await;
    let (mut send, recv) = c.open_bi().await.unwrap();
    let head = "POST /v1/sessions/ses_x/messages HTTP/1.1\r\ncontent-type: application/json\r\ncontent-length: 13\r\n\r\n";
    send.write_all(head.as_bytes()).await.unwrap();
    eventually(|| async { in_flight(&p.id()) == 1 }).await;
    let r = raw(&c, "GET", "/v1/machine").await;
    assert_eq!(r.status, 429);
    assert_eq!(json_of(&r)["error"]["class"], "at_once");
    assert_eq!(r.header("retry-after"), Some("1"));
    send.write_all(br#"{"text":"x"}"#).await.unwrap();
    send.write_all(b" ").await.unwrap();
    send.finish().unwrap();
    let done = tokio::time::timeout(WAIT, phone::answer(recv))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(done.status, 404, "no grant on it");
    eventually(|| async { get(&c, "/v1/machine").await.status == 200 }).await;
    // A stream that ends frees its place.
    drop(s1);
    eventually(|| async { stream(&c, "/v1/events", None).await.status == 200 }).await;
    drop(s2);
    w.stop().await;
}

/// The log has one `limited` line per device per minute with the counts
/// refused (never a path), and the audit log one `rate_limited` row an
/// hour at most.
#[tokio::test(flavor = "multi_thread")]
async fn refusals_are_logged_once_a_minute_and_audited_once_an_hour() {
    let clock = TestClock::default();
    let (w, log) = gateway(&clock, |l| {
        l.read = Rate {
            burst: 1,
            every: HOUR,
        };
    })
    .await;
    let (p, c) = w.phone(&[]).await;
    assert_eq!(get(&c, "/v1/machine").await.status, 200);
    for _ in 0..4 {
        assert_eq!(get(&c, "/v1/secret-path").await.status, 429);
    }
    assert_eq!(audited(&w, "rate_limited"), [Some("read".to_string())]);
    clock.advance(HOUR - Duration::from_secs(1));
    assert_eq!(get(&c, "/v1/machine").await.status, 429);
    assert_eq!(audited(&w, "rate_limited").len(), 1, "not within the hour");
    clock.advance(Duration::from_secs(1));
    assert_eq!(get(&c, "/v1/machine").await.status, 200);
    assert_eq!(get(&c, "/v1/machine").await.status, 429);
    assert_eq!(audited(&w, "rate_limited").len(), 2, "an hour on");
    // A stop writes the minute's lines.
    w.stop().await;
    let short = gwlog::short(&p.id());
    let limited = lines(&log, "limited");
    let read: u32 = limited
        .iter()
        .filter(|e| e.get("id") == Some(short.as_str()))
        .map(|e| e.get("read").unwrap().parse::<u32>().unwrap())
        .sum();
    assert_eq!(read, 6);
    for e in &limited {
        assert_eq!(e.get("action"), Some("0"));
        assert_eq!(e.get("start"), Some("0"));
        assert_eq!(e.get("at_once"), Some("0"));
    }
    let text = gwlog::read_all(&log.path()).join("\n");
    assert!(!text.contains("secret-path"), "never a path");
    assert!(!text.contains(&p.id()), "never a whole id");
}

/// A device whose entry has nothing left to remember is dropped once its
/// buckets would be full again; one that's connected and quiet too.
#[tokio::test(flavor = "multi_thread")]
async fn a_quiet_devices_buckets_are_dropped_once_full_again() {
    let clock = TestClock::default();
    let (w, _log) = gateway(&clock, |l| {
        l.read = Rate {
            burst: 600,
            every: HOUR,
        };
    })
    .await;
    let (_p, c) = w.phone(&[]).await;
    let (_q, d) = w.phone(&[]).await;
    assert_eq!(get(&c, "/v1/machine").await.status, 200);
    assert_eq!(get(&d, "/v1/machine").await.status, 200);
    let count = w.ready.limiter_for_tests.devices.clone();
    assert_eq!(count(), 2, "a read's token isn't back yet");
    clock.advance(HOUR);
    // Once both answers are out of flight, nothing is left to keep, for
    // a device still connected (`c`) or gone (`d`).
    d.close(0u32.into(), b"bye");
    eventually(|| async { count() == 0 }).await;
    // An open stream keeps its device, however long.
    let _s = stream(&c, "/v1/events", None).await;
    clock.advance(HOUR * 3);
    assert_eq!(count(), 1);
    w.stop().await;
}

/// A fake host of background sessions (D92) at `dir`: every start makes
/// `ses_new1`, and it's never held (so a start answers 504 after the
/// short wait).
fn fake_host(dir: &std::path::Path) -> tokio::task::JoinHandle<()> {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    std::fs::create_dir_all(dir).unwrap();
    let listener = tokio::net::UnixListener::bind(dir.join(crate::host_ipc::SOCKET)).unwrap();
    tokio::spawn(async move {
        while let Ok((s, _)) = listener.accept().await {
            tokio::spawn(async move {
                let (r, mut w) = s.into_split();
                let mut line = String::new();
                let _ = BufReader::new(r).read_line(&mut line).await;
                let answer = json!({"ok": true, "session": "ses_new1",
                    "directory": "/home/me/app", "folders": ["~/app"], "limit": 5,
                    "running": 0, "model": null, "agent": null});
                let _ = w.write_all(format!("{answer}\n").as_bytes()).await;
            });
        }
    })
}

/// A session the phone started is granted as `grant_started`, the
/// device's own act, never `grant_added`; and starts are 5, then one
/// every 6 minutes.
#[tokio::test(flavor = "multi_thread")]
async fn a_phone_started_session_is_grant_started_and_starts_are_limited() {
    let clock = TestClock::default();
    let tmp = tempfile::tempdir_in("/tmp").unwrap();
    let host = tmp.path().join("host");
    let host_task = fake_host(&host);
    let (c2, h2) = (clock.clone(), host.clone());
    let w = W::start_with(instant(), move |o: &mut Options| {
        o.clock_for_tests = Some(c2);
        o.host_dir = Some(h2);
        o.start_wait = Duration::from_millis(50);
    })
    .await;
    let (p, c) = w.phone(&[]).await;
    let start = json!({"directory": "~/app"});
    let r = post(&c, "/v1/sessions", start.clone()).await;
    assert_eq!(r.status, 504, "{:?}", r.body);
    let rows: Vec<(String, Option<String>, Option<String>)> = w
        .store()
        .log(Some(&p.id()), 100)
        .unwrap()
        .into_iter()
        .filter(|a| a.action.starts_with("grant_"))
        .map(|a| (a.action, a.session, a.detail))
        .collect();
    assert_eq!(
        rows,
        [(
            "grant_started".to_string(),
            Some("ses_new1".to_string()),
            Some("control ses_new1 started".to_string())
        )]
    );
    for _ in 0..4 {
        assert_ne!(post(&c, "/v1/sessions", start.clone()).await.status, 429);
    }
    let r = post(&c, "/v1/sessions", start.clone()).await;
    assert_eq!(r.status, 429);
    assert_eq!(r.body["error"]["class"], "start");
    let ms = r.body["error"]["retry_after_ms"].as_u64().unwrap();
    assert!((340_000..=360_000).contains(&ms), "{ms}");
    clock.advance(Duration::from_secs(360));
    assert_ne!(post(&c, "/v1/sessions", start.clone()).await.status, 429);
    assert_eq!(post(&c, "/v1/sessions", start).await.status, 429);
    w.stop().await;
    host_task.abort();
}

/// What a phone really sends (from the protocol): connecting with a few
/// sessions, their snapshots and event streams, a fast history scroll with
/// its media, read marks, a prompt and a permission answer, a few files
/// and artifacts, then a reconnect and the same again, the first
/// connection's streams still open (as a phone switching networks leaves
/// them, until QUIC finds the old connection dead). Nothing is limited, at
/// the real numbers.
#[tokio::test(flavor = "multi_thread")]
async fn a_normal_phone_session_never_hits_a_limit() {
    let w = W::start(instant()).await;
    let sessions = ["ses_a", "ses_b", "ses_c", "ses_d", "ses_e", "ses_f"];
    for s in sessions {
        w.stored(s);
    }
    let tap = w.tap("ses_a").await;
    let (owner, _turns) = Owner::new(&[&tap]);
    w.hub.set_controller(owner);
    let (p, c) = w.phone(&sessions).await;
    let mut statuses: Vec<(String, u16)> = Vec::new();
    let mut seen = |what: &str, status: u16| statuses.push((what.to_string(), status));
    let mut kept = Vec::new();
    for round in 0..2 {
        let c = if round == 0 {
            c.clone()
        } else {
            w.connect(&p).await
        };
        seen("machine", get(&c, "/v1/machine").await.status);
        seen("sessions", get(&c, "/v1/sessions").await.status);
        let all = stream(&c, "/v1/events", None).await;
        seen("events", all.status);
        let mut followed = vec![all];
        for s in sessions {
            let e = subscribe(&c, s).await;
            seen("session events", e.status);
            followed.push(e);
        }
        // A fast scroll back through history, with an image for most of
        // its messages (light loading).
        for page in 0..10 {
            let path = format!(
                "/v1/sessions/ses_a/messages?media=meta&before={}",
                1000 - page * 50
            );
            seen("messages", get(&c, &path).await.status);
        }
        for i in 0..150 {
            let path = format!("/v1/sessions/ses_a/media/ref{i}");
            seen("media", raw(&c, "GET", &path).await.status);
        }
        for s in sessions {
            let r = super::control_tests::send(
                &c,
                "PUT",
                &format!("/v1/sessions/{s}/read"),
                &json!({"seq": 1}),
            )
            .await;
            seen("read", r.status);
        }
        for f in ["a.rs", "b.rs", "README.md", "src/main.rs", "Cargo.toml"] {
            let path = format!("/v1/sessions/ses_a/files/open?path={f}");
            seen("file", raw(&c, "GET", &path).await.status);
        }
        seen(
            "artifacts",
            get(&c, "/v1/sessions/ses_a/artifacts").await.status,
        );
        seen("config", get(&c, "/v1/sessions/ses_a/config").await.status);
        seen(
            "commands",
            get(&c, "/v1/sessions/ses_a/commands").await.status,
        );
        if round == 0 {
            // A prompt, and an answer to the permission it asks.
            let (a, mut terminal) = asker(&tap);
            let e = &mut followed[1];
            let r = post(&c, "/v1/sessions/ses_a/messages", json!({"text": "fix it"})).await;
            seen("message", r.status);
            let asking = ask_in_background(&a, edit("a.rs"));
            let _shown = terminal.recv().await.unwrap();
            let id = until(e, "permission").await["id"]
                .as_str()
                .unwrap()
                .to_string();
            let r = post(
                &c,
                &format!("/v1/sessions/ses_a/permissions/{id}"),
                json!({"reply": "once"}),
            )
            .await;
            seen("answer", r.status);
            assert_eq!(asking.join().unwrap(), Reply::Once(None));
        }
        // Not closed: still open when the phone connects again.
        kept.push((c, followed));
    }
    let limited: Vec<&(String, u16)> = statuses.iter().filter(|(_, s)| *s == 429).collect();
    assert!(limited.is_empty(), "limited: {limited:?}");
    assert!(statuses.len() > 350, "{} requests", statuses.len());
    assert!(statuses.contains(&("message".to_string(), 202)));
    assert!(statuses.contains(&("answer".to_string(), 200)));
    drop(kept);
    w.stop().await;
}

/// D124's 16 streams at once, with a phone following 8 sessions (9
/// streams) that connects again before its old connection is seen dead:
/// the new connection gets 7 streams, then 429 `at_once` (try again in a
/// second), until the old connection's streams end. The gateway doesn't
/// close a device's older connection when it connects again; a phone that
/// vanished keeps its streams until QUIC's idle timeout ends the
/// connection (30 seconds).
#[tokio::test(flavor = "multi_thread")]
async fn a_phone_following_8_sessions_that_reconnects_waits_for_its_old_streams() {
    let w = W::start(instant()).await;
    let sessions = [
        "ses_a", "ses_b", "ses_c", "ses_d", "ses_e", "ses_f", "ses_g", "ses_h",
    ];
    for s in sessions {
        w.stored(s);
    }
    let (p, old) = w.phone(&sessions).await;
    let follow = |c: iroh::endpoint::Connection| async move {
        let mut got = vec![stream(&c, "/v1/events", None).await];
        for s in sessions {
            got.push(stream(&c, &format!("/v1/sessions/{s}/events"), None).await);
        }
        got
    };
    let first = follow(old.clone()).await;
    assert!(first.iter().all(|e| e.status == 200));
    let new = w.connect(&p).await;
    let second = follow(new.clone()).await;
    let statuses: Vec<u16> = second.iter().map(|e| e.status).collect();
    assert_eq!(statuses, [200, 200, 200, 200, 200, 200, 200, 429, 429]);
    assert_eq!(second[7].body["error"]["class"], "at_once");
    assert_eq!(second[7].body["error"]["retry_after_ms"], 1000);
    // The old connection is still served: nothing closed it.
    assert_eq!(get(&old, "/v1/machine").await.status, 200);
    // Once it ends (here closed; a vanished phone's after QUIC's idle
    // timeout), the retries go through.
    old.close(0u32.into(), b"gone");
    drop(first);
    eventually(|| async { stream(&new, "/v1/sessions/ses_h/events", None).await.status == 200 })
        .await;
    drop(second);
    w.stop().await;
}

/// A phone granted `session`, made in a folder of its own (a share's file
/// lands there), on a connection of its own.
async fn sharer(w: &W, session: &str) -> (phone::Phone, iroh::endpoint::Connection) {
    let p = phone::Phone::new().await.unwrap();
    w.store()
        .pair(&p.id(), "Phone", "ios", None, None, Some(session))
        .unwrap();
    let c = w.connect(&p).await;
    (p, c)
}

/// A shared file's piece for no share of the device's in progress costs a
/// read (#393): bogus pieces are refused once reads run out, and enough
/// refusals close the device with code 4 like any other flood.
#[tokio::test(flavor = "multi_thread")]
async fn bogus_pieces_cost_reads_and_enough_of_them_are_a_flood() {
    let clock = TestClock::default();
    let (w, _log) = gateway(&clock, |l| {
        l.read = Rate {
            burst: 2,
            every: HOUR,
        };
        l.flood = 5;
    })
    .await;
    let tmp = tempfile::tempdir().unwrap();
    session_in(&w, "ses_a", &tmp.path().canonicalize().unwrap());
    let (_p, c) = sharer(&w, "ses_a").await;
    for _ in 0..2 {
        assert_eq!(put(&c, "ses_a", "bogus", 0, b"%PDF").await.status, 404);
    }
    for _ in 0..5 {
        let r = put(&c, "ses_a", "bogus", 0, b"%PDF").await;
        assert_eq!(r.status, 429, "{}", r.body);
        assert_eq!(r.body["error"]["class"], "read");
    }
    let _ = phone::request(
        &c,
        "PUT",
        "/v1/sessions/ses_a/uploads/bogus?offset=0",
        &[],
        b"%PDF",
    )
    .await;
    let code = tokio::time::timeout(WAIT, phone::close_code(&c))
        .await
        .unwrap();
    assert_eq!(code, Some(close::FLOOD as u64));
    w.stop().await;
}

/// A real share's pieces cost nothing (#393), however many and with the
/// device's reads run out: from the first piece after `POST uploads`, a
/// piece sent again after it finished, and one still coming after it
/// failed.
#[tokio::test(flavor = "multi_thread")]
async fn a_real_share_goes_through_with_reads_run_out() {
    let clock = TestClock::default();
    let (w, _log) = gateway(&clock, |l| {
        l.read = Rate {
            burst: 1,
            every: HOUR,
        };
    })
    .await;
    let tmp = tempfile::tempdir().unwrap();
    session_in(&w, "ses_a", &tmp.path().canonicalize().unwrap());
    let (_p, c) = sharer(&w, "ses_a").await;
    assert_eq!(get(&c, "/v1/machine").await.status, 200);
    assert_eq!(get(&c, "/v1/machine").await.status, 429, "reads run out");

    let piece = 512;
    let bytes = pdf(40 * piece);
    let r = post(
        &c,
        "/v1/sessions/ses_a/uploads",
        begin_body("Big.pdf", &bytes),
    )
    .await;
    assert_eq!(r.status, 201, "{}", r.body);
    let uid = r.body["id"].as_str().unwrap().to_string();
    for (i, chunk) in bytes.chunks(piece).enumerate() {
        let r = put(&c, "ses_a", &uid, i * piece, chunk).await;
        assert_eq!(r.status, 200, "piece {i}: {}", r.body);
    }
    // Finished; its last piece again is answered again, free.
    let r = put(
        &c,
        "ses_a",
        &uid,
        bytes.len() - piece,
        &bytes[bytes.len() - piece..],
    )
    .await;
    assert_eq!((r.status, &r.body["complete"]), (200, &json!(true)));

    // A share whose file fails its checks: a piece still coming after
    // it failed is 404, not 429.
    let mut wrong = begin_body("Bad.pdf", &bytes);
    wrong["sha256"] = json!("0".repeat(64));
    let r = post(&c, "/v1/sessions/ses_a/uploads", wrong).await;
    assert_eq!(r.status, 201, "{}", r.body);
    let bad = r.body["id"].as_str().unwrap().to_string();
    let half = bytes.len() / 2;
    assert_eq!(put(&c, "ses_a", &bad, 0, &bytes[..half]).await.status, 200);
    let r = put(&c, "ses_a", &bad, half, &bytes[half..]).await;
    assert_eq!(r.status, 422, "{}", r.body);
    let r = put(&c, "ses_a", &bad, half, &bytes[half..]).await;
    assert_eq!(r.status, 404, "{}", r.body);
    // Reads are still run out.
    assert_eq!(get(&c, "/v1/machine").await.status, 429);
    w.stop().await;
}

/// Another device's share id is no share of this device's: its pieces
/// cost a read (#393), and the share's own device is never charged.
#[tokio::test(flavor = "multi_thread")]
async fn another_devices_share_id_costs_a_read() {
    let clock = TestClock::default();
    let (w, _log) = gateway(&clock, |l| {
        l.read = Rate {
            burst: 2,
            every: HOUR,
        };
    })
    .await;
    let tmp = tempfile::tempdir().unwrap();
    session_in(&w, "ses_a", &tmp.path().canonicalize().unwrap());
    let (_a, owner) = sharer(&w, "ses_a").await;
    let (_b, other) = sharer(&w, "ses_a").await;
    let bytes = pdf(4096);
    let r = post(
        &owner,
        "/v1/sessions/ses_a/uploads",
        begin_body("A.pdf", &bytes),
    )
    .await;
    assert_eq!(r.status, 201, "{}", r.body);
    let uid = r.body["id"].as_str().unwrap().to_string();
    for _ in 0..2 {
        assert_eq!(
            put(&other, "ses_a", &uid, 0, &bytes[..1024]).await.status,
            404
        );
    }
    let r = put(&other, "ses_a", &uid, 0, &bytes[..1024]).await;
    assert_eq!(r.status, 429, "{}", r.body);
    assert_eq!(r.body["error"]["class"], "read");
    // The owner's pieces still go, and its reads are its own.
    for (i, chunk) in bytes.chunks(1024).enumerate() {
        assert_eq!(
            put(&owner, "ses_a", &uid, i * 1024, chunk).await.status,
            200
        );
    }
    assert_eq!(get(&owner, "/v1/machine").await.status, 200);
    w.stop().await;
}
