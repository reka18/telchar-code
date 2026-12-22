//! #448: a phone follows a terminal tab. The gateway's side: a `follow`
//! grants the new session to the devices following the tab only, as they
//! were paired, and a session its owner let go saying it was never saved
//! loses its grants. Nothing else takes grants away: an owner gone, a
//! gateway stopped or restarted, or a release that doesn't say.

use super::control::{self, Follower, Request};
use super::tap::{Info, Tap};
use super::watch_tests::{get, instant, next, stream, W};
use serde_json::json;
use std::time::Duration;

/// Device `id` as the tab follows it: with its pairing time now.
fn as_paired(w: &W, id: &str) -> Follower {
    Follower {
        id: id.to_string(),
        paired: w.store().device(id).unwrap().map_or(0, |d| d.paired),
    }
}

async fn ask(w: &W, session: &str, devices: Vec<Follower>) -> control::Frame {
    control::call(
        &w.dir,
        Request::Follow {
            session: session.to_string(),
            devices,
        },
    )
    .await
    .unwrap()
}

/// The tab's followers (`ids`, as paired now) see `session`: the names of
/// the devices it shows on.
async fn follow(w: &W, session: &str, ids: &[String]) -> Vec<String> {
    let devices = ids.iter().map(|i| as_paired(w, i)).collect();
    match ask(w, session, devices).await {
        control::Frame::Shared { devices } => devices,
        f => panic!("{f:?}"),
    }
}

async fn listed(c: &iroh::endpoint::Connection) -> Vec<String> {
    let mut l: Vec<String> = get(c, "/v1/sessions")
        .await
        .body
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["id"].as_str().unwrap().to_string())
        .collect();
    l.sort();
    l
}

/// The sessions device `id` has grants on.
fn grants(w: &W, id: &str) -> Vec<String> {
    w.store()
        .device(id)
        .unwrap()
        .map(|d| d.grants.into_iter().map(|g| g.session).collect())
        .unwrap_or_default()
}

fn info() -> Info {
    Info {
        title: None,
        agent: "build".into(),
        model: "m/x".into(),
        directory: "/p".into(),
        effort: None,
    }
}

/// A session held by the test's owner, not in the gateway's session
/// store, whose owner says whether it's in its own (`stored`).
async fn held(w: &W, id: &str, stored: Option<bool>) -> Tap {
    let t = w.hub.tap_for(id, info(), 0);
    if let Some(s) = stored {
        t.stored(s);
    }
    assert!(w.hub.sync().await);
    t
}

/// A follow reaches only the devices named, as they were paired: at once,
/// as a `session_granted` on their streams, and in their lists. A phone
/// that isn't following gets nothing, and a revoked, unknown or paired
/// again one is passed over. Each new grant is audited as followed.
#[tokio::test(flavor = "multi_thread")]
async fn a_follow_grants_only_the_following_devices() {
    let w = W::start(instant()).await;
    w.stored("ses_a");
    let _a = w.tap("ses_a").await;
    let (p, c) = w.phone(&["ses_a"]).await;
    let (q, c2) = w.phone(&["ses_a"]).await;
    let (r, _c3) = w.phone(&["ses_a"]).await;
    let (again, _c4) = w.phone(&["ses_a"]).await;
    // Followed as first paired, then revoked and paired again.
    let old = as_paired(&w, &again.id());
    assert!(w.store().revoke(&r.id()).unwrap());
    assert!(w.store().revoke(&again.id()).unwrap());
    tokio::time::sleep(Duration::from_millis(5)).await;
    w.store()
        .pair(&again.id(), "Again", "ios", None, None, None)
        .unwrap();
    assert_ne!(as_paired(&w, &again.id()), old);
    let mut ev = stream(&c, "/v1/events", None).await;
    let mut ev2 = stream(&c2, "/v1/events", None).await;
    let new = w.tap("ses_new").await;
    let f = |id: String| Follower { id, paired: 0 };
    let names = match ask(
        &w,
        "ses_new",
        vec![
            as_paired(&w, &p.id()),
            as_paired(&w, &r.id()),
            old,
            f("f".repeat(64)),
        ],
    )
    .await
    {
        control::Frame::Shared { devices } => devices,
        f => panic!("{f:?}"),
    };
    assert_eq!(names, ["Phone"], "only the following, paired one");
    let (id, g) = next(&mut ev).await;
    assert_eq!(id, None);
    assert_eq!(g["type"], "session_granted");
    assert_eq!(g["session"], "ses_new");
    assert_eq!(listed(&c).await, ["ses_a", "ses_new"]);
    assert_eq!(listed(&c2).await, ["ses_a"], "not following: nothing");
    assert_eq!(get(&c2, "/v1/sessions/ses_new").await.status, 404);
    assert!(grants(&w, &r.id()).is_empty(), "revoked: nothing");
    assert!(grants(&w, &again.id()).is_empty(), "paired again: nothing");
    // The other phone's stream gets the next event of a session it has,
    // never the new session's grant.
    new.push(json!({"type": "notice", "message": "unseen"}));
    _a.push(json!({"type": "notice", "message": "a"}));
    let (_, x) = next(&mut ev2).await;
    assert_eq!(x["session"], "ses_a", "{x}");
    // Again: nothing new to say or audit.
    assert_eq!(follow(&w, "ses_new", &[p.id()]).await, ["Phone"]);
    let log = w.store().log(None, 100).unwrap();
    let followed: Vec<_> = log
        .iter()
        .filter(|e| e.action == "grant_followed")
        .map(|e| (e.device.clone(), e.session.clone(), e.detail.clone()))
        .collect();
    assert_eq!(
        followed,
        [(
            Some(p.id()),
            Some("ses_new".to_string()),
            Some("control ses_new".to_string())
        )]
    );
    assert!(
        !log.iter()
            .any(|e| e.action == "grant_added" && e.session.as_deref() == Some("ses_new")),
        "automatic, not the owner's own grant"
    );
    // No `*`, no bad id; no device: nothing shown.
    for bad in ["*", "a/b", ""] {
        match ask(&w, bad, vec![as_paired(&w, &p.id())]).await {
            control::Frame::Error { .. } => {}
            f => panic!("{bad}: {f:?}"),
        }
    }
    let _other = w.tap("ses_other").await;
    assert!(follow(&w, "ses_other", &[]).await.is_empty());
    assert!(!grants(&w, &q.id()).contains(&"ses_other".to_string()));
    w.stop().await;
}

/// A session its owner let go saying it was never saved loses every grant:
/// it leaves the phones' lists and grants, audited. One whose owner says
/// it's saved keeps them, though the gateway's own session store doesn't
/// have it (an owner with another store); so does one whose owner doesn't
/// say. A follow that comes after the unsaved one was let go is refused.
#[tokio::test(flavor = "multi_thread")]
async fn only_the_owner_saying_unsaved_takes_grants_away() {
    let w = W::start(instant()).await;
    w.stored("ses_a");
    let _a = w.tap("ses_a").await;
    let (p, c) = w.phone(&["ses_a"]).await;
    let (q, _c2) = w.phone(&["ses_a"]).await;
    let unsaved = held(&w, "ses_unsaved", Some(false)).await;
    let elsewhere = held(&w, "ses_elsewhere", Some(true)).await;
    let unsaid = held(&w, "ses_unsaid", None).await;
    assert_eq!(follow(&w, "ses_unsaved", &[p.id(), q.id()]).await.len(), 2);
    for s in ["ses_elsewhere", "ses_unsaid"] {
        assert_eq!(follow(&w, s, &[p.id()]).await.len(), 1);
    }
    for t in [&unsaved, &elsewhere, &unsaid] {
        t.release();
    }
    assert!(w.hub.sync().await);
    assert_eq!(
        grants(&w, &p.id()),
        ["ses_a", "ses_elsewhere", "ses_unsaid"]
    );
    assert_eq!(grants(&w, &q.id()), ["ses_a"]);
    assert_eq!(listed(&c).await, ["ses_a"], "neither held nor stored here");
    let mut dropped: Vec<_> = w
        .store()
        .log(None, 100)
        .unwrap()
        .into_iter()
        .filter(|e| e.action == "grant_dropped_unsaved")
        .map(|e| (e.device.unwrap(), e.session.unwrap()))
        .collect();
    dropped.sort();
    let mut want = vec![
        (p.id(), "ses_unsaved".to_string()),
        (q.id(), "ses_unsaved".to_string()),
    ];
    want.sort();
    assert_eq!(dropped, want);
    // A follow arriving after it was let go: refused, nothing granted.
    match ask(&w, "ses_unsaved", vec![as_paired(&w, &p.id())]).await {
        control::Frame::Error { message } => assert!(message.contains("never saved"), "{message}"),
        f => panic!("{f:?}"),
    }
    assert!(!grants(&w, &p.id()).contains(&"ses_unsaved".to_string()));
    // Nor one never held, and not in the session store.
    assert!(matches!(
        ask(&w, "ses_nowhere", vec![as_paired(&w, &p.id())]).await,
        control::Frame::Error { .. }
    ));
    // A saved one not held any more is still granted (a picked session
    // whose owner went meanwhile).
    w.stored("ses_old");
    assert_eq!(follow(&w, "ses_old", &[p.id()]).await, ["Phone"]);
    w.stop().await;
}

/// A gateway stopped and started again (as a replacement is) while an
/// owner holds an unsaved, followed session takes nothing away: the
/// owner's link drops, but it never let the session go.
#[tokio::test(flavor = "multi_thread")]
async fn a_gateway_restart_takes_no_grants_away() {
    let mut w = W::start(instant()).await;
    let (p, _c) = w.phone(&["ses_a"]).await;
    let t = held(&w, "ses_fresh", Some(false)).await;
    follow(&w, "ses_fresh", &[p.id()]).await;
    w.restart().await;
    assert!(w.hub.sync().await, "the owner is back");
    assert_eq!(grants(&w, &p.id()), ["ses_a", "ses_fresh"]);
    let c = w.connect(&p).await;
    assert_eq!(listed(&c).await, ["ses_fresh"], "held again, listed");
    drop(t);
    w.stop().await;
}
