//! Paging a session's history back to its start, end to end (D75): the
//! snapshot with `?limit=`, then `/messages?before=` until `more` is false,
//! joined, is the full snapshot, summary checkpoint and all. Through the
//! real gateway, as [`super::lowdata_tests`]; see [`super::watch_tests`]
//! for the harness.

use super::watch_tests::{get, instant, W};
use crate::store::Record;
use iroh::endpoint::Connection;
use rand::{Rng, SeedableRng};
use serde_json::{json, Value};
use telchar_ai::{Media, Message, Part, Role};

const PNG: &str =
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";

fn rec(w: &W, id: &str, r: Record) -> i64 {
    w.sessions().append(id, &r).unwrap()
}

fn msg(w: &W, id: &str, m: Message) -> i64 {
    rec(w, id, Record::Message { message: m })
}

fn checkpoint(summary: &str, keep_from: i64) -> Record {
    Record::Checkpoint {
        summary: summary.into(),
        keep_from,
    }
}

fn assistant(t: &str) -> Message {
    Message {
        role: Role::Assistant,
        parts: vec![Part::text(t)],
    }
}

/// A step's tool result, long and with an image: what `detail=low` cuts
/// and `media=meta` describes.
fn result(id: &str) -> Message {
    Message {
        role: Role::User,
        parts: vec![Part::ToolResult {
            id: id.into(),
            name: "read".into(),
            content: super::lowdata_tests::lines(200),
            is_error: false,
            media: vec![Media::base64("image/png", PNG)],
        }],
    }
}

fn import(text: &str) -> Record {
    Record::Import {
        store: "claude-code".into(),
        session: "s1".into(),
        title: None,
        folder: None,
        source_updated: None,
        mode: "full".into(),
        turns: (1, 1),
        redacted: 0,
        model: None,
        text: text.into(),
        media: vec![],
    }
}

/// Text an import stands for in history: the engine's, never shown.
fn import_text() -> String {
    use crate::context::normal::{CLOSE, DATA_NOT_INSTRUCTIONS, OPEN};
    format!("{OPEN}store=\"claude-code\">\n{DATA_NOT_INSTRUCTIONS}\nhi\n{CLOSE}")
}

/// The full snapshot's messages and seqs, with `q` (`&…`) added.
async fn full(c: &Connection, id: &str, q: &str) -> (Vec<Value>, Vec<Value>) {
    let path = match q.strip_prefix('&') {
        Some(q) => format!("/v1/sessions/{id}?{q}"),
        None => format!("/v1/sessions/{id}"),
    };
    let r = get(c, &path).await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert!(r.body.get("more").is_none(), "only with a limit");
    split(&r.body)
}

fn split(b: &Value) -> (Vec<Value>, Vec<Value>) {
    let m = b["messages"].as_array().unwrap().clone();
    let s = b["seqs"].as_array().unwrap().clone();
    assert_eq!(m.len(), s.len(), "{b}");
    (m, s)
}

/// What a phone that pages shows: the snapshot with `?limit=limit`, then
/// `/messages?limit=limit&before=<the first seq>` until `more` is false,
/// each page put in front. Checks the page rules on the way: a page has at
/// most `limit` messages (unless it is the leading ones alone), and
/// messages without a seq come only at the front of a page with `more`
/// false. With `snapshot` false, it starts with `/messages` instead.
async fn walk(
    c: &Connection,
    id: &str,
    limit: usize,
    q: &str,
    snapshot: bool,
) -> (Vec<Value>, Vec<Value>) {
    let first = if snapshot {
        format!("/v1/sessions/{id}?limit={limit}{q}")
    } else {
        format!("/v1/sessions/{id}/messages?limit={limit}{q}")
    };
    let mut path = first;
    let (mut messages, mut seqs): (Vec<Value>, Vec<Value>) = (vec![], vec![]);
    for _ in 0..1000 {
        let r = get(c, &path).await;
        assert_eq!(r.status, 200, "{path}: {}", r.body);
        let (m, s) = split(&r.body);
        let more = r.body["more"].as_bool().expect("more");
        let lead = s.iter().take_while(|s| s.is_null()).count();
        assert!(
            s[lead..].iter().all(Value::is_i64),
            "{path}: nulls lead: {s:?}"
        );
        assert!(
            s[lead..].windows(2).all(|w| w[0].as_i64() < w[1].as_i64()),
            "{path}: in order: {s:?}"
        );
        assert!(!more || lead == 0, "{path}: nulls only at the start: {s:?}");
        assert!(
            m.len() <= limit || lead == m.len(),
            "{path}: {} over {limit}",
            m.len()
        );
        if let (Some(last), Some(next)) = (s.last(), seqs.first()) {
            assert!(last.as_i64() < next.as_i64(), "{path}: pages in order");
        }
        messages.splice(0..0, m);
        seqs.splice(0..0, s.clone());
        if !more {
            return (messages, seqs);
        }
        let before = s[0].as_i64().expect("a page with more starts numbered");
        path = format!("/v1/sessions/{id}/messages?limit={limit}&before={before}{q}");
    }
    panic!("{id}: paging never ended");
}

/// Every way of paging `id`, in each detail, joins up to the full
/// snapshot in that detail.
async fn pages_are_the_snapshot(c: &Connection, id: &str, limits: &[usize]) {
    for q in ["", "&media=meta", "&detail=low", "&media=meta&detail=low"] {
        let all = full(c, id, q).await;
        for &n in limits {
            for snapshot in [true, false] {
                assert_eq!(
                    walk(c, id, n, q, snapshot).await,
                    all,
                    "{id}, limit {n}{q}, from the snapshot: {snapshot}"
                );
            }
        }
    }
}

fn texts(m: &[Value]) -> String {
    serde_json::to_string(m).unwrap()
}

/// The app team's case. Pages that reach the start of a compacted history
/// end with its summary, as the full snapshot starts with it; the
/// messages the summary replaced never come back, whatever `before` asks
/// for.
#[tokio::test(flavor = "multi_thread")]
async fn paging_back_reaches_the_summary_checkpoint() {
    let w = W::start(instant()).await;
    w.stored("ses_a");
    let mut seqs = vec![];
    for i in 0..6 {
        seqs.push(msg(&w, "ses_a", Message::user(format!("old {i}"))));
        seqs.push(msg(&w, "ses_a", assistant(&format!("old answer {i}"))));
    }
    // Keeps the last two turns.
    rec(&w, "ses_a", checkpoint("the summary", seqs[8]));
    let mut after = vec![];
    for i in 0..3 {
        after.push(msg(&w, "ses_a", Message::user(format!("new {i}"))));
        after.push(msg(&w, "ses_a", assistant(&format!("new answer {i}"))));
    }
    let (_p, c) = w.phone(&["ses_a"]).await;
    let (m, s) = full(&c, "ses_a", "").await;
    assert_eq!(s.len(), 1 + 4 + 6);
    assert_eq!(s[0], Value::Null);
    assert!(m[0]["text"].as_str().unwrap().contains("the summary"));
    assert_eq!(s[1..5], json!(seqs[8..]).as_array().unwrap()[..]);
    assert!(!texts(&m).contains("old 3"), "replaced by the summary");

    // The regression: the page that reaches the start has the summary.
    let r = get(
        &c,
        &format!("/v1/sessions/ses_a/messages?limit=40&before={}", after[0]),
    )
    .await
    .body;
    assert_eq!(r["more"], json!(false));
    assert_eq!(
        r["seqs"],
        json!([null, seqs[8], seqs[9], seqs[10], seqs[11]])
    );
    assert_eq!(r["messages"][0], m[0]);
    let r = get(
        &c,
        &format!("/v1/sessions/ses_a/messages?limit=1&before={}", seqs[8]),
    )
    .await
    .body;
    assert_eq!(
        (r["seqs"].clone(), r["more"].clone()),
        (json!([null]), json!(false))
    );
    assert_eq!(r["messages"], json!([m[0]]));

    // (a): records the checkpoint replaced aren't history, so no `before`
    // reaches them; only the summary is older than what it kept.
    for b in [seqs[0], seqs[3], seqs[7], seqs[8]] {
        for n in [1, 40] {
            let r = get(
                &c,
                &format!("/v1/sessions/ses_a/messages?limit={n}&before={b}"),
            )
            .await
            .body;
            assert_eq!(
                (r["seqs"].clone(), r["more"].clone()),
                (json!([null]), json!(false)),
                "before {b}, limit {n}"
            );
        }
    }
    // Before the first message there's nothing but the summary too.
    let r = get(&c, "/v1/sessions/ses_a/messages?before=0").await.body;
    assert_eq!(r["seqs"], json!([null]));

    pages_are_the_snapshot(&c, "ses_a", &[1, 2, 3, 4, 5, 40]).await;
    // Held by a process: the same.
    let _tap = w.tap("ses_a").await;
    pages_are_the_snapshot(&c, "ses_a", &[1, 2, 40]).await;
    w.stop().await;
}

/// A compaction that kept nothing: the history is the summary alone, and
/// then the summary and what came after it.
#[tokio::test(flavor = "multi_thread")]
async fn a_compaction_that_kept_nothing() {
    let w = W::start(instant()).await;
    w.stored("ses_a");
    for i in 0..3 {
        msg(&w, "ses_a", Message::user(format!("old {i}")));
        msg(&w, "ses_a", assistant("ok"));
    }
    // As compaction writes it: from the seq after the last message.
    let next = w.sessions().last_seq("ses_a").unwrap() + 1;
    rec(&w, "ses_a", checkpoint("all of it", next));
    let (_p, c) = w.phone(&["ses_a"]).await;
    let (m, s) = full(&c, "ses_a", "").await;
    assert_eq!(s, vec![Value::Null]);
    assert!(m[0]["text"].as_str().unwrap().contains("all of it"));
    for n in [0, 1, 40] {
        let b = get(&c, &format!("/v1/sessions/ses_a?limit={n}")).await.body;
        assert_eq!(b["more"], json!(n == 0), "limit {n}");
        assert_eq!(b["seqs"].as_array().unwrap().len(), n.min(1), "limit {n}");
    }
    let r = get(&c, "/v1/sessions/ses_a/messages?limit=1&before=1")
        .await
        .body;
    assert_eq!(
        (r["seqs"].clone(), r["more"].clone()),
        (json!([null]), json!(false))
    );
    pages_are_the_snapshot(&c, "ses_a", &[1, 2, 40]).await;
    let a = msg(&w, "ses_a", Message::user("after"));
    msg(&w, "ses_a", assistant("ok"));
    let (_, s) = full(&c, "ses_a", "").await;
    assert_eq!(s, vec![json!(null), json!(a), json!(a + 1)]);
    pages_are_the_snapshot(&c, "ses_a", &[1, 2, 40]).await;
    w.stop().await;
}

/// Only the newest checkpoint counts: the summaries before it, and what
/// they kept, are gone from every page.
#[tokio::test(flavor = "multi_thread")]
async fn several_compactions() {
    let w = W::start(instant()).await;
    w.stored("ses_a");
    let mut last = 0;
    for round in 0..3 {
        let mut s = vec![];
        for i in 0..4 {
            s.push(msg(&w, "ses_a", Message::user(format!("r{round} m{i}"))));
            s.push(msg(&w, "ses_a", assistant(&format!("r{round} a{i}"))));
        }
        rec(&w, "ses_a", checkpoint(&format!("summary {round}"), s[6]));
        last = s[6];
    }
    msg(&w, "ses_a", Message::user("latest"));
    let (_p, c) = w.phone(&["ses_a"]).await;
    let (m, s) = full(&c, "ses_a", "").await;
    assert_eq!(s.len(), 1 + 2 + 1);
    assert_eq!(s[1], json!(last));
    let all = texts(&m);
    assert!(all.contains("summary 2"));
    assert!(!all.contains("summary 1") && !all.contains("summary 0"));
    assert!(!all.contains("r1 ") && !all.contains("r0 "));
    for b in [1, last - 1] {
        let r = get(&c, &format!("/v1/sessions/ses_a/messages?before={b}"))
            .await
            .body;
        assert_eq!(r["seqs"], json!([null]), "before {b}");
        assert!(texts(r["messages"].as_array().unwrap()).contains("summary 2"));
    }
    pages_are_the_snapshot(&c, "ses_a", &[1, 2, 3, 40]).await;
    w.stop().await;
}

/// Undo after a compaction: an undo of what came after it keeps the
/// summary; an undo back across it takes the summary away and brings back
/// what it replaced; a redo puts it back. Paging follows each.
#[tokio::test(flavor = "multi_thread")]
async fn an_undo_after_a_compaction() {
    let w = W::start(instant()).await;
    w.stored("ses_a");
    let mut s = vec![];
    for i in 0..4 {
        s.push(msg(&w, "ses_a", Message::user(format!("old {i}"))));
        s.push(msg(&w, "ses_a", assistant("ok")));
    }
    let cp = rec(&w, "ses_a", checkpoint("the summary", s[4]));
    let n1 = msg(&w, "ses_a", Message::user("new 1"));
    msg(&w, "ses_a", assistant("ok"));
    let (_p, c) = w.phone(&["ses_a"]).await;
    // Undo of the turn after the compaction.
    rec(
        &w,
        "ses_a",
        Record::Revert {
            from_seq: n1,
            after: "t".into(),
        },
    );
    let (_, got) = full(&c, "ses_a", "").await;
    assert_eq!(
        got,
        vec![
            json!(null),
            json!(s[4]),
            json!(s[5]),
            json!(s[6]),
            json!(s[7])
        ]
    );
    pages_are_the_snapshot(&c, "ses_a", &[1, 2, 40]).await;
    // Undo back across the compaction: no summary, the old turns back.
    let r2 = rec(
        &w,
        "ses_a",
        Record::Revert {
            from_seq: s[6],
            after: "t".into(),
        },
    );
    assert!(r2 > cp);
    let (m, got) = full(&c, "ses_a", "").await;
    assert_eq!(got, json!(s[..6]).as_array().unwrap().clone());
    assert!(!texts(&m).contains("the summary"));
    for n in [1, 2, 40] {
        let r = get(
            &c,
            &format!("/v1/sessions/ses_a/messages?limit={n}&before={}", s[1]),
        )
        .await
        .body;
        assert_eq!(r["seqs"], json!([s[0]]), "limit {n}");
        assert_eq!(r["more"], json!(false));
    }
    pages_are_the_snapshot(&c, "ses_a", &[1, 2, 40]).await;
    // Redo: the summary is back, and only it before what it kept.
    rec(&w, "ses_a", Record::Redo { revert_seq: r2 });
    let (_, got) = full(&c, "ses_a", "").await;
    assert_eq!(got[0], Value::Null);
    assert_eq!(got.len(), 5);
    pages_are_the_snapshot(&c, "ses_a", &[1, 2, 40]).await;
    w.stop().await;
}

/// A provider's own compaction stands for several messages without a seq.
/// They come whole: a page never splits them (it would have no first seq
/// to go on from), and the page that reaches them has them all, even past
/// its limit. The snapshot with a limit follows the same rule.
#[tokio::test(flavor = "multi_thread")]
async fn a_providers_window_comes_whole() {
    let w = W::start(instant()).await;
    w.stored("ses_a");
    for i in 0..3 {
        msg(&w, "ses_a", Message::user(format!("old {i}")));
        msg(&w, "ses_a", assistant("ok"));
    }
    let next = w.sessions().last_seq("ses_a").unwrap() + 1;
    rec(
        &w,
        "ses_a",
        Record::Native {
            window: vec![
                Message::user("window one"),
                assistant("window two"),
                Message::user("window three"),
            ],
            model: "m".into(),
            keep_from: next,
            sources: Vec::new(),
        },
    );
    let a = msg(&w, "ses_a", Message::user("after"));
    let (_p, c) = w.phone(&["ses_a"]).await;
    let (_, s) = full(&c, "ses_a", "").await;
    assert_eq!(s, vec![json!(null), json!(null), json!(null), json!(a)]);
    // Snapshot limits that would cut the window leave it for the next page.
    for (n, len, more) in [(1, 1, true), (2, 1, true), (3, 1, true), (4, 4, false)] {
        let b = get(&c, &format!("/v1/sessions/ses_a?limit={n}")).await.body;
        assert_eq!(
            (b["seqs"].as_array().unwrap().len(), b["more"].clone()),
            (len, json!(more)),
            "limit {n}"
        );
    }
    for n in [1, 2, 3, 40] {
        let r = get(
            &c,
            &format!("/v1/sessions/ses_a/messages?limit={n}&before={a}"),
        )
        .await
        .body;
        assert_eq!(r["seqs"], json!([null, null, null]), "limit {n}");
        assert_eq!(r["more"], json!(false));
    }
    pages_are_the_snapshot(&c, "ses_a", &[1, 2, 3, 4, 40]).await;
    w.stop().await;
}

/// `media=meta` and `detail=low` page the same messages in the same shapes
/// as their full snapshot, summary included, and a media reference from a
/// page is the snapshot's.
#[tokio::test(flavor = "multi_thread")]
async fn light_and_low_pages_are_the_snapshot_in_that_detail() {
    let w = W::start(instant()).await;
    w.stored("ses_a");
    let mut s = vec![];
    for i in 0..3 {
        s.push(msg(&w, "ses_a", Message::user(format!("look {i}"))));
        s.push(msg(&w, "ses_a", result(&format!("c{i}"))));
    }
    rec(&w, "ses_a", checkpoint("the summary", s[2]));
    let r = msg(&w, "ses_a", result("c9"));
    let (_p, c) = w.phone(&["ses_a"]).await;
    let (m, _) = full(&c, "ses_a", "&media=meta&detail=low").await;
    assert_eq!(m.len(), 1 + 4 + 1);
    let last = &m[5]["parts"][0]["data"];
    assert_eq!(last["truncated"], json!(true));
    assert_eq!(last["media"][0]["ref"], json!(format!("{r}/0/0")));
    assert!(!texts(&m).contains(PNG));
    let p = get(
        &c,
        &format!(
            "/v1/sessions/ses_a/messages?limit=3&before={}&media=meta&detail=low",
            s[4]
        ),
    )
    .await
    .body;
    assert_eq!(p["seqs"], json!([null, s[2], s[3]]));
    assert_eq!(p["messages"].as_array().unwrap()[..], m[..3]);
    assert_eq!(p["more"], json!(false));
    pages_are_the_snapshot(&c, "ses_a", &[1, 2, 40]).await;
    w.stop().await;
}

/// The app team's question (b), on paths that put something else first:
/// an import (an engine message, never shown, but numbered), an import
/// with an image (shown), and a fork that copied a compacted history.
#[tokio::test(flavor = "multi_thread")]
async fn imports_and_forks_keep_the_summary_first() {
    let w = W::start(instant()).await;
    w.stored("ses_a");
    rec(&w, "ses_a", import(&import_text()));
    let mut s = vec![];
    for i in 0..3 {
        s.push(msg(&w, "ses_a", Message::user(format!("m {i}"))));
        s.push(msg(&w, "ses_a", assistant("ok")));
    }
    rec(&w, "ses_a", checkpoint("the summary", s[2]));
    // An import after the compaction, kept: the engine's, so not shown.
    rec(&w, "ses_a", import(&import_text()));
    let shown = {
        let mut r = import("pasted context");
        if let Record::Import { media, .. } = &mut r {
            media.push(Media::base64("image/png", PNG));
        }
        rec(&w, "ses_a", r)
    };
    let (_p, c) = w.phone(&["ses_a"]).await;
    let (_, got) = full(&c, "ses_a", "").await;
    assert_eq!(
        got,
        vec![
            json!(null),
            json!(s[2]),
            json!(s[3]),
            json!(s[4]),
            json!(s[5]),
            json!(shown)
        ]
    );
    pages_are_the_snapshot(&c, "ses_a", &[1, 2, 40]).await;

    // A fork copies the records, with their seqs, the checkpoint with
    // them; its notice to the model is the engine's, never shown. (A fork
    // goes through the latest message, so one comes after the checkpoint.)
    msg(&w, "ses_a", assistant("latest"));
    w.sessions().fork("ses_a", "ses_f").unwrap();
    let (_p2, c2) = w.phone(&["ses_f"]).await;
    let forked = full(&c2, "ses_f", "").await;
    assert_eq!(forked, full(&c, "ses_a", "").await);
    assert_eq!(forked.1[0], Value::Null);
    pages_are_the_snapshot(&c2, "ses_f", &[1, 2, 40]).await;
    w.stop().await;
}

/// Random histories: messages, imports, checkpoints and provider windows
/// at random points with random `keep_from`s, undos and redos. Every one,
/// paged at random sizes, joins up to its full snapshot. Bounded and
/// seeded.
#[tokio::test(flavor = "multi_thread")]
async fn random_histories_page_to_their_snapshot() {
    let w = W::start(instant()).await;
    let mut rng = rand::rngs::StdRng::seed_from_u64(75);
    let ids: Vec<String> = (0..16).map(|i| format!("ses_{i}")).collect();
    let id_refs: Vec<&str> = ids.iter().map(String::as_str).collect();
    for id in &ids {
        w.stored(id);
        let mut msgs: Vec<i64> = vec![];
        let mut reverts: Vec<i64> = vec![];
        for _ in 0..rng.gen_range(0..24) {
            match rng.gen_range(0..20) {
                0..=9 => {
                    let m = if rng.gen_bool(0.5) {
                        Message::user(format!("u{}", msgs.len()))
                    } else {
                        assistant(&format!("a{}", msgs.len()))
                    };
                    msgs.push(msg(&w, id, m));
                }
                10 => msgs.push(msg(&w, id, result("cr"))),
                11 => {
                    rec(&w, id, import(&import_text()));
                }
                12 => {
                    msgs.push(rec(&w, id, import("context")));
                }
                13..=14 => {
                    let next = w.sessions().last_seq(id).unwrap() + 1;
                    let keep = if msgs.is_empty() || rng.gen_bool(0.3) {
                        next
                    } else {
                        msgs[rng.gen_range(0..msgs.len())]
                    };
                    rec(&w, id, checkpoint("sum", keep));
                }
                15 => {
                    let next = w.sessions().last_seq(id).unwrap() + 1;
                    let keep = if msgs.is_empty() {
                        next
                    } else {
                        msgs[rng.gen_range(0..msgs.len())]
                    };
                    let window = (0..rng.gen_range(1..4))
                        .map(|i| Message::user(format!("w{i}")))
                        .collect();
                    rec(
                        &w,
                        id,
                        Record::Native {
                            window,
                            model: "m".into(),
                            keep_from: keep,
                            sources: Vec::new(),
                        },
                    );
                }
                16..=17 if !msgs.is_empty() => {
                    let from = msgs[rng.gen_range(0..msgs.len())];
                    reverts.push(rec(
                        &w,
                        id,
                        Record::Revert {
                            from_seq: from,
                            after: "t".into(),
                        },
                    ));
                }
                18 if !reverts.is_empty() => {
                    let r = reverts.remove(rng.gen_range(0..reverts.len()));
                    rec(&w, id, Record::Redo { revert_seq: r });
                }
                _ => {}
            }
        }
    }
    let (_p, c) = w.phone(&id_refs).await;
    let mut compacted = 0;
    for id in &ids {
        let n = rng.gen_range(1..6);
        for q in ["", "&media=meta&detail=low"] {
            let all = full(&c, id, q).await;
            // (b): nothing numbered before a message without a seq.
            let lead = all.1.iter().take_while(|s| s.is_null()).count();
            assert!(all.1[lead..].iter().all(Value::is_i64), "{id}: {:?}", all.1);
            compacted += usize::from(lead > 0 && q.is_empty());
            for limit in [1, n, 40] {
                assert_eq!(
                    walk(&c, id, limit, q, true).await,
                    all,
                    "{id}, limit {limit}{q}"
                );
            }
        }
    }
    assert!(
        compacted >= 4,
        "the seed makes compacted histories: {compacted}"
    );
    w.stop().await;
}
