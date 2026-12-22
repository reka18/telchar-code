//! The gateway end to end, in process: loopback iroh with relays off, fake
//! device keys ([`super::phone`]), and the control socket as the dialog.
//! Waits are on frames and responses, never on sleeps.

use super::control::{self, Answer, Frame, GrantAnswer, PairRequest, Request};
use super::gateway::{self, Options, Ready};
use super::http::Response;
use super::phone::{self, Phone};
use super::settings::Relay;
use super::store::{Control, Store};
use super::{close, PAIR_ALPN, REMOTE_ALPN};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::time::Duration;

const WAIT: Duration = Duration::from_secs(20);

struct Gw {
    _tmp: tempfile::TempDir,
    dir: PathBuf,
    db: PathBuf,
    ready: Ready,
    task: tokio::task::JoinHandle<std::io::Result<()>>,
}

impl Gw {
    async fn start(tweak: impl FnOnce(&mut Options)) -> Gw {
        // Under /tmp: short enough for the socket path.
        let tmp = tempfile::tempdir_in("/tmp").unwrap();
        let base = tmp.path().canonicalize().unwrap();
        let mut o = Options::new(base.join("run"), Relay::None);
        o.key = base.join("data/remote-key");
        o.db = base.join("data/remote.db");
        o.config_dir = None;
        o.loopback = true;
        o.online_wait = Duration::ZERO;
        o.idle = Duration::from_secs(3600);
        o.code_ttl = Duration::from_secs(180);
        o.confirm_timeout = Duration::from_secs(30);
        o.machine = "test-mac".into();
        // Each test logs in its own folder, and keeps no ports.
        o.log = Some(base.join("gateway.log"));
        o.ports = None;
        // Every test phone is on 127.0.0.1: no backoff or rate limit unless
        // a test asks for them.
        o.guard.failures = u32::MAX;
        o.guard.per_minute = usize::MAX;
        tweak(&mut o);
        let (dir, db) = (o.dir.clone(), o.db.clone());
        let (tx, rx) = tokio::sync::oneshot::channel();
        let task = tokio::spawn(gateway::serve(o, Some(tx)));
        let ready = tokio::time::timeout(WAIT, rx).await.unwrap().unwrap();
        Gw {
            _tmp: tmp,
            dir,
            db,
            ready,
            task,
        }
    }

    fn id(&self) -> &str {
        &self.ready.node_id
    }

    async fn dial(&self, phone: &Phone, alpn: &[u8]) -> iroh::endpoint::Connection {
        tokio::time::timeout(WAIT, phone.connect(self.id(), &self.ready.addrs, alpn))
            .await
            .unwrap()
            .unwrap()
    }

    /// Open a pairing dialog and read its first code.
    async fn dialog(&self, session: Option<&str>) -> (control::Conn, String) {
        let mut c = control::connect(
            &self.dir,
            Request::Pair(PairRequest {
                session: session.map(String::from),
                title: Some("fix the login page".into()),
            }),
        )
        .await
        .unwrap();
        let code = match next(&mut c).await {
            Frame::Code { code, link, .. } => {
                let l = super::link::Link::parse(&link).unwrap();
                assert_eq!(l.code, code);
                assert_eq!(l.node_id, self.id());
                assert_eq!(l.session.as_deref(), session);
                assert_eq!(l.machine, "test-mac");
                // D79, D80: the new scheme, and a capped address list.
                assert!(link.starts_with("telchar://pair?"), "{link}");
                assert!(l.addrs.len() <= super::addrs::LINK_ADDRS, "{link}");
                code
            }
            f => panic!("{f:?}"),
        };
        (c, code)
    }

    fn store(&self) -> Store {
        Store::open(&self.db).unwrap()
    }

    async fn stop(self) {
        let _ = self.ready.stop.send(true);
        tokio::time::timeout(WAIT, self.task)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
    }
}

async fn next(c: &mut control::Conn) -> Frame {
    tokio::time::timeout(WAIT, c.next())
        .await
        .expect("a frame in time")
        .unwrap()
        .expect("the dialog is still open")
}

fn body(code: &str) -> Value {
    json!({"code": code, "device": {"name": "Team's iPhone", "platform": "ios"}})
}

fn allow(id: u64, session: &str) -> Answer {
    Answer {
        id,
        allow: true,
        grant: Some(GrantAnswer::new(session)),
    }
}

/// Claim `code` from `phone` while the dialog answers its confirm with
/// `answer` (given the confirm's id); the claim's response.
async fn claim_answered(
    gw: &Gw,
    phone: &Phone,
    dialog: &mut control::Conn,
    code: &str,
    answer: impl FnOnce(u64) -> Option<Answer>,
) -> (Response, Frame) {
    let conn = gw.dial(phone, PAIR_ALPN).await;
    let b = body(code);
    let claim = tokio::spawn(async move { phone::claim(&conn, &b).await.unwrap() });
    let confirm = next(dialog).await;
    let Frame::Confirm { id, .. } = confirm.clone() else {
        panic!("{confirm:?}");
    };
    if let Some(a) = answer(id) {
        dialog.send(&a).await.unwrap();
    }
    (
        tokio::time::timeout(WAIT, claim).await.unwrap().unwrap(),
        confirm,
    )
}

#[tokio::test(flavor = "multi_thread")]
async fn the_right_code_and_yes_pair_the_device_with_a_grant() {
    let gw = Gw::start(|_| {}).await;
    let (mut d, code) = gw.dialog(Some("ses_1")).await;
    let p = Phone::new().await.unwrap();
    let (r, confirm) = claim_answered(&gw, &p, &mut d, &code, |id| Some(allow(id, "ses_1"))).await;
    assert_eq!(r.status, 200, "{:?}", r.body);
    assert_eq!(r.body["machine"]["id"], gw.id());
    assert_eq!(r.body["machine"]["name"], "test-mac");
    // D80: the machine's full list of direct addresses, always an array
    // (bound to loopback alone here, so nothing dialable is in it).
    assert_eq!(r.body["machine"]["addrs"], json!([]), "{}", r.body);
    assert_eq!(r.body["device"]["id"], p.id());
    assert_eq!(
        r.body["grants"],
        json!([{"session": "ses_1", "scope": "control"}])
    );
    let Frame::Confirm { device, check, .. } = confirm else {
        unreachable!()
    };
    assert_eq!(device.id, p.id(), "the id is the connection's key");
    assert_eq!(device.name, "Team's iPhone");
    assert!(!device.paired);
    assert_eq!(check, super::link::check_code(&code, gw.id(), &p.id()));
    assert!(matches!(next(&mut d).await, Frame::Paired { .. }));
    let dev = gw.store().device(&p.id()).unwrap().unwrap();
    assert_eq!(dev.grants[0].scope, Control);
    // The same code again is spent: 410, even with a new code live.
    let (_d2, _) = gw.dialog(Some("ses_1")).await;
    let c = gw.dial(&p, PAIR_ALPN).await;
    let r = phone::claim(&c, &body(&code)).await.unwrap();
    assert_eq!(r.status, 410);
    assert_eq!(r.body["error"]["code"], "code_expired");
    gw.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_wrong_code_gets_410_and_leaves_the_live_one() {
    let gw = Gw::start(|_| {}).await;
    let (mut d, code) = gw.dialog(Some("ses_1")).await;
    let p = Phone::new().await.unwrap();
    let c = gw.dial(&p, PAIR_ALPN).await;
    let r = phone::claim(&c, &body("AAAAAAAAAAAAAAAAAAAAAA"))
        .await
        .unwrap();
    assert_eq!(r.status, 410);
    // The live code still works.
    let (r, _) = claim_answered(&gw, &p, &mut d, &code, |id| Some(allow(id, "ses_1"))).await;
    assert_eq!(r.status, 200);
    gw.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn six_bad_claims_lock_that_key_out_without_burning_the_code() {
    let gw = Gw::start(|_| {}).await;
    let (mut d, code) = gw.dialog(Some("ses_1")).await;
    let bad = Phone::new().await.unwrap();
    let c = gw.dial(&bad, PAIR_ALPN).await;
    let mut statuses = vec![];
    for _ in 0..6 {
        statuses.push(
            phone::claim(&c, &body("wrongwrongwrongwrong00"))
                .await
                .unwrap()
                .status,
        );
    }
    assert_eq!(statuses, [410, 410, 410, 410, 410, 429]);
    // Locked: even the right code is refused, and isn't burned.
    let r = phone::claim(&c, &body(&code)).await.unwrap();
    assert_eq!(r.status, 429);
    assert_eq!(r.body["error"]["code"], "rate_limited");
    // Another key, with the live code, gets the confirmation.
    let good = Phone::new().await.unwrap();
    let (r, _) = claim_answered(&gw, &good, &mut d, &code, |id| Some(allow(id, "ses_1"))).await;
    assert_eq!(r.status, 200);
    let log = gw.store().log(None, 50).unwrap();
    assert!(log.iter().any(|a| a.action == "claim_locked"));
    gw.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refusal_is_403_and_brings_a_new_code() {
    let gw = Gw::start(|_| {}).await;
    let (mut d, code) = gw.dialog(Some("ses_1")).await;
    let p = Phone::new().await.unwrap();
    let (r, _) = claim_answered(&gw, &p, &mut d, &code, |id| {
        Some(Answer {
            id,
            allow: false,
            grant: None,
        })
    })
    .await;
    assert_eq!(r.status, 403);
    assert_eq!(r.body["error"]["code"], "pairing_refused");
    assert!(matches!(next(&mut d).await, Frame::Refused { .. }));
    let Frame::Code { code: fresh, .. } = next(&mut d).await else {
        panic!()
    };
    assert_ne!(fresh, code);
    assert!(!gw.store().is_paired(&p.id()).unwrap());
    // The refused code stays spent.
    let c = gw.dial(&p, PAIR_ALPN).await;
    assert_eq!(phone::claim(&c, &body(&code)).await.unwrap().status, 410);
    gw.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn no_answer_in_time_refuses() {
    let gw = Gw::start(|o| o.confirm_timeout = Duration::from_millis(300)).await;
    let (mut d, code) = gw.dialog(Some("ses_1")).await;
    let p = Phone::new().await.unwrap();
    let (r, _) = claim_answered(&gw, &p, &mut d, &code, |_| None).await;
    assert_eq!(r.status, 403);
    assert!(matches!(next(&mut d).await, Frame::Refused { reason } if reason.contains("time")));
    assert!(matches!(next(&mut d).await, Frame::Code { .. }));
    gw.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_closed_dialog_refuses_its_claim() {
    let gw = Gw::start(|_| {}).await;
    let (mut d, code) = gw.dialog(Some("ses_1")).await;
    let p = Phone::new().await.unwrap();
    let conn = gw.dial(&p, PAIR_ALPN).await;
    let b = body(&code);
    let claim = tokio::spawn(async move { phone::claim(&conn, &b).await.unwrap() });
    assert!(matches!(next(&mut d).await, Frame::Confirm { .. }));
    drop(d);
    let r = tokio::time::timeout(WAIT, claim).await.unwrap().unwrap();
    assert_eq!(r.status, 403);
    gw.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_answer_for_a_grant_not_offered_refuses() {
    let gw = Gw::start(|_| {}).await;
    let (mut d, code) = gw.dialog(Some("ses_1")).await;
    let p = Phone::new().await.unwrap();
    let (r, _) = claim_answered(&gw, &p, &mut d, &code, |id| Some(allow(id, "ses_other"))).await;
    assert_eq!(r.status, 403);
    assert!(!gw.store().is_paired(&p.id()).unwrap());
    // D81: nor every session, nor none (an allow with no grant).
    for answer in [
        |id| Some(allow(id, "*")),
        |id| {
            Some(Answer {
                id,
                allow: true,
                grant: None,
            })
        },
    ] as [fn(u64) -> Option<Answer>; 2]
    {
        let (mut d, code) = gw.dialog(Some("ses_1")).await;
        let (r, _) = claim_answered(&gw, &p, &mut d, &code, answer).await;
        assert_eq!(r.status, 403);
        assert!(!gw.store().is_paired(&p.id()).unwrap());
        assert!(gw.store().grant_rows_all().is_empty());
    }
    // An answer to an id that isn't pending is ignored.
    let (mut d, code) = gw.dialog(Some("ses_1")).await;
    let conn = gw.dial(&p, PAIR_ALPN).await;
    let b = body(&code);
    let claim = tokio::spawn(async move { phone::claim(&conn, &b).await.unwrap() });
    let Frame::Confirm { id, .. } = next(&mut d).await else {
        panic!()
    };
    d.send(&allow(id + 1000, "ses_1")).await.unwrap();
    d.send(&Answer {
        id,
        allow: false,
        grant: None,
    })
    .await
    .unwrap();
    assert_eq!(claim.await.unwrap().status, 403);
    assert!(!gw.store().is_paired(&p.id()).unwrap());
    gw.stop().await;
}

/// D62: an older dialog's `watch` answer (or any answer to the pending
/// confirm that doesn't parse) refuses the claim at once: never paired,
/// never read as control, and no waiting for the answer's time to run out.
/// An answer with no `scope` is control.
#[tokio::test(flavor = "multi_thread")]
async fn a_watch_answer_from_an_older_dialog_refuses_at_once() {
    let gw = Gw::start(|o| o.confirm_timeout = Duration::from_secs(600)).await;
    let p = Phone::new().await.unwrap();
    let lines = |id: u64| {
        [
            json!({"id": id, "allow": true, "grant": {"session": "ses_1", "scope": "watch"}}),
            json!({"id": id, "allow": true, "grant": {"session": "*", "scope": "watch"}}),
            json!({"id": id, "allow": true, "grant": {"session": "ses_1", "scope": "Control"}}),
            json!({"id": id, "allow": true, "grant": {"session": "ses_1", "scope": ""}}),
            json!({"id": id, "allow": true, "grant": {"session": "ses_1", "scope": null}}),
            json!({"id": id, "allow": true, "grant": {"session": "ses_1", "scope": ["control"]}}),
            json!({"id": id, "allow": "yes"}),
        ]
    };
    for i in 0..lines(0).len() {
        let (mut d, code) = gw.dialog(Some("ses_1")).await;
        let conn = gw.dial(&p, PAIR_ALPN).await;
        let b = body(&code);
        let claim = tokio::spawn(async move { phone::claim(&conn, &b).await.unwrap() });
        let Frame::Confirm { id, .. } = next(&mut d).await else {
            panic!()
        };
        d.send(&lines(id)[i]).await.unwrap();
        let r = tokio::time::timeout(WAIT, claim).await.unwrap().unwrap();
        assert_eq!(r.status, 403, "{}", lines(id)[i]);
        assert_eq!(r.body["error"]["code"], "pairing_refused");
        assert!(matches!(next(&mut d).await, Frame::Refused { .. }));
        assert!(!gw.store().is_paired(&p.id()).unwrap(), "{}", lines(id)[i]);
    }
    // No `scope` at all: a grant, which is control.
    let (mut d, code) = gw.dialog(Some("ses_1")).await;
    let conn = gw.dial(&p, PAIR_ALPN).await;
    let b = body(&code);
    let claim = tokio::spawn(async move { phone::claim(&conn, &b).await.unwrap() });
    let Frame::Confirm { id, .. } = next(&mut d).await else {
        panic!()
    };
    d.send(&json!({"id": id, "allow": true, "grant": {"session": "ses_1"}}))
        .await
        .unwrap();
    let r = tokio::time::timeout(WAIT, claim).await.unwrap().unwrap();
    assert_eq!(r.status, 200);
    assert_eq!(
        r.body["grants"],
        json!([{"session": "ses_1", "scope": "control"}])
    );
    gw.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_paired_device_pairing_again_gets_only_the_new_session() {
    let gw = Gw::start(|_| {}).await;
    let p = Phone::new().await.unwrap();
    let (mut d, code) = gw.dialog(Some("ses_1")).await;
    let (r, _) = claim_answered(&gw, &p, &mut d, &code, |id| Some(allow(id, "ses_1"))).await;
    assert_eq!(r.status, 200);
    // `/mobile pair` in another session.
    let (mut d, code) = gw.dialog(Some("ses_2")).await;
    let (r, confirm) = claim_answered(&gw, &p, &mut d, &code, |id| Some(allow(id, "ses_2"))).await;
    assert_eq!(r.status, 200);
    assert_eq!(
        r.body["grants"],
        json!([{"session": "ses_1", "scope": "control"}, {"session": "ses_2", "scope": "control"}])
    );
    let Frame::Confirm { device, .. } = confirm else {
        unreachable!()
    };
    assert!(device.paired, "the prompt says (paired device)");
    let grants = gw.store().device(&p.id()).unwrap().unwrap().grants;
    let g: Vec<&str> = grants.iter().map(|g| g.session.as_str()).collect();
    assert_eq!(g, ["ses_1", "ses_2"]);
    let log = gw.store().log(None, 50).unwrap();
    assert!(log.iter().any(|a| a.action == "grant_added"));
    gw.stop().await;
}

fn p256_spki() -> String {
    use base64::Engine;
    let mut der = vec![
        0x30, 0x59, 0x30, 0x13, 0x06, 0x07, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01, 0x06, 0x08,
        0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07, 0x03, 0x42, 0x00, 0x04,
    ];
    der.extend([7u8; 64]);
    base64::engine::general_purpose::STANDARD.encode(der)
}

/// D81: pairing happens from a session. A dialog without one (or on
/// every session, `*`) is refused before any code is made, and the
/// gateway has no pairing open after it.
#[tokio::test(flavor = "multi_thread")]
async fn a_dialog_needs_a_session() {
    let gw = Gw::start(|_| {}).await;
    for session in [None, Some("*"), Some("a/b"), Some("")] {
        let mut c = control::connect(
            &gw.dir,
            Request::Pair(PairRequest {
                session: session.map(String::from),
                title: None,
            }),
        )
        .await
        .unwrap();
        match next(&mut c).await {
            Frame::Error { message } => {
                if session.is_none() {
                    assert!(message.contains("run /mobile in the session"), "{message}");
                }
            }
            f => panic!("{session:?}: {f:?}"),
        }
        assert!(
            !control::status(&gw.dir).await.unwrap().pairing,
            "{session:?}"
        );
    }
    gw.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn claims_are_checked_and_cleaned() {
    let gw = Gw::start(|_| {}).await;
    let (mut d, code) = gw.dialog(Some("ses_1")).await;
    let p = Phone::new().await.unwrap();
    let c = gw.dial(&p, PAIR_ALPN).await;
    for bad in [
        json!({"code": code}),
        json!({"code": code, "device": {"name": "\u{7}\u{1b}", "platform": "ios"}}),
        json!({"code": code, "device": {"name": "a", "platform": "ios"},
               "unlock_key": {"alg": "RS256", "spki": p256_spki()}}),
        json!({"code": code, "device": {"name": "a", "platform": "ios"},
               "unlock_key": {"alg": "ES256", "spki": "not base64!"}}),
        json!({"code": code, "device": {"name": "a", "platform": "ios"},
               "unlock_key": {"alg": "ES256", "spki": "AAAA"}}),
        json!({"code": code, "device": {"name": "a", "platform": "ios"},
               "push": {"kind": "a b", "token": "t"}}),
        json!("nonsense"),
    ] {
        let r = phone::claim(&c, &bad).await.unwrap();
        assert_eq!(r.status, 400, "{bad}: {:?}", r.body);
        assert_eq!(r.body["error"]["code"], "bad_request");
    }
    // None of those burned the code. A long name with controls and bidi
    // characters is cleaned and cut; the unlock key and push are kept.
    let spki = p256_spki();
    let name = format!("\u{1b}[31mEvil\u{202e}{}", "x".repeat(100));
    let b = json!({"code": code, "device": {"name": name, "platform": "android"},
                   "unlock_key": {"alg": "ES256", "spki": spki},
                   "push": {"kind": "fcm", "token": "tok"}});
    let claim = tokio::spawn(async move { phone::claim(&c, &b).await.unwrap() });
    let Frame::Confirm { id, device, .. } = next(&mut d).await else {
        panic!()
    };
    assert!(!device.name.contains('\u{1b}') && !device.name.contains('\u{202e}'));
    assert_eq!(device.name.chars().count(), 64);
    assert!(device.name.starts_with("[31mEvil"));
    d.send(&allow(id, "ses_1")).await.unwrap();
    let r = claim.await.unwrap();
    assert_eq!(r.status, 200, "{:?}", r.body);
    assert_eq!(
        r.body["grants"],
        json!([{"session": "ses_1", "scope": "control"}])
    );
    let dev = gw.store().device(&p.id()).unwrap().unwrap();
    assert_eq!(dev.unlock_key.unwrap().spki, spki);
    assert_eq!(gw.store().push(&p.id()).unwrap().unwrap().token, "tok");
    gw.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn pairing_with_no_live_code_is_closed_with_code_3() {
    let gw = Gw::start(|_| {}).await;
    let p = Phone::new().await.unwrap();
    let c = gw.dial(&p, PAIR_ALPN).await;
    assert_eq!(phone::close_code(&c).await, Some(close::NO_CODE as u64));
    gw.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unpaired_key_is_closed_with_code_1() {
    let gw = Gw::start(|_| {}).await;
    let p = Phone::new().await.unwrap();
    let c = gw.dial(&p, REMOTE_ALPN).await;
    assert_eq!(phone::close_code(&c).await, Some(close::UNPAIRED as u64));
    gw.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn other_alpns_are_refused() {
    let gw = Gw::start(|_| {}).await;
    let p = Phone::new().await.unwrap();
    // The handshake itself fails: TLS offers only the gateway's two ALPNs,
    // so no connection on another one is ever made to close with code 2.
    let r = tokio::time::timeout(
        WAIT,
        p.connect(gw.id(), &gw.ready.addrs, b"telchar/other/1"),
    )
    .await
    .unwrap();
    assert!(r.is_err(), "connected on an unknown ALPN");
    // The gateway still serves.
    let c = gw.dial(&p, PAIR_ALPN).await;
    assert_eq!(phone::close_code(&c).await, Some(close::NO_CODE as u64));
    gw.stop().await;
}

/// D79: the ALPNs are `telchar/pair/1` and `telchar/remote/1` from 1.0.0,
/// and the old names are refused like any other: no fallback, whether or
/// not a code is live and the device is paired.
#[tokio::test(flavor = "multi_thread")]
async fn the_old_alpns_are_refused() {
    assert_eq!(PAIR_ALPN, b"telchar/pair/1");
    assert_eq!(REMOTE_ALPN, b"telchar/remote/1");
    let gw = Gw::start(|_| {}).await;
    let p = Phone::new().await.unwrap();
    paired(&gw, &p, "ses_1").await;
    let (_d, _code) = gw.dialog(Some("ses_1")).await;
    for alpn in [
        super::old_wire::pair_alpn(),
        super::old_wire::remote_alpn(),
        b"TELCHAR/pair/1".to_vec(),
        b"telchar/pair/2".to_vec(),
        b"telchar/remote".to_vec(),
    ] {
        let r = tokio::time::timeout(WAIT, p.connect(gw.id(), &gw.ready.addrs, &alpn))
            .await
            .unwrap();
        assert!(
            r.is_err(),
            "connected on {}",
            String::from_utf8_lossy(&alpn)
        );
    }
    // The new ones serve the same phone.
    let c = gw.dial(&p, REMOTE_ALPN).await;
    let r = phone::request(&c, "GET", "/v1/machine", &[], b"")
        .await
        .unwrap();
    assert_eq!(r.status, 200, "{}", r.body);
    gw.stop().await;
}

/// D80: bound to every interface, the claim's answer lists the machine's
/// direct addresses: each one parses, none is loopback or link-local,
/// there are no repeats, and every address the gateway reports that a
/// phone could dial is in it.
#[tokio::test(flavor = "multi_thread")]
async fn the_claim_answer_lists_the_direct_addresses() {
    let gw = Gw::start(|o| o.loopback = false).await;
    let (mut d, code) = gw.dialog(Some("ses_1")).await;
    let reported: Vec<std::net::SocketAddr> = control::status(&gw.dir)
        .await
        .unwrap()
        .addrs
        .iter()
        .map(|a| a.parse().unwrap())
        .collect();
    let before: Vec<std::net::SocketAddr> = super::addrs::candidates(reported)
        .into_iter()
        .filter(super::addrs::is_dialable)
        .map(|c| c.addr)
        .collect();
    let p = Phone::new().await.unwrap();
    let port = gw.ready.addrs.iter().find(|a| a.is_ipv4()).unwrap().port();
    let conn = tokio::time::timeout(
        WAIT,
        p.connect(
            gw.id(),
            &[std::net::SocketAddr::from(([127, 0, 0, 1], port))],
            PAIR_ALPN,
        ),
    )
    .await
    .unwrap()
    .unwrap();
    let b = body(&code);
    let claim = tokio::spawn(async move { phone::claim(&conn, &b).await.unwrap() });
    let Frame::Confirm { id, .. } = next(&mut d).await else {
        panic!()
    };
    d.send(&allow(id, "ses_1")).await.unwrap();
    let r = claim.await.unwrap();
    assert_eq!(r.status, 200, "{}", r.body);
    let addrs: Vec<std::net::SocketAddr> = r.body["machine"]["addrs"]
        .as_array()
        .expect("machine.addrs is an array")
        .iter()
        .map(|a| a.as_str().unwrap().parse().unwrap())
        .collect();
    let mut seen = std::collections::HashSet::new();
    for a in &addrs {
        assert!(!super::addrs::is_junk(a.ip()), "{a}");
        assert!(seen.insert(*a), "{a} twice");
    }
    // What the gateway reported before the claim, less the junk, is all
    // in the answer: uncapped, unlike the link.
    let missing: Vec<_> = before.iter().filter(|a| !addrs.contains(a)).collect();
    assert!(missing.is_empty(), "{missing:?} not in {addrs:?}");
    gw.stop().await;
}

/// Pair `p` with control of `session`.
async fn paired(gw: &Gw, p: &Phone, session: &str) {
    let (mut d, code) = gw.dialog(Some(session)).await;
    let (r, _) = claim_answered(gw, p, &mut d, &code, |id| Some(allow(id, session))).await;
    assert_eq!(r.status, 200);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_paired_device_connects_and_revoking_it_closes_the_connection() {
    let gw = Gw::start(|_| {}).await;
    let p = Phone::new().await.unwrap();
    paired(&gw, &p, "ses_1").await;
    let c = gw.dial(&p, REMOTE_ALPN).await;
    // Its routes answer (a session it has no grant for is 404 in the /v1
    // shape), and a request with an Origin header is refused.
    let r = phone::request(&c, "GET", "/v1/sessions", &[], b"")
        .await
        .unwrap();
    assert_eq!(r.status, 200, "{:?}", r.body);
    let r = phone::request(&c, "GET", "/v1/sessions/ses_other", &[], b"")
        .await
        .unwrap();
    assert_eq!(r.status, 404);
    assert_eq!(r.body["error"]["code"], "not_found");
    let r = phone::request(
        &c,
        "GET",
        "/v1/sessions",
        &[("origin", "https://evil")],
        b"",
    )
    .await
    .unwrap();
    assert_eq!(r.status, 400);
    match control::call(
        &gw.dir,
        Request::Revoke {
            device: p.id()[..10].to_string(),
        },
    )
    .await
    .unwrap()
    {
        Frame::Ok => {}
        f => panic!("{f:?}"),
    }
    assert_eq!(
        tokio::time::timeout(WAIT, phone::close_code(&c))
            .await
            .unwrap(),
        Some(close::UNPAIRED as u64)
    );
    // And it can't come back.
    let c = gw.dial(&p, REMOTE_ALPN).await;
    assert_eq!(phone::close_code(&c).await, Some(close::UNPAIRED as u64));
    assert!(!gw.store().is_paired(&p.id()).unwrap());
    let log = gw.store().log(None, 50).unwrap();
    assert!(log.iter().any(|a| a.action == "revoked"));
    gw.stop().await;
}

/// When the machine can't read its pairings, a paired device is told to try
/// again (code 0), not that it isn't paired (code 1), which the apps take as
/// final and forget the machine over.
#[tokio::test(flavor = "multi_thread")]
async fn a_store_that_cant_be_read_closes_with_code_0_not_1() {
    let gw = Gw::start(|_| {}).await;
    let p = Phone::new().await.unwrap();
    paired(&gw, &p, "ses_1").await;
    // Another connection takes the devices table away, so the gateway's
    // next read of it fails.
    let db = rusqlite::Connection::open(&gw.db).unwrap();
    db.execute_batch("ALTER TABLE devices RENAME TO devices_gone")
        .unwrap();
    let c = gw.dial(&p, REMOTE_ALPN).await;
    assert_eq!(
        tokio::time::timeout(WAIT, phone::close_code(&c))
            .await
            .unwrap(),
        Some(close::STOPPING as u64)
    );
    // Once it can read them again, the device connects as before.
    db.execute_batch("ALTER TABLE devices_gone RENAME TO devices")
        .unwrap();
    let c = gw.dial(&p, REMOTE_ALPN).await;
    let r = phone::request(&c, "GET", "/v1/sessions", &[], b"")
        .await
        .unwrap();
    assert_eq!(r.status, 200, "{:?}", r.body);
    gw.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_expired_code_is_replaced_and_refused() {
    let gw = Gw::start(|o| o.code_ttl = Duration::from_millis(400)).await;
    let (mut d, code) = gw.dialog(Some("ses_1")).await;
    let Frame::Code { code: fresh, .. } = next(&mut d).await else {
        panic!()
    };
    assert_ne!(fresh, code);
    let p = Phone::new().await.unwrap();
    let c = gw.dial(&p, PAIR_ALPN).await;
    assert_eq!(phone::claim(&c, &body(&code)).await.unwrap().status, 410);
    gw.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_second_dialog_replaces_the_first() {
    let gw = Gw::start(|_| {}).await;
    let (mut first, old) = gw.dialog(Some("ses_1")).await;
    let (_second, new) = gw.dialog(Some("ses_2")).await;
    assert!(matches!(next(&mut first).await, Frame::Replaced));
    assert!(tokio::time::timeout(WAIT, first.next())
        .await
        .unwrap()
        .unwrap()
        .is_none());
    let p = Phone::new().await.unwrap();
    let c = gw.dial(&p, PAIR_ALPN).await;
    assert_eq!(phone::claim(&c, &body(&old)).await.unwrap().status, 410);
    assert_ne!(old, new);
    gw.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn other_routes_and_origins_on_the_pairing_alpn() {
    let gw = Gw::start(|_| {}).await;
    let (_d, code) = gw.dialog(Some("ses_1")).await;
    let p = Phone::new().await.unwrap();
    let c = gw.dial(&p, PAIR_ALPN).await;
    let r = phone::request(&c, "GET", "/v1/sessions", &[], b"")
        .await
        .unwrap();
    assert_eq!(r.status, 404);
    let r = phone::request(
        &c,
        "POST",
        "/v1/pair/claim",
        &[("origin", "https://x")],
        &serde_json::to_vec(&body(&code)).unwrap(),
    )
    .await
    .unwrap();
    assert_eq!(r.status, 400);
    gw.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_control_socket_needs_the_token() {
    let gw = Gw::start(|_| {}).await;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
    let mut s = tokio::net::UnixStream::connect(gw.dir.join(super::SOCKET))
        .await
        .unwrap();
    s.write_all(
        b"{\"token\":\"nope\",\"protocol\":1,\"version\":\"0\",\"request\":{\"op\":\"stop\"}}\n",
    )
    .await
    .unwrap();
    let mut line = String::new();
    tokio::io::BufReader::new(s)
        .read_line(&mut line)
        .await
        .unwrap();
    assert!(line.contains("authentication failed"), "{line}");
    // Still running.
    let st = control::status(&gw.dir).await.unwrap();
    assert_eq!(st.node_id, gw.id());
    assert_eq!(st.relay, "none");
    // A takeover by an older version is refused; a plain stop isn't.
    match control::call(
        &gw.dir,
        Request::Stop {
            version: Some("0.0.1".into()),
        },
    )
    .await
    .unwrap()
    {
        Frame::Error { .. } => {}
        f => panic!("{f:?}"),
    }
    assert!(control::status(&gw.dir).await.is_some());
    assert!(matches!(
        control::call(&gw.dir, Request::Stop { version: None })
            .await
            .unwrap(),
        Frame::Ok
    ));
    tokio::time::timeout(WAIT, gw.task)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(control::status(&gw.dir).await.is_none());
    assert!(!gw.dir.join(super::REGISTRATION).exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_second_gateway_in_the_same_folder_defers_to_the_first() {
    let gw = Gw::start(|_| {}).await;
    let mut o = Options::new(gw.dir.clone(), Relay::None);
    o.config_dir = None;
    o.loopback = true;
    o.key = gw.db.with_file_name("remote-key");
    o.db = gw.db.clone();
    // Returns at once, leaving the first serving.
    tokio::time::timeout(WAIT, gateway::serve(o, None))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(control::status(&gw.dir).await.unwrap().node_id, gw.id());
    gw.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn nothing_to_do_ends_the_gateway() {
    let gw = Gw::start(|o| o.idle = Duration::from_millis(300)).await;
    tokio::time::timeout(WAIT, gw.task)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn turning_remote_off_stops_the_gateway() {
    let cfg = tempfile::tempdir().unwrap();
    std::fs::write(
        cfg.path().join("telchar.json"),
        r#"{"remote": {"enabled": true}}"#,
    )
    .unwrap();
    let dir = cfg.path().to_path_buf();
    let gw = Gw::start(move |o| o.config_dir = Some(dir)).await;
    assert!(control::status(&gw.dir).await.is_some());
    std::fs::write(
        cfg.path().join("telchar.json"),
        r#"{"remote": {"enabled": false}}"#,
    )
    .unwrap();
    tokio::time::timeout(WAIT, gw.task)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
}

/// Stress: many keys guessing at once never burn the live code, and the
/// gateway keeps answering.
#[tokio::test(flavor = "multi_thread")]
async fn many_guessers_at_once_dont_burn_the_code() {
    let gw = Gw::start(|_| {}).await;
    let (mut d, code) = gw.dialog(Some("ses_1")).await;
    let mut tasks = tokio::task::JoinSet::new();
    for i in 0..12 {
        let p = Phone::new().await.unwrap();
        let c = gw.dial(&p, PAIR_ALPN).await;
        tasks.spawn(async move {
            let mut out = vec![];
            for j in 0..8 {
                let guess = format!("guess{i:04}{j:04}xxxxxxxxx");
                out.push(phone::claim(&c, &body(&guess)).await.unwrap().status);
            }
            drop(p);
            out
        });
    }
    while let Some(r) = tasks.join_next().await {
        let statuses = r.unwrap();
        assert_eq!(&statuses[..5], &[410; 5]);
        assert!(statuses[5..].iter().all(|s| *s == 429), "{statuses:?}");
    }
    let p = Phone::new().await.unwrap();
    let (r, _) = claim_answered(&gw, &p, &mut d, &code, |id| Some(allow(id, "ses_1"))).await;
    assert_eq!(r.status, 200);
    gw.stop().await;
}

/// I11: with a tailnet (`100.64.0.0/10`) interface, its address is among
/// the gateway's direct addresses. Skipped where there is none.
#[tokio::test(flavor = "multi_thread")]
async fn a_tailnet_address_is_among_the_direct_addresses() {
    let Some(tailnet) = tailnet_address() else {
        eprintln!("skipped: no tailnet address on this machine");
        return;
    };
    let gw = Gw::start(|o| o.loopback = false).await;
    let (_d, _) = gw.dialog(Some("ses_1")).await;
    let deadline = tokio::time::Instant::now() + WAIT;
    loop {
        let st = control::status(&gw.dir).await.unwrap();
        if st
            .addrs
            .iter()
            .any(|a| a.starts_with(&format!("{tailnet}:")))
        {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "{tailnet} not in {:?}",
            st.addrs
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    gw.stop().await;
}

fn tailnet_address() -> Option<std::net::Ipv4Addr> {
    let mut out = None;
    // SAFETY: getifaddrs fills a list freed below with freeifaddrs.
    unsafe {
        let mut ifs: *mut libc::ifaddrs = std::ptr::null_mut();
        if libc::getifaddrs(&mut ifs) != 0 {
            return None;
        }
        let mut p = ifs;
        while !p.is_null() {
            let a = (*p).ifa_addr;
            if !a.is_null() && (*a).sa_family as i32 == libc::AF_INET {
                let sin = &*(a as *const libc::sockaddr_in);
                let ip = std::net::Ipv4Addr::from(u32::from_be(sin.sin_addr.s_addr));
                let o = ip.octets();
                if o[0] == 100 && (64..128).contains(&o[1]) {
                    out = Some(ip);
                }
            }
            p = (*p).ifa_next;
        }
        libc::freeifaddrs(ifs);
    }
    out
}

/// Bound to every interface (as it runs for real), the gateway serves a
/// phone on this machine through whichever of its addresses it dials.
#[tokio::test(flavor = "multi_thread")]
async fn a_gateway_on_every_interface_serves_a_local_phone() {
    let gw = Gw::start(|o| o.loopback = false).await;
    let (mut d, code) = gw.dialog(Some("ses_1")).await;
    let p = Phone::new().await.unwrap();
    let port = gw.ready.addrs.iter().find(|a| a.is_ipv4()).unwrap().port();
    let conn = tokio::time::timeout(
        WAIT,
        p.connect(
            gw.id(),
            &[std::net::SocketAddr::from(([127, 0, 0, 1], port))],
            PAIR_ALPN,
        ),
    )
    .await
    .unwrap()
    .unwrap();
    let b = body(&code);
    let claim = tokio::spawn(async move { phone::claim(&conn, &b).await.unwrap() });
    let Frame::Confirm { id, .. } = next(&mut d).await else {
        panic!()
    };
    d.send(&allow(id, "ses_1")).await.unwrap();
    assert_eq!(claim.await.unwrap().status, 200);
    gw.stop().await;
}

/// The published schema (G4) parses, and the bodies the gateway sends have
/// the fields it requires, so the two don't drift apart.
#[tokio::test(flavor = "multi_thread")]
async fn the_bodies_match_the_published_schema() {
    let schema: Value =
        serde_json::from_str(include_str!("../../../../docs/remote-protocol.schema.json")).unwrap();
    let defs = &schema["$defs"];
    let required = |def: &str| -> Vec<String> {
        defs[def]["required"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap().to_string())
            .collect()
    };
    let gw = Gw::start(|_| {}).await;
    let (mut d, code) = gw.dialog(Some("ses_1")).await;
    let p = Phone::new().await.unwrap();
    let c = gw.dial(&p, PAIR_ALPN).await;
    let wrong = phone::claim(&c, &body("x".repeat(22).as_str()))
        .await
        .unwrap();
    for k in required("error") {
        assert!(wrong.body.get(&k).is_some(), "{k}");
    }
    for k in ["code", "message"] {
        assert!(wrong.body["error"][k].is_string(), "{k}");
    }
    let (r, _) = claim_answered(&gw, &p, &mut d, &code, |id| Some(allow(id, "ses_1"))).await;
    for k in required("claimResponse") {
        assert!(r.body.get(&k).is_some(), "{k}: {}", r.body);
    }
    // Every field the schema gives the machine is sent (D80's addrs too).
    for k in defs["claimResponse"]["properties"]["machine"]["properties"]
        .as_object()
        .unwrap()
        .keys()
    {
        assert!(
            r.body["machine"].get(k).is_some(),
            "machine.{k}: {}",
            r.body
        );
    }
    assert!(r.body["machine"]["addrs"].is_array());
    let node = regex_lite(defs["nodeId"]["pattern"].as_str().unwrap());
    assert!(node(r.body["machine"]["id"].as_str().unwrap()));
    assert!(node(r.body["device"]["id"].as_str().unwrap()));
    for g in r.body["grants"].as_array().unwrap() {
        for k in required("grant") {
            assert!(g.get(&k).is_some(), "{k}");
        }
    }
    // The claim's own fields are what the schema names.
    let props: Vec<&String> = defs["claimRequest"]["properties"]
        .as_object()
        .unwrap()
        .keys()
        .collect();
    assert_eq!(props, ["code", "device", "push", "unlock_key"]);
    gw.stop().await;
}

/// The node id pattern `^[0-9a-f]{64}$`, checked without a regex engine.
fn regex_lite(pattern: &str) -> impl Fn(&str) -> bool {
    assert_eq!(pattern, "^[0-9a-f]{64}$");
    |s: &str| super::key::is_node_id(s)
}

// D85: where to reach the machine now. `GET /v1/machine` and the claim's
// `machine` carry the home relay (null until there is one) and the full
// direct address list; a dialog waits briefly for the home relay so the
// link names it. A stand-in watch channel plays the home relay, so no test
// needs a relay server.

const RELAY: &str = "https://relay.example.com/";

/// A gateway on every interface whose home relay `tx` sets.
async fn reach_gw(
    tweak: impl FnOnce(&mut Options),
) -> (Gw, tokio::sync::watch::Sender<Option<String>>) {
    let (tx, rx) = tokio::sync::watch::channel(None);
    let gw = Gw::start(move |o| {
        o.loopback = false;
        o.home_relay_for_tests = Some(rx);
        tweak(o);
    })
    .await;
    (gw, tx)
}

/// `p` connected to `gw` on `alpn` at 127.0.0.1, for a gateway bound to
/// every interface.
async fn dial_local(gw: &Gw, p: &Phone, alpn: &[u8]) -> iroh::endpoint::Connection {
    let port = gw.ready.addrs.iter().find(|a| a.is_ipv4()).unwrap().port();
    tokio::time::timeout(
        WAIT,
        p.connect(
            gw.id(),
            &[std::net::SocketAddr::from(([127, 0, 0, 1], port))],
            alpn,
        ),
    )
    .await
    .unwrap()
    .unwrap()
}

/// Pair `p` with `session` over 127.0.0.1: the claim's 200 body.
async fn pair_local(gw: &Gw, p: &Phone, session: &str) -> Value {
    let (mut d, code) = gw.dialog(Some(session)).await;
    let conn = dial_local(gw, p, PAIR_ALPN).await;
    let b = body(&code);
    let claim = tokio::spawn(async move { phone::claim(&conn, &b).await.unwrap() });
    let Frame::Confirm { id, .. } = next(&mut d).await else {
        panic!()
    };
    d.send(&allow(id, session)).await.unwrap();
    let r = tokio::time::timeout(WAIT, claim).await.unwrap().unwrap();
    assert_eq!(r.status, 200, "{}", r.body);
    r.body
}

async fn machine(c: &iroh::endpoint::Connection) -> Value {
    let r = phone::request(c, "GET", "/v1/machine", &[], b"")
        .await
        .unwrap();
    assert_eq!(r.status, 200, "{}", r.body);
    r.body
}

/// No string in `v`, however deep, is empty.
fn no_empty_strings(v: &Value) -> bool {
    match v {
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => a.iter().all(no_empty_strings),
        Value::Object(o) => o.values().all(no_empty_strings),
        _ => true,
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_machine_says_where_it_is_with_no_home_relay_yet() {
    let (gw, _tx) = reach_gw(|_| {}).await;
    let p = Phone::new().await.unwrap();
    let claimed = pair_local(&gw, &p, "ses_1").await;
    // The claim's relay is null, sent, before there's a home relay.
    assert!(
        claimed["machine"].get("relay").is_some_and(Value::is_null),
        "{claimed}"
    );
    let c = dial_local(&gw, &p, REMOTE_ALPN).await;
    let m = machine(&c).await;
    assert!(m.get("relay").is_some_and(Value::is_null), "{m}");
    // The same full, ordered list as the claim's (D80).
    assert!(m["addrs"].is_array(), "{m}");
    assert_eq!(m["addrs"], claimed["machine"]["addrs"]);
    assert!(no_empty_strings(&m), "{m}");
    assert!(no_empty_strings(&claimed), "{claimed}");
    gw.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_machine_and_the_claim_name_the_home_relay_once_there_is_one() {
    let (gw, tx) = reach_gw(|_| {}).await;
    let p = Phone::new().await.unwrap();
    pair_local(&gw, &p, "ses_1").await;
    let c = dial_local(&gw, &p, REMOTE_ALPN).await;
    assert!(machine(&c).await["relay"].is_null());
    // On the same connection, the next request sees it: nothing is kept
    // from when the phone connected.
    tx.send_replace(Some(RELAY.into()));
    let m = machine(&c).await;
    assert_eq!(m["relay"], RELAY, "{m}");
    // A claim made now names it too.
    let p2 = Phone::new().await.unwrap();
    let claimed = pair_local(&gw, &p2, "ses_2").await;
    assert_eq!(claimed["machine"]["relay"], RELAY, "{claimed}");
    assert_eq!(m["addrs"], claimed["machine"]["addrs"]);
    // Gone again (the relay dropped and none was chosen): null again.
    tx.send_replace(None);
    assert!(machine(&c).await["relay"].is_null());
    gw.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_empty_home_relay_is_null_never_an_empty_string() {
    for blank in ["", " ", "\t"] {
        let (gw, tx) = reach_gw(|_| {}).await;
        tx.send_replace(Some(blank.into()));
        let p = Phone::new().await.unwrap();
        let claimed = pair_local(&gw, &p, "ses_1").await;
        assert!(
            claimed["machine"]["relay"].is_null(),
            "{blank:?}: {claimed}"
        );
        let c = dial_local(&gw, &p, REMOTE_ALPN).await;
        let m = machine(&c).await;
        assert!(m["relay"].is_null(), "{blank:?}: {m}");
        assert!(no_empty_strings(&m) && no_empty_strings(&claimed));
        gw.stop().await;
    }
}

/// The machine's body has every field the schema gives it, the new ones
/// with the types it says.
#[tokio::test(flavor = "multi_thread")]
async fn the_machine_body_has_every_field_of_its_schema() {
    let schema: Value =
        serde_json::from_str(include_str!("../../../../docs/remote-protocol.schema.json")).unwrap();
    let def = &schema["$defs"]["machine"];
    let (gw, tx) = reach_gw(|_| {}).await;
    let p = Phone::new().await.unwrap();
    pair_local(&gw, &p, "ses_1").await;
    let c = dial_local(&gw, &p, REMOTE_ALPN).await;
    for relay in [None, Some(RELAY)] {
        tx.send_replace(relay.map(String::from));
        let m = machine(&c).await;
        for k in def["properties"].as_object().unwrap().keys() {
            assert!(m.get(k).is_some(), "{k}: {m}");
        }
        assert!(m["relay"].is_null() || m["relay"].is_string());
        assert!(m["addrs"].as_array().unwrap().iter().all(Value::is_string));
    }
    assert_eq!(
        def["properties"]["relay"]["type"],
        json!(["string", "null"])
    );
    gw.stop().await;
}

/// A dialog's first code, and how long it took to come.
async fn first_code(gw: &Gw) -> (super::link::Link, Frame, Duration) {
    let t = std::time::Instant::now();
    let mut c = control::connect(
        &gw.dir,
        Request::Pair(PairRequest {
            session: Some("ses_1".into()),
            title: None,
        }),
    )
    .await
    .unwrap();
    let f = next(&mut c).await;
    let took = t.elapsed();
    let Frame::Code { link, .. } = &f else {
        panic!("{f:?}")
    };
    (super::link::Link::parse(link).unwrap(), f, took)
}

/// A relay of one's own that never answers (nothing listens on port 9 of
/// loopback), so only the stand-in can be the home relay.
fn dead_relay() -> Relay {
    Relay::parse("http://127.0.0.1:9/").unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn the_qr_waits_for_the_home_relay_and_names_it() {
    let (gw, tx) = reach_gw(|o| {
        o.relay = dead_relay();
        o.online_wait = Duration::from_secs(15);
    })
    .await;
    let set = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(300)).await;
        tx.send_replace(Some(RELAY.into()));
        tx
    });
    let (l, f, took) = first_code(&gw).await;
    assert_eq!(l.relay.as_deref(), Some(RELAY), "{f:?}");
    let Frame::Code {
        relay,
        relay_connected,
        ..
    } = f
    else {
        unreachable!()
    };
    assert_eq!(relay.as_deref(), Some(RELAY));
    assert!(relay_connected);
    // It came when the relay did, not at the limit.
    assert!(took >= Duration::from_millis(250), "{took:?}");
    assert!(took < Duration::from_secs(10), "{took:?}");
    drop(set.await.unwrap());
    gw.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn past_the_limit_the_qr_shows_without_the_home_relay() {
    let (gw, _tx) = reach_gw(|o| {
        o.relay = dead_relay();
        o.online_wait = Duration::from_millis(400);
    })
    .await;
    let (l, f, took) = first_code(&gw).await;
    // No hang: it shows at the limit, and the link falls back on the
    // relay `remote.relay` names, not reached.
    assert!(took >= Duration::from_millis(350), "{took:?}");
    assert!(took < Duration::from_secs(5), "{took:?}");
    assert_eq!(l.relay.as_deref(), Some("http://127.0.0.1:9/"), "{f:?}");
    let Frame::Code {
        relay_connected, ..
    } = f
    else {
        unreachable!()
    };
    assert!(!relay_connected);
    gw.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn with_relays_off_the_qr_doesnt_wait_and_has_no_relay() {
    // A limit far past WAIT: a wait at all would fail the test.
    let (gw, _tx) = reach_gw(|o| {
        o.relay = Relay::None;
        o.online_wait = Duration::from_secs(600);
    })
    .await;
    let (l, f, took) = first_code(&gw).await;
    assert!(took < Duration::from_secs(5), "{took:?}");
    assert_eq!(l.relay, None, "{f:?}");
    let Frame::Code { link, relay, .. } = f else {
        unreachable!()
    };
    assert_eq!(relay, None);
    assert!(!link.contains("r="), "{link}");
    gw.stop().await;
}

#[test]
fn the_dialog_waits_about_three_seconds_at_most() {
    assert!(gateway::ONLINE_WAIT <= Duration::from_secs(3));
    assert!(gateway::ONLINE_WAIT > Duration::ZERO);
    let o = Options::new(PathBuf::from("/nonexistent"), Relay::Default);
    assert_eq!(o.online_wait, gateway::ONLINE_WAIT);
    assert!(o.home_relay_for_tests.is_none());
}

#[test]
fn the_link_names_the_home_relay_else_the_configured_one_never_empty() {
    let conf = vec!["https://relay-b.example.com/".to_string()];
    assert_eq!(
        gateway::link_relay(Some(RELAY), &conf).as_deref(),
        Some(RELAY)
    );
    assert_eq!(
        gateway::link_relay(None, &conf).as_deref(),
        Some("https://relay-b.example.com/")
    );
    assert_eq!(gateway::link_relay(Some(""), &conf), Some(conf[0].clone()));
    // Nothing at all: no `r`.
    assert_eq!(gateway::link_relay(None, &[]), None);
    assert_eq!(gateway::link_relay(Some(" "), &["".into()]), None);
}

/// Bounded property: over random homes and configured lists, the link's
/// relay is the first non-blank of the home and then the list, and never
/// blank.
#[test]
fn the_link_relay_is_the_first_non_blank_one() {
    use rand::{Rng, SeedableRng};
    let mut rng = rand::rngs::StdRng::seed_from_u64(85);
    let pool = ["", " ", RELAY, "https://relay-b.example.com/", "\t"];
    for _ in 0..2000 {
        let home = rng
            .gen_bool(0.5)
            .then(|| pool[rng.gen_range(0..pool.len())].to_string());
        let conf: Vec<String> = (0..rng.gen_range(0..4))
            .map(|_| pool[rng.gen_range(0..pool.len())].to_string())
            .collect();
        let got = gateway::link_relay(home.as_deref(), &conf);
        let want = home
            .iter()
            .chain(conf.iter())
            .find(|u| !u.trim().is_empty())
            .cloned();
        assert_eq!(got, want, "{home:?} {conf:?}");
        assert!(got.as_deref().is_none_or(|u| !u.trim().is_empty()));
    }
}

/// The gateway's own entries in the audit log: `(action, detail)`.
fn gateway_log(gw: &Gw) -> Vec<(String, String)> {
    gw.store()
        .log(None, 1000)
        .unwrap()
        .into_iter()
        .filter(|a| a.device.is_none())
        .map(|a| (a.action, a.detail.unwrap_or_default()))
        .collect()
}

/// Wait until the gateway's audit log has `n` `relay_changed` entries.
async fn relay_changes(gw: &Gw, n: usize) -> Vec<String> {
    let deadline = std::time::Instant::now() + WAIT;
    loop {
        let got: Vec<String> = gateway_log(gw)
            .into_iter()
            .filter(|(a, _)| a == "relay_changed")
            .map(|(_, d)| d)
            .collect();
        if got.len() >= n {
            return got;
        }
        assert!(std::time::Instant::now() < deadline, "{got:?}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// D85: `gateway_started` records the home relay, `none` until it's known;
/// each later change is a `relay_changed`, but the same relay again (a
/// reconnect) isn't; and `gateway_stopped` says why.
#[tokio::test(flavor = "multi_thread")]
async fn the_audit_log_records_the_home_relay_and_its_changes() {
    let (gw, tx) = reach_gw(|_| {}).await;
    let log = gateway_log(&gw);
    assert_eq!(log[0], ("gateway_started".into(), "none".into()), "{log:?}");
    tx.send_replace(Some(RELAY.into()));
    assert_eq!(relay_changes(&gw, 1).await, [RELAY]);
    // The same relay again, as after a reconnect: nothing new.
    tx.send_replace(Some(RELAY.into()));
    tokio::time::sleep(Duration::from_millis(800)).await;
    assert_eq!(relay_changes(&gw, 1).await, [RELAY]);
    // Another one, then none at all.
    tx.send_replace(Some("https://relay-b.example.com/".into()));
    relay_changes(&gw, 2).await;
    tx.send_replace(None);
    assert_eq!(
        relay_changes(&gw, 3).await,
        [RELAY, "https://relay-b.example.com/", "none"]
    );
    let store = gw.db.clone();
    let _ = control::call(&gw.dir, Request::Stop { version: None })
        .await
        .unwrap();
    tokio::time::timeout(WAIT, gw.task)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let last = Store::open(&store).unwrap().log(None, 1).unwrap().remove(0);
    assert_eq!(last.action, "gateway_stopped");
    assert_eq!(last.detail.as_deref(), Some("telchar remote stop"));
}

/// D85: a gateway that starts with its home relay known records it, and
/// a blank one is `none`, never empty.
#[tokio::test(flavor = "multi_thread")]
async fn a_known_relay_at_the_start_is_recorded_and_a_blank_one_is_none() {
    for (relay, want) in [(RELAY, RELAY), ("", "none"), (" ", "none")] {
        let (tx, rx) = tokio::sync::watch::channel(Some(relay.to_string()));
        let gw = Gw::start(move |o| o.home_relay_for_tests = Some(rx)).await;
        let log = gateway_log(&gw);
        assert_eq!(log[0], ("gateway_started".into(), want.into()), "{log:?}");
        tokio::time::sleep(Duration::from_millis(600)).await;
        assert!(
            !gateway_log(&gw).iter().any(|(a, _)| a == "relay_changed"),
            "{:?}",
            gateway_log(&gw)
        );
        drop(tx);
        gw.stop().await;
    }
}

/// D85: a gateway replaced by a newer Telchar, or one that stops on its
/// own, says why in `gateway_stopped`.
#[tokio::test(flavor = "multi_thread")]
async fn gateway_stopped_says_why() {
    // Replaced.
    let gw = Gw::start(|o| o.version = "0.0.1".into()).await;
    let db = gw.db.clone();
    let r = control::call(
        &gw.dir,
        Request::Stop {
            version: Some("99.0.0".into()),
        },
    )
    .await
    .unwrap();
    assert_eq!(r, Frame::Ok);
    tokio::time::timeout(WAIT, gw.task)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let last = Store::open(&db).unwrap().log(None, 1).unwrap().remove(0);
    assert_eq!(last.detail.as_deref(), Some("replaced by Telchar 99.0.0"));
    // Idle: nothing paired, nothing open.
    let gw = Gw::start(|o| o.idle = Duration::from_millis(300)).await;
    let db = gw.db.clone();
    tokio::time::timeout(WAIT, gw.task)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let last = Store::open(&db).unwrap().log(None, 1).unwrap().remove(0);
    assert_eq!(last.action, "gateway_stopped");
    assert!(
        last.detail.as_deref().unwrap().starts_with("idle"),
        "{:?}",
        last.detail
    );
}

// ---- D94: a port kept across restarts, and the connection log ----

/// A gateway on real ports (not loopback) with its key, database and
/// saved ports in `shared`, so a second start is the same machine.
async fn on_ports(shared: &std::path::Path) -> Gw {
    let shared = shared.to_path_buf();
    Gw::start(move |o| {
        o.loopback = false;
        o.key = shared.join("remote-key");
        o.db = shared.join("remote.db");
        o.ports = Some(shared.join("ports.json"));
        o.log = Some(shared.join("gateway.log"));
    })
    .await
}

fn v4_port(gw: &Gw) -> u16 {
    gw.ready
        .addrs
        .iter()
        .find(|a| a.is_ipv4())
        .map(|a| a.port())
        .unwrap()
}

/// Wait until the stopped gateway's ports can be bound again. Its
/// sockets can outlive it for a moment: a child process another test
/// forks has a copy of every descriptor until it execs. A gateway
/// started then finds its port taken and rightly moves to another.
async fn ports_free(saved: super::ports::Ports) {
    let deadline = std::time::Instant::now() + WAIT;
    loop {
        let v4 = saved.v4 == 0 || std::net::UdpSocket::bind(("0.0.0.0", saved.v4)).is_ok();
        let v6 = saved.v6 == 0 || std::net::UdpSocket::bind(("::", saved.v6)).is_ok();
        if v4 && v6 {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "ports {}/{} never freed",
            saved.v4,
            saved.v6
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_gateway_keeps_its_port_across_restarts() {
    let shared = tempfile::tempdir_in("/tmp").unwrap();
    let gw = on_ports(shared.path()).await;
    let first = v4_port(&gw);
    let id = gw.id().to_string();
    gw.stop().await;
    let saved = super::ports::load(&shared.path().join("ports.json"));
    assert_eq!(saved.v4, first, "the port is saved");
    for _ in 0..2 {
        ports_free(saved).await;
        let gw = on_ports(shared.path()).await;
        assert_eq!(gw.id(), id, "the same machine");
        assert_eq!(v4_port(&gw), first, "and the same port");
        gw.stop().await;
    }
    // No port change was logged or audited.
    let log = std::fs::read_to_string(shared.path().join("gateway.log")).unwrap();
    assert!(!log.contains("port_changed"), "{log}");
    assert_eq!(log.matches(" started ").count(), 3, "{log}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_taken_port_is_given_up_for_a_new_one_and_said() {
    let shared = tempfile::tempdir_in("/tmp").unwrap();
    let gw = on_ports(shared.path()).await;
    let first = v4_port(&gw);
    gw.stop().await;
    // Something else takes it while the gateway is down.
    // (The stopped gateway's socket can take a moment to go, under load.)
    let deadline = std::time::Instant::now() + WAIT;
    let squatter = loop {
        match std::net::UdpSocket::bind(("0.0.0.0", first)) {
            Ok(s) => break s,
            Err(e) => {
                assert!(
                    std::time::Instant::now() < deadline,
                    "port {first} never freed: {e}"
                );
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }
    };
    let gw = on_ports(shared.path()).await;
    let second = v4_port(&gw);
    assert_ne!(second, first);
    let changed: Vec<String> = gateway_log(&gw)
        .into_iter()
        .filter(|(a, _)| a == "port_changed")
        .map(|(_, d)| d)
        .collect();
    assert_eq!(changed.len(), 1, "{changed:?}");
    assert!(changed[0].starts_with(&format!("{first}/")), "{changed:?}");
    assert!(changed[0].contains(&format!("-> {second}/")), "{changed:?}");
    gw.stop().await;
    drop(squatter);
    // The new port is the one kept now.
    assert_eq!(
        super::ports::load(&shared.path().join("ports.json")).v4,
        second
    );
    let log = std::fs::read_to_string(shared.path().join("gateway.log")).unwrap();
    assert!(log.contains(" port_changed "), "{log}");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unreadable_ports_file_is_a_fresh_start() {
    let shared = tempfile::tempdir_in("/tmp").unwrap();
    std::fs::write(shared.path().join("ports.json"), b"{not json").unwrap();
    let gw = on_ports(shared.path()).await;
    let port = v4_port(&gw);
    gw.stop().await;
    assert_eq!(
        super::ports::load(&shared.path().join("ports.json")).v4,
        port
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn refusals_are_summed_up_not_logged_one_by_one() {
    let keep = tempfile::tempdir().unwrap();
    let path = keep.path().join("gateway.log");
    let p2 = path.clone();
    let gw = Gw::start(move |o| o.log = Some(p2)).await;
    // Unpaired devices on the remote protocol, and pairing connections with
    // no code live.
    let mut ids = vec![];
    for _ in 0..3 {
        let p = Phone::new().await.unwrap();
        let c = gw.dial(&p, REMOTE_ALPN).await;
        assert_eq!(phone::close_code(&c).await, Some(close::UNPAIRED as u64));
        ids.push(p.id());
        let q = Phone::new().await.unwrap();
        let c = gw.dial(&q, PAIR_ALPN).await;
        assert_eq!(phone::close_code(&c).await, Some(close::NO_CODE as u64));
        ids.push(q.id());
    }
    // The stop writes what the minute had so far.
    gw.stop().await;
    let log = std::fs::read_to_string(&path).unwrap();
    let lines: Vec<&str> = log.lines().collect();
    assert!(
        lines.iter().any(|l| l.contains(" started version=")),
        "{log}"
    );
    assert!(lines.iter().any(|l| l.contains(" relay home=")), "{log}");
    assert!(
        lines.iter().any(|l| l.contains(
            " refusals from=127.0.0.1 unknown_key=3 revoked_key=0 no_code=3 too_many=0 tls_failed=0 protocol_mismatch=0 handshake_timeout=0 pairings_unreadable=0 limited=0 ignored=0 window=60s"
        )),
        "{log}"
    );
    for id in &ids {
        assert!(
            !log.contains(&super::gwlog::short(id)),
            "no line per refusal: {log}"
        );
    }
    assert!(!log.contains(" connect "), "{log}");
    // Every line starts with a UTC time.
    for l in &lines {
        assert!(
            l.len() > 24 && l.as_bytes()[10] == b'T' && l[..24].ends_with('Z'),
            "{l}"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_paired_device_gets_its_own_lines_with_the_path_and_the_end() {
    let keep = tempfile::tempdir().unwrap();
    let path = keep.path().join("gateway.log");
    let p2 = path.clone();
    let gw = Gw::start(move |o| o.log = Some(p2)).await;
    let phone = Phone::new().await.unwrap();
    paired(&gw, &phone, "ses_1").await;
    let short = super::gwlog::short(&phone.id());
    let c = gw.dial(&phone, REMOTE_ALPN).await;
    let lines = || std::fs::read_to_string(&path).unwrap_or_default();
    let deadline = std::time::Instant::now() + WAIT;
    while !lines().contains(&format!(
        " connect id={short} alpn=remote path=direct:127.0.0.1:"
    )) {
        assert!(std::time::Instant::now() < deadline, "{}", lines());
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    c.close(7u32.into(), b"bye");
    while !lines().contains(&format!(" disconnect id={short} alpn=remote")) {
        assert!(std::time::Instant::now() < deadline, "{}", lines());
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    // Why, after how long, on which path; the device's code, never its
    // reason's text (D121).
    assert!(
        lines().contains(&format!(
            " disconnect id={short} alpn=remote end=closed_by_device code=7 after="
        )),
        "{}",
        lines()
    );
    assert!(lines().contains(" path=direct:127.0.0.1:"), "{}", lines());
    assert!(!lines().contains("bye"), "{}", lines());
    // The pairing connection ended when the pairing was done.
    assert!(
        lines().contains(&format!(" disconnect id={short} alpn=pair end=")),
        "{}",
        lines()
    );
    // The pairing itself was a live one: logged too.
    assert!(
        lines().contains(&format!(" connect id={short} alpn=pair ")),
        "{}",
        lines()
    );
    // Only the short id: never the whole key.
    assert!(!lines().contains(&phone.id()), "{}", lines());
    gw.stop().await;
    assert!(lines().contains(" stopped why="), "{}", lines());
}

#[tokio::test(flavor = "multi_thread")]
async fn an_address_that_keeps_failing_is_ignored_for_a_while() {
    let gw = Gw::start(|o| {
        o.guard.failures = 3;
        o.guard.first_ban = Duration::from_secs(600);
    })
    .await;
    for _ in 0..3 {
        let p = Phone::new().await.unwrap();
        let c = gw.dial(&p, REMOTE_ALPN).await;
        assert_eq!(phone::close_code(&c).await, Some(close::UNPAIRED as u64));
    }
    // Now nothing answers from this address, not even a paired device's
    // first try (it's backed off before any handshake work).
    let p = Phone::new().await.unwrap();
    let r = tokio::time::timeout(
        Duration::from_secs(3),
        p.connect(gw.id(), &gw.ready.addrs, REMOTE_ALPN),
    )
    .await;
    assert!(!matches!(r, Ok(Ok(_))), "ignored, not answered");
    gw.stop().await;
}

// D121: why connections end, refusals by kind, and known devices' own
// `refused` lines.

/// The log's lines, read back.
fn entries(path: &std::path::Path) -> Vec<super::gwlog::Entry> {
    super::gwlog::read_all(path)
        .iter()
        .filter_map(|l| super::gwlog::parse(l))
        .collect()
}

/// Wait for a line `f` matches.
async fn line_where(
    path: &std::path::Path,
    f: impl Fn(&super::gwlog::Entry) -> bool,
) -> super::gwlog::Entry {
    let deadline = std::time::Instant::now() + WAIT;
    loop {
        if let Some(e) = entries(path).into_iter().find(|e| f(e)) {
            return e;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "{:#?}",
            super::gwlog::read_all(path)
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

async fn revoke(gw: &Gw, id: &str) {
    match control::call(
        &gw.dir,
        Request::Revoke {
            device: id[..10].to_string(),
        },
    )
    .await
    .unwrap()
    {
        Frame::Ok => {}
        f => panic!("{f:?}"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_revoked_device_gets_a_refused_line_once_a_minute_and_its_end_says_revoked() {
    let keep = tempfile::tempdir().unwrap();
    let path = keep.path().join("gateway.log");
    let p2 = path.clone();
    let gw = Gw::start(move |o| o.log = Some(p2)).await;
    let phone = Phone::new().await.unwrap();
    paired(&gw, &phone, "ses_1").await;
    let short = super::gwlog::short(&phone.id());
    let c = gw.dial(&phone, REMOTE_ALPN).await;
    line_where(&path, |e| {
        e.event == "connect" && e.get("alpn") == Some("remote")
    })
    .await;
    revoke(&gw, &phone.id()).await;
    assert_eq!(phone::close_code(&c).await, Some(close::UNPAIRED as u64));
    let d = line_where(&path, |e| {
        e.event == "disconnect" && e.get("alpn") == Some("remote")
    })
    .await;
    assert_eq!(d.get("end"), Some("revoked"), "{d:?}");
    assert_eq!(d.get("code"), None);
    // It keeps trying: one line of its own, the rest summed.
    for _ in 0..3 {
        let c = gw.dial(&phone, REMOTE_ALPN).await;
        assert_eq!(phone::close_code(&c).await, Some(close::UNPAIRED as u64));
    }
    // An unknown key gets no line of its own.
    let stranger = Phone::new().await.unwrap();
    let c = gw.dial(&stranger, REMOTE_ALPN).await;
    assert_eq!(phone::close_code(&c).await, Some(close::UNPAIRED as u64));
    gw.stop().await;
    let all = entries(&path);
    let refused: Vec<_> = all.iter().filter(|e| e.event == "refused").collect();
    assert_eq!(refused.len(), 1, "{all:#?}");
    assert_eq!(refused[0].get("id"), Some(short.as_str()));
    assert_eq!(refused[0].get("why"), Some("revoked"));
    assert!(refused[0]
        .get("path")
        .is_some_and(|p| p.starts_with("direct:127.0.0.1:")));
    let sum = all.iter().find(|e| e.event == "refusals").unwrap();
    assert_eq!(sum.get("revoked_key"), Some("2"), "{sum:?}");
    assert_eq!(sum.get("unknown_key"), Some("1"), "{sum:?}");
    let text = super::gwlog::read_all(&path).join("\n");
    assert!(
        !text.contains(&super::gwlog::short(&stranger.id())),
        "{text}"
    );
    assert!(!text.contains(&phone.id()), "only short ids: {text}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_gateway_that_stops_says_so_in_each_disconnect() {
    let keep = tempfile::tempdir().unwrap();
    let path = keep.path().join("gateway.log");
    let p2 = path.clone();
    let gw = Gw::start(move |o| o.log = Some(p2)).await;
    let phone = Phone::new().await.unwrap();
    paired(&gw, &phone, "ses_1").await;
    let _c = gw.dial(&phone, REMOTE_ALPN).await;
    line_where(&path, |e| {
        e.event == "connect" && e.get("alpn") == Some("remote")
    })
    .await;
    gw.stop().await;
    let d = line_where(&path, |e| {
        e.event == "disconnect" && e.get("alpn") == Some("remote")
    })
    .await;
    assert_eq!(d.get("end"), Some("stopping"), "{}", whole_log(&path));
    assert!(
        d.get("after").is_some() && d.get("path").is_some(),
        "{}",
        whole_log(&path)
    );
}

/// The whole gateway log, for a failure message.
fn whole_log(path: &std::path::Path) -> String {
    super::gwlog::read_all(path).join("\n")
}

/// A gateway whose ended connections wait for `go` before they write
/// their `disconnect` lines, saying their protocol on `reached` when they
/// do (#357).
async fn held(
    path: &std::path::Path,
) -> (
    Gw,
    tokio::sync::mpsc::UnboundedReceiver<String>,
    tokio::sync::watch::Sender<bool>,
) {
    let (reached_tx, reached) = tokio::sync::mpsc::unbounded_channel();
    let (go, go_rx) = tokio::sync::watch::channel(false);
    let p2 = path.to_path_buf();
    let gw = Gw::start(move |o| {
        o.log = Some(p2);
        o.disconnect_hold_for_tests = Some((reached_tx, go_rx));
    })
    .await;
    (gw, reached, go)
}

/// Wait until a connection on `alpn` has ended and is held.
async fn reached(rx: &mut tokio::sync::mpsc::UnboundedReceiver<String>, alpn: &str) {
    loop {
        let got = tokio::time::timeout(WAIT, rx.recv())
            .await
            .unwrap()
            .unwrap();
        if got == alpn {
            return;
        }
    }
}

/// The `disconnect` line of the connection on `alpn`.
async fn disconnect(path: &std::path::Path, alpn: &str) -> super::gwlog::Entry {
    line_where(path, |e| {
        e.event == "disconnect" && e.get("alpn") == Some(alpn)
    })
    .await
}

// #357: the stop closes the connection, then the endpoint closes under it
// before its task writes its line. The transport then calls it an
// internal error (the endpoint's driver went); the line still says the
// gateway stopped it.
#[tokio::test(flavor = "multi_thread")]
async fn a_connection_the_stop_closed_says_stopping_whatever_the_transport_says_after() {
    let keep = tempfile::tempdir().unwrap();
    let path = keep.path().join("gateway.log");
    let (gw, _reached, go) = held(&path).await;
    let phone = Phone::new().await.unwrap();
    paired(&gw, &phone, "ses_1").await;
    let _c = gw.dial(&phone, REMOTE_ALPN).await;
    line_where(&path, |e| {
        e.event == "connect" && e.get("alpn") == Some("remote")
    })
    .await;
    // Stopped, its endpoint closed, before the connection's line.
    gw.stop().await;
    go.send(true).unwrap();
    let d = disconnect(&path, "remote").await;
    assert_eq!(d.get("end"), Some("stopping"), "{}", whole_log(&path));
    assert_eq!(d.get("code"), None, "{}", whole_log(&path));
    assert!(d.get("after").is_some(), "{}", whole_log(&path));
}

// #357: a pairing open when the gateway stops ends `stopping`, not with
// what its handler makes of the close.
#[tokio::test(flavor = "multi_thread")]
async fn a_pairing_open_when_the_gateway_stops_says_stopping() {
    let keep = tempfile::tempdir().unwrap();
    let path = keep.path().join("gateway.log");
    let (gw, _reached, go) = held(&path).await;
    let (_d, _code) = gw.dialog(Some("ses_1")).await;
    let p = Phone::new().await.unwrap();
    let _conn = gw.dial(&p, PAIR_ALPN).await;
    line_where(&path, |e| {
        e.event == "connect" && e.get("alpn") == Some("pair")
    })
    .await;
    gw.stop().await;
    go.send(true).unwrap();
    let d = disconnect(&path, "pair").await;
    assert_eq!(d.get("end"), Some("stopping"), "{}", whole_log(&path));
}

// #357: a connection whose handshake was done but whose `connect` line
// wasn't when the gateway began stopping ends `stopping` too.
#[tokio::test(flavor = "multi_thread")]
async fn a_connection_accepted_as_the_gateway_stops_says_stopping() {
    let keep = tempfile::tempdir().unwrap();
    let path = keep.path().join("gateway.log");
    let (reached_tx, mut accepted) = tokio::sync::mpsc::unbounded_channel();
    // Nothing waits until the pairing is made.
    let (go, go_rx) = tokio::sync::watch::channel(true);
    let p2 = path.clone();
    let gw = Gw::start(move |o| {
        o.log = Some(p2);
        o.accept_hold_for_tests = Some((reached_tx, go_rx));
    })
    .await;
    let phone = Phone::new().await.unwrap();
    paired(&gw, &phone, "ses_1").await;
    go.send(false).unwrap();
    let _c = gw.dial(&phone, REMOTE_ALPN).await;
    reached(&mut accepted, "remote").await;
    gw.stop().await;
    go.send(true).unwrap();
    let d = disconnect(&path, "remote").await;
    assert_eq!(d.get("end"), Some("stopping"), "{}", whole_log(&path));
    assert_eq!(d.get("code"), None, "{}", whole_log(&path));
}

// A connection's task that panics leaves nothing of it in the gateway's
// maps: no connection kept alive, no reason left for another.
#[tokio::test(flavor = "multi_thread")]
async fn a_connection_s_task_that_panics_leaves_no_entry_behind() {
    let keep = tempfile::tempdir().unwrap();
    let path = keep.path().join("gateway.log");
    let (reached_tx, mut held_rx) = tokio::sync::mpsc::unbounded_channel();
    let (go, go_rx) = tokio::sync::watch::channel(false);
    let p2 = path.clone();
    let gw = Gw::start(move |o| {
        o.log = Some(p2);
        o.disconnect_hold_for_tests = Some((reached_tx, go_rx));
        o.panic_after_hold_for_tests = true;
    })
    .await;
    let entries = gw.ready.entries_for_tests.clone();
    let phone = Phone::new().await.unwrap();
    paired(&gw, &phone, "ses_1").await;
    let _c = gw.dial(&phone, REMOTE_ALPN).await;
    line_where(&path, |e| {
        e.event == "connect" && e.get("alpn") == Some("remote")
    })
    .await;
    // Its `connect` line is written before its handler files it under its
    // device: revoked before that, no reason is recorded for it (the
    // handler finds the device unpaired and says `revoked` itself), so
    // the revoke waits for it to be filed (#402).
    until_true("the connection filed under its device", || {
        (entries.0)().conns >= 1
    })
    .await;
    // Revoked: a reason recorded, and the connection held before its line.
    revoke(&gw, &phone.id()).await;
    reached(&mut held_rx, "remote").await;
    let c = (entries.0)();
    assert!(c.live >= 1 && c.closed_why >= 1, "{c:?}");
    gw.stop().await;
    go.send(true).unwrap();
    let deadline = std::time::Instant::now() + WAIT;
    while ((entries.0)().live, (entries.0)().closed_why) != (0, 0) {
        assert!(
            std::time::Instant::now() < deadline,
            "left behind: {:?}",
            (entries.0)()
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// Wait until the gateway's per-connection counts are `want`.
async fn counts_become(gw: &Gw, want: super::gateway::CountsForTests) {
    let deadline = std::time::Instant::now() + WAIT;
    loop {
        let got = (gw.ready.entries_for_tests.0)();
        if got == want {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "counts: {got:?}, want {want:?}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// One connection from `phone` on `alpn` that the gateway logs, closed
/// by the device once it's in; its task then ends (by a panic, when the
/// gateway's options say so).
async fn one_connection(gw: &Gw, path: &std::path::Path, phone: &Phone, n: usize) {
    let c = gw.dial(phone, REMOTE_ALPN).await;
    let deadline = std::time::Instant::now() + WAIT;
    while entries(path)
        .iter()
        .filter(|e| e.event == "connect" && e.get("alpn") == Some("remote"))
        .count()
        < n
    {
        assert!(std::time::Instant::now() < deadline, "{}", whole_log(path));
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    c.close(0u32.into(), b"bye");
}

// #361: a connection's task that panics gives back its place in the
// count of open connections, so the connection limit isn't used up: with
// a limit of one, connection after connection panics and the next is
// still let in.
#[tokio::test(flavor = "multi_thread")]
async fn a_connection_s_task_that_panics_leaves_the_open_count_as_it_was() {
    let keep = tempfile::tempdir().unwrap();
    let path = keep.path().join("gateway.log");
    let (reached_tx, mut held_rx) = tokio::sync::mpsc::unbounded_channel();
    // Never held: each task panics as soon as its connection ends.
    let (_go, go_rx) = tokio::sync::watch::channel(true);
    let p2 = path.clone();
    let gw = Gw::start(move |o| {
        o.log = Some(p2);
        o.limits.connections = 1;
        o.disconnect_hold_for_tests = Some((reached_tx, go_rx));
        o.panic_after_hold_for_tests = true;
    })
    .await;
    let phone = Phone::new().await.unwrap();
    paired(&gw, &phone, "ses_1").await;
    let none = super::gateway::CountsForTests::default();
    counts_become(&gw, none).await;
    for n in 1..=3 {
        one_connection(&gw, &path, &phone, n).await;
        reached(&mut held_rx, "remote").await;
        counts_become(&gw, none).await;
    }
    // The limit isn't used up: the next is let in, not refused.
    let c = gw.dial(&phone, REMOTE_ALPN).await;
    let deadline = std::time::Instant::now() + WAIT;
    while entries(&path)
        .iter()
        .filter(|e| e.event == "connect" && e.get("alpn") == Some("remote"))
        .count()
        < 4
    {
        assert!(std::time::Instant::now() < deadline, "{}", whole_log(&path));
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(c.close_reason().is_none(), "{:?}", c.close_reason());
    let all = entries(&path);
    assert!(
        !all.iter().any(|e| e.event == "refused"),
        "{}",
        whole_log(&path)
    );
    assert_eq!(
        (gw.ready.entries_for_tests.0)().open,
        1,
        "{:?}",
        (gw.ready.entries_for_tests.0)()
    );
    gw.stop().await;
}

// #361: the normal paths count as before: one open while a connection
// lasts, none once it ends; a connection over the limit is refused and
// never counted; nothing is left in flight.
#[tokio::test(flavor = "multi_thread")]
async fn the_open_count_follows_connections_that_end_normally_or_are_refused() {
    let keep = tempfile::tempdir().unwrap();
    let path = keep.path().join("gateway.log");
    let p2 = path.clone();
    let gw = Gw::start(move |o| {
        o.log = Some(p2);
        o.limits.connections = 1;
    })
    .await;
    let counts = gw.ready.entries_for_tests.clone();
    let phone = Phone::new().await.unwrap();
    paired(&gw, &phone, "ses_1").await;
    let none = super::gateway::CountsForTests::default();
    counts_become(&gw, none).await;
    let first = gw.dial(&phone, REMOTE_ALPN).await;
    line_where(&path, |e| {
        e.event == "connect" && e.get("alpn") == Some("remote")
    })
    .await;
    let one = super::gateway::CountsForTests {
        live: 1,
        conns: 1,
        open: 1,
        ..none
    };
    counts_become(&gw, one).await;
    // Over the limit: refused, never counted.
    let stranger = Phone::new().await.unwrap();
    let c = gw.dial(&stranger, REMOTE_ALPN).await;
    assert_eq!(phone::close_code(&c).await, Some(close::STOPPING as u64));
    counts_become(&gw, one).await;
    // An unpaired device under the limit: counted while its task runs,
    // then given back.
    first.close(0u32.into(), b"bye");
    disconnect(&path, "remote").await;
    counts_become(&gw, none).await;
    let c = gw.dial(&stranger, REMOTE_ALPN).await;
    assert_eq!(phone::close_code(&c).await, Some(close::UNPAIRED as u64));
    counts_become(&gw, none).await;
    // A device closing normally, again and again, leaves the count at
    // nought each time.
    for n in 2..=3 {
        one_connection(&gw, &path, &phone, n).await;
        counts_become(&gw, none).await;
    }
    assert_eq!((counts.0)(), none);
    gw.stop().await;
    let ends = entries(&path)
        .iter()
        .filter(|e| e.event == "disconnect" && e.get("alpn") == Some("remote"))
        .count();
    assert_eq!(ends, 3, "{}", whole_log(&path));
}

// #357: a device that closed first is the reason, though the gateway
// stops before the line: neither the stop nor the endpoint's end under it
// takes the device's close away, nor its code.
#[tokio::test(flavor = "multi_thread")]
async fn a_device_that_closed_says_so_when_the_gateway_stops_before_its_line() {
    let keep = tempfile::tempdir().unwrap();
    let path = keep.path().join("gateway.log");
    let (gw, mut held_rx, go) = held(&path).await;
    let phone = Phone::new().await.unwrap();
    paired(&gw, &phone, "ses_1").await;
    let c = gw.dial(&phone, REMOTE_ALPN).await;
    line_where(&path, |e| {
        e.event == "connect" && e.get("alpn") == Some("remote")
    })
    .await;
    c.close(7u32.into(), b"bye");
    reached(&mut held_rx, "remote").await;
    gw.stop().await;
    go.send(true).unwrap();
    let d = disconnect(&path, "remote").await;
    assert_eq!(
        d.get("end"),
        Some("closed_by_device"),
        "{}",
        whole_log(&path)
    );
    assert_eq!(d.get("code"), Some("7"), "{}", whole_log(&path));
}

// #357: a pairing that had failed is still `pairing_failed` when the
// gateway stops before its line.
#[tokio::test(flavor = "multi_thread")]
async fn a_failed_pairing_says_so_when_the_gateway_stops_before_its_line() {
    let keep = tempfile::tempdir().unwrap();
    let path = keep.path().join("gateway.log");
    let (gw, mut held_rx, go) = held(&path).await;
    let (_d, code) = gw.dialog(Some("ses_1")).await;
    let p = Phone::new().await.unwrap();
    let conn = gw.dial(&p, PAIR_ALPN).await;
    let wrong = if code.starts_with('0') { "1" } else { "0" }.repeat(code.len());
    let r = phone::claim(&conn, &body(&wrong)).await.unwrap();
    assert_ne!(r.status, 200, "{:?}", r.body);
    drop(conn);
    reached(&mut held_rx, "pair").await;
    gw.stop().await;
    go.send(true).unwrap();
    let d = disconnect(&path, "pair").await;
    assert_eq!(d.get("end"), Some("pairing_failed"), "{}", whole_log(&path));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_paired_device_over_the_connection_limit_gets_a_refused_line() {
    let keep = tempfile::tempdir().unwrap();
    let path = keep.path().join("gateway.log");
    let p2 = path.clone();
    let gw = Gw::start(move |o| {
        o.log = Some(p2);
        o.limits.connections = 1;
    })
    .await;
    let phone = Phone::new().await.unwrap();
    paired(&gw, &phone, "ses_1").await;
    let _first = gw.dial(&phone, REMOTE_ALPN).await;
    line_where(&path, |e| {
        e.event == "connect" && e.get("alpn") == Some("remote")
    })
    .await;
    let second = Phone::with_key(phone.endpoint.secret_key().clone())
        .await
        .unwrap();
    let c = gw.dial(&second, REMOTE_ALPN).await;
    assert_eq!(phone::close_code(&c).await, Some(close::STOPPING as u64));
    let r = line_where(&path, |e| e.event == "refused").await;
    assert_eq!(r.get("why"), Some("too_many"));
    assert_eq!(r.get("id"), Some(super::gwlog::short(&phone.id()).as_str()));
    // A stranger over the limit is only counted.
    let stranger = Phone::new().await.unwrap();
    let c = gw.dial(&stranger, REMOTE_ALPN).await;
    assert_eq!(phone::close_code(&c).await, Some(close::STOPPING as u64));
    gw.stop().await;
    let all = entries(&path);
    assert_eq!(all.iter().filter(|e| e.event == "refused").count(), 1);
    let sum = all.iter().find(|e| e.event == "refusals").unwrap();
    assert_eq!(sum.get("too_many"), Some("1"), "{sum:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_app_on_another_protocol_is_counted_as_a_protocol_mismatch() {
    let keep = tempfile::tempdir().unwrap();
    let path = keep.path().join("gateway.log");
    let p2 = path.clone();
    let gw = Gw::start(move |o| o.log = Some(p2)).await;
    let p = Phone::new().await.unwrap();
    let r = tokio::time::timeout(
        WAIT,
        p.connect(gw.id(), &gw.ready.addrs, b"telchar/remote/0"),
    )
    .await
    .unwrap();
    if let Ok(c) = r {
        // Let in by TLS, then closed for its protocol.
        let _ = phone::close_code(&c).await;
    }
    // A full connection after it: by its end, the gateway has long
    // counted the failed one.
    let q = Phone::new().await.unwrap();
    let c = gw.dial(&q, PAIR_ALPN).await;
    assert_eq!(phone::close_code(&c).await, Some(close::NO_CODE as u64));
    gw.stop().await;
    let sum = line_where(&path, |e| e.event == "refusals").await;
    assert_eq!(sum.get("protocol_mismatch"), Some("1"), "{sum:?}");
    assert_eq!(sum.get("tls_failed"), Some("0"), "{sum:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn unreadable_pairings_log_each_key_without_crashing_or_leaking() {
    let keep = tempfile::tempdir().unwrap();
    let path = keep.path().join("gateway.log");
    let p2 = path.clone();
    let gw = Gw::start(move |o| o.log = Some(p2)).await;
    let db = rusqlite::Connection::open(&gw.db).unwrap();
    db.execute_batch("ALTER TABLE devices RENAME TO devices_gone")
        .unwrap();
    let a = Phone::new().await.unwrap();
    let b = Phone::new().await.unwrap();
    for p in [&a, &a, &b] {
        let c = gw.dial(p, REMOTE_ALPN).await;
        // "Try again", not "not paired": the app keeps the machine.
        assert_eq!(phone::close_code(&c).await, Some(close::STOPPING as u64));
    }
    // Still serving.
    let c = gw.dial(&a, PAIR_ALPN).await;
    assert_eq!(phone::close_code(&c).await, Some(close::NO_CODE as u64));
    gw.stop().await;
    let all = entries(&path);
    let refused: Vec<_> = all.iter().filter(|e| e.event == "refused").collect();
    assert_eq!(refused.len(), 2, "one a minute per key: {all:#?}");
    assert!(refused
        .iter()
        .all(|e| e.get("why") == Some("pairings_unreadable")));
    // The one past its key's line is counted, not lost; nothing else is.
    let sum = all.iter().find(|e| e.event == "refusals").unwrap();
    assert_eq!(sum.get("pairings_unreadable"), Some("1"), "{sum:?}");
    assert_eq!(sum.get("unknown_key"), Some("0"), "{sum:?}");
    let text = super::gwlog::read_all(&path).join("\n");
    for p in [&a, &b] {
        assert!(text.contains(&super::gwlog::short(&p.id())), "{text}");
        assert!(!text.contains(&p.id()), "{text}");
    }
    assert!(
        !text.contains("devices_gone") && !text.contains("no such table"),
        "{text}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn the_gateway_drops_lines_past_30_days_when_it_starts() {
    let keep = tempfile::tempdir().unwrap();
    let path = keep.path().join("gateway.log");
    let old = super::gwlog::format(
        chrono::Utc::now() - chrono::Duration::days(31),
        "connect",
        &[("id", "aaaaaaaaaa".into())],
    );
    let recent = super::gwlog::format(
        chrono::Utc::now() - chrono::Duration::days(29),
        "connect",
        &[("id", "bbbbbbbbbb".into())],
    );
    std::fs::write(super::gwlog::older(&path), format!("{old}\n")).unwrap();
    std::fs::write(&path, format!("{old}\n{recent}\n")).unwrap();
    let p2 = path.clone();
    let gw = Gw::start(move |o| o.log = Some(p2)).await;
    gw.stop().await;
    let text = super::gwlog::read_all(&path).join("\n");
    assert!(!text.contains("aaaaaaaaaa"), "{text}");
    assert!(text.contains("bbbbbbbbbb"), "{text}");
    assert!(!super::gwlog::older(&path).exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_pairing_with_no_claim_made_ends_pairing_failed() {
    let keep = tempfile::tempdir().unwrap();
    let path = keep.path().join("gateway.log");
    let p2 = path.clone();
    let gw = Gw::start(move |o| o.log = Some(p2)).await;
    let (_d, code) = gw.dialog(Some("ses_1")).await;
    let p = Phone::new().await.unwrap();
    let conn = gw.dial(&p, PAIR_ALPN).await;
    let wrong = if code.starts_with('0') { "1" } else { "0" }.repeat(code.len());
    let r = phone::claim(&conn, &body(&wrong)).await.unwrap();
    assert_ne!(r.status, 200, "{:?}", r.body);
    drop(conn);
    let d = line_where(&path, |e| {
        e.event == "disconnect" && e.get("alpn") == Some("pair")
    })
    .await;
    assert_eq!(d.get("end"), Some("pairing_failed"), "{d:?}");
    gw.stop().await;
}

/// Settings that read but don't parse still stop the gateway, as before
/// #413: only a read that fails for the moment leaves it running (that's
/// the out-of-descriptors test below).
#[tokio::test(flavor = "multi_thread")]
async fn settings_that_wont_parse_still_stop_the_gateway() {
    let cfg = tempfile::tempdir().unwrap();
    let file = cfg.path().join("telchar.json");
    std::fs::write(&file, r#"{"remote": {"enabled": true}}"#).unwrap();
    let dir = cfg.path().to_path_buf();
    let gw = Gw::start(move |o| o.config_dir = Some(dir)).await;
    let log = gw.dir.parent().unwrap().join("gateway.log");
    std::fs::write(&file, r#"{"remote": {"enabled": "#).unwrap();
    tokio::time::timeout(WAIT, gw.task)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let stopped = line_where(&log, |e| e.event == "stopped").await;
    let why = stopped.get("why").unwrap_or_default();
    assert!(why.starts_with("the settings couldn't be read: "), "{why}");
    assert!(!entries(&log)
        .iter()
        .any(|e| e.event == "settings_unreadable"));
}

/// Which failed reads leave the gateway running: out of descriptors or
/// memory, or interrupted; not a missing, forbidden or wrong file.
#[test]
fn only_a_passing_read_failure_is_transient() {
    use super::settings::LoadError;
    let read = |e: std::io::Error| LoadError::Read("telchar.json".into(), e).transient();
    for errno in [
        libc::EMFILE,
        libc::ENFILE,
        libc::EINTR,
        libc::EAGAIN,
        libc::ENOMEM,
    ] {
        assert!(read(std::io::Error::from_raw_os_error(errno)), "{errno}");
    }
    assert!(read(std::io::ErrorKind::Interrupted.into()));
    for errno in [libc::ENOENT, libc::EACCES, libc::EISDIR, libc::EIO] {
        assert!(!read(std::io::Error::from_raw_os_error(errno)), "{errno}");
    }
    assert!(!LoadError::Invalid("telchar.json: expected a value".into()).transient());
}

/// The gateway's soft limit on open files is raised towards the cap, never
/// past its hard limit, and never lowered.
#[test]
fn the_files_limit_is_raised_never_lowered() {
    assert_eq!(gateway::files_target(256, u64::MAX, 4096), Some(4096));
    assert_eq!(gateway::files_target(256, 1024, 4096), Some(1024));
    assert_eq!(gateway::files_target(256, 256, 4096), None);
    assert_eq!(gateway::files_target(4096, 8192, 4096), None);
    assert_eq!(gateway::files_target(10240, u64::MAX, 4096), None);
    // A gateway asks for as many as it may (#438): on macOS OPEN_MAX.
    assert_eq!(
        gateway::files_target(256, u64::MAX, gateway::FILES_LIMIT),
        Some(gateway::FILES_LIMIT)
    );
    #[cfg(target_os = "macos")]
    assert_eq!(gateway::FILES_LIMIT, 10240);
}

/// Out of file descriptors (#413), in a child process of its own so the
/// tests' own limit is never touched: the settings can't be read, yet the
/// gateway keeps running (logging it once), and a control connection it
/// can't accept doesn't make it spin; it lets its descriptor reserve go,
/// and takes it back once descriptors are back (#438); it reads the
/// settings again then; out of them once more and asked to stop, it
/// stops, and its `stopped` line is in the log.
#[test]
fn out_of_file_descriptors_the_gateway_runs_on_and_logs_its_stop() {
    const NAME: &str =
        "remote::remote_tests::out_of_file_descriptors_the_gateway_runs_on_and_logs_its_stop";
    const CHILD: &str = "TELCHAR_TEST_EMFILE_CHILD";
    if std::env::var_os(CHILD).is_some() {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap()
            .block_on(out_of_descriptors_child());
        println!("CHILD-OK");
        return;
    }
    in_child(NAME, CHILD);
}

/// Out of file descriptors on macOS, the interfaces' localized names (what
/// netdev falls back to when it can't open the SystemConfiguration file,
/// as iroh's network monitor has it do) are read without a crash once a
/// gateway has started (#438). Without the warm-up at its start, this
/// child dies of SIGSEGV.
#[cfg(target_os = "macos")]
#[test]
fn out_of_file_descriptors_the_interface_names_dont_crash() {
    const NAME: &str =
        "remote::remote_tests::out_of_file_descriptors_the_interface_names_dont_crash";
    const CHILD: &str = "TELCHAR_TEST_EMFILE_SC_CHILD";
    if std::env::var_os(CHILD).is_some() {
        super::fds::start();
        let (_, hard) = gateway::files_limit().unwrap();
        let low = libc::rlimit {
            rlim_cur: 128,
            rlim_max: hard as libc::rlim_t,
        };
        // SAFETY: setrlimit only reads the struct; this is the child process.
        assert_eq!(unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &low) }, 0);
        let taken = std::sync::Mutex::new(Vec::new());
        Exhaust::take_all(&taken);
        // The reserve's descriptors let go, and taken too, as anything
        // else out of them would.
        assert!(super::fds::reserve().release("test"));
        Exhaust::take_all(&taken);
        assert!(std::fs::File::open("/dev/null").is_err());
        for _ in 0..3 {
            assert!(super::fds::sc::interface_names() > 0);
        }
        drop(taken);
        println!("CHILD-OK");
        return;
    }
    in_child(NAME, CHILD);
}

/// Run the test `name` again in a child process with `var` set, and check
/// it passed: its exit status is in the failure (a crash shows as a signal).
fn in_child(name: &str, var: &str) {
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", name, "--nocapture", "--test-threads=1"])
        .env(var, "1")
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    // Read as it comes, so a chatty child never blocks on a full pipe.
    let drain = |mut r: Box<dyn std::io::Read + Send>| {
        std::thread::spawn(move || {
            let mut out = String::new();
            let _ = r.read_to_string(&mut out);
            out
        })
    };
    let stdout = drain(Box::new(child.stdout.take().unwrap()));
    let stderr = drain(Box::new(child.stderr.take().unwrap()));
    let until = std::time::Instant::now() + Duration::from_secs(120);
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if std::time::Instant::now() > until {
            let _ = child.kill();
            let _ = child.wait();
            panic!(
                "the child took too long: {}{}",
                stdout.join().unwrap(),
                stderr.join().unwrap()
            );
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    let (text, err) = (stdout.join().unwrap(), stderr.join().unwrap());
    assert!(status.success(), "{status}: {text}{err}");
    assert!(text.contains("CHILD-OK"), "{text}{err}");
}

/// Takes every descriptor left, and each one let go as soon as it's free
/// (every millisecond), until it's dropped: as the network's sockets did.
struct Exhaust {
    taken: std::sync::Arc<std::sync::Mutex<Vec<std::fs::File>>>,
    done: std::sync::Arc<std::sync::atomic::AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Exhaust {
    fn take_all(taken: &std::sync::Mutex<Vec<std::fs::File>>) {
        loop {
            match std::fs::File::open("/dev/null") {
                Ok(f) => taken.lock().unwrap().push(f),
                Err(e) => {
                    assert_eq!(e.raw_os_error(), Some(libc::EMFILE), "{e}");
                    break;
                }
            }
            assert!(taken.lock().unwrap().len() < 4096, "the limit didn't hold");
        }
    }

    fn start() -> Exhaust {
        let taken = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        Exhaust::take_all(&taken);
        let thread = std::thread::spawn({
            let (taken, done) = (taken.clone(), done.clone());
            move || {
                while !done.load(std::sync::atomic::Ordering::SeqCst) {
                    Exhaust::take_all(&taken);
                    std::thread::sleep(Duration::from_millis(1));
                }
            }
        });
        Exhaust {
            taken,
            done,
            thread: Some(thread),
        }
    }
}

impl Drop for Exhaust {
    fn drop(&mut self) {
        self.done.store(true, std::sync::atomic::Ordering::SeqCst);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
        self.taken.lock().unwrap().clear();
    }
}

async fn out_of_descriptors_child() {
    // Raised as a gateway raises its own, then brought low to run out soon.
    let (soft, hard) = gateway::files_limit().unwrap();
    let raised = gateway::raise_files_limit(gateway::FILES_LIMIT).unwrap();
    assert_eq!(raised, soft.max(hard.min(gateway::FILES_LIMIT)));
    let low = libc::rlimit {
        rlim_cur: 256,
        rlim_max: hard as libc::rlim_t,
    };
    // SAFETY: setrlimit only reads the struct; this is the child process.
    assert_eq!(unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &low) }, 0);

    let cfg = tempfile::tempdir().unwrap();
    std::fs::write(
        cfg.path().join("telchar.json"),
        r#"{"remote": {"enabled": true}}"#,
    )
    .unwrap();
    let dir = cfg.path().to_path_buf();
    let gw = Gw::start(move |o| o.config_dir = Some(dir)).await;
    let log = gw.dir.parent().unwrap().join("gateway.log");
    // A socket made while there are descriptors, to connect with later.
    // SAFETY: a new socket this process owns, closed below.
    let client = unsafe { libc::socket(libc::AF_UNIX, libc::SOCK_STREAM, 0) };
    assert!(client >= 0);

    let out = Exhaust::start();
    let e = super::settings::load_checked(cfg.path()).unwrap_err();
    assert!(
        e.transient() && e.to_string().contains("Too many open files"),
        "{e}"
    );
    // A control connection it can't accept: it waits between tries.
    let errors = gw.ready.accept_errors_for_tests.clone();
    {
        let path = gw.dir.join(super::SOCKET);
        // SAFETY: all zeroes is a valid sockaddr_un.
        let mut addr: libc::sockaddr_un = unsafe { std::mem::zeroed() };
        addr.sun_family = libc::AF_UNIX as libc::sa_family_t;
        let bytes = path.as_os_str().as_encoded_bytes();
        assert!(bytes.len() < addr.sun_path.len());
        for (d, b) in addr.sun_path.iter_mut().zip(bytes) {
            *d = *b as libc::c_char;
        }
        // SAFETY: connect with an address of the size given.
        let r = unsafe {
            libc::connect(
                client,
                &addr as *const libc::sockaddr_un as *const libc::sockaddr,
                std::mem::size_of::<libc::sockaddr_un>() as libc::socklen_t,
            )
        };
        assert_eq!(r, 0, "{}", std::io::Error::last_os_error());
    }
    // Several settings checks, all failing, and a second of failed accepts.
    tokio::time::sleep(gateway::SETTINGS_EVERY * 3).await;
    assert!(!gw.task.is_finished(), "the gateway stopped");
    // It let its reserve go (#438). (The log can't be read till there
    // are descriptors again.)
    until_true("the reserve was let go", || {
        super::fds::reserve().released()
    })
    .await;
    assert_eq!(super::fds::reserve().held(), 0);
    let before = errors.load(std::sync::atomic::Ordering::SeqCst);
    assert!(before >= 1, "the connection was never tried");
    tokio::time::sleep(Duration::from_secs(1)).await;
    let in_a_second = errors.load(std::sync::atomic::Ordering::SeqCst) - before;
    // One try every ACCEPT_PAUSE (100 ms): about 10, never thousands.
    assert!(
        in_a_second <= 15,
        "{in_a_second} failed accepts in a second"
    );
    // SAFETY: the socket made above.
    unsafe { libc::close(client) };

    // Descriptors back: the reserve taken back, and the settings read
    // again.
    drop(out);
    line_where(&log, |e| e.event == "fd_reserve_retaken").await;
    assert_eq!(super::fds::reserve().held(), super::fds::RESERVE);
    line_where(&log, |e| e.event == "settings_read").await;
    assert!(!gw.task.is_finished(), "the gateway stopped");

    // Out of them again, and stopped while still out of them.
    let out = Exhaust::start();
    let _ = gw.ready.stop.send(true);
    let stopped = tokio::time::timeout(WAIT, gw.task).await;
    drop(out);
    stopped.unwrap().unwrap().unwrap();

    let lines = entries(&log);
    // Each change of the reserve logged once: let go before it was taken
    // back.
    let changes: Vec<_> = lines
        .iter()
        .filter(|e| e.event.starts_with("fd_reserve_"))
        .map(|e| e.event.as_str())
        .collect();
    assert_eq!(
        changes[..2],
        ["fd_reserve_released", "fd_reserve_retaken"],
        "{lines:?}"
    );
    let released = lines
        .iter()
        .find(|e| e.event == "fd_reserve_released")
        .unwrap();
    assert!(
        released
            .get("why")
            .is_some_and(|w| w.contains("Too many open files")),
        "{released:?}"
    );
    let unreadable: Vec<_> = lines
        .iter()
        .filter(|e| e.event == "settings_unreadable")
        .collect();
    assert!(!unreadable.is_empty(), "{lines:?}");
    assert!(
        unreadable[0]
            .get("why")
            .is_some_and(|w| w.contains("Too many open files")),
        "{lines:?}"
    );
    let stopped = lines.iter().find(|e| e.event == "stopped");
    assert_eq!(
        stopped.and_then(|e| e.get("why")),
        Some("asked to stop"),
        "{lines:?}"
    );
    let started = lines.iter().find(|e| e.event == "started").unwrap();
    assert_eq!(started.get("files"), Some("256"), "{started:?}");
}

// #427: macOS deletes files in the per-user temporary folder nothing has
// used for 3 days, a running gateway's included.

/// Set `path`'s access and modification times to `t`, by path (a socket
/// can't be opened).
fn set_times(path: &std::path::Path, t: std::time::SystemTime) {
    use std::os::unix::ffi::OsStrExt;
    let d = t.duration_since(std::time::UNIX_EPOCH).unwrap();
    let ts = libc::timespec {
        tv_sec: d.as_secs() as libc::time_t,
        tv_nsec: 0,
    };
    let c = std::ffi::CString::new(path.as_os_str().as_bytes()).unwrap();
    // SAFETY: a valid path and two timespecs.
    let r = unsafe { libc::utimensat(libc::AT_FDCWD, c.as_ptr(), [ts, ts].as_ptr(), 0) };
    assert_eq!(r, 0, "{}", std::io::Error::last_os_error());
}

/// Wait until `ok` holds, or fail saying `what`.
async fn until_true(what: &str, mut ok: impl FnMut() -> bool) {
    let deadline = std::time::Instant::now() + WAIT;
    while !ok() {
        assert!(std::time::Instant::now() < deadline, "{what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

fn log_has(gw: &Gw, event: &str) -> usize {
    let log = gw.dir.parent().unwrap().join("gateway.log");
    std::fs::read_to_string(log)
        .unwrap_or_default()
        .lines()
        .filter(|l| l.split(' ').nth(1) == Some(event))
        .count()
}

/// The gateway writes its pid into its lock, and keeps its files' times
/// fresh (the lock's through the descriptor it holds), so they never look
/// unused for 3 days.
#[tokio::test(flavor = "multi_thread")]
async fn a_running_gateway_keeps_its_files_fresh() {
    use std::time::SystemTime;
    let gw = Gw::start(|o| o.fresh_every = Duration::from_millis(100)).await;
    assert_eq!(
        std::fs::read_to_string(gw.dir.join(super::LOCK))
            .unwrap()
            .trim(),
        std::process::id().to_string()
    );
    assert_eq!(super::holder::lock_pid(&gw.dir), Some(std::process::id()));
    let old = SystemTime::now() - Duration::from_secs(4 * 24 * 3600);
    let names = [super::LOCK, super::REGISTRATION, super::SOCKET];
    for n in names {
        set_times(&gw.dir.join(n), old);
    }
    let reg = control::read_registration(&gw.dir).unwrap();
    let recent = old + Duration::from_secs(3600);
    let fresh = |n: &str| {
        let m = std::fs::symlink_metadata(gw.dir.join(n)).unwrap();
        m.accessed().unwrap() > recent && m.modified().unwrap() > recent
    };
    until_true("refreshed", || names.iter().all(|n| fresh(n))).await;
    // Only touched: the same registration, nothing restored.
    assert_eq!(control::read_registration(&gw.dir).unwrap(), reg);
    assert_eq!(log_has(&gw, "registration_restored"), 0);
    assert!(control::status(&gw.dir).await.is_some());
}

/// A gateway whose registration was deleted, or replaced by one that isn't
/// its own, while it still holds the lock writes its own again within a
/// tick, and says so in its log; `status` finds it again. A control socket
/// that was deleted is bound again.
#[tokio::test(flavor = "multi_thread")]
async fn a_deleted_registration_or_socket_is_put_back() {
    use std::os::unix::fs::MetadataExt;
    let gw = Gw::start(|o| o.fresh_every = Duration::from_millis(100)).await;
    let reg = control::read_registration(&gw.dir).unwrap();
    std::fs::remove_file(gw.dir.join(super::REGISTRATION)).unwrap();
    assert!(control::status(&gw.dir).await.is_none());
    until_true("restored", || control::read_registration(&gw.dir).is_ok()).await;
    assert_eq!(control::read_registration(&gw.dir).unwrap(), reg);
    let m = std::fs::metadata(gw.dir.join(super::REGISTRATION)).unwrap();
    assert_eq!(m.mode() & 0o777, 0o600);
    assert_eq!(control::status(&gw.dir).await.unwrap().pid, reg.pid);
    until_true("registration_restored logged", || {
        log_has(&gw, "registration_restored") == 1
    })
    .await;
    // Another token in its place: this gateway holds the lock, so its own
    // goes back.
    let other = control::Registration {
        token: "someone-else".into(),
        ..reg.clone()
    };
    crate::paths::write_private(
        &gw.dir.join(super::REGISTRATION),
        &serde_json::to_vec(&other).unwrap(),
    )
    .unwrap();
    until_true("its own again", || {
        control::read_registration(&gw.dir).is_ok_and(|r| r.token == reg.token)
    })
    .await;
    until_true("registration_restored logged", || {
        log_has(&gw, "registration_restored") == 2
    })
    .await;
    // The socket at its path may have been the other gateway's: bound
    // again too.
    until_true("socket rebound", || log_has(&gw, "socket_restored") == 1).await;
    // The socket.
    std::fs::remove_file(gw.dir.join(super::SOCKET)).unwrap();
    until_true("socket back", || gw.dir.join(super::SOCKET).exists()).await;
    let deadline = std::time::Instant::now() + WAIT;
    while control::status(&gw.dir).await.is_none() {
        assert!(std::time::Instant::now() < deadline, "no answer");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(log_has(&gw, "socket_restored"), 2);
    // The lock file: a new one, taken, with its pid.
    std::fs::remove_file(gw.dir.join(super::LOCK)).unwrap();
    until_true("lock back", || {
        super::holder::lock_pid(&gw.dir) == Some(std::process::id())
    })
    .await;
    // The pid goes into the new lock before the log line is written.
    until_true("lock_restored logged", || {
        log_has(&gw, "lock_restored") == 1
    })
    .await;
    let f = std::fs::File::open(gw.dir.join(super::LOCK)).unwrap();
    assert!(!crate::daemon::fs::try_lock(&f), "the new lock is held");
}

/// A process holding the gateway's lock (here a child that isn't a
/// gateway) with no registration: `ensure` doesn't say "still shutting
/// down", and doesn't touch it, since it isn't verifiably this folder's
/// gateway: it names its pid and how to stop it.
#[tokio::test(flavor = "multi_thread")]
async fn ensure_names_a_lock_holder_it_cant_verify_and_leaves_it_alone() {
    use std::io::BufRead;
    let tmp = tempfile::tempdir_in("/tmp").unwrap();
    let dir = tmp.path().canonicalize().unwrap().join("run");
    crate::daemon::fs::secure_dir(&dir).unwrap();
    let lock = dir.join(super::LOCK);
    crate::paths::write_private(&lock, b"").unwrap();
    struct Kill(std::process::Child);
    impl Drop for Kill {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    // Holds the lock as a gateway would, writing its pid, then waits.
    let mut child = Kill(
        std::process::Command::new("perl")
            .args([
                "-e",
                r#"use Fcntl qw(:flock); open(my $f, "+<", $ARGV[0]) or die; flock($f, LOCK_EX) or die; truncate($f, 0); syswrite($f, "$$\n"); syswrite(STDOUT, "locked\n"); sleep 60;"#,
            ])
            .arg(&lock)
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let mut line = String::new();
    std::io::BufReader::new(child.0.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    assert_eq!(line, "locked\n");
    let pid = child.0.id();
    let launch = control::Launch {
        program: PathBuf::from("/nonexistent/telchar"),
        version: "9.9.9".into(),
        log: Some(dir.parent().unwrap().join("gateway.log")),
        replace_age: Duration::ZERO,
    };
    let e = control::ensure(&dir, &launch)
        .await
        .unwrap_err()
        .to_string();
    assert!(!e.contains("shutting down"), "{e}");
    for want in [
        format!("The lock names pid {pid}, which may be stale"),
        format!("`lsof {}`", lock.display()),
        "registration (remote.json) is gone".into(),
        "can't be verified as a Telchar gateway".into(),
        "nothing was stopped".into(),
    ] {
        assert!(e.contains(&want), "{want}: {e}");
    }
    // No kill command for a pid nobody verified.
    assert!(!e.contains("`kill"), "{e}");
    // Left alone, and nothing noted as replaced.
    assert!(child.0.try_wait().unwrap().is_none(), "it was signalled");
    let log =
        std::fs::read_to_string(dir.parent().unwrap().join("gateway.log")).unwrap_or_default();
    assert!(!log.contains("replaced_unreachable"), "{log}");
}

#[test]
fn the_stuck_message_says_what_to_do() {
    use control::{stuck_message, Stuck};
    let dir = std::path::Path::new("/tmp/x/telchar-remote-501");
    let m = stuck_message(dir, false, Stuck::Unverified(None));
    assert!(
        m.contains("lsof /tmp/x/telchar-remote-501/remote.lock"),
        "{m}"
    );
    assert!(m.contains("registration (remote.json) is gone"), "{m}");
    let m = stuck_message(dir, false, Stuck::Unverified(Some(7)));
    assert!(m.contains("may be stale") && !m.contains("`kill"), "{m}");
    let m = stuck_message(dir, true, Stuck::Unstoppable(7));
    assert!(m.contains("`kill -9 7`"), "{m}");
    assert!(!m.contains("remote.json"), "{m}");
    let m = stuck_message(dir, false, Stuck::Starting(7));
    assert!(
        m.contains("may still be starting") && !m.contains("`kill"),
        "{m}"
    );
    let m = stuck_message(dir, true, Stuck::Registered(7));
    assert!(m.contains("is registered") && m.contains("`kill 7`"), "{m}");
}

/// A gateway that holds the lock but doesn't answer is stopped only when
/// nothing can reach it (no registration, or one naming another process)
/// or it's older than this Telchar; never one registered at this version
/// or a newer one (no war between versions, and a busy gateway isn't
/// killed), and never one that may still be starting.
#[test]
fn only_a_gateway_nothing_can_reach_or_an_older_one_is_replaced() {
    use control::{verdict, Registration, Verdict};
    let reg = |pid: u32, version: &str| Registration {
        pid,
        protocol: control::PROTOCOL,
        version: version.into(),
        token: "t".into(),
        node_id: "n".into(),
        started: 0,
    };
    let old = Some(Duration::from_secs(3600));
    let age = Duration::from_secs(30);
    let v = "1.2.0";
    assert_eq!(verdict(None, &[(7, old)], v, age), Verdict::Replace);
    assert_eq!(
        verdict(Some(&reg(8, v)), &[(7, old)], v, age),
        Verdict::Replace
    );
    assert_eq!(
        verdict(Some(&reg(7, "1.1.0")), &[(7, old)], v, age),
        Verdict::Replace
    );
    for same_or_newer in ["1.2.0", "1.3.0", "2.0.0"] {
        assert_eq!(
            verdict(Some(&reg(7, same_or_newer)), &[(7, old)], v, age),
            Verdict::Registered(7),
            "{same_or_newer}"
        );
    }
    // Younger than the age: left to finish starting, registered or not.
    let young = Some(Duration::from_secs(5));
    assert_eq!(verdict(None, &[(7, young)], v, age), Verdict::Starting(7));
    assert_eq!(
        verdict(Some(&reg(8, "0.1.0")), &[(9, old), (7, young)], v, age),
        Verdict::Starting(7)
    );
    // An age that can't be read counts as old.
    assert_eq!(verdict(None, &[(7, None)], v, age), Verdict::Replace);
}
