//! The phone's background-session routes (D92, stage 4), with a fake host
//! and a fake owner standing in for the session's UI.

use super::super::http::Request;
use super::super::owners::Owners;
use super::super::routes::{route, Ctx, Reply};
use super::super::store::{Control, Grant};
use super::super::uploads::{self, Uploads};
use super::*;
use std::sync::Mutex;

/// What the fake host does with each request.
type Answer = Box<dyn Fn(&Req) -> Result<Value, Refused> + Send + Sync>;

struct FakeHost {
    asked: Mutex<Vec<Req>>,
    answer: Answer,
    /// Brings a started session up (holds it, as its UI would).
    up: Box<dyn Fn(&str) + Send + Sync>,
}

impl Hosting for FakeHost {
    fn call(&self, req: Req) -> Result<Value, Refused> {
        self.asked.lock().unwrap().push(req.clone());
        let r = (self.answer)(&req);
        if let (Ok(v), Req::Start { .. } | Req::Open { .. }) = (&r, &req) {
            if let Some(id) = v["session"].as_str() {
                (self.up)(id);
            }
        }
        r
    }
}

struct W {
    _tmp: tempfile::TempDir,
    ctx: Arc<Ctx>,
    host: Arc<FakeHost>,
    audited: Arc<Mutex<Vec<String>>>,
    grants: Arc<Mutex<Vec<Grant>>>,
    /// What the fake owner was asked to do.
    sent: Arc<Mutex<Vec<Value>>>,
}

fn grant(session: &str) -> Grant {
    Grant {
        session: session.into(),
        scope: Control,
        granted: 0,
    }
}

/// A world whose host answers with `answer`; `comes_up`: a started
/// session is held at once (else never, for the timeout); `hosting`: the
/// gateway has a host at all.
fn world(answer: Answer, comes_up: bool, hosting: bool) -> W {
    let tmp = tempfile::tempdir().unwrap();
    let owners = Arc::new(Owners::default());
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let owner = owners.connect("background", tx);
    let sent = Arc::new(Mutex::new(Vec::new()));
    {
        let (o, sent) = (owners.clone(), sent.clone());
        tokio::spawn(async move {
            while let Some(line) = rx.recv().await {
                let v: Value = serde_json::from_str(&line).unwrap();
                if v["op"] != "control" {
                    continue;
                }
                sent.lock().unwrap().push(v["command"].clone());
                o.handle(
                    owner,
                    &json!({"op": "controlled", "req": v["req"], "status": 202, "body": {}}),
                );
            }
        });
    }
    let o = owners.clone();
    let host = Arc::new(FakeHost {
        asked: Mutex::new(Vec::new()),
        answer,
        up: Box::new(move |id: &str| {
            if comes_up {
                o.handle(
                    owner,
                    &json!({"op": "hold", "session": id,
                            "info": {"title": null, "directory": "/home/me/code/app",
                                     "agent": "build", "model": "prov/m1"}}),
                );
            }
        }),
    });
    let grants = Arc::new(Mutex::new(vec![grant("ses_mine1")]));
    let audited: Arc<Mutex<Vec<String>>> = Arc::default();
    let ctx = Arc::new(Ctx {
        snapshots: tmp.path().join("snapshot"),
        mark_read: Arc::new(|_, s| Some(s)),
        read_marks: Arc::new(Default::default),
        hosting: hosting.then(|| host.clone() as Arc<dyn Hosting>),
        grant: {
            let g = grants.clone();
            Arc::new(move |s: &str| {
                g.lock().unwrap().push(grant(s));
                true
            })
        },
        start_wait: Duration::from_millis(400),
        buckets: crate::session_bucket::Buckets::new(tmp.path().join("sessions")),
        stall: crate::remote::session_files::STALL,
        uploads: Arc::new(
            Uploads::open(&tmp.path().join(uploads::DIR), Default::default()).unwrap(),
        ),
        shares: Arc::new(
            crate::remote::shares::Shares::open(
                &tmp.path().join(crate::remote::shares::DIR),
                Default::default(),
            )
            .unwrap(),
        ),
        places: Default::default(),
        node_id: "n".into(),
        machine: "m".into(),
        version: "v".into(),
        here: Arc::new(|| (None, vec![])),
        grants: grants.lock().unwrap().clone(),
        owners,
        sessions_db: None,
        device: "dev_1".into(),
        device_name: "My Phone".into(),
        recheck: {
            let g = grants.clone();
            Arc::new(move || Some(g.lock().unwrap().clone()))
        },
        audit: {
            let a = audited.clone();
            Arc::new(move |action: &str, s: Option<&str>, d: Option<&str>| {
                a.lock().unwrap().push(format!(
                    "{action} {} {}",
                    s.unwrap_or("-"),
                    d.unwrap_or("-")
                ));
            })
        },
        deadline: Duration::from_secs(2),
        grace: Duration::from_secs(1),
    });
    W {
        _tmp: tmp,
        ctx,
        host,
        audited,
        grants,
        sent,
    }
}

fn status_ok() -> Value {
    json!({"ok": true, "folders": ["~/code/app"], "limit": 5, "running": 1,
           "model": "prov/m1", "agent": null, "sessions": ["ses_x"]})
}

/// A host that's set up: status, a start of `ses_new1`, folders, opens and
/// stops all fine.
fn fine() -> Answer {
    Box::new(|req| match req {
        Req::Status => Ok(status_ok()),
        Req::Start { .. } => {
            Ok(json!({"ok": true, "session": "ses_new1", "directory": "/home/me/code/app"}))
        }
        Req::Folders { path } => Ok(json!({"ok": true, "path": path, "folders": ["docs", "src"]})),
        Req::Open { session, .. } => Ok(json!({"ok": true, "session": session})),
        Req::Stop { session } => Ok(json!({"ok": true, "session": session})),
    })
}

fn refusing(code: &'static str) -> Answer {
    Box::new(move |_| Err(Refused::new(code, format!("refused: {code}"))))
}

fn req(method: &str, path: &str, query: &str, body: &str) -> Request {
    Request {
        method: method.into(),
        path: path.into(),
        query: query.into(),
        headers: vec![],
        body: body.as_bytes().to_vec(),
    }
}

async fn call(w: &W, r: Request) -> (u16, Value) {
    match route(w.ctx.clone(), &r).await {
        Reply::Json(r) => (r.status, r.body),
        _ => panic!("not JSON"),
    }
}

fn has_feature(v: &Value) -> bool {
    v["features"]
        .as_array()
        .unwrap()
        .contains(&json!("sessions_host"))
}

#[tokio::test]
async fn the_machine_offers_hosting_only_when_the_host_is_set_up() {
    let w = world(fine(), true, true);
    let (s, v) = call(&w, req("GET", "/v1/machine", "", "")).await;
    assert_eq!(s, 200);
    assert!(has_feature(&v), "{v}");
    assert_eq!(
        v["hosting"],
        json!({"folders": ["~/code/app"], "limit": 5, "running": 1,
               "model": "prov/m1", "agent": null})
    );
    // The host's list of session ids isn't the phone's business.
    assert!(v["hosting"].get("sessions").is_none());
    for w in [
        world(refusing("hosting_off"), true, true),
        world(fine(), true, false),
    ] {
        let (_, v) = call(&w, req("GET", "/v1/machine", "", "")).await;
        assert!(!has_feature(&v), "{v}");
        assert!(v.get("hosting").is_none());
    }
}

#[tokio::test]
async fn a_start_is_granted_to_the_phone_held_and_audited() {
    let w = world(fine(), true, true);
    let (s, v) = call(
        &w,
        req("POST", "/v1/sessions", "", r#"{"directory": "~/code/app"}"#),
    )
    .await;
    assert_eq!(s, 201, "{v}");
    assert_eq!(v["id"], "ses_new1");
    assert_eq!(v["owner"], "background");
    assert_eq!(v["scope"], "control");
    assert_eq!(v["read_seq"], Value::Null);
    assert_eq!(
        *w.host.asked.lock().unwrap(),
        vec![Req::Start {
            directory: "~/code/app".into(),
            by: "My Phone".into()
        }]
    );
    assert!(w
        .grants
        .lock()
        .unwrap()
        .iter()
        .any(|g| g.session == "ses_new1"));
    assert_eq!(
        *w.audited.lock().unwrap(),
        vec!["session_started ses_new1 /home/me/code/app".to_string()]
    );
    // No first message: nothing went to the session.
    assert!(w.sent.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_first_message_runs_once_the_session_is_up() {
    let w = world(fine(), true, true);
    let (s, v) = call(
        &w,
        req(
            "POST",
            "/v1/sessions",
            "",
            r#"{"directory": "~/code/app", "text": "fix the tests"}"#,
        ),
    )
    .await;
    assert_eq!(s, 201, "{v}");
    assert!(v.get("first_message_error").is_none(), "{v}");
    let sent = w.sent.lock().unwrap().clone();
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert!(sent[0].to_string().contains("fix the tests"), "{sent:?}");
}

#[tokio::test]
async fn a_session_that_doesnt_come_up_in_time_is_start_timeout_but_stays_granted() {
    let w = world(fine(), false, true);
    let (s, v) = call(
        &w,
        req("POST", "/v1/sessions", "", r#"{"directory": "~/code/app"}"#),
    )
    .await;
    assert_eq!(s, 504);
    assert_eq!(v["error"]["code"], "start_timeout");
    // It did start: the phone has it, and it shows when it comes up.
    assert!(w
        .grants
        .lock()
        .unwrap()
        .iter()
        .any(|g| g.session == "ses_new1"));
}

#[tokio::test]
async fn refusals_pass_on_the_hosts_code_and_status_and_are_audited() {
    for (code, status) in [
        ("hosting_off", 409),
        ("folder_not_allowed", 403),
        ("folder_gone", 410),
        ("limit_reached", 429),
    ] {
        let w = world(refusing(code), true, true);
        let (s, v) = call(
            &w,
            req("POST", "/v1/sessions", "", r#"{"directory": "~/x"}"#),
        )
        .await;
        assert_eq!((s, v["error"]["code"].as_str()), (status, Some(code)));
        assert_eq!(
            *w.audited.lock().unwrap(),
            vec![format!("session_refused - {code}")]
        );
        // Nothing was granted.
        assert_eq!(w.grants.lock().unwrap().len(), 1);
    }
    // No host at all.
    let w = world(fine(), true, false);
    let (s, v) = call(
        &w,
        req("POST", "/v1/sessions", "", r#"{"directory": "~/code/app"}"#),
    )
    .await;
    assert_eq!((s, v["error"]["code"].as_str()), (409, Some("hosting_off")));
}

#[tokio::test]
async fn bad_start_bodies_are_refused_before_the_host_is_asked() {
    let w = world(fine(), true, true);
    for body in [
        "",
        "[]",
        "{}",
        r#"{"directory": ""}"#,
        r#"{"directory": "   "}"#,
        r#"{"directory": 5}"#,
        r#"{"directory": "~/a\u0000b"}"#,
        r#"{"directory": "~/code/app", "text": 7}"#,
    ] {
        let (s, v) = call(&w, req("POST", "/v1/sessions", "", body)).await;
        assert_eq!(s, 400, "{body}: {v}");
        assert_eq!(v["error"]["code"], "bad_request");
    }
    let long = format!(r#"{{"directory": "~/{}"}}"#, "a".repeat(5000));
    assert_eq!(
        call(&w, req("POST", "/v1/sessions", "", &long)).await.0,
        400
    );
    assert!(w.host.asked.lock().unwrap().is_empty());
}

#[tokio::test]
async fn folders_are_browsed_through_the_host_with_the_path_decoded() {
    let w = world(fine(), true, true);
    let (s, v) = call(
        &w,
        req(
            "GET",
            "/v1/hosting/folders",
            "path=%7E%2Fcode%2Fmy%20app",
            "",
        ),
    )
    .await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(
        v,
        json!({"path": "~/code/my app", "folders": ["docs", "src"]})
    );
    for q in ["", "path=", "path=%ZZ", "path=%FF%FE"] {
        let (s, _) = call(&w, req("GET", "/v1/hosting/folders", q, "")).await;
        assert_eq!(s, 400, "{q}");
    }
    let w = world(refusing("folder_not_allowed"), true, true);
    let (s, v) = call(&w, req("GET", "/v1/hosting/folders", "path=~/etc", "")).await;
    assert_eq!(
        (s, v["error"]["code"].as_str()),
        (403, Some("folder_not_allowed"))
    );
}

#[tokio::test]
async fn a_truncated_listing_says_so() {
    let w = world(
        Box::new(|_| Ok(json!({"ok": true, "path": "~/a", "folders": ["x"], "truncated": true}))),
        true,
        true,
    );
    let (_, v) = call(&w, req("GET", "/v1/hosting/folders", "path=~/a", "")).await;
    assert_eq!(v["truncated"], true);
}

#[tokio::test]
async fn reopening_needs_a_grant_and_a_held_session_is_left_alone() {
    let w = world(fine(), true, true);
    // Not this device's: 404, and the host isn't asked.
    let (s, _) = call(&w, req("POST", "/v1/sessions/ses_other1/open", "", "")).await;
    assert_eq!(s, 404);
    assert!(w.host.asked.lock().unwrap().is_empty());
    let (s, v) = call(&w, req("POST", "/v1/sessions/ses_mine1/open", "", "")).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["id"], "ses_mine1");
    assert_eq!(
        *w.host.asked.lock().unwrap(),
        vec![Req::Open {
            session: "ses_mine1".into(),
            by: "My Phone".into()
        }]
    );
    assert_eq!(
        *w.audited.lock().unwrap(),
        vec!["session_reopened ses_mine1 -".to_string()]
    );
    // Held now: opening again changes nothing and asks nobody.
    let (s, _) = call(&w, req("POST", "/v1/sessions/ses_mine1/open", "", "")).await;
    assert_eq!(s, 200);
    assert_eq!(w.host.asked.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn a_refused_reopen_is_audited_with_its_code() {
    let w = world(refusing("limit_reached"), true, true);
    let (s, v) = call(&w, req("POST", "/v1/sessions/ses_mine1/open", "", "")).await;
    assert_eq!(
        (s, v["error"]["code"].as_str()),
        (429, Some("limit_reached"))
    );
    assert_eq!(
        *w.audited.lock().unwrap(),
        vec!["session_refused ses_mine1 limit_reached".to_string()]
    );
}

#[tokio::test]
async fn stopping_needs_a_grant_and_only_stops_background_sessions() {
    let w = world(fine(), true, true);
    assert_eq!(
        call(&w, req("POST", "/v1/sessions/ses_other1/stop", "", ""))
            .await
            .0,
        404
    );
    let (s, v) = call(&w, req("POST", "/v1/sessions/ses_mine1/stop", "", "")).await;
    assert_eq!((s, v), (200, json!({"id": "ses_mine1", "stopped": true})));
    assert_eq!(
        *w.audited.lock().unwrap(),
        vec!["session_stopped ses_mine1 -".to_string()]
    );
    let w = world(refusing("not_background"), true, true);
    let (s, v) = call(&w, req("POST", "/v1/sessions/ses_mine1/stop", "", "")).await;
    assert_eq!(
        (s, v["error"]["code"].as_str()),
        (409, Some("not_background"))
    );
    // GET isn't a stop.
    let w = world(fine(), true, true);
    assert_eq!(
        call(&w, req("GET", "/v1/sessions/ses_mine1/stop", "", ""))
            .await
            .0,
        404
    );
    assert!(w.host.asked.lock().unwrap().is_empty());
}

#[test]
fn percent_decoding() {
    assert_eq!(decode("%7E%2Fa%20b").as_deref(), Some("~/a b"));
    assert_eq!(decode("a+b").as_deref(), Some("a b"));
    assert_eq!(decode("%C3%A9").as_deref(), Some("é"));
    assert_eq!(decode("plain").as_deref(), Some("plain"));
    for bad in ["%", "%2", "%ZZ", "%FF", "%C3"] {
        assert_eq!(decode(bad), None, "{bad}");
    }
}
