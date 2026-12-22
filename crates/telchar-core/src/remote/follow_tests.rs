//! #448: a phone follows a terminal tab. The gateway's side: a `follow`
//! grants the new session to the devices following the tab only, and a
//! session that was never saved loses its grants once no process holds it.

use super::control::{self, Request};
use super::tap::Info;
use super::watch_tests::{get, instant, next, stream, W};
use serde_json::json;

/// The tab's followers (`devices`) now see `session`: the names of the
/// devices it shows on.
async fn follow(w: &W, session: &str, devices: &[String]) -> Vec<String> {
    match control::call(
        &w.dir,
        Request::Follow {
            session: session.to_string(),
            devices: devices.to_vec(),
        },
    )
    .await
    .unwrap()
    {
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

/// A follow reaches only the devices named: at once, as a
/// `session_granted` on their streams, and in their lists. A phone that
/// isn't following gets nothing, and a revoked or unknown id is passed
/// over. Each new grant is audited as followed.
#[tokio::test(flavor = "multi_thread")]
async fn a_follow_grants_only_the_following_devices() {
    let w = W::start(instant()).await;
    w.stored("ses_a");
    let _a = w.tap("ses_a").await;
    let (p, c) = w.phone(&["ses_a"]).await;
    let (q, c2) = w.phone(&["ses_a"]).await;
    let (r, _c3) = w.phone(&["ses_a"]).await;
    assert!(w.store().revoke(&r.id()).unwrap());
    let mut ev = stream(&c, "/v1/events", None).await;
    let mut ev2 = stream(&c2, "/v1/events", None).await;
    let new = w.tap("ses_new").await;
    let names = follow(&w, "ses_new", &[p.id(), r.id(), "f".repeat(64)]).await;
    assert_eq!(names, ["Phone"], "only the following, paired one");
    let (id, g) = next(&mut ev).await;
    assert_eq!(id, None);
    assert_eq!(g["type"], "session_granted");
    assert_eq!(g["session"], "ses_new");
    assert_eq!(listed(&c).await, ["ses_a", "ses_new"]);
    assert_eq!(listed(&c2).await, ["ses_a"], "not following: nothing");
    assert_eq!(get(&c2, "/v1/sessions/ses_new").await.status, 404);
    assert!(grants(&w, &r.id()).is_empty(), "revoked: nothing");
    // The other phone's stream gets the next event of a session it has,
    // never the new session's grant.
    new.push(json!({"type": "notice", "message": "unseen"}));
    _a.push(json!({"type": "notice", "message": "a"}));
    let (_, x) = next(&mut ev2).await;
    assert_eq!(x["session"], "ses_a", "{x}");
    // Again: nothing new to say or audit.
    assert_eq!(follow(&w, "ses_new", &[p.id()]).await, ["Phone"]);
    let followed: Vec<_> = w
        .store()
        .log(None, 100)
        .unwrap()
        .into_iter()
        .filter(|e| e.action == "grant_added")
        .map(|e| (e.device, e.session, e.detail))
        .collect();
    assert_eq!(
        followed,
        [(
            Some(p.id()),
            Some("ses_new".to_string()),
            Some("control ses_new followed".to_string())
        )]
    );
    // No `*`, no bad id; no device: nothing shown.
    for bad in ["*", "a/b", ""] {
        match control::call(
            &w.dir,
            Request::Follow {
                session: bad.into(),
                devices: vec![p.id()],
            },
        )
        .await
        .unwrap()
        {
            control::Frame::Error { .. } => {}
            f => panic!("{bad}: {f:?}"),
        }
    }
    assert!(follow(&w, "ses_other", &[]).await.is_empty());
    assert!(!grants(&w, &q.id()).contains(&"ses_other".to_string()));
    w.stop().await;
}

/// A session granted before anything was saved in it loses every grant
/// once its process lets it go (a following tab's `/new`, then another
/// switch): it leaves the phones' lists and grants, and the removal is
/// audited. A saved one stays, as history, and so does one let go while
/// the session store can't tell.
#[tokio::test(flavor = "multi_thread")]
async fn an_unsaved_session_let_go_loses_its_grants() {
    let w = W::start(instant()).await;
    w.stored("ses_a");
    w.stored("ses_saved");
    let _a = w.tap("ses_a").await;
    let (p, c) = w.phone(&["ses_a"]).await;
    let (q, _c2) = w.phone(&["ses_a"]).await;
    let unsaved = w.tap("ses_unsaved").await;
    let saved = w.tap("ses_saved").await;
    assert_eq!(follow(&w, "ses_unsaved", &[p.id(), q.id()]).await.len(), 2);
    assert_eq!(follow(&w, "ses_saved", &[p.id()]).await.len(), 1);
    assert_eq!(listed(&c).await, ["ses_a", "ses_saved", "ses_unsaved"]);
    unsaved.release();
    saved.release();
    assert!(w.hub.sync().await);
    assert_eq!(listed(&c).await, ["ses_a", "ses_saved"]);
    assert_eq!(grants(&w, &p.id()), ["ses_a", "ses_saved"]);
    assert_eq!(grants(&w, &q.id()), ["ses_a"]);
    let removed: Vec<_> = w
        .store()
        .log(None, 100)
        .unwrap()
        .into_iter()
        .filter(|e| e.action == "grant_removed")
        .map(|e| (e.device.unwrap(), e.session.unwrap(), e.detail.unwrap()))
        .collect();
    let mut want = vec![
        (
            p.id(),
            "ses_unsaved".to_string(),
            "control ses_unsaved unsaved".to_string(),
        ),
        (
            q.id(),
            "ses_unsaved".to_string(),
            "control ses_unsaved unsaved".to_string(),
        ),
    ];
    want.sort();
    let mut removed = removed;
    removed.sort();
    assert_eq!(removed, want);
    w.stop().await;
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

/// With no session store to read, nothing is taken away: the gateway
/// can't tell a saved session from an unsaved one.
#[tokio::test(flavor = "multi_thread")]
async fn grants_stay_when_the_session_store_cant_tell() {
    let w = W::start(instant()).await;
    assert!(!w.sessions_db().exists(), "no session store");
    let (p, _c) = w.phone(&["ses_a"]).await;
    let t = w.hub.tap_for("ses_x", info(), 0);
    assert!(w.hub.sync().await);
    follow(&w, "ses_x", &[p.id()]).await;
    t.release();
    assert!(w.hub.sync().await);
    assert_eq!(grants(&w, &p.id()), ["ses_a", "ses_x"]);
    w.stop().await;
}
