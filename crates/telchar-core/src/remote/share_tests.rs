//! Sharing a file from a phone (D105) end to end, in process: the gateway
//! on loopback iroh with relays off, the scripted owner of
//! [`super::control_tests`], fake device keys and a session store on disk.

use super::control_tests::{code, post, send, Owner};
use super::phone::{self, Phone};
use super::shares::{hex, Limits, CHUNK};
use super::watch_tests::{get, instant, W, WAIT};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

pub(super) fn session_in(w: &W, id: &str, folder: &Path) {
    let now = crate::store::now();
    w.sessions()
        .create(&crate::store::Info {
            id: id.into(),
            directory: folder.display().to_string(),
            title: Some(format!("title of {id}")),
            agent: "build".into(),
            model: "m/x".into(),
            parent_id: None,
            created: now,
            updated: now,
            usage: Default::default(),
        })
        .unwrap();
}

pub(super) async fn put(
    c: &iroh::endpoint::Connection,
    session: &str,
    uid: &str,
    offset: usize,
    body: &[u8],
) -> super::http::Response {
    tokio::time::timeout(
        WAIT,
        phone::request(
            c,
            "PUT",
            &format!("/v1/sessions/{session}/uploads/{uid}?offset={offset}"),
            &[],
            body,
        ),
    )
    .await
    .unwrap()
    .unwrap()
}

pub(super) fn begin_body(name: &str, bytes: &[u8]) -> Value {
    json!({"name": name, "size": bytes.len(), "sha256": hex(&Sha256::digest(bytes))})
}

/// Every key the published schema's definition `def` requires is in `v`
/// (the variant of a `oneOf` whose `complete` matches, for `share`).
fn matches_schema(def: &str, v: &Value) {
    let schema: Value =
        serde_json::from_str(include_str!("../../../../docs/remote-protocol.schema.json")).unwrap();
    let d = &schema["$defs"][def];
    let d = match d["oneOf"].as_array() {
        Some(all) => all
            .iter()
            .find(|o| o["properties"]["complete"]["const"] == v["complete"])
            .unwrap_or_else(|| panic!("{def}: no variant for {v}")),
        None => d,
    };
    for k in d["required"].as_array().unwrap() {
        assert!(v.get(k.as_str().unwrap()).is_some(), "{def}: {k} in {v}");
    }
}

fn mode(p: &Path) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(p).unwrap().permissions().mode() & 0o777
}

pub(super) fn pdf(n: usize) -> Vec<u8> {
    let mut b = b"%PDF-1.7\n".to_vec();
    b.extend((0..n.saturating_sub(9)).map(|i| (i % 241) as u8));
    b
}

/// A phone shares a file in pieces: a piece sent twice is 409 with the
/// right offset, a piece over 1 MiB is refused from its head, a cut piece
/// writes nothing, the upload survives a gateway restart and resumes, and
/// the finished file is in the session's shared folder, owner-only, where
/// the phone's viewer opens it. A message names it and the session is told
/// its path. Every step is audited, and it's all 404 to another device.
#[tokio::test(flavor = "multi_thread")]
async fn a_shared_file_survives_cuts_and_a_restart_and_reaches_the_session() {
    let mut w = W::start(instant()).await;
    let tmp = tempfile::tempdir_in("/tmp").unwrap();
    let folder = tmp.path().canonicalize().unwrap();
    session_in(&w, "ses_a", &folder);
    session_in(&w, "ses_b", &folder);
    let p = Phone::new().await.unwrap();
    w.store()
        .pair(&p.id(), "Phone", "ios", None, None, Some("ses_a"))
        .unwrap();
    let c = w.connect(&p).await;
    let machine = get(&c, "/v1/machine").await.body;
    assert!(machine["features"]
        .as_array()
        .unwrap()
        .contains(&json!("share_upload")));

    let bytes = pdf(3 * CHUNK + CHUNK / 2);
    let r = post(
        &c,
        "/v1/sessions/ses_a/uploads",
        begin_body("Report.pdf", &bytes),
    )
    .await;
    assert_eq!(r.status, 201, "{}", r.body);
    assert_eq!(r.body["offset"], 0);
    assert_eq!(r.body["chunk"], CHUNK);
    assert_eq!(r.body["expires_in"], 24 * 3600);
    matches_schema("shareStarted", &r.body);
    let uid = r.body["id"].as_str().unwrap().to_string();
    let r = put(&c, "ses_a", &uid, 0, &bytes[..CHUNK]).await;
    assert_eq!(
        (r.status, r.body["offset"].as_u64()),
        (200, Some(CHUNK as u64))
    );
    matches_schema("share", &r.body);
    let r = put(&c, "ses_a", &uid, 0, &bytes[..CHUNK]).await;
    assert_eq!(code(&r), (409, Some("offset")), "sent twice");
    assert_eq!(r.body["error"]["offset"], CHUNK);
    // Over a piece's most: refused from its head, nothing read.
    let r = put(&c, "ses_a", &uid, CHUNK, &vec![0u8; CHUNK + 1]).await;
    assert_eq!(code(&r), (413, Some("too_large")));
    // A piece cut part way: nothing of it is written.
    {
        let (mut s, _recv) = c.open_bi().await.unwrap();
        let req = super::http::request_bytes(
            "PUT",
            &format!("/v1/sessions/ses_a/uploads/{uid}?offset={CHUNK}"),
            &[],
            &bytes[CHUNK..2 * CHUNK],
        );
        s.write_all(&req[..req.len() / 2]).await.unwrap();
        s.reset(0u32.into()).unwrap();
    }
    let st = get(&c, &format!("/v1/sessions/ses_a/uploads/{uid}")).await;
    assert_eq!(st.status, 200);
    assert_eq!(st.body["offset"], CHUNK, "the cut piece wrote nothing");
    matches_schema("share", &st.body);
    assert_eq!(st.body["complete"], false);
    let r = put(&c, "ses_a", &uid, CHUNK, &bytes[CHUNK..2 * CHUNK]).await;
    assert_eq!(r.body["offset"], 2 * CHUNK);

    // The gateway restarts: the upload carries on where it stood.
    w.restart().await;
    let c = w.connect(&p).await;
    let st = get(&c, &format!("/v1/sessions/ses_a/uploads/{uid}")).await;
    assert_eq!(st.body["offset"], 2 * CHUNK, "{}", st.body);
    let r = put(&c, "ses_a", &uid, 2 * CHUNK, &bytes[2 * CHUNK..3 * CHUNK]).await;
    assert_eq!(r.status, 200);
    let r = put(&c, "ses_a", &uid, 3 * CHUNK, &bytes[3 * CHUNK..]).await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(r.body["complete"], true);
    matches_schema("share", &r.body);
    assert_eq!(r.body["bytes"], bytes.len());
    let buckets = crate::session_bucket::Buckets::beside(&w.sessions_db());
    let shared = buckets.shared_dir("ses_a").unwrap();
    let path = PathBuf::from(r.body["path"].as_str().unwrap());
    assert_eq!(path, shared.join("Report.pdf"));
    assert_eq!(r.body["expires_at"], json!(buckets.expires_at("ses_a")));
    assert_eq!(std::fs::read(&path).unwrap(), bytes);
    assert_eq!(mode(&path), 0o600);
    assert_eq!(mode(&shared), 0o700);
    // The last answer, asked for again.
    let again = get(&c, &format!("/v1/sessions/ses_a/uploads/{uid}")).await;
    assert_eq!(again.body, r.body);
    // The phone's viewer opens it.
    let q: String = path
        .display()
        .to_string()
        .bytes()
        .map(|b| match b {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'.' | b'-' | b'_' | b'/' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect();
    let f = tokio::time::timeout(
        WAIT,
        phone::fetch(&c, &format!("/v1/sessions/ses_a/files/open?path={q}")),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(f.status, 200);
    assert!(f.body == bytes);
    assert_eq!(f.header("content-type"), Some("application/pdf"));

    // Another device, even with a grant on the session, never sees it.
    let p2 = Phone::new().await.unwrap();
    w.store()
        .pair(&p2.id(), "Other", "ios", None, None, Some("ses_a"))
        .unwrap();
    let c2 = w.connect(&p2).await;
    let r = get(&c2, &format!("/v1/sessions/ses_a/uploads/{uid}")).await;
    assert_eq!(code(&r), (404, Some("not_found")));
    let r = put(&c2, "ses_a", &uid, 0, b"x").await;
    assert_eq!(code(&r), (404, Some("not_found")));
    let r = send(
        &c2,
        "DELETE",
        &format!("/v1/sessions/ses_a/uploads/{uid}"),
        &Value::Null,
    )
    .await;
    assert_eq!(code(&r), (404, Some("not_found")));
    // Nor does another session, which this device has no grant on.
    let r = post(
        &c,
        "/v1/sessions/ses_b/uploads",
        begin_body("a.pdf", &bytes),
    )
    .await;
    assert_eq!(code(&r), (404, Some("not_found")));
    let r = get(&c, &format!("/v1/sessions/ses_b/uploads/{uid}")).await;
    assert_eq!(code(&r), (404, Some("not_found")));

    // A message names it: the session is told where it is.
    let tap = w.tap("ses_a").await;
    let (owner, mut turns) = Owner::new(&[&tap]);
    w.hub.set_controller(owner.clone());
    for body in [
        json!({"text": "/review", "shared": [{"id": uid}]}),
        json!({"text": "x", "shared": [{"id": "att_1"}]}),
        json!({"text": "x", "shared": [{"id": uid}, {"id": uid}]}),
        json!({"text": "x", "shared": {"id": uid}}),
    ] {
        let r = post(&c, "/v1/sessions/ses_a/messages", body.clone()).await;
        assert_eq!(code(&r), (400, Some("bad_request")), "{body}");
    }
    let r = post(
        &c,
        "/v1/sessions/ses_a/messages",
        json!({"text": "x", "shared": [{"id": "upl_000000000000000000000000"}]}),
    )
    .await;
    assert_eq!(code(&r), (404, Some("not_found")));
    let r = post(
        &c2,
        "/v1/sessions/ses_a/messages",
        json!({"text": "x", "shared": [{"id": uid}]}),
    )
    .await;
    assert_eq!(
        code(&r),
        (404, Some("not_found")),
        "another device's upload"
    );
    let before = buckets.last_used("ses_a").unwrap();
    let r = post(
        &c,
        "/v1/sessions/ses_a/messages",
        json!({"text": "Have a look", "shared": [{"id": uid}]}),
    )
    .await;
    assert_eq!(r.status, 202, "{}", r.body);
    let (_, text, _) = turns.recv().await.unwrap();
    assert_eq!(text, "Have a look", "what was typed");
    let got = owner.shared.lock().unwrap().last().unwrap().clone();
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].id, uid);
    assert_eq!(got[0].name, "Report.pdf");
    assert_eq!(got[0].path, path.display().to_string());
    assert_eq!(got[0].bytes, bytes.len() as u64);
    let prompt = super::tap::with_shared(&text, &got);
    assert!(prompt.starts_with("Have a look\n\n[The user shared a file"));
    assert!(prompt.contains(&path.display().to_string()));
    assert!(prompt.contains("3,670,016 bytes"), "{prompt}");
    assert!(
        buckets.last_used("ses_a").unwrap() >= before,
        "a prompt is a use"
    );
    owner.finish("ses_a");
    // Text may be left out when a file is shared.
    let r = post(
        &c,
        "/v1/sessions/ses_a/messages",
        json!({"shared": [{"id": uid}]}),
    )
    .await;
    assert_eq!(r.status, 202, "{}", r.body);
    let (_, text, _) = turns.recv().await.unwrap();
    assert_eq!(text, "");
    owner.finish("ses_a");

    // Thrown away; a wrong checksum.
    let r = post(
        &c,
        "/v1/sessions/ses_a/uploads",
        begin_body("b.pdf", &bytes),
    )
    .await;
    let gone = r.body["id"].as_str().unwrap().to_string();
    let r = send(
        &c,
        "DELETE",
        &format!("/v1/sessions/ses_a/uploads/{gone}"),
        &Value::Null,
    )
    .await;
    assert_eq!(r.status, 200);
    let r = get(&c, &format!("/v1/sessions/ses_a/uploads/{gone}")).await;
    assert_eq!(code(&r), (404, Some("not_found")));
    let small = b"# notes\n";
    let mut b = begin_body("n.md", small);
    b["sha256"] = json!("0".repeat(64));
    let bad = post(&c, "/v1/sessions/ses_a/uploads", b).await.body["id"]
        .as_str()
        .unwrap()
        .to_string();
    let r = put(&c, "ses_a", &bad, 0, small).await;
    assert_eq!(code(&r), (422, Some("checksum")));
    let r = get(&c, &format!("/v1/sessions/ses_a/uploads/{bad}")).await;
    assert_eq!(code(&r), (404, Some("not_found")), "deleted");
    // Refused at the start.
    let r = post(
        &c,
        "/v1/sessions/ses_a/uploads",
        begin_body("run.sh", small),
    )
    .await;
    assert_eq!(code(&r), (415, Some("unsupported_type")));
    let mut big = begin_body("big.pdf", small);
    big["size"] = json!(11 * 1024 * 1024);
    let r = post(&c, "/v1/sessions/ses_a/uploads", big.clone()).await;
    assert_eq!(code(&r), (409, Some("confirm_needed")));
    assert!(r.body["error"]["warning"]
        .as_str()
        .unwrap()
        .contains("11,534,336 bytes (11.5 MB)"));
    big["size"] = json!(101 * 1024 * 1024);
    big["confirmed"] = json!(true);
    let r = post(&c, "/v1/sessions/ses_a/uploads", big).await;
    assert_eq!(code(&r), (413, Some("too_large")));

    let log = w.store().log(None, 1000).unwrap();
    let n = |a: &str| log.iter().filter(|x| x.action == a).count();
    assert_eq!(n("share_started"), 3);
    assert_eq!(n("share_finished"), 1);
    assert_eq!(n("share_deleted"), 1);
    assert_eq!(n("share_failed"), 1);
    assert!(log
        .iter()
        .any(|x| x.action == "prompt_sent" && x.detail.as_deref() == Some("shared=1")));
    w.stop().await;
}

/// Uploads started at once from several phones never pass the quotas:
/// three in progress per device, and the machine's total.
#[tokio::test(flavor = "multi_thread")]
async fn concurrent_uploads_hit_the_quotas() {
    let mib = 1024 * 1024;
    let w = W::start_with(instant(), |o| {
        o.share_limits = Limits {
            total_bytes: 10 * mib,
            ..Default::default()
        }
    })
    .await;
    let tmp = tempfile::tempdir_in("/tmp").unwrap();
    session_in(&w, "ses_a", tmp.path());
    let (_p, c) = w.phone(&["ses_a"]).await;
    let one = |size: u64| json!({"name": "f.pdf", "size": size, "sha256": "a".repeat(64), "confirmed": true});
    let mut tasks = tokio::task::JoinSet::new();
    for _ in 0..8 {
        let (c, b) = (c.clone(), one(mib));
        tasks.spawn(async move { post(&c, "/v1/sessions/ses_a/uploads", b).await });
    }
    let mut got = vec![];
    while let Some(r) = tasks.join_next().await {
        got.push(r.unwrap());
    }
    let ok = got.iter().filter(|r| r.status == 201).count();
    assert_eq!(ok, 3, "three in progress per device");
    assert!(got
        .iter()
        .filter(|r| r.status != 201)
        .all(|r| code(r) == (429, Some("too_many_uploads"))));
    // The machine's total, across phones.
    let mut phones = vec![];
    for _ in 0..4 {
        phones.push(w.phone(&["ses_a"]).await);
    }
    let mut tasks = tokio::task::JoinSet::new();
    for (_, c) in &phones {
        for _ in 0..2 {
            let (c, b) = (c.clone(), one(2 * mib));
            tasks.spawn(async move { post(&c, "/v1/sessions/ses_a/uploads", b).await });
        }
    }
    let mut ok = 0;
    while let Some(r) = tasks.join_next().await {
        let r = r.unwrap();
        match r.status {
            201 => ok += 1,
            _ => assert_eq!(code(&r), (429, Some("too_many_uploads"))),
        }
    }
    // 3 MiB taken, 10 in all: three more of 2 MiB.
    assert_eq!(ok, 3);
    w.stop().await;
}
