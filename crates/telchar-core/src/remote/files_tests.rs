//! Opening a session's files from a phone (D105) end to end, in process:
//! the gateway on loopback iroh with relays off, fake device keys and a
//! session store on disk. Waits are on responses and conditions with
//! deadlines, never fixed sleeps.

use super::phone::{self, Raw};
use super::photo_tests::eventually;
use super::session_files::{CONFIRM_OVER, MAX_OPEN};
use super::watch_tests::{get, instant, W, WAIT};
use serde_json::json;
use std::path::{Path, PathBuf};
use std::time::Duration;
use telchar_ai::{Message, Part, Role};

/// A session in the store whose folder is `folder`.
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

/// A successful `read` of `path` in session `id`'s history.
fn named(w: &W, id: &str, path: &Path) {
    w.append(
        id,
        Message {
            role: Role::Assistant,
            parts: vec![Part::ToolCall {
                id: "c1".into(),
                name: "read".into(),
                input: json!({"path": path}),
                meta: None,
            }],
        },
    );
    w.append(
        id,
        Message {
            role: Role::User,
            parts: vec![Part::ToolResult {
                id: "c1".into(),
                name: "read".into(),
                content: "ok".into(),
                is_error: false,
                media: vec![],
            }],
        },
    );
}

fn open_path(id: &str, p: &str) -> String {
    let q: String = p
        .bytes()
        .map(|b| match b {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'.' | b'-' | b'_' | b'/' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect();
    format!("/v1/sessions/{id}/files/open?path={q}")
}

pub(super) async fn fetch(
    c: &iroh::endpoint::Connection,
    path: &str,
    headers: &[(&str, &str)],
) -> Raw {
    tokio::time::timeout(WAIT, phone::fetch_with(c, path, headers))
        .await
        .unwrap()
        .unwrap()
}

pub(super) async fn head(c: &iroh::endpoint::Connection, path: &str) -> Raw {
    let (mut send, recv) = c.open_bi().await.unwrap();
    send.write_all(&super::http::request_bytes("HEAD", path, &[], b""))
        .await
        .unwrap();
    send.finish().unwrap();
    tokio::time::timeout(WAIT, phone::answer(recv))
        .await
        .unwrap()
        .unwrap()
}

pub(super) fn json_of(r: &Raw) -> serde_json::Value {
    serde_json::from_slice(&r.body).unwrap_or_default()
}

pub(super) fn code(r: &Raw) -> (u16, String) {
    (
        r.status,
        json_of(r)["error"]["code"]
            .as_str()
            .unwrap_or_default()
            .to_string(),
    )
}

pub(super) struct Folders {
    _tmp: tempfile::TempDir,
    pub(super) a: PathBuf,
    pub(super) b: PathBuf,
    pub(super) outside: PathBuf,
}

pub(super) fn folders() -> Folders {
    let tmp = tempfile::tempdir_in("/tmp").unwrap();
    let base = tmp.path().canonicalize().unwrap();
    let (a, b, outside) = (base.join("a"), base.join("b"), base.join("outside"));
    for d in [&a, &b, &outside] {
        std::fs::create_dir_all(d).unwrap();
    }
    Folders {
        _tmp: tmp,
        a,
        b,
        outside,
    }
}

/// The session's folder, its shared folder and files its tools named
/// open; anything else is 404 as if missing; secrets and Telchar's own
/// files are 403, through a symlink too; a folder is `not_a_file`; a device
/// without the grant gets 404; each open and refusal is audited; the
/// feature is listed.
#[tokio::test(flavor = "multi_thread")]
async fn a_phone_opens_the_sessions_files_and_nothing_else() {
    let w = W::start(instant()).await;
    let f = folders();
    session_in(&w, "ses_a", &f.a);
    session_in(&w, "ses_b", &f.b);
    std::fs::write(f.a.join("notes.md"), "# notes\n").unwrap();
    std::fs::create_dir_all(f.a.join("sub")).unwrap();
    std::fs::write(f.a.join("sub/b.txt"), "b").unwrap();
    std::fs::write(f.a.join(".env"), "KEY=1").unwrap();
    std::fs::write(f.b.join("theirs.md"), "theirs").unwrap();
    std::fs::write(f.outside.join("named.txt"), "named").unwrap();
    std::fs::write(f.outside.join("unnamed.txt"), "unnamed").unwrap();
    named(&w, "ses_a", &f.outside.join("named.txt"));
    // Telchar's own files, named by a tool call and reached through a link
    // in the folder: in scope, and still refused.
    named(&w, "ses_a", &w.db);
    std::os::unix::fs::symlink(&w.db, f.a.join("db-link")).unwrap();
    std::os::unix::fs::symlink(f.a.join(".env"), f.a.join("env-link")).unwrap();
    std::os::unix::fs::symlink(f.b.join("theirs.md"), f.a.join("theirs-link")).unwrap();
    // A file in each session's shared folder.
    let buckets = crate::session_bucket::Buckets::beside(&w.sessions_db());
    let a_shared = buckets.make_shared("ses_a").unwrap();
    std::fs::write(a_shared.join("photo.png"), b"\x89PNG\r\n\x1a\nxx").unwrap();
    let b_shared = buckets.make_shared("ses_b").unwrap();
    std::fs::write(b_shared.join("b.pdf"), b"%PDF-1.4").unwrap();
    let before = buckets.last_used("ses_a");

    let (_p, c) = w.phone(&["ses_a"]).await;
    let machine = get(&c, "/v1/machine").await.body;
    assert!(
        machine["features"]
            .as_array()
            .unwrap()
            .contains(&json!("session_files")),
        "{machine}"
    );

    let r = fetch(&c, &open_path("ses_a", "notes.md"), &[]).await;
    assert_eq!(r.status, 200);
    assert_eq!(r.body, b"# notes\n");
    assert_eq!(
        r.header("content-type"),
        Some("text/markdown; charset=utf-8")
    );
    assert_eq!(r.header("x-content-type-options"), Some("nosniff"));
    assert_eq!(r.header("cache-control"), Some("private"));
    assert_eq!(r.header("accept-ranges"), Some("bytes"));
    assert!(r.header("etag").is_some());
    for (p, body) in [
        ("sub/b.txt".to_string(), &b"b"[..]),
        (f.a.join("sub/b.txt").display().to_string(), b"b"),
        (f.outside.join("named.txt").display().to_string(), b"named"),
        (
            a_shared.join("photo.png").display().to_string(),
            b"\x89PNG\r\n\x1a\nxx",
        ),
    ] {
        let r = fetch(&c, &open_path("ses_a", &p), &[]).await;
        assert_eq!(r.status, 200, "{p}: {}", String::from_utf8_lossy(&r.body));
        assert_eq!(r.body, body, "{p}");
    }
    // Out of scope looks the same as missing.
    let missing = fetch(&c, &open_path("ses_a", "nope.md"), &[]).await;
    assert_eq!(code(&missing), (404, "not_found".into()));
    for p in [
        f.outside.join("unnamed.txt").display().to_string(),
        f.b.join("theirs.md").display().to_string(),
        "theirs-link".into(),
        "../outside/unnamed.txt".into(),
        b_shared.join("b.pdf").display().to_string(),
        "/etc/hosts".into(),
    ] {
        let r = fetch(&c, &open_path("ses_a", &p), &[]).await;
        assert_eq!(code(&r), (404, "not_found".into()), "{p}");
        assert_eq!(json_of(&r), json_of(&missing), "{p}: no hint");
    }
    for p in [".env", "env-link"] {
        let r = fetch(&c, &open_path("ses_a", p), &[]).await;
        assert_eq!(code(&r), (403, "secret".into()), "{p}");
    }
    for p in ["db-link".to_string(), w.db.display().to_string()] {
        let r = fetch(&c, &open_path("ses_a", &p), &[]).await;
        assert_eq!(code(&r), (403, "protected".into()), "{p}");
    }
    let r = fetch(&c, &open_path("ses_a", "sub"), &[]).await;
    assert_eq!(code(&r), (404, "not_a_file".into()));
    let r = fetch(&c, "/v1/sessions/ses_a/files/open", &[]).await;
    assert_eq!(code(&r), (400, "bad_request".into()));
    let r = fetch(&c, "/v1/sessions/ses_a/files/open?path=a%00b", &[]).await;
    assert_eq!(code(&r), (400, "bad_request".into()));
    // Another session's files, and a session that doesn't exist: no grant.
    let r = fetch(&c, &open_path("ses_b", "theirs.md"), &[]).await;
    assert_eq!(code(&r), (404, "not_found".into()));
    let r = fetch(&c, &open_path("ses_zz", "x.md"), &[]).await;
    assert_eq!(code(&r), (404, "not_found".into()));
    // A device that isn't paired at all has no route to it.
    let (_q, c2) = w.phone(&[]).await;
    let r = fetch(&c2, &open_path("ses_a", "notes.md"), &[]).await;
    assert_eq!(code(&r), (404, "not_found".into()));

    // Audited: each open, each refusal of a secret or protected file.
    let log = w.store().log(None, 1000).unwrap();
    let n = |a: &str| log.iter().filter(|x| x.action == a).count();
    assert_eq!(n("file_opened"), 5);
    assert_eq!(n("file_refused"), 4);
    assert!(log
        .iter()
        .any(|x| x.action == "file_opened" && x.detail.as_deref() == Some("notes.md")));
    assert!(log
        .iter()
        .all(|x| x.action != "file_opened" || x.session.as_deref() == Some("ses_a")));
    // Opening a file is a use of the session.
    assert!(buckets.last_used("ses_a") >= before);
    assert!(buckets.last_used("ses_a").is_some());
    w.stop().await;
}

/// `HEAD` answers with `GET`'s head and no body, refusals included;
/// ranges resume a download (206, 416, a stale `if-range` gets the whole
/// file), a matching `if-none-match` is 304, `detail=low` is 409.
#[tokio::test(flavor = "multi_thread")]
async fn head_ranges_etags_and_low_data() {
    let w = W::start(instant()).await;
    let f = folders();
    session_in(&w, "ses_a", &f.a);
    let body: Vec<u8> = (0..5000u32).map(|i| (i % 251) as u8).collect();
    std::fs::write(f.a.join("data.bin"), &body).unwrap();
    std::fs::write(f.a.join(".env"), "KEY=1").unwrap();
    let (_p, c) = w.phone(&["ses_a"]).await;
    let path = open_path("ses_a", "data.bin");
    let g = fetch(&c, &path, &[]).await;
    let h = head(&c, &path).await;
    assert_eq!((g.status, h.status), (200, 200));
    assert_eq!(g.headers, h.headers, "HEAD has GET's head");
    assert!(h.body.is_empty());
    assert_eq!(h.header("content-length"), Some("5000"));
    assert_eq!(h.header("content-type"), Some("application/octet-stream"));
    let r = head(&c, &open_path("ses_a", ".env")).await;
    assert_eq!(r.status, 403);
    assert!(r.body.is_empty(), "a HEAD refusal has no body");
    let r = head(&c, &open_path("ses_a", "nope")).await;
    assert_eq!(r.status, 404);
    assert!(r.body.is_empty());
    // Resuming.
    let etag = g.header("etag").unwrap().to_string();
    let r = fetch(&c, &path, &[("range", "bytes=1000-")]).await;
    assert_eq!(r.status, 206);
    assert_eq!(r.header("content-range"), Some("bytes 1000-4999/5000"));
    assert_eq!(r.body, &body[1000..]);
    let r = fetch(&c, &path, &[("range", "bytes=10-19"), ("if-range", &etag)]).await;
    assert_eq!(r.status, 206);
    assert_eq!(r.body, &body[10..20]);
    let r = fetch(
        &c,
        &path,
        &[("range", "bytes=10-19"), ("if-range", "\"old\"")],
    )
    .await;
    assert_eq!(r.status, 200, "a stale if-range gets the whole file");
    assert_eq!(r.body, body);
    let r = fetch(&c, &path, &[("range", "bytes=6000-")]).await;
    assert_eq!(r.status, 416);
    assert_eq!(r.header("content-range"), Some("bytes */5000"));
    let r = fetch(&c, &path, &[("if-none-match", &etag)]).await;
    assert_eq!(r.status, 304);
    assert!(r.body.is_empty());
    // A changed file has a new etag.
    std::fs::write(f.a.join("data.bin"), b"new").unwrap();
    let r = fetch(&c, &path, &[("if-none-match", &etag)]).await;
    assert_eq!(r.status, 200);
    assert_eq!(r.body, b"new");
    // Low data: no download, but a HEAD still answers.
    let low = format!("{path}&detail=low");
    let r = fetch(&c, &low, &[]).await;
    assert_eq!(code(&r), (409, "low_data".into()));
    assert_eq!(head(&c, &low).await.status, 200);
    let log = w.store().log(None, 1000).unwrap();
    assert!(log.iter().any(|x| x.action == "file_checked"));
    w.stop().await;
}

/// Over 10 MiB a download needs confirming (409 `confirm_needed` with the
/// name, the size and the warning); confirmed, it opens. Over 100 MiB it
/// never opens: 413 `too_large` with the exact size. Exactly 100 MiB opens.
#[tokio::test(flavor = "multi_thread")]
async fn big_files_need_confirming_and_huge_ones_never_open() {
    let w = W::start(instant()).await;
    let f = folders();
    session_in(&w, "ses_a", &f.a);
    let sparse = |name: &str, len: u64| {
        let file = std::fs::File::create(f.a.join(name)).unwrap();
        file.set_len(len).unwrap();
    };
    sparse("ten.bin", CONFIRM_OVER);
    sparse("over.bin", CONFIRM_OVER + 1);
    sparse("max.bin", MAX_OPEN);
    sparse("huge.bin", MAX_OPEN + 1);
    let (_p, c) = w.phone(&["ses_a"]).await;
    let r = fetch(
        &c,
        &open_path("ses_a", "ten.bin"),
        &[("range", "bytes=0-9")],
    )
    .await;
    assert_eq!(r.status, 206, "10 MiB exactly needs no confirming");
    let r = fetch(&c, &open_path("ses_a", "over.bin"), &[]).await;
    assert_eq!(code(&r), (409, "confirm_needed".into()));
    let e = &json_of(&r)["error"];
    assert_eq!(e["name"], "over.bin");
    assert_eq!(e["size"], CONFIRM_OVER + 1);
    assert_eq!(
        e["warning"],
        super::session_files::warning(
            "over.bin",
            CONFIRM_OVER + 1,
            super::session_files::Transfer::Download
        )
    );
    let warning = e["warning"].as_str().unwrap();
    assert!(
        warning.starts_with("over.bin is 10,485,761 bytes (10.5 MB)."),
        "{warning}"
    );
    assert!(warning.ends_with("Download it?"), "{warning}");
    let r = fetch(
        &c,
        &format!("{}&confirmed=1", open_path("ses_a", "over.bin")),
        &[],
    )
    .await;
    assert_eq!(r.status, 200);
    assert_eq!(r.body.len() as u64, CONFIRM_OVER + 1);
    let r = fetch(
        &c,
        &format!("{}&confirmed=2", open_path("ses_a", "over.bin")),
        &[],
    )
    .await;
    assert_eq!(code(&r), (400, "bad_request".into()));
    let r = head(&c, &open_path("ses_a", "max.bin")).await;
    assert_eq!(r.status, 200);
    assert_eq!(r.header("content-length"), Some(&*MAX_OPEN.to_string()));
    let r = fetch(
        &c,
        &format!("{}&confirmed=1", open_path("ses_a", "max.bin")),
        &[("range", "bytes=-4")],
    )
    .await;
    assert_eq!(r.status, 206);
    assert_eq!(r.body, [0u8; 4]);
    let r = fetch(
        &c,
        &format!("{}&confirmed=1", open_path("ses_a", "huge.bin")),
        &[],
    )
    .await;
    assert_eq!(code(&r), (413, "too_large".into()));
    assert_eq!(json_of(&r)["error"]["size"], MAX_OPEN + 1);
    assert_eq!(head(&c, &open_path("ses_a", "huge.bin")).await.status, 413);
    w.stop().await;
}

/// File transfers share the gateway's places with `/media`: four at once,
/// a fifth waits. A transfer the device stops reading is reset after the
/// stall time, giving its place back; one that keeps reading is never cut,
/// however long it takes.
#[tokio::test(flavor = "multi_thread")]
async fn transfers_share_four_places_and_a_stalled_one_is_reset() {
    use super::light::AT_ONCE;
    // The stall time is longer than setting up the four held transfers
    // takes under load: the first is held while the others start, and at
    // 400 ms it was sometimes reset before the fourth had its place.
    let stall = Duration::from_secs(2);
    let w = W::start_with(instant(), |o| o.stall = stall).await;
    let places = w.ready.places.clone();
    let f = folders();
    session_in(&w, "ses_a", &f.a);
    let big: Vec<u8> = (0..(CONFIRM_OVER as usize - 1024))
        .map(|i| (i % 253) as u8)
        .collect();
    std::fs::write(f.a.join("big.bin"), &big).unwrap();
    let (_p, c) = w.phone(&["ses_a"]).await;
    let path = open_path("ses_a", "big.bin");
    // Devices that read the first bytes, then stop reading.
    let reader = || async {
        let (mut send, mut recv) = c.open_bi().await.unwrap();
        send.write_all(&super::http::request_bytes("GET", &path, &[], b""))
            .await
            .unwrap();
        send.finish().unwrap();
        let mut buf = [0u8; 1024];
        let got = tokio::time::timeout(WAIT, recv.read(&mut buf))
            .await
            .unwrap()
            .unwrap();
        assert!(got.is_some_and(|n| n > 0), "the answer began");
        (send, recv)
    };
    let mut held = vec![];
    for _ in 0..AT_ONCE {
        held.push(reader().await);
    }
    assert_eq!(places.taken(), AT_ONCE);
    let fifth = {
        let (c, path) = (c.clone(), path.clone());
        tokio::spawn(async move { phone::fetch(&c, &path).await.unwrap() })
    };
    // Each stalled transfer is reset, so the fifth gets a place and the
    // whole file.
    let r = tokio::time::timeout(WAIT, fifth).await.unwrap().unwrap();
    assert_eq!(r.status, 200);
    assert!(r.body == big, "whole");
    for (_send, mut recv) in held {
        let mut sink = vec![0u8; 1 << 16];
        let end = loop {
            match tokio::time::timeout(WAIT, recv.read(&mut sink))
                .await
                .unwrap()
            {
                Ok(Some(_)) => continue,
                other => break other,
            }
        };
        assert!(
            matches!(end, Err(iroh::endpoint::ReadError::Reset(_))),
            "a stalled transfer is reset, never ended as if whole: {end:?}"
        );
    }
    eventually("every place is given back", || places.taken() == 0).await;
    // A slow reader that keeps reading is never cut.
    let (mut send, mut recv) = c.open_bi().await.unwrap();
    send.write_all(&super::http::request_bytes("GET", &path, &[], b""))
        .await
        .unwrap();
    send.finish().unwrap();
    let mut got = vec![];
    let mut buf = vec![0u8; 256 * 1024];
    let mut reads = 0;
    while let Some(n) = tokio::time::timeout(WAIT, recv.read(&mut buf))
        .await
        .unwrap()
        .unwrap()
    {
        got.extend_from_slice(&buf[..n]);
        reads += 1;
        if reads % 8 == 0 {
            tokio::time::sleep(stall / 4).await;
        }
    }
    let end = got.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
    assert!(got[end + 4..] == big[..], "whole");
    w.stop().await;
}

/// Each use from the phone moves the session's bucket clock on: opening
/// the session (its snapshot), opening a file, a prompt and sharing. A
/// `HEAD`, a list of sessions and asking where an upload stands don't.
#[tokio::test(flavor = "multi_thread")]
async fn each_use_from_the_phone_moves_the_clock() {
    use super::control_tests::{post, Owner};
    let w = W::start(instant()).await;
    let f = folders();
    session_in(&w, "ses_a", &f.a);
    std::fs::write(f.a.join("n.md"), "# n\n").unwrap();
    let buckets = crate::session_bucket::Buckets::beside(&w.sessions_db());
    buckets.make_shared("ses_a").unwrap();
    let clock = buckets
        .dir("ses_a")
        .unwrap()
        .join(crate::session_bucket::CLOCK);
    let reset = || std::fs::write(&clock, "{\"last_used\": 1000}\n").unwrap();
    let moved = || buckets.last_used("ses_a").unwrap() > 1000;
    let (_p, c) = w.phone(&["ses_a"]).await;

    reset();
    assert_eq!(head(&c, &open_path("ses_a", "n.md")).await.status, 200);
    get(&c, "/v1/sessions").await;
    assert!(!moved(), "a HEAD or the list isn't a use");
    assert_eq!(
        fetch(&c, &open_path("ses_a", "n.md"), &[]).await.status,
        200
    );
    assert!(moved(), "opening a file");
    // Held by a process from here on (whose folder is another).
    let tap = w.tap("ses_a").await;
    let (owner, mut turns) = Owner::new(&[&tap]);
    w.hub.set_controller(owner.clone());
    reset();
    get(&c, "/v1/sessions/ses_a").await;
    assert!(moved(), "opening the session");
    reset();
    let r = post(&c, "/v1/sessions/ses_a/messages", json!({"text": "hi"})).await;
    assert_eq!(r.status, 202);
    turns.recv().await.unwrap();
    assert!(moved(), "a prompt");
    owner.finish("ses_a");
    reset();
    let body = b"# shared\n";
    use sha2::Digest;
    let r = post(
        &c,
        "/v1/sessions/ses_a/uploads",
        json!({"name": "s.md", "size": body.len(), "sha256": super::shares::hex(&sha2::Sha256::digest(body))}),
    )
    .await;
    let uid = r.body["id"].as_str().unwrap().to_string();
    get(&c, &format!("/v1/sessions/ses_a/uploads/{uid}")).await;
    assert!(!moved(), "asking where an upload stands isn't a use");
    let r = tokio::time::timeout(
        WAIT,
        phone::request(
            &c,
            "PUT",
            &format!("/v1/sessions/ses_a/uploads/{uid}?offset=0"),
            &[],
            body,
        ),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(r.body["complete"], true);
    assert!(moved(), "sharing a file");
    w.stop().await;
}
