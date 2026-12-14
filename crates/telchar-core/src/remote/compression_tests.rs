//! Compression end to end, in process (D64): framed event streams with
//! each event compressed on its own, and coded answers on the routes that
//! are one tool call's output, through the real gateway and fake device
//! keys. See [`super::watch_tests`] for the harness.

use super::frames::{decode, MEDIA_TYPE};
use super::lowdata_tests::{lines, result, turn, until};
use super::phone::{self, Events, Sse};
use super::tap::Origin;
use super::watch_tests::{get, instant, next, stream, W, WAIT};
use serde_json::{json, Value};
use std::time::Duration;
use telchar_ai::Message;

async fn framed(c: &iroh::endpoint::Connection, path: &str, cursor: Option<&str>) -> Events {
    tokio::time::timeout(WAIT, phone::frames(c, path, cursor))
        .await
        .unwrap()
        .unwrap()
}

async fn raw(c: &iroh::endpoint::Connection, path: &str, headers: &[(&str, &str)]) -> phone::Raw {
    tokio::time::timeout(WAIT, phone::fetch_with(c, path, headers))
        .await
        .unwrap()
        .unwrap()
}

/// L20 end to end: a framed stream carries exactly the events an SSE
/// stream does, with the same ids, in full and in low detail, for far
/// fewer bytes; it pings, resumes, resets and sends open prompts again as
/// SSE does.
#[tokio::test(flavor = "multi_thread")]
async fn a_framed_stream_is_the_sse_stream_in_fewer_bytes() {
    let w = W::start_with(instant(), |o| o.ping = Duration::from_millis(150)).await;
    w.stored("ses_a");
    let tap = w.tap("ses_a").await;
    let (_p, c) = w.phone(&["ses_a"]).await;
    let snap = get(&c, "/v1/sessions/ses_a").await.body;
    let start = format!("{}:{}", snap["epoch"].as_str().unwrap(), snap["events_seq"]);
    let at = Some(start.as_str());
    let (full, low) = (
        "/v1/sessions/ses_a/events",
        "/v1/sessions/ses_a/events?detail=low",
    );
    let mut sse_full = stream(&c, full, at).await;
    let mut sse_low = stream(&c, low, at).await;
    let mut frames_full = framed(&c, full, at).await;
    let mut frames_low = framed(&c, low, at).await;
    assert_eq!(sse_full.content_type, "text/event-stream");
    assert_eq!(sse_low.content_type, "text/event-stream");
    assert_eq!(
        (frames_full.status, frames_full.content_type.as_str()),
        (200, MEDIA_TYPE)
    );
    assert_eq!(frames_low.content_type, MEDIA_TYPE);
    // All four attached at the hub before the turn: each gets it live, so
    // the two full streams have the same events (none merged in a replay).
    assert!(w.hub.sync().await);
    turn(&tap);
    let a = until(&mut sse_full, "done").await;
    let b = until(&mut frames_full, "done").await;
    assert_eq!(a.len(), 77);
    assert_eq!(a, b, "the same events, with the same ids");
    let la = until(&mut sse_low, "done").await;
    let lb = until(&mut frames_low, "done").await;
    assert_eq!(la.len(), 17);
    assert_eq!(la, lb);
    assert!(b
        .iter()
        .all(|(id, v)| *id == Some(format!("{}:{}", w.hub.epoch(), v["seq"]))));
    // Fewer bytes: well under half, in both details.
    eprintln!(
        "full: SSE {} frames {}; low: SSE {} frames {}",
        sse_full.received, frames_full.received, sse_low.received, frames_low.received
    );
    assert!(
        frames_full.received * 2 < sse_full.received,
        "{} of {}",
        frames_full.received,
        sse_full.received
    );
    assert!(
        frames_low.received * 2 < sse_low.received,
        "{} of {}",
        frames_low.received,
        sse_low.received
    );
    assert!(
        frames_low.received * 8 < sse_full.received,
        "low and framed against today's stream"
    );
    // It pings while nothing happens.
    let ping = tokio::time::timeout(WAIT, frames_low.next()).await.unwrap();
    assert!(
        matches!(ping, Some(Sse::Comment(ref c)) if c == "ping"),
        "{ping:?}"
    );
    assert!(frames_low.refused.is_none());
    // Resuming from an id it gave: what an SSE stream replays from there.
    let mid = lb[5].0.clone().unwrap();
    let mut again = framed(&c, low, Some(&mid)).await;
    let mut same = stream(&c, low, Some(&mid)).await;
    assert_eq!(
        until(&mut again, "done").await,
        until(&mut same, "done").await
    );
    // A cursor from another epoch: one reset, without an id, and the end.
    let mut stale = framed(&c, full, Some("0000000000000000:3")).await;
    let (id, v) = next(&mut stale).await;
    assert_eq!(
        (id, v["type"].clone(), v["reason"].clone()),
        (None, json!("reset"), json!("epoch"))
    );
    assert!(
        tokio::time::timeout(WAIT, stale.event())
            .await
            .unwrap()
            .is_none(),
        "it ends"
    );
    assert!(stale.refused.is_none());
    // An open prompt is sent again without an id, whole.
    tap.turn_start(&Origin::terminal(), None);
    tap.push(
        json!({"type": "permission", "id": "p9", "action": "edit", "resources": ["a"], "title": "t",
                    "save": [], "diff": lines(200)}),
    );
    assert!(w.hub.sync().await);
    let last = format!("{}:{}", w.hub.epoch(), tap.mirror().unwrap().last_seq());
    let mut late = framed(&c, low, Some(&last)).await;
    let (id, v) = next(&mut late).await;
    assert_eq!(
        (id, v["id"].clone(), v["diff"].clone()),
        (None, json!("p9"), json!(lines(200)))
    );
    w.stop().await;
}

/// The answer's content type says what came: frames only when `Accept`
/// lists this version of them; SSE for every client that doesn't ask, on
/// both events routes.
#[tokio::test(flavor = "multi_thread")]
async fn accept_decides_frames_and_everyone_else_gets_sse() {
    // It keeps every stream it opens (24 on one device): more than a
    // device may have open at once (D124).
    let w = W::start_with(instant(), |o| o.limits.requests.streams = 64).await;
    w.stored("ses_a");
    let tap = w.tap("ses_a").await;
    let (_p, c) = w.phone(&["ses_a"]).await;
    let open = |path: &'static str, accept: Option<String>| {
        let c = c.clone();
        async move {
            let h: Vec<(&str, &str)> = accept
                .as_deref()
                .map(|a| vec![("accept", a)])
                .unwrap_or_default();
            tokio::time::timeout(WAIT, phone::events_with(&c, path, None, &h))
                .await
                .unwrap()
                .unwrap()
        }
    };
    let mut streams = vec![];
    for (accept, framed) in [
        (None, false),
        (Some("text/event-stream".to_string()), false),
        (Some("*/*".to_string()), false),
        (Some("application/x-telchar-events-2".to_string()), false),
        // The old name gets plain Server-Sent Events (D79).
        (Some(super::old_wire::media_type()), false),
        (Some(format!("{MEDIA_TYPE};q=0")), false),
        (Some(MEDIA_TYPE.to_string()), true),
        (Some(format!("text/event-stream;q=0.9, {MEDIA_TYPE}")), true),
    ] {
        for path in [
            "/v1/sessions/ses_a/events",
            "/v1/events",
            "/v1/events?detail=low",
        ] {
            let e = open(path, accept.clone()).await;
            let want = if framed {
                MEDIA_TYPE
            } else {
                "text/event-stream"
            };
            assert_eq!(
                (e.status, e.content_type.as_str()),
                (200, want),
                "{accept:?} on {path}"
            );
            streams.push(e);
        }
    }
    // A bad detail is still a bad request, framed or not.
    let e = open("/v1/events?detail=x", Some(MEDIA_TYPE.to_string())).await;
    assert_eq!(
        (e.status, e.body["error"]["code"].clone()),
        (400, json!("bad_request"))
    );
    // Every one of them gets the event, whichever way it's carried.
    assert!(w.hub.sync().await);
    tap.push(json!({"type": "notice", "message": "to all"}));
    for mut e in streams {
        let (id, v) = next(&mut e).await;
        assert_eq!(
            (id.is_some(), v["message"].clone()),
            (true, json!("to all"))
        );
        assert!(e.refused.is_none());
    }
    w.stop().await;
}

/// L19, L20: an answer is coded only when it's one tool call's output,
/// the request takes the coding, and it's worth it. Everything else
/// comes as it is, whatever `Accept-Encoding` says.
#[tokio::test(flavor = "multi_thread")]
async fn only_a_calls_output_is_ever_coded() {
    let w = W::start(instant()).await;
    w.stored("ses_a");
    let text: String = (0..6000)
        .map(|i| format!("test module::case_{i} ... ok é\n"))
        .collect();
    w.append("ses_a", Message::user("run them"));
    w.append("ses_a", result("big", &text, false));
    w.append("ses_a", result("small", "ok\n", false));
    let tap = w.tap("ses_a").await;
    let (_p, c) = w.phone(&["ses_a"]).await;
    let path = "/v1/sessions/ses_a/tools/big/output";
    let plain = raw(&c, path, &[]).await;
    assert_eq!(
        (plain.status, plain.header("content-encoding")),
        (200, None)
    );
    let want: Value = serde_json::from_slice(&plain.body).unwrap();
    assert!(want["output"].as_str().unwrap().len() > 60_000);
    for (accept, coding) in [
        ("zstd", "zstd"),
        ("gzip", "gzip"),
        ("zstd, gzip", "zstd"),
        ("gzip;q=1, zstd;q=0.2", "gzip"),
        ("br, *;q=0.5", "zstd"),
    ] {
        let r = raw(&c, path, &[("accept-encoding", accept)]).await;
        assert_eq!(
            (r.status, r.header("content-encoding")),
            (200, Some(coding)),
            "{accept}"
        );
        assert_eq!(
            r.header("content-length"),
            Some(r.body.len().to_string().as_str())
        );
        assert_eq!(r.header("content-type"), Some("application/json"));
        assert!(
            r.body.len() * 8 < plain.body.len(),
            "{accept}: {} of {}",
            r.body.len(),
            plain.body.len()
        );
        let body: Value =
            serde_json::from_slice(&decode(&r.body, coding, 1 << 20).unwrap()).unwrap();
        assert_eq!(body, want, "{accept}");
    }
    // The next page, and a running call from the owner, coded the same.
    let next_page = format!("{path}?offset={}", want["next"]);
    let r = raw(&c, &next_page, &[("accept-encoding", "zstd")]).await;
    assert_eq!(r.header("content-encoding"), Some("zstd"));
    tap.turn_start(&Origin::terminal(), None);
    tap.push(json!({"type": "tool_start", "id": "run", "name": "shell", "input": {}}));
    tap.push(json!({"type": "tool_output", "id": "run", "delta": text}));
    assert!(w.hub.sync().await);
    let r = raw(
        &c,
        "/v1/sessions/ses_a/tools/run/output",
        &[("accept-encoding", "gzip")],
    )
    .await;
    assert_eq!(r.header("content-encoding"), Some("gzip"));
    let body: Value = serde_json::from_slice(&decode(&r.body, "gzip", 1 << 20).unwrap()).unwrap();
    let page = body["output"].as_str().unwrap().len();
    assert_eq!(body["running"], json!(true));
    assert!(
        page <= 64 * 1024 && page > 64 * 1024 - 4,
        "{page}: a whole page"
    );
    // Not taken, too small, or not a 200: as it is.
    for (p, accept) in [
        (path, "identity"),
        (path, "br, deflate"),
        (path, "zstd;q=0, gzip;q=0"),
        ("/v1/sessions/ses_a/tools/small/output", "zstd, gzip"),
        ("/v1/sessions/ses_a/tools/nope/output", "zstd, gzip"),
        ("/v1/sessions/ses_a/tools/big/output?offset=x", "zstd"),
    ] {
        let r = raw(&c, p, &[("accept-encoding", accept)]).await;
        assert_eq!(r.header("content-encoding"), None, "{p} with {accept}");
        assert!(
            serde_json::from_slice::<Value>(&r.body).is_ok(),
            "{p}: plain JSON"
        );
    }
    // Every other answer mixes sources: never coded, however large.
    for p in [
        "/v1/machine",
        "/v1/sessions",
        "/v1/sessions/ses_a",
        "/v1/sessions/ses_a?detail=low&limit=2",
        "/v1/sessions/ses_a/messages",
        "/v1/sessions/ses_a/config",
        "/v1/sessions/ses_a/jobs",
        "/v1/sessions/ses_a/diff",
        "/v1/sessions/nope",
    ] {
        let r = raw(&c, p, &[("accept-encoding", "zstd, gzip")]).await;
        assert_eq!(r.header("content-encoding"), None, "{p}");
        assert!(
            serde_json::from_slice::<Value>(&r.body).is_ok(),
            "{p}: plain JSON"
        );
    }
    let snapshot = raw(&c, "/v1/sessions/ses_a", &[("accept-encoding", "zstd")]).await;
    assert!(
        snapshot.body.len() > text.len(),
        "the whole history, as it is"
    );
    // An event stream is never coded as a whole, framed or not.
    for accept in [None, Some(MEDIA_TYPE)] {
        let mut h = vec![("accept-encoding", "zstd, gzip")];
        h.extend(accept.map(|a| ("accept", a)));
        let mut e = tokio::time::timeout(
            WAIT,
            phone::events_with(&c, "/v1/sessions/ses_a/events", None, &h),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(w.hub.sync().await);
        tap.push(json!({"type": "notice", "message": "plain"}));
        assert_eq!(
            until(&mut e, "notice").await.last().unwrap().1["message"],
            "plain"
        );
    }
    // A request's body is never coded.
    let r = tokio::time::timeout(
        WAIT,
        phone::request(
            &c,
            "POST",
            "/v1/sessions/ses_a/abort",
            &[("content-encoding", "gzip")],
            b"{}",
        ),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(
        (r.status, r.body["error"]["code"].clone()),
        (400, json!("bad_request"))
    );
    w.stop().await;
}

/// Stress: a turn of thousands of events to framed followers in both
/// details. Each gets what the SSE follower of its detail gets, in order,
/// with no frame refused.
#[tokio::test(flavor = "multi_thread")]
async fn a_long_turn_through_framed_streams() {
    let w = W::start(instant()).await;
    w.stored("ses_a");
    let tap = w.tap("ses_a").await;
    let (_p, c) = w.phone(&["ses_a"]).await;
    let (full, low) = (
        "/v1/sessions/ses_a/events",
        "/v1/sessions/ses_a/events?detail=low",
    );
    let mut sse_full = stream(&c, full, None).await;
    let mut sse_low = stream(&c, low, None).await;
    let mut framed_full = [framed(&c, full, None).await, framed(&c, full, None).await];
    let mut framed_low = [framed(&c, low, None).await, framed(&c, low, None).await];
    assert!(w.hub.sync().await);
    tap.turn_start(&Origin::terminal(), Some("go"));
    for i in 0..400 {
        tap.push(json!({"type": "reasoning", "delta": "weighing the next step"}));
        tap.push(json!({"type": "tool_start", "id": format!("c{i}"), "name": "shell", "input": {"command": format!("make step{i}")}}));
        for j in 0..8 {
            tap.push(json!({"type": "tool_output", "id": format!("c{i}"), "delta": format!("cc -c src/file{j}.c -o build/file{j}.o\n")}));
        }
        tap.push(json!({"type": "tool_end", "id": format!("c{i}"), "name": "shell", "output": lines(60), "error": false}));
        tap.push(json!({"type": "text", "delta": format!("Step {i} built. ")}));
    }
    tap.mirror().unwrap().done(None, json!({}), 0, None);
    let want_full = until(&mut sse_full, "done").await;
    let want_low = until(&mut sse_low, "done").await;
    assert_eq!(want_full.len(), 2 + 400 * 12 + 1);
    for e in framed_full.iter_mut() {
        assert_eq!(until(e, "done").await, want_full);
        assert!(e.refused.is_none());
        assert!(
            e.received * 2 < sse_full.received,
            "{} of {}",
            e.received,
            sse_full.received
        );
    }
    for e in framed_low.iter_mut() {
        // Text is merged by the clock, so compare what's shown.
        let got: Vec<Value> = until(e, "done").await.into_iter().map(|(_, v)| v).collect();
        let want: Vec<Value> = want_low.iter().map(|(_, v)| v.clone()).collect();
        assert_eq!(
            super::low::tests::shown(&got),
            super::low::tests::shown(&want)
        );
        assert!(e.refused.is_none());
        assert!(
            e.received * 2 < sse_low.received,
            "{} of {}",
            e.received,
            sse_low.received
        );
    }
    w.stop().await;
}
