//! A session's artifacts from a phone (D106) end to end, in process: the
//! gateway on loopback iroh with relays off, fake device keys, a session
//! store on disk and the buckets beside it. Waits are on responses and
//! conditions with deadlines, never fixed sleeps.

use super::control_tests::post;
use super::files_tests::{code, fetch, folders, head, session_in};
use super::watch_tests::{get, instant, next, stream, subscribe, W};
use crate::artifact::{self, Ask, Change, Record};
use crate::session_bucket::Buckets;
use serde_json::{json, Value};
use std::path::Path;

fn buckets(w: &W) -> Buckets {
    Buckets::beside(&w.sessions_db())
}

/// A tool artifact in `owner`'s bucket, as the session's tool makes one.
fn make(w: &W, owner: &str, kind: &str, title: &str, content: &str) -> Record {
    let mut v = json!({"type": kind, "title": title, "content": content});
    if kind == "code" {
        v["language"] = json!("rust");
    }
    let a = Ask::parse(&v).unwrap();
    match artifact::make(&w.sessions(), &buckets(w), owner, owner, &a, Some(1), "c1").unwrap() {
        Change::Created(r) | Change::Updated(r) => r,
        c => panic!("{c:?}"),
    }
}

fn version(w: &W, owner: &str, id: &str, content: &str) -> Record {
    let a =
        Ask::parse(&json!({"id": id, "type": "markdown", "title": "Again", "content": content}))
            .unwrap();
    match artifact::make(&w.sessions(), &buckets(w), owner, owner, &a, Some(2), "c2").unwrap() {
        Change::Updated(r) => r,
        c => panic!("{c:?}"),
    }
}

fn note(w: &W, owner: &str, p: &Path) -> Record {
    artifact::note_file(&w.sessions(), &buckets(w), owner, owner, p, Some(3), "c3")
        .unwrap()
        .record()
        .clone()
}

fn content(id: &str, aid: &str) -> String {
    format!("/v1/sessions/{id}/artifacts/{aid}/content")
}

/// The bucket's list, one record with its history, each version's bytes;
/// HTML and SVG sandboxed, markdown not; another session's bucket and an
/// ungranted session are 404 as if missing; the feature is listed; each
/// open is audited.
#[tokio::test(flavor = "multi_thread")]
async fn a_phone_lists_shows_and_opens_the_sessions_artifacts() {
    let w = W::start(instant()).await;
    let f = folders();
    session_in(&w, "ses_a", &f.a);
    session_in(&w, "ses_b", &f.b);
    let md = make(&w, "ses_a", "markdown", "Notes", "# one\n");
    version(&w, "ses_a", &md.id, "# two\n");
    let html = make(&w, "ses_a", "html", "Page", "<script>alert(1)</script>");
    let svg = make(
        &w,
        "ses_a",
        "svg",
        "Chart",
        "<svg xmlns='http://www.w3.org/2000/svg'/>",
    );
    std::fs::write(f.a.join("report.html"), "<p>file</p>").unwrap();
    let file = note(&w, "ses_a", &f.a.join("report.html"));
    let theirs = make(&w, "ses_b", "markdown", "Theirs", "secret plan");

    let (_p, c) = w.phone(&["ses_a"]).await;
    let machine = get(&c, "/v1/machine").await.body;
    assert!(
        machine["features"]
            .as_array()
            .unwrap()
            .contains(&json!("artifacts")),
        "{machine}"
    );
    let list = get(&c, "/v1/sessions/ses_a/artifacts").await;
    assert_eq!(list.status, 200);
    let ids: Vec<&str> = list
        .body
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["id"].as_str().unwrap())
        .collect();
    assert_eq!(
        ids,
        [
            file.id.as_str(),
            svg.id.as_str(),
            html.id.as_str(),
            md.id.as_str()
        ],
        "newest first"
    );
    // One record, with its versions.
    let one = get(&c, &format!("/v1/sessions/ses_a/artifacts/{}", md.id)).await;
    assert_eq!(one.status, 200);
    assert_eq!(one.body["version"], 2);
    assert_eq!(one.body["history"].as_array().unwrap().len(), 2);
    assert_eq!(one.body["history"][0]["version"], 1);
    let one = get(&c, &format!("/v1/sessions/ses_a/artifacts/{}", file.id)).await;
    assert_eq!(one.body["source"], "file");
    assert!(one.body.get("history").is_none(), "a file has no versions");
    // Each version's bytes.
    let r = fetch(&c, &content("ses_a", &md.id), &[]).await;
    assert_eq!(r.status, 200);
    assert_eq!(r.body, b"# two\n");
    assert_eq!(
        r.header("content-type"),
        Some("text/markdown; charset=utf-8")
    );
    assert_eq!(r.header("x-content-type-options"), Some("nosniff"));
    assert_eq!(r.header("content-security-policy"), None);
    assert!(r
        .header("content-disposition")
        .is_some_and(|d| d.contains("notes.md")));
    let r = fetch(&c, &format!("{}?version=1", content("ses_a", &md.id)), &[]).await;
    assert_eq!(r.body, b"# one\n");
    let r = fetch(&c, &format!("{}?version=3", content("ses_a", &md.id)), &[]).await;
    assert_eq!(code(&r), (404, "not_found".into()));
    for bad in ["0", "-1", "x", "01", "1.5", "99999999999"] {
        let r = fetch(
            &c,
            &format!("{}?version={bad}", content("ses_a", &md.id)),
            &[],
        )
        .await;
        assert_eq!(code(&r), (400, "bad_request".into()), "{bad}");
    }
    // HTML and SVG, from the tool and from a file: sandboxed.
    for (aid, mime) in [
        (&html.id, "text/html; charset=utf-8"),
        (&svg.id, "image/svg+xml"),
        (&file.id, "text/html; charset=utf-8"),
    ] {
        let r = fetch(&c, &content("ses_a", aid), &[]).await;
        assert_eq!(r.status, 200, "{aid}");
        assert_eq!(r.header("content-type"), Some(mime), "{aid}");
        assert_eq!(
            r.header("content-security-policy"),
            Some(artifact::SANDBOX_CSP),
            "{aid}"
        );
        assert_eq!(r.header("x-content-type-options"), Some("nosniff"));
        let h = head(&c, &content("ses_a", aid)).await;
        assert_eq!(h.headers, r.headers, "HEAD has GET's head");
        assert!(h.body.is_empty());
    }
    assert_eq!(
        fetch(&c, &content("ses_a", &file.id), &[]).await.body,
        b"<p>file</p>"
    );
    // Another session's artifact through this session, that session
    // itself (no grant), an id of no shape, one that isn't there: 404.
    let missing = fetch(&c, &content("ses_a", "a_00000000"), &[]).await;
    assert_eq!(code(&missing), (404, "not_found".into()));
    for p in [
        content("ses_a", &theirs.id),
        content("ses_b", &theirs.id),
        format!("/v1/sessions/ses_a/artifacts/{}", theirs.id),
        "/v1/sessions/ses_b/artifacts".into(),
        content("ses_a", "..%2F..%2Fx"),
        content("ses_a", "a_0000000Z"),
        content("ses_zz", &md.id),
    ] {
        let r = fetch(&c, &p, &[]).await;
        assert_eq!(code(&r).0, 404, "{p}");
        assert!(!String::from_utf8_lossy(&r.body).contains("secret plan"));
    }
    let r = fetch(
        &c,
        &format!("/v1/sessions/ses_a/artifacts/{}/nope", md.id),
        &[],
    )
    .await;
    assert_eq!(r.status, 404);
    // A device that isn't paired with the session has no route to it.
    let (_q, c2) = w.phone(&[]).await;
    let r = fetch(&c2, "/v1/sessions/ses_a/artifacts", &[]).await;
    assert_eq!(code(&r), (404, "not_found".into()));
    let r = fetch(&c2, &content("ses_a", &md.id), &[]).await;
    assert_eq!(code(&r), (404, "not_found".into()));
    // Audited.
    let log = w.store().log(None, 1000).unwrap();
    let n = |a: &str| log.iter().filter(|x| x.action == a).count();
    assert!(n("artifact_opened") >= 6, "{log:?}");
    assert!(n("artifacts_listed") >= 1);
    assert!(log
        .iter()
        .all(|x| !x.action.starts_with("artifact") || x.session.as_deref() == Some("ses_a")));
    w.stop().await;
}

/// D105's transfer rules on the artifacts route: ranges, `if-range`,
/// `etag` and 304, `detail=low` refused with `HEAD` still answering, the
/// 10 MiB confirm and the 100 MiB cap (a file item can be that big).
#[tokio::test(flavor = "multi_thread")]
async fn the_transfer_rules_are_d105s() {
    let w = W::start(instant()).await;
    let f = folders();
    session_in(&w, "ses_a", &f.a);
    let body: String = (0..5000u32)
        .map(|i| char::from(b'a' + (i % 26) as u8))
        .collect();
    let r = make(&w, "ses_a", "text", "Long", &body);
    let (_p, c) = w.phone(&["ses_a"]).await;
    let path = content("ses_a", &r.id);
    let g = fetch(&c, &path, &[]).await;
    assert_eq!(g.status, 200);
    assert_eq!(g.header("accept-ranges"), Some("bytes"));
    let etag = g.header("etag").unwrap().to_string();
    let p = fetch(&c, &path, &[("range", "bytes=1000-")]).await;
    assert_eq!(p.status, 206);
    assert_eq!(p.header("content-range"), Some("bytes 1000-4999/5000"));
    assert_eq!(p.body, body.as_bytes()[1000..]);
    let p = fetch(&c, &path, &[("range", "bytes=10-19"), ("if-range", &etag)]).await;
    assert_eq!((p.status, &p.body[..]), (206, &body.as_bytes()[10..20]));
    let p = fetch(
        &c,
        &path,
        &[("range", "bytes=10-19"), ("if-range", "\"old\"")],
    )
    .await;
    assert_eq!(p.status, 200);
    let p = fetch(&c, &path, &[("range", "bytes=6000-")]).await;
    assert_eq!(p.status, 416);
    let p = fetch(&c, &path, &[("if-none-match", &etag)]).await;
    assert_eq!(p.status, 304);
    assert!(p.body.is_empty());
    let low = format!("{path}?detail=low");
    assert_eq!(code(&fetch(&c, &low, &[]).await), (409, "low_data".into()));
    assert_eq!(head(&c, &low).await.status, 200);
    // Big file items.
    let sparse = |name: &str, len: u64| {
        let file = std::fs::File::create(f.a.join(name)).unwrap();
        file.set_len(len).unwrap();
        note(&w, "ses_a", &f.a.join(name))
    };
    let big = sparse("big.pdf", super::session_files::CONFIRM_OVER + 1);
    let huge = sparse("huge.pdf", super::session_files::MAX_OPEN + 1);
    let r = fetch(&c, &content("ses_a", &big.id), &[]).await;
    assert_eq!(code(&r), (409, "confirm_needed".into()));
    let h = head(&c, &format!("{}?confirmed=1", content("ses_a", &big.id))).await;
    assert_eq!(h.status, 200);
    let r = fetch(&c, &content("ses_a", &huge.id), &[]).await;
    assert_eq!(code(&r), (413, "too_large".into()));
    let log = w.store().log(None, 1000).unwrap();
    assert!(log.iter().any(|x| x.action == "artifact_checked"));
    w.stop().await;
}

/// A file item is opened only while it's the file that was indexed: one
/// swapped for a link (to a secret, to Telchar's store, to another
/// project's file through a folder link) is gone, 404, and never served
/// or saved; one deleted is gone too. One that is itself among
/// Telchar's own files is refused, 403 `protected`, to open and to save.
#[tokio::test(flavor = "multi_thread")]
async fn a_file_item_swapped_protected_or_gone_is_refused() {
    let w = W::start(instant()).await;
    let f = folders();
    session_in(&w, "ses_a", &f.a);
    std::fs::write(f.a.join("a.json"), "{}").unwrap();
    std::fs::write(f.a.join("b.json"), "{}").unwrap();
    std::fs::write(f.a.join("c.md"), "c-content").unwrap();
    std::fs::create_dir_all(f.a.join("docs")).unwrap();
    std::fs::write(f.a.join("docs/r.md"), "mine").unwrap();
    std::fs::create_dir_all(f.b.join("docs")).unwrap();
    std::fs::write(f.b.join("docs/r.md"), "theirs, private").unwrap();
    let a = note(&w, "ses_a", &f.a.join("a.json"));
    let b = note(&w, "ses_a", &f.a.join("b.json"));
    let gone = note(&w, "ses_a", &f.a.join("c.md"));
    let d = note(&w, "ses_a", &f.a.join("docs/r.md"));
    // Telchar's own folder: a file the session wrote there.
    let data = w.sessions_db().parent().unwrap().canonicalize().unwrap();
    std::fs::write(data.join("own.md"), "telchar's").unwrap();
    let own = note(&w, "ses_a", &data.join("own.md"));
    // a.json becomes a link to a secret; b.json a link to the store; docs
    // a link to the other project's docs; c.md is deleted.
    std::fs::write(f.a.join(".env"), "KEY=1").unwrap();
    std::fs::remove_file(f.a.join("a.json")).unwrap();
    std::os::unix::fs::symlink(f.a.join(".env"), f.a.join("a.json")).unwrap();
    std::fs::remove_file(f.a.join("b.json")).unwrap();
    std::os::unix::fs::symlink(&w.db, f.a.join("b.json")).unwrap();
    std::fs::rename(f.a.join("docs"), f.a.join("docs.old")).unwrap();
    std::os::unix::fs::symlink(f.b.join("docs"), f.a.join("docs")).unwrap();
    std::fs::remove_file(f.a.join("c.md")).unwrap();
    let (_p, c) = w.phone(&["ses_a"]).await;
    let save = |aid: &str| format!("/v1/sessions/ses_a/artifacts/{aid}/save");
    for (aid, never) in [
        (&a.id, "KEY=1"),
        (&b.id, "SQLite"),
        (&d.id, "theirs"),
        (&gone.id, "c-content"),
    ] {
        let r = fetch(&c, &content("ses_a", aid), &[]).await;
        assert_eq!(code(&r), (404, "not_found".into()), "{aid}");
        assert!(!String::from_utf8_lossy(&r.body).contains(never));
        let x = post(&c, &save(aid), json!({"path": format!("copy-{aid}")})).await;
        assert_eq!(x.status, 404, "{aid}: {}", x.body);
        assert!(!f.a.join(format!("copy-{aid}")).exists());
        let rec = get(&c, &format!("/v1/sessions/ses_a/artifacts/{aid}")).await;
        assert_eq!(rec.status, 200);
        assert_eq!(rec.body["gone"], true, "{aid}");
    }
    let list = get(&c, "/v1/sessions/ses_a/artifacts").await.body;
    let ids: Vec<&str> = list
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, [own.id.as_str()]);
    // Telchar's own file: refused to open and to save, never copied.
    let r = fetch(&c, &content("ses_a", &own.id), &[]).await;
    assert_eq!(code(&r), (403, "protected".into()));
    let x = post(&c, &save(&own.id), json!({"path": "own-copy.md"})).await;
    assert_eq!(
        (x.status, x.body["error"]["code"].as_str()),
        (403, Some("protected"))
    );
    assert!(!f.a.join("own-copy.md").exists());
    let log = w.store().log(None, 1000).unwrap();
    assert_eq!(
        log.iter()
            .filter(|x| x.action == "artifact_refused")
            .count(),
        2
    );
    w.stop().await;
}

/// The gateway noticing an item gone (here a phone's list after the file
/// was deleted from outside) tells the session's live stream: one
/// `removed`, never again. While no process holds the session it waits,
/// and the next request once one does tells it.
#[tokio::test(flavor = "multi_thread")]
async fn the_gateway_tells_the_stream_what_went() {
    let w = W::start(instant()).await;
    let f = folders();
    session_in(&w, "ses_a", &f.a);
    std::fs::write(f.a.join("a.md"), "a").unwrap();
    std::fs::write(f.a.join("b.md"), "b").unwrap();
    let a = note(&w, "ses_a", &f.a.join("a.md"));
    let b = note(&w, "ses_a", &f.a.join("b.md"));
    let (_p, c) = w.phone(&["ses_a"]).await;
    // Closed: noticed, marked gone, not told yet.
    std::fs::remove_file(f.a.join("a.md")).unwrap();
    let l = get(&c, "/v1/sessions/ses_a/artifacts").await.body;
    assert_eq!(l.as_array().unwrap().len(), 1);
    // Held: the next request tells the stream, and the later deletion too.
    let tap = w.tap("ses_a").await;
    let mut e = subscribe(&c, "ses_a").await;
    assert!(w.hub.sync().await);
    std::fs::remove_file(f.a.join("b.md")).unwrap();
    let l = get(&c, "/v1/sessions/ses_a/artifacts").await.body;
    assert!(l.as_array().unwrap().is_empty());
    let mut told = Vec::new();
    while told.len() < 2 {
        let (_, v) = next(&mut e).await;
        if v["type"] == "artifact" {
            assert_eq!(v["action"], "removed");
            assert_eq!(v["artifact"]["gone"], true);
            told.push(v["artifact"]["id"].as_str().unwrap().to_string());
        }
    }
    told.sort();
    let mut want = vec![a.id.clone(), b.id.clone()];
    want.sort();
    assert_eq!(told, want);
    // Never told twice: the next event after another list is ours.
    get(&c, "/v1/sessions/ses_a/artifacts").await;
    tap.push(json!({"type": "notice", "message": "marker"}));
    loop {
        let (_, v) = next(&mut e).await;
        assert_ne!(v["type"], "artifact", "{v}");
        if v["type"] == "notice" {
            break;
        }
    }
    w.stop().await;
}

/// Saving: `artifacts/NAME` in the session's folder by default, a path of
/// the phone's choosing inside it, never over a file (409 `exists` with the
/// path), never outside (400), never a secret or Telchar's own path (403);
/// recorded in `saved`, a use of the session, audited.
#[tokio::test(flavor = "multi_thread")]
async fn saving_puts_a_copy_in_the_folder_and_never_overwrites() {
    let w = W::start(instant()).await;
    let f = folders();
    session_in(&w, "ses_a", &f.a);
    session_in(&w, "ses_b", &f.b);
    let r = make(&w, "ses_a", "markdown", "Plan", "v1");
    version(&w, "ses_a", &r.id, "v2");
    let theirs = make(&w, "ses_b", "text", "Theirs", "theirs");
    let b = buckets(&w);
    std::fs::write(
        b.dir("ses_a").unwrap().join("bucket.json"),
        "{\"last_used\": 1000}\n",
    )
    .unwrap();
    let (_p, c) = w.phone(&["ses_a"]).await;
    let save = |aid: &str| format!("/v1/sessions/ses_a/artifacts/{aid}/save");
    let ok = post(&c, &save(&r.id), json!({})).await;
    assert_eq!(ok.status, 200, "{}", ok.body);
    let dest = f.a.join("artifacts/plan.md");
    assert_eq!(ok.body["path"], json!(dest.display().to_string()));
    assert_eq!(ok.body["version"], 2);
    assert!(ok.body["at"].as_i64().unwrap() > 0);
    assert_eq!(std::fs::read_to_string(&dest).unwrap(), "v2");
    assert!(b.last_used("ses_a").unwrap() > 1000, "saving is a use");
    // Again: never overwritten.
    let again = post(&c, &save(&r.id), json!({"version": 1})).await;
    assert_eq!(again.status, 409);
    assert_eq!(again.body["error"]["code"], "exists");
    assert_eq!(
        again.body["error"]["path"],
        json!(dest.display().to_string())
    );
    assert_eq!(std::fs::read_to_string(&dest).unwrap(), "v2");
    // A path of its own, a folder of its own.
    let v1 = post(
        &c,
        &save(&r.id),
        json!({"version": 1, "path": "docs/v1.md"}),
    )
    .await;
    assert_eq!(v1.status, 200, "{}", v1.body);
    assert_eq!(
        std::fs::read_to_string(f.a.join("docs/v1.md")).unwrap(),
        "v1"
    );
    let into = post(&c, &save(&r.id), json!({"path": "docs/"})).await;
    assert_eq!(into.status, 200, "{}", into.body);
    assert_eq!(
        std::fs::read_to_string(f.a.join("docs/plan.md")).unwrap(),
        "v2"
    );
    // Outside the folder.
    for p in [
        "../outside/x.md".to_string(),
        f.outside.join("x.md").display().to_string(),
        "/etc/x.md".into(),
        f.b.join("x.md").display().to_string(),
    ] {
        let x = post(&c, &save(&r.id), json!({"path": p})).await;
        assert_eq!(
            (x.status, x.body["error"]["code"].as_str()),
            (400, Some("bad_request")),
            "{p}"
        );
    }
    assert!(!f.outside.join("x.md").exists() && !f.b.join("x.md").exists());
    // A secret path, Telchar's own bucket through a link: refused.
    let x = post(&c, &save(&r.id), json!({"path": ".env"})).await;
    assert_eq!(
        (x.status, x.body["error"]["code"].as_str()),
        (403, Some("secret"))
    );
    assert!(!f.a.join(".env").exists());
    std::os::unix::fs::symlink(b.root(), f.a.join("bk")).unwrap();
    let x = post(&c, &save(&r.id), json!({"path": "bk/ses_a/x.md"})).await;
    assert!(matches!(x.status, 400 | 403), "{}", x.body);
    assert!(!b.root().join("ses_a/x.md").exists());
    // Bad bodies, versions and items.
    for body in [
        json!({"version": 0}),
        json!({"version": "1"}),
        json!({"path": ""}),
        json!({"path": 3}),
        json!([1]),
    ] {
        let x = post(&c, &save(&r.id), body.clone()).await;
        assert_eq!(x.status, 400, "{body}");
    }
    let x = post(&c, &save(&r.id), json!({"version": 9, "path": "nine.md"})).await;
    assert_eq!(x.status, 404);
    let x = post(&c, &save(&theirs.id), json!({"path": "theirs.txt"})).await;
    assert_eq!(x.status, 404, "another session's artifact");
    assert!(!f.a.join("theirs.txt").exists());
    let x = post(
        &c,
        &format!("/v1/sessions/ses_b/artifacts/{}/save", theirs.id),
        json!({}),
    )
    .await;
    assert_eq!(x.status, 404, "no grant");
    assert!(!f.b.join("artifacts").exists());
    // Recorded.
    let rec = get(&c, &format!("/v1/sessions/ses_a/artifacts/{}", r.id))
        .await
        .body;
    let saved = rec["saved"].as_array().unwrap();
    assert_eq!(saved.len(), 3);
    assert_eq!(saved[0]["path"], json!(dest.display().to_string()));
    assert_eq!(saved[1]["version"], 1);
    let log = w.store().log(None, 1000).unwrap();
    assert_eq!(
        log.iter().filter(|x| x.action == "artifact_saved").count(),
        3
    );
    assert!(log.iter().any(|x| x.action == "artifact_refused"));
    w.stop().await;
}

/// The snapshot carries the bucket's records (low detail too); the session
/// list carries `bucket` for a session with items, flagging nothing itself
/// (the 7 days are the app's to show, from `expires_at`); a subagent's
/// session shows its root's bucket.
#[tokio::test(flavor = "multi_thread")]
async fn the_snapshot_and_the_list_carry_the_bucket() {
    let w = W::start(instant()).await;
    let f = folders();
    session_in(&w, "ses_a", &f.a);
    session_in(&w, "ses_b", &f.b);
    let now = crate::store::now();
    w.sessions()
        .create(&crate::store::Info {
            id: "ses_child".into(),
            directory: f.a.display().to_string(),
            title: None,
            agent: "explore".into(),
            model: "m/x".into(),
            parent_id: Some("ses_a".into()),
            created: now,
            updated: now,
            usage: Default::default(),
        })
        .unwrap();
    let r = make(&w, "ses_a", "csv", "Data", "a,b\n1,2\n");
    let (_p, c) = w.phone(&["ses_a", "ses_b", "ses_child"]).await;
    let snap = get(&c, "/v1/sessions/ses_a").await.body;
    assert_eq!(snap["artifacts"].as_array().unwrap().len(), 1);
    assert_eq!(snap["artifacts"][0]["id"], json!(r.id));
    let low = get(&c, "/v1/sessions/ses_a?detail=low").await.body;
    assert_eq!(low["artifacts"].as_array().unwrap().len(), 1);
    let snap_b = get(&c, "/v1/sessions/ses_b").await.body;
    assert_eq!(snap_b["artifacts"], json!([]));
    let child = get(&c, "/v1/sessions/ses_child/artifacts").await.body;
    assert_eq!(
        child[0]["id"],
        json!(r.id),
        "a subagent reads its root's bucket"
    );
    let list = get(&c, "/v1/sessions").await.body;
    let item = |id: &str| -> Value {
        list.as_array()
            .unwrap()
            .iter()
            .find(|s| s["id"] == id)
            .cloned()
            .unwrap()
    };
    let bucket = &item("ses_a")["bucket"];
    assert_eq!(bucket["items"], 1);
    assert_eq!(bucket["unsaved"], 1);
    assert_eq!(
        bucket["expires_at"],
        json!(buckets(&w).expires_at("ses_a").unwrap())
    );
    assert!(item("ses_b").get("bucket").is_none(), "no items, no bucket");
    w.stop().await;
}

/// The `artifact` event reaches a following phone in order with the rest,
/// on the full and the low-detail stream, and matches the schema.
#[tokio::test(flavor = "multi_thread")]
async fn the_artifact_event_reaches_the_phone() {
    let w = W::start(instant()).await;
    w.stored("ses_a");
    let tap = w.tap("ses_a").await;
    let (_p, c) = w.phone(&["ses_a"]).await;
    let mut full = subscribe(&c, "ses_a").await;
    let snap = get(&c, "/v1/sessions/ses_a").await.body;
    let cursor = format!(
        "{}:{}",
        snap["epoch"].as_str().unwrap(),
        snap["events_seq"].as_u64().unwrap()
    );
    let mut low = stream(&c, "/v1/sessions/ses_a/events?detail=low", Some(&cursor)).await;
    assert!(w.hub.sync().await);
    let r = make(&w, "ses_a", "markdown", "Notes", "x");
    for action in ["created", "updated", "removed"] {
        tap.push(json!({"type": "artifact", "action": action, "artifact": r.json()}));
    }
    let schema: Value =
        serde_json::from_str(include_str!("../../../../docs/remote-protocol.schema.json")).unwrap();
    let def = &schema["$defs"]["events"]["properties"]["artifact"];
    for e in [&mut full, &mut low] {
        for action in ["created", "updated", "removed"] {
            let ev = loop {
                let (_, v) = next(e).await;
                if v["type"] == "artifact" {
                    break v;
                }
            };
            assert_eq!(ev["action"], action);
            assert_eq!(ev["artifact"]["id"], json!(r.id));
            assert_eq!(ev["artifact"]["title"], "Notes");
            for k in def["required"].as_array().unwrap() {
                assert!(ev.get(k.as_str().unwrap()).is_some(), "{k} in {ev}");
            }
        }
    }
    w.stop().await;
}

/// Stress: many phones' requests at once against one bucket, saves racing
/// for one path: exactly one wins, the rest get 409, every list is whole.
#[tokio::test(flavor = "multi_thread")]
async fn racing_saves_and_reads_keep_the_bucket_whole() {
    let w = W::start(instant()).await;
    let f = folders();
    session_in(&w, "ses_a", &f.a);
    for i in 0..20 {
        make(&w, "ses_a", "text", &format!("t{i}"), "x");
    }
    let r = make(&w, "ses_a", "markdown", "Race", "won");
    let (_p, c) = w.phone(&["ses_a"]).await;
    let mut tasks = Vec::new();
    for i in 0..16 {
        let c = c.clone();
        let id = r.id.clone();
        tasks.push(tokio::spawn(async move {
            if i % 2 == 0 {
                post(
                    &c,
                    &format!("/v1/sessions/ses_a/artifacts/{id}/save"),
                    json!({"path": "race.md"}),
                )
                .await
                .status
            } else {
                let l = get(&c, "/v1/sessions/ses_a/artifacts").await;
                assert_eq!(l.body.as_array().unwrap().len(), 21);
                l.status
            }
        }));
    }
    let mut statuses = Vec::new();
    for t in tasks {
        statuses.push(t.await.unwrap());
    }
    let saves: Vec<u16> = statuses.iter().step_by(2).copied().collect();
    assert_eq!(saves.iter().filter(|s| **s == 200).count(), 1, "{saves:?}");
    assert!(saves.iter().all(|s| matches!(s, 200 | 409)), "{saves:?}");
    assert_eq!(std::fs::read_to_string(f.a.join("race.md")).unwrap(), "won");
    let rec = get(&c, &format!("/v1/sessions/ses_a/artifacts/{}", r.id))
        .await
        .body;
    assert_eq!(rec["saved"].as_array().unwrap().len(), 1);
    w.stop().await;
}
