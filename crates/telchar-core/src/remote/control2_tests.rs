//! Control, part two (D52, D53) end to end, in process: undo and redo
//! through the owner, the session's changes from the store and the
//! snapshots, its commands from the hub, and each device's read state.
//! The gateway runs on loopback iroh with relays off; waits are on
//! responses, events and conditions with deadlines, never fixed sleeps.

use super::control::{self, Frame, Request};
use super::control_tests::{code, post, send, until, Owner};
use super::tap::Refusal;
use super::watch_tests::{get, instant, subscribe, W, WAIT};
use crate::snapshot::Snapshots;
use crate::store::Record;
use serde_json::{json, Value};
use std::time::Duration;

/// C8 / D52: undo and redo go to the owner and answer what it did; the
/// stream gets `reset history`; a refusal (busy, no snapshots,
/// unsupported) comes back as it is; each is audited.
#[tokio::test(flavor = "multi_thread")]
async fn undo_and_redo_go_through_the_owner() {
    let w = W::start(instant()).await;
    w.stored("ses_a");
    let tap = w.tap("ses_a").await;
    let (owner, _turns) = Owner::new(&[&tap]);
    w.hub.set_controller(owner.clone());
    let (_p, c) = w.phone(&["ses_a"]).await;
    let mut e = subscribe(&c, "ses_a").await;
    let r = post(&c, "/v1/sessions/ses_a/undo", Value::Null).await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(r.body, json!({"done": true, "files": ["a.rs"]}));
    assert_eq!(until(&mut e, "reset").await["reason"], "history");
    let r = post(&c, "/v1/sessions/ses_a/redo", Value::Null).await;
    assert_eq!(r.status, 200);
    assert_eq!(*owner.undos.lock().unwrap(), [true, false]);
    for refusal in [
        Refusal::no_snapshots(),
        Refusal::unsupported("an editor holds this session; undo there"),
    ] {
        *owner.refuse.lock().unwrap() = Some(refusal.clone());
        let r = post(&c, "/v1/sessions/ses_a/undo", Value::Null).await;
        assert_eq!(code(&r), (409, Some(refusal.code)));
    }
    // While a turn runs: busy, and nothing is undone.
    assert_eq!(
        post(&c, "/v1/sessions/ses_a/messages", json!({"text": "go"}))
            .await
            .status,
        202
    );
    let r = post(&c, "/v1/sessions/ses_a/undo", Value::Null).await;
    assert_eq!(code(&r), (409, Some("busy")));
    assert_eq!(owner.undos.lock().unwrap().len(), 2);
    let log = w.store().log(None, 100).unwrap();
    let n = |a: &str| log.iter().filter(|x| x.action == a).count();
    assert_eq!((n("undo"), n("redo")), (4, 1), "U1: each asked is audited");
    w.stop().await;
}

/// A device with no grant on the session can't undo: 404, never 403
/// (D62), and the owner is never asked; a revoked device gets 404 before
/// the owner is asked.
#[tokio::test(flavor = "multi_thread")]
async fn ungranted_and_revoked_devices_never_reach_the_owner() {
    let w = W::start(instant()).await;
    w.stored("ses_a");
    let tap = w.tap("ses_a").await;
    let (owner, _turns) = Owner::new(&[&tap]);
    w.hub.set_controller(owner.clone());
    let (_p, elsewhere) = w.phone(&["ses_other"]).await;
    for path in ["undo", "redo", "background", "jobs/job_1/cancel"] {
        let r = post(
            &elsewhere,
            &format!("/v1/sessions/ses_a/{path}"),
            Value::Null,
        )
        .await;
        assert_eq!(code(&r), (404, Some("not_found")), "{path}");
    }
    let (q, c) = w.phone(&["ses_a"]).await;
    // Accepted first: a revoke before the gateway took the connection
    // closes it instead.
    assert_eq!(get(&c, "/v1/machine").await.status, 200);
    w.store().revoke(&q.id()).unwrap();
    let r = post(&c, "/v1/sessions/ses_a/undo", Value::Null).await;
    assert_eq!(r.status, 404);
    assert!(owner.undos.lock().unwrap().is_empty());
    w.stop().await;
}

/// The session's commands come from the hub, from the jobs its owner
/// gave it: listed, cancelled (audited), and moved to the background; an
/// id that isn't the session's is 404, and another session's jobs are
/// never seen.
#[tokio::test(flavor = "multi_thread")]
async fn the_sessions_commands_are_listed_and_stopped() {
    let w = W::start(instant()).await;
    w.stored("ses_a");
    w.stored("ses_b");
    let _a = w.tap("ses_a").await;
    let _b = w.tap("ses_b").await;
    let jobs = crate::tool::shell::Jobs::default();
    let other = crate::tool::shell::Jobs::default();
    jobs.spawn_task("job_1", "make test", std::future::pending(), async {
        "stopped".to_string()
    });
    other.spawn_task("job_9", "secret build", std::future::pending(), async {
        "x".to_string()
    });
    w.hub.set_jobs("ses_a", jobs.clone());
    w.hub.set_jobs("ses_b", other.clone());
    let (_p, c) = w.phone(&["ses_a"]).await;
    let r = get(&c, "/v1/sessions/ses_a/jobs").await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(r.body[0]["id"], "job_1");
    assert_eq!(r.body[0]["command"], "make test");
    assert_eq!(
        (
            r.body[0]["background"].clone(),
            r.body[0]["running"].clone()
        ),
        (json!(true), json!(true))
    );
    assert_eq!(r.body.as_array().unwrap().len(), 1);
    for id in ["job_9", "job_nope", "..%2f"] {
        let r = post(
            &c,
            &format!("/v1/sessions/ses_a/jobs/{id}/cancel"),
            Value::Null,
        )
        .await;
        assert_eq!(code(&r), (404, Some("not_found")), "{id}");
        let r = get(&c, &format!("/v1/sessions/ses_a/jobs/{id}/output")).await;
        assert_eq!(code(&r), (404, Some("not_found")), "{id}");
    }
    assert_eq!(
        code(&get(&c, "/v1/sessions/ses_b/jobs").await),
        (404, Some("not_found"))
    );
    let r = get(&c, "/v1/sessions/ses_a/jobs/job_1/output?offset=x").await;
    assert_eq!(code(&r), (400, Some("bad_request")));
    let r = post(&c, "/v1/sessions/ses_a/jobs/job_1/cancel", Value::Null).await;
    assert_eq!(r.body, json!({"cancelled": true}), "{}", r.body);
    // It ends, and stays listed as ended until a turn takes it.
    let deadline = tokio::time::Instant::now() + WAIT;
    loop {
        let r = get(&c, "/v1/sessions/ses_a/jobs").await;
        if r.body[0]["running"] == false {
            break;
        }
        assert!(tokio::time::Instant::now() < deadline, "{}", r.body);
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(
        other.running_jobs().len(),
        1,
        "the other session's still runs"
    );
    let r = post(&c, "/v1/sessions/ses_a/background", Value::Null).await;
    assert_eq!(r.body, json!({"backgrounded": []}));
    let log = w.store().log(None, 100).unwrap();
    assert!(log.iter().any(|a| a.action == "job_cancelled"));
    assert!(log.iter().any(|a| a.action == "backgrounded"));
    other.cancel("job_9");
    w.stop().await;
}

/// D52: the latest turn's changes and the whole session's, from the store
/// and the snapshots; an undone turn doesn't count; a secret-guarded file
/// is listed as withheld and never diffed; a closed session works too;
/// no grant is 404 (never 403, D62), a bad scope 400.
#[tokio::test(flavor = "multi_thread")]
async fn the_sessions_changes_come_from_its_snapshots() {
    let w = W::start(instant()).await;
    let root = w.db.parent().unwrap().parent().unwrap().join("project");
    std::fs::create_dir_all(&root).unwrap();
    let now = crate::store::now();
    for id in ["ses_d", "ses_w"] {
        w.sessions()
            .create(&crate::store::Info {
                id: id.into(),
                directory: root.display().to_string(),
                title: None,
                agent: "build".into(),
                model: "m/x".into(),
                parent_id: None,
                created: now,
                updated: now,
                usage: Default::default(),
            })
            .unwrap();
    }
    // Checkpoints where the gateway reads them, as two turns' tools left
    // them (D111).
    let snaps = Snapshots::new(&root, &w.db.parent().unwrap().join("file-history")).unwrap();
    let write = |p: &str, t: &str| {
        crate::snapshot::track("ses_d", &root.join(p));
        std::fs::write(root.join(p), t).unwrap()
    };
    std::fs::write(root.join("a.txt"), "one\n").unwrap();
    std::fs::write(root.join(".env"), "TOKEN=hunter2\n").unwrap();
    let t0 = snaps.begin("ses_d").unwrap();
    write("a.txt", "two\n");
    write("b.txt", "new\n");
    write(".env", "TOKEN=hunter3\n");
    let e0 = snaps.end("ses_d").unwrap();
    let t1 = snaps.begin("ses_d").unwrap();
    write("a.txt", "three\n");
    let t2 = snaps.end("ses_d").unwrap();
    let rec = |r: Record| w.sessions().append("ses_d", &r).unwrap();
    let said = || Record::Message {
        message: telchar_ai::Message::user("go"),
    };
    rec(Record::Snapshot { tree: t0.clone() });
    rec(said());
    rec(Record::TurnEnd { tree: e0.clone() });
    rec(Record::Snapshot { tree: t1.clone() });
    rec(said());
    rec(Record::TurnEnd { tree: t2.clone() });
    let (_p, c) = w.phone(&["ses_d"]).await;
    let r = get(&c, "/v1/sessions/ses_d/diff").await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(r.body["scope"], "turn");
    assert_eq!(
        r.body["files"],
        json!([{"path": "a.txt", "status": "modified"}])
    );
    let d = r.body["diff"].as_str().unwrap();
    assert!(d.contains("-two") && d.contains("+three"), "{d}");
    let r = get(&c, "/v1/sessions/ses_d/diff?scope=session").await;
    let files = r.body["files"].as_array().unwrap();
    let env = files.iter().find(|f| f["path"] == ".env").unwrap();
    assert_eq!(env["withheld"], true);
    assert!(files
        .iter()
        .any(|f| f["path"] == "b.txt" && f["status"] == "added"));
    let d = r.body["diff"].as_str().unwrap();
    assert!(d.contains("+three") && d.contains("+new"), "{d}");
    assert!(
        !d.contains("hunter"),
        "a secret never reaches the diff: {d}"
    );
    assert_eq!(r.body["truncated"], false);
    // The last turn undone: the turn diff is the one before.
    let entries = w.sessions().entries("ses_d").unwrap();
    let from_seq = entries
        .iter()
        .rfind(|e| matches!(e.record, Record::Snapshot { .. }))
        .unwrap()
        .seq;
    rec(Record::Revert {
        from_seq,
        after: t2.clone(),
    });
    let r = get(&c, "/v1/sessions/ses_d/diff").await;
    let paths: Vec<&str> = r.body["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["path"].as_str().unwrap())
        .collect();
    assert!(paths.contains(&"b.txt"), "{}", r.body);
    assert_eq!(
        code(&get(&c, "/v1/sessions/ses_d/diff?scope=all").await),
        (400, Some("bad_request"))
    );
    assert_eq!(
        code(&get(&c, "/v1/sessions/ses_w/diff").await),
        (404, Some("not_found"))
    );
    assert_eq!(
        code(&get(&c, "/v1/sessions/ses_x/diff").await),
        (404, Some("not_found"))
    );
    // A session with no turns: nothing.
    w.stored("ses_e");
    let (_q, c2) = w.phone(&["ses_e"]).await;
    let r = get(&c2, "/v1/sessions/ses_e/diff").await;
    assert_eq!(
        r.body,
        json!({"scope": "turn", "files": [], "diff": "", "truncated": false})
    );
    w.stop().await;
}

/// D53: each device's read state, kept on the machine: it only goes
/// forward, any grant may set it, the list shows it beside
/// `last_seq`, another device has its own, and revoking deletes it.
#[tokio::test(flavor = "multi_thread")]
async fn read_state_is_each_devices_own() {
    let w = W::start(instant()).await;
    w.stored("ses_a");
    w.stored("ses_b");
    let m = telchar_ai::Message::user("hello");
    w.append("ses_a", m.clone());
    let last = w.append("ses_a", m);
    let (p, c) = w.phone(&["ses_a", "ses_b"]).await;
    let (_q, other) = w.phone(&["ses_a"]).await;
    let list = get(&c, "/v1/sessions").await.body;
    let a = list
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["id"] == "ses_a")
        .unwrap()
        .clone();
    assert_eq!(a["last_seq"], last);
    assert_eq!(a["read_seq"], Value::Null);
    let snap = get(&c, "/v1/sessions/ses_a").await.body;
    assert_eq!(snap["last_seq"], last, "the snapshot has it too");
    let put = |c: &iroh::endpoint::Connection, body: Value| {
        let c = c.clone();
        async move { send(&c, "PUT", "/v1/sessions/ses_a/read", &body).await }
    };
    let r = put(&c, json!({"seq": last})).await;
    assert_eq!((r.status, r.body.clone()), (200, json!({"read_seq": last})));
    let r = put(&c, json!({"seq": 1})).await;
    assert_eq!(r.body, json!({"read_seq": last}), "only forward");
    for bad in [
        json!({}),
        json!({"seq": -1}),
        json!({"seq": "3"}),
        json!({"seq": 1.5}),
        json!([1]),
    ] {
        assert_eq!(
            code(&put(&c, bad.clone()).await),
            (400, Some("bad_request")),
            "{bad}"
        );
    }
    let r = send(&c, "PUT", "/v1/sessions/ses_nope/read", &json!({"seq": 1})).await;
    assert_eq!(code(&r), (404, Some("not_found")));
    let list = get(&c, "/v1/sessions").await.body;
    let a = list
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["id"] == "ses_a")
        .unwrap()
        .clone();
    assert_eq!(a["read_seq"], last);
    let theirs = get(&other, "/v1/sessions").await.body;
    assert_eq!(theirs[0]["read_seq"], Value::Null, "the other device's own");
    match control::call(&w.dir, Request::Revoke { device: p.id() })
        .await
        .unwrap()
    {
        Frame::Ok => {}
        f => panic!("{f:?}"),
    }
    assert!(w.store().read_marks(&p.id()).unwrap().is_empty());
    assert!(w
        .store()
        .log(None, 100)
        .unwrap()
        .iter()
        .all(|a| !a.action.contains("read")));
    w.stop().await;
}

/// Bounded stress: many devices marking many sessions at once keep one
/// mark each, the highest.
#[tokio::test(flavor = "multi_thread")]
async fn concurrent_read_marks_keep_the_highest() {
    let w = W::start(instant()).await;
    w.stored("ses_a");
    let (p, c) = w.phone(&["ses_a"]).await;
    let mut tasks = tokio::task::JoinSet::new();
    for i in 0..40 {
        let c = c.clone();
        tasks.spawn(async move {
            send(&c, "PUT", "/v1/sessions/ses_a/read", &json!({"seq": i}))
                .await
                .status
        });
    }
    while let Some(s) = tasks.join_next().await {
        assert_eq!(s.unwrap(), 200);
    }
    assert_eq!(w.store().read_marks(&p.id()).unwrap()["ses_a"], 39);
    w.stop().await;
}

/// D88: a snapshot's `history_changed_seq` is the store's newest
/// compaction, undo or redo, for a session an owner holds (bounded by the
/// history the snapshot covers) and for a closed one, so a phone that
/// missed the stream's `reset` notices the rewrite on its next load.
#[tokio::test(flavor = "multi_thread")]
async fn snapshots_say_when_the_history_was_last_rewritten() {
    let w = W::start(instant()).await;
    w.stored("ses_a");
    w.stored("ses_b");
    let first = w.append("ses_a", telchar_ai::Message::user("one"));
    w.append("ses_a", telchar_ai::Message::user("two"));
    let tap = w.tap("ses_a").await;
    let mirror = tap.mirror().unwrap();
    let (_p, c) = w.phone(&["ses_a", "ses_b"]).await;
    let hc = |c: &iroh::endpoint::Connection, q: &'static str| {
        let c = c.clone();
        async move {
            let r = get(&c, &format!("/v1/sessions/{q}")).await;
            assert_eq!(r.status, 200, "{}", r.body);
            r.body["history_changed_seq"].clone()
        }
    };
    assert_eq!(hc(&c, "ses_a").await, json!(0), "nothing rewritten yet");
    // An undo, then the owner's history moves past it: it's that undo.
    let undo = w
        .sessions()
        .append(
            "ses_a",
            &Record::Revert {
                from_seq: first,
                after: "t".into(),
            },
        )
        .unwrap();
    mirror.history_changed(undo);
    assert_eq!(hc(&c, "ses_a").await, json!(undo));
    assert_eq!(
        hc(&c, "ses_a?limit=0").await,
        json!(undo),
        "with a limit too"
    );
    let next = w.append("ses_a", telchar_ai::Message::user("three"));
    mirror.history_changed(next);
    assert_eq!(hc(&c, "ses_a").await, json!(undo), "appending keeps it");
    // A redo the owner's history doesn't cover yet isn't in the snapshot.
    let redo = w
        .sessions()
        .append("ses_a", &Record::Redo { revert_seq: undo })
        .unwrap();
    assert_eq!(
        hc(&c, "ses_a").await,
        json!(undo),
        "bounded by the snapshot"
    );
    mirror.history_changed(redo);
    assert_eq!(hc(&c, "ses_a").await, json!(redo));
    // A closed session: from the store, compactions included.
    assert_eq!(hc(&c, "ses_b").await, json!(0));
    let kept = w.append("ses_b", telchar_ai::Message::user("b"));
    let cp = w
        .sessions()
        .append(
            "ses_b",
            &Record::Checkpoint {
                summary: "s".into(),
                keep_from: kept,
            },
        )
        .unwrap();
    w.append("ses_b", telchar_ai::Message::user("after"));
    let snap = get(&c, "/v1/sessions/ses_b").await.body;
    assert_eq!(snap["epoch"], json!("closed"));
    assert_eq!(snap["history_changed_seq"], json!(cp));
    w.stop().await;
}

/// G4: the new answers have what the schema requires.
#[tokio::test(flavor = "multi_thread")]
async fn the_answers_match_the_published_schema() {
    let schema: Value =
        serde_json::from_str(include_str!("../../../../docs/remote-protocol.schema.json")).unwrap();
    let defs = &schema["$defs"];
    let has = |def: &str, v: &Value| {
        for k in defs[def]["required"].as_array().unwrap() {
            assert!(v.get(k.as_str().unwrap()).is_some(), "{def}: {k} in {v}");
        }
    };
    let w = W::start(instant()).await;
    w.stored("ses_a");
    let tap = w.tap("ses_a").await;
    let (owner, _turns) = Owner::new(&[&tap]);
    w.hub.set_controller(owner);
    let jobs = crate::tool::shell::Jobs::default();
    jobs.spawn_task("job_1", "t", std::future::pending(), async {
        String::new()
    });
    w.hub.set_jobs("ses_a", jobs.clone());
    let (_p, c) = w.phone(&["ses_a"]).await;
    has(
        "undoResponse",
        &post(&c, "/v1/sessions/ses_a/undo", Value::Null).await.body,
    );
    has(
        "diffResponse",
        &get(&c, "/v1/sessions/ses_a/diff").await.body,
    );
    for j in get(&c, "/v1/sessions/ses_a/jobs")
        .await
        .body
        .as_array()
        .unwrap()
    {
        has_item(defs, "jobs", j);
    }
    has(
        "cancelResponse",
        &post(&c, "/v1/sessions/ses_a/jobs/job_1/cancel", Value::Null)
            .await
            .body,
    );
    has(
        "backgroundResponse",
        &post(&c, "/v1/sessions/ses_a/background", Value::Null)
            .await
            .body,
    );
    has(
        "readResponse",
        &send(&c, "PUT", "/v1/sessions/ses_a/read", &json!({"seq": 0}))
            .await
            .body,
    );
    for i in get(&c, "/v1/sessions").await.body.as_array().unwrap() {
        has("sessionItem", i);
        assert!(i.get("last_seq").is_some() && i.get("read_seq").is_some());
    }
    w.stop().await;
}

fn has_item(defs: &Value, def: &str, v: &Value) {
    for k in defs[def]["items"]["required"].as_array().unwrap() {
        assert!(v.get(k.as_str().unwrap()).is_some(), "{def}: {k} in {v}");
    }
}
