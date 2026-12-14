use super::*;
use crate::session_bucket::Buckets;
use sha2::{Digest, Sha256};

const DEV: &str = "dev1";
const SES: &str = "ses_a";

struct T {
    _tmp: tempfile::TempDir,
    dir: PathBuf,
    buckets: Buckets,
    shares: Shares,
}

fn t_with(limits: Limits) -> T {
    let tmp = tempfile::tempdir_in("/tmp").unwrap();
    let base = tmp.path().canonicalize().unwrap();
    let dir = base.join("data").join(DIR);
    let buckets = Buckets::new(base.join("data/sessions"));
    let shares = Shares::open(&dir, limits).unwrap();
    T {
        _tmp: tmp,
        dir,
        buckets,
        shares,
    }
}

fn t() -> T {
    t_with(Limits::default())
}

fn sha(b: &[u8]) -> String {
    hex(&Sha256::digest(b))
}

fn begin(name: &str, bytes: &[u8]) -> Begin {
    Begin {
        name: name.into(),
        size: bytes.len() as u64,
        sha256: sha(bytes),
        confirmed: false,
    }
}

impl T {
    fn start(&self, name: &str, bytes: &[u8]) -> String {
        let v = self.shares.begin(DEV, SES, &begin(name, bytes)).unwrap();
        v["id"].as_str().unwrap().to_string()
    }

    fn put(&self, id: &str, offset: u64, body: &[u8]) -> Put {
        self.shares
            .put(DEV, SES, id, offset, body, &self.buckets, SES)
    }

    /// Send all of `bytes` in pieces of `piece`: the last answer.
    fn send(&self, id: &str, bytes: &[u8], piece: usize) -> Put {
        let mut at = 0;
        loop {
            let end = (at + piece).min(bytes.len());
            let p = self.put(id, at as u64, &bytes[at..end]);
            at = end;
            match p {
                Put::Moved(_) if at < bytes.len() => continue,
                other => return other,
            }
        }
    }
}

fn finished(p: Put) -> Value {
    match p {
        Put::Finished(v) | Put::Again(v) => v,
        other => panic!("not finished: {other:?}"),
    }
}

fn refused(p: Put) -> Response {
    match p {
        Put::Refused(r) | Put::Failed(r) => r,
        other => panic!("not refused: {other:?}"),
    }
}

fn code(r: &Response) -> (u16, &str) {
    (r.status, r.body["error"]["code"].as_str().unwrap_or(""))
}

fn mode(p: &Path) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(p).unwrap().permissions().mode() & 0o777
}

fn pdf(n: usize) -> Vec<u8> {
    let mut b = b"%PDF-1.7\n".to_vec();
    b.resize(n.max(9), b'x');
    b
}

/// A zip's first local header, naming `entry`.
fn zip(entry: &str) -> Vec<u8> {
    let mut b = b"PK\x03\x04".to_vec();
    b.extend_from_slice(&[0u8; 22]);
    b.extend_from_slice(&(entry.len() as u16).to_le_bytes());
    b.extend_from_slice(&[0, 0]);
    b.extend_from_slice(entry.as_bytes());
    b.extend_from_slice(b"rest of the zip");
    b
}

fn heif(major: &[u8; 4], compatible: &[&[u8; 4]]) -> Vec<u8> {
    let size = 16 + 4 * compatible.len();
    let mut b = (size as u32).to_be_bytes().to_vec();
    b.extend_from_slice(b"ftyp");
    b.extend_from_slice(major);
    b.extend_from_slice(&[0, 0, 0, 0]);
    for c in compatible {
        b.extend_from_slice(*c);
    }
    b.extend_from_slice(b"rest");
    b
}

#[test]
fn names_are_cleaned_and_keep_an_allowed_extension() {
    for (given, want) in [
        ("report.pdf", Some("report.pdf")),
        ("  report.PDF ", Some("report.PDF")),
        ("../../etc/report.pdf", Some("etcreport.pdf")),
        ("a\\b/c.md", Some("abc.md")),
        (".hidden.txt", Some("hidden.txt")),
        ("...x.csv", Some("x.csv")),
        ("bad\u{0}\u{7}\u{202e}name.png", Some("badname.png")),
        ("notes.txt.exe", None),
        ("script.sh", None),
        ("page.html", None),
        ("noext", None),
        (".pdf", None),
        ("", None),
        ("/", None),
    ] {
        assert_eq!(clean_name(given).as_deref(), want, "{given:?}");
    }
    let long = format!("{}.xlsx", "é".repeat(300));
    let n = clean_name(&long).unwrap();
    assert_eq!(n.chars().count(), MAX_NAME);
    assert!(n.ends_with(".xlsx"));
    for e in EXTENSIONS {
        assert!(clean_name(&format!("f.{e}")).is_some(), "{e}");
    }
}

#[test]
fn each_type_is_checked_by_its_signature_or_as_text() {
    let png = b"\x89PNG\r\n\x1a\n....".to_vec();
    let cases: Vec<(&str, Vec<u8>, bool)> = vec![
        ("pdf", pdf(20), true),
        ("pdf", b"<html><script>".to_vec(), false),
        ("png", png.clone(), true),
        ("png", b"GIF89a".to_vec(), false),
        ("jpg", vec![0xff, 0xd8, 0xff, 0xe0, 1, 2], true),
        ("jpeg", vec![0xff, 0xd8, 0xff, 0xdb], true),
        ("jpg", png.clone(), false),
        ("gif", b"GIF87a....".to_vec(), true),
        ("gif", b"GIF89a....".to_vec(), true),
        ("gif", b"GIF90a....".to_vec(), false),
        ("webp", b"RIFF\0\0\0\0WEBPVP8 ".to_vec(), true),
        ("webp", b"RIFF\0\0\0\0WAVEfmt ".to_vec(), false),
        ("heic", heif(b"heic", &[b"mif1"]), true),
        ("heic", heif(b"mif1", &[b"heic"]), true),
        ("heic", heif(b"isom", &[b"mp41"]), false),
        ("heic", b"short".to_vec(), false),
        ("xlsx", zip("[Content_Types].xml"), true),
        ("xlsx", zip("xl/workbook.xml"), true),
        ("xlsx", zip("_rels/.rels"), true),
        ("xlsx", zip("docProps/app.xml"), true),
        ("xlsx", zip("word/document.xml"), false),
        ("xlsx", zip("payload.exe"), false),
        ("xlsx", b"PK\x03\x04".to_vec(), false),
        ("txt", "plain text, é ✓".as_bytes().to_vec(), true),
        ("md", b"# title\n".to_vec(), true),
        ("csv", b"a,b\n1,2\n".to_vec(), true),
        ("tsv", b"a\tb\n".to_vec(), true),
        ("json", b"{\"a\": 1}".to_vec(), true),
        ("markdown", b"\xff\xfe not utf-8".to_vec(), false),
        ("txt", b"cut mid character \xe2\x9c".to_vec(), false),
        ("exe", b"MZ".to_vec(), false),
    ];
    let tmp = tempfile::tempdir().unwrap();
    for (i, (ext, bytes, ok)) in cases.into_iter().enumerate() {
        let p = tmp.path().join(format!("{i}.{ext}"));
        std::fs::write(&p, &bytes).unwrap();
        assert_eq!(type_matches(ext, &p), ok, "{ext} {bytes:?}");
    }
    // UTF-8 read in pieces: a character cut across two reads is fine.
    let mut text = "a".repeat(64 * 1024 - 1).into_bytes();
    text.extend_from_slice("✓ and more é".as_bytes());
    let p = tmp.path().join("long.txt");
    std::fs::write(&p, &text).unwrap();
    assert!(type_matches("txt", &p));
    text.push(0xc3);
    std::fs::write(&p, &text).unwrap();
    assert!(
        !type_matches("txt", &p),
        "an unfinished character at the end"
    );
}

#[test]
fn starting_an_upload_checks_the_name_the_size_and_the_checksum() {
    let t = t();
    let b = |name: &str, size: u64, confirmed: bool| Begin {
        name: name.into(),
        size,
        sha256: "a".repeat(64),
        confirmed,
    };
    let r = t
        .shares
        .begin(DEV, SES, &b("x.exe", 10, false))
        .unwrap_err();
    assert_eq!(code(&r), (415, "unsupported_type"));
    let r = t.shares.begin(DEV, SES, &b("x.pdf", 0, false)).unwrap_err();
    assert_eq!(code(&r), (400, "bad_request"));
    let r = t
        .shares
        .begin(DEV, SES, &b("x.pdf", MAX_SIZE + 1, true))
        .unwrap_err();
    assert_eq!(code(&r), (413, "too_large"));
    assert_eq!(r.body["error"]["size"], MAX_SIZE + 1);
    // Over 10 MiB: the user confirms first, with the exact size.
    let r = t
        .shares
        .begin(DEV, SES, &b("big.pdf", 48_211_340, false))
        .unwrap_err();
    assert_eq!(code(&r), (409, "confirm_needed"));
    assert_eq!(r.body["error"]["name"], "big.pdf");
    assert_eq!(r.body["error"]["size"], 48_211_340);
    assert_eq!(
        r.body["error"]["warning"],
        "big.pdf is 48,211,340 bytes (48.2 MB). Sending it uses that much data, which may count against a mobile data plan, and can take a while on a slow connection. Send it?"
    );
    let v = t
        .shares
        .begin(DEV, SES, &b("big.pdf", 48_211_340, true))
        .unwrap();
    assert_eq!(v["offset"], 0);
    assert_eq!(v["chunk"], CHUNK);
    assert_eq!(v["expires_in"], 24 * 3600);
    assert!(valid_id(v["id"].as_str().unwrap()));
    // Exactly 10 MiB needs no confirming.
    t.shares
        .begin(DEV, SES, &b("ten.pdf", CONFIRM_OVER, false))
        .unwrap();
    // The body.
    for body in [
        &b"[]"[..],
        b"{\"name\": \"a.pdf\", \"size\": 3}",
        b"{\"name\": \"a.pdf\", \"size\": -1, \"sha256\": \"\"}",
        b"{\"name\": \"a.pdf\", \"size\": 3, \"sha256\": \"zz\"}",
        b"{\"name\": 7, \"size\": 3, \"sha256\": \"aaaa\"}",
    ] {
        assert_eq!(Begin::parse(body).unwrap_err().status, 400, "{body:?}");
    }
    let ok = format!(
        "{{\"name\": \"a.pdf\", \"size\": 3, \"sha256\": \"{}\", \"confirmed\": true}}",
        "AB".repeat(32)
    );
    let b = Begin::parse(ok.as_bytes()).unwrap();
    assert_eq!(b.sha256, "ab".repeat(32), "lower-cased");
    assert!(b.confirmed);
    let wrong = format!(
        "{{\"name\": \"a.pdf\", \"size\": 3, \"sha256\": \"{}\", \"confirmed\": 1}}",
        "a".repeat(64)
    );
    assert_eq!(Begin::parse(wrong.as_bytes()).unwrap_err().status, 400);
}

#[test]
fn pieces_in_order_make_the_file_in_the_shared_folder() {
    let t = t();
    let bytes = pdf(3 * CHUNK + 17);
    let id = t.start("report.pdf", &bytes);
    let part = t.dir.join(format!("{id}.part"));
    assert_eq!(mode(&part), 0o600, "owner-only");
    assert_eq!(mode(&t.dir), 0o700);
    assert_eq!(mode(&t.dir.join(format!("{id}.json"))), 0o600);
    match t.put(&id, 0, &bytes[..CHUNK]) {
        Put::Moved(v) => assert_eq!(v["offset"], CHUNK),
        other => panic!("{other:?}"),
    }
    let st = t.shares.status(DEV, SES, &id, &t.buckets).unwrap();
    assert_eq!(st["offset"], CHUNK);
    assert_eq!(st["complete"], false);
    assert_eq!(st["name"], "report.pdf");
    assert_eq!(st["size"], bytes.len());
    assert!(st["expires_in"].as_u64().unwrap() > 24 * 3600 - 60);
    let v = finished(t.send_from(&id, &bytes, CHUNK, CHUNK));
    let shared = t.buckets.shared_dir(SES).unwrap();
    assert_eq!(v["complete"], true);
    assert_eq!(v["bytes"], bytes.len());
    assert_eq!(v["path"], json!(shared.join("report.pdf")));
    assert_eq!(v["expires_at"], json!(t.buckets.expires_at(SES)));
    assert!(v["expires_at"].as_i64().unwrap() > crate::session_bucket::now_ms());
    assert_eq!(std::fs::read(shared.join("report.pdf")).unwrap(), bytes);
    assert_eq!(mode(&shared.join("report.pdf")), 0o600);
    assert_eq!(mode(&shared), 0o700);
    assert_eq!(mode(&t.buckets.dir(SES).unwrap()), 0o700);
    assert!(!part.exists(), "the part goes once it's moved");
    // The last piece's answer, lost and asked again, or resent.
    assert_eq!(t.shares.status(DEV, SES, &id, &t.buckets).unwrap(), v);
    assert!(matches!(t.put(&id, 0, b"x"), Put::Again(a) if a == v));
    // The record stays for a message to name.
    let s = t.shares.claim(DEV, SES, std::slice::from_ref(&id)).unwrap();
    assert_eq!(s[0].path, shared.join("report.pdf"));
    assert_eq!(s[0].bytes, bytes.len() as u64);
    assert_eq!(t.shares.count(), (0, 1));
}

impl T {
    fn send_from(&self, id: &str, bytes: &[u8], from: usize, piece: usize) -> Put {
        let mut at = from;
        loop {
            let end = (at + piece).min(bytes.len());
            let p = self.put(id, at as u64, &bytes[at..end]);
            at = end;
            match p {
                Put::Moved(_) if at < bytes.len() => continue,
                other => return other,
            }
        }
    }
}

#[test]
fn a_piece_sent_twice_or_out_of_order_does_no_harm() {
    let t = t();
    let bytes = pdf(1000);
    let id = t.start("a.pdf", &bytes);
    assert!(matches!(t.put(&id, 0, &bytes[..400]), Put::Moved(_)));
    for (offset, body) in [
        (0u64, &bytes[..400]),
        (800, &bytes[800..]),
        (399, &bytes[399..500]),
    ] {
        let r = refused(t.put(&id, offset, body));
        assert_eq!(code(&r), (409, "offset"), "{offset}");
        assert_eq!(r.body["error"]["offset"], 400, "the right offset");
    }
    // Past the declared size: 400, nothing written.
    let mut more = bytes[400..].to_vec();
    more.push(b'!');
    assert_eq!(code(&refused(t.put(&id, 400, &more))), (400, "bad_request"));
    let r = refused(t.put(&id, 400, &vec![0u8; CHUNK + 1]));
    assert_eq!(code(&r), (413, "too_large"));
    assert_eq!(
        t.shares.status(DEV, SES, &id, &t.buckets).unwrap()["offset"],
        400
    );
    let v = finished(t.put(&id, 400, &bytes[400..]));
    assert_eq!(
        std::fs::read(v["path"].as_str().unwrap()).unwrap(),
        bytes,
        "every byte once"
    );
}

#[test]
fn another_device_or_session_never_sees_an_upload() {
    let t = t();
    let bytes = pdf(100);
    let id = t.start("a.pdf", &bytes);
    for (dev, ses) in [("dev2", SES), (DEV, "ses_b"), ("dev2", "ses_b")] {
        assert_eq!(
            code(&t.shares.status(dev, ses, &id, &t.buckets).unwrap_err()),
            (404, "not_found")
        );
        let p = t.shares.put(dev, ses, &id, 0, &bytes, &t.buckets, ses);
        assert_eq!(code(&refused(p)), (404, "not_found"));
        assert_eq!(
            code(&t.shares.delete(dev, ses, &id).unwrap_err()),
            (404, "not_found")
        );
        assert_eq!(
            code(
                &t.shares
                    .claim(dev, ses, std::slice::from_ref(&id))
                    .unwrap_err()
            ),
            (404, "not_found")
        );
    }
    assert_eq!(
        code(
            &t.shares
                .status(DEV, SES, "upl_nope", &t.buckets)
                .unwrap_err()
        ),
        (404, "not_found")
    );
    // Not finished: a message can't name it yet.
    assert_eq!(
        code(
            &t.shares
                .claim(DEV, SES, std::slice::from_ref(&id))
                .unwrap_err()
        ),
        (409, "incomplete")
    );
    // Thrown away.
    t.shares.delete(DEV, SES, &id).unwrap();
    assert!(!t.dir.join(format!("{id}.part")).exists());
    assert!(!t.dir.join(format!("{id}.json")).exists());
    assert_eq!(
        code(&t.shares.status(DEV, SES, &id, &t.buckets).unwrap_err()),
        (404, "not_found")
    );
}

#[test]
fn a_wrong_checksum_or_type_deletes_the_upload() {
    let t = t();
    let bytes = pdf(500);
    let mut b = begin("a.pdf", &bytes);
    b.sha256 = sha(b"something else");
    let id = t.shares.begin(DEV, SES, &b).unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    let r = refused(t.send(&id, &bytes, 200));
    assert_eq!(code(&r), (422, "checksum"));
    assert!(t.shares.record(DEV, SES, &id).is_none());
    assert!(
        std::fs::read_dir(&t.dir).unwrap().next().is_none(),
        "nothing left"
    );
    // A .pdf that's a page.
    let html = b"<html><script>alert(1)</script></html>";
    let id = t.start("a.pdf", html);
    let r = refused(t.send(&id, html, 1000));
    assert_eq!(code(&r), (415, "unsupported_type"));
    assert!(t.shares.record(DEV, SES, &id).is_none());
    assert!(!t.buckets.shared_dir(SES).unwrap().join("a.pdf").exists());
    // Text that isn't UTF-8.
    let latin = b"caf\xe9";
    let id = t.start("notes.txt", latin);
    assert_eq!(
        code(&refused(t.send(&id, latin, 10))),
        (415, "unsupported_type")
    );
}

#[test]
fn the_shared_folder_is_never_overwritten() {
    let t = t();
    let shared = t.buckets.make_shared(SES).unwrap();
    std::fs::write(shared.join("a.md"), "mine").unwrap();
    let mut paths = vec![];
    for i in 0..3 {
        let body = format!("# version {i}\n").into_bytes();
        let id = t.start("a.md", &body);
        let v = finished(t.send(&id, &body, 4));
        paths.push(PathBuf::from(v["path"].as_str().unwrap()));
        assert_eq!(std::fs::read(&paths[i]).unwrap(), body);
    }
    assert_eq!(
        paths,
        [
            shared.join("a (1).md"),
            shared.join("a (2).md"),
            shared.join("a (3).md")
        ]
    );
    assert_eq!(
        std::fs::read_to_string(shared.join("a.md")).unwrap(),
        "mine"
    );
    assert_eq!(numbered("x", 2), "x (2)");
    assert_eq!(numbered("x.tar.md", 1), "x.tar (1).md");
}

#[test]
fn a_partial_upload_survives_a_restart_and_expires_a_day_after_its_last_piece() {
    let tmp = tempfile::tempdir_in("/tmp").unwrap();
    let dir = tmp.path().join(DIR);
    let buckets = Buckets::new(tmp.path().join("sessions"));
    let bytes = pdf(5000);
    let (id, done_id) = {
        let s = Shares::open(&dir, Limits::default()).unwrap();
        let id = s.begin(DEV, SES, &begin("a.pdf", &bytes)).unwrap()["id"]
            .as_str()
            .unwrap()
            .to_string();
        assert!(matches!(
            s.put(DEV, SES, &id, 0, &bytes[..3000], &buckets, SES),
            Put::Moved(_)
        ));
        let small = b"# done\n";
        let done_id = s.begin(DEV, SES, &begin("d.md", small)).unwrap()["id"]
            .as_str()
            .unwrap()
            .to_string();
        assert!(matches!(
            s.put(DEV, SES, &done_id, 0, small, &buckets, SES),
            Put::Finished(_)
        ));
        (id, done_id)
    };
    // Junk in the folder goes; the uploads stay.
    std::fs::write(dir.join("stray.part"), "x").unwrap();
    std::fs::write(dir.join("upl_orphan.part"), "x").unwrap();
    std::fs::write(dir.join("upl_x.json.tmp"), "x").unwrap();
    let s = Shares::open(&dir, Limits::default()).unwrap();
    assert!(!dir.join("stray.part").exists());
    assert!(!dir.join("upl_orphan.part").exists());
    assert!(!dir.join("upl_x.json.tmp").exists());
    assert_eq!(s.status(DEV, SES, &id, &buckets).unwrap()["offset"], 3000);
    assert!(s.claim(DEV, SES, std::slice::from_ref(&done_id)).is_ok());
    // A day without a piece: deleted, on the next sweep or start.
    let now = crate::session_bucket::now_ms();
    assert!(s.sweep_at(now + 23 * 3600 * 1000).is_empty());
    let gone = s.sweep_at(now + 24 * 3600 * 1000 + 1000);
    assert_eq!(gone.len(), 2);
    assert!(s.record(DEV, SES, &id).is_none());
    assert!(!dir.join(format!("{id}.part")).exists());
    // The finished file itself stays in the shared folder.
    assert!(buckets.shared_dir(SES).unwrap().join("d.md").exists());
}

#[test]
fn a_piece_keeps_an_upload_alive() {
    let t = t_with(Limits {
        keep: Duration::from_secs(3600),
        ..Default::default()
    });
    let bytes = pdf(100);
    let id = t.start("a.pdf", &bytes);
    let started = crate::session_bucket::now_ms();
    assert!(t.shares.sweep_at(started + 1800 * 1000).is_empty());
    assert!(matches!(t.put(&id, 0, &bytes[..10]), Put::Moved(_)));
    assert!(t.shares.sweep_at(started + 3500 * 1000).is_empty());
    assert_eq!(
        t.shares.status(DEV, SES, &id, &t.buckets).unwrap()["offset"],
        10
    );
}

#[test]
fn a_revoked_devices_uploads_go() {
    let t = t();
    let id = t.start("a.pdf", &pdf(10));
    let other = t
        .shares
        .begin("dev2", SES, &begin("b.pdf", &pdf(10)))
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    t.shares.drop_device(DEV);
    assert!(t.shares.record(DEV, SES, &id).is_none());
    assert!(t.shares.record("dev2", SES, &other).is_some());
}

#[test]
fn the_quotas_hold_under_concurrent_starts() {
    let mib = 1024 * 1024;
    let t = std::sync::Arc::new(t_with(Limits {
        per_device: 3,
        per_device_bytes: 500 * mib,
        total_bytes: 2048 * mib,
        ..Default::default()
    }));
    let start = |dev: &str, size: u64| {
        t.shares.begin(
            dev,
            SES,
            &Begin {
                name: "f.pdf".into(),
                size,
                sha256: "a".repeat(64),
                confirmed: true,
            },
        )
    };
    // Three in progress per device.
    for _ in 0..3 {
        start("d0", mib).unwrap();
    }
    assert_eq!(
        code(&start("d0", 1).unwrap_err()),
        (429, "too_many_uploads")
    );
    // 500 MiB per device (with the defaults, three uploads of at most
    // 100 MiB never reach it; with more allowed in progress, they do).
    let t3 = t_with(Limits {
        per_device: 10,
        ..Default::default()
    });
    let big = |size: u64| {
        t3.shares.begin(
            "d1",
            SES,
            &Begin {
                name: "f.pdf".into(),
                size,
                sha256: "a".repeat(64),
                confirmed: true,
            },
        )
    };
    for _ in 0..5 {
        big(100 * mib).unwrap();
    }
    assert_eq!(
        code(&big(1).unwrap_err()),
        (429, "too_many_uploads"),
        "one byte more would pass 500 MiB"
    );
    start("d1", 100 * mib).unwrap();
    start("d1", 100 * mib).unwrap();
    // Many devices at once against the machine's 2 GiB: never over it.
    let ok = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    std::thread::scope(|s| {
        for d in 0..40 {
            let (t, ok) = (t.clone(), ok.clone());
            s.spawn(move || {
                let r = t.shares.begin(
                    &format!("m{d}"),
                    SES,
                    &Begin {
                        name: "f.pdf".into(),
                        size: 100 * mib,
                        sha256: "a".repeat(64),
                        confirmed: true,
                    },
                );
                match r {
                    Ok(_) => {
                        ok.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    }
                    Err(e) => assert_eq!(code(&e), (429, "too_many_uploads")),
                }
            });
        }
    });
    let (_, _, all) = t.shares.in_progress("");
    assert!(all <= 2048 * mib, "{all}");
    // 203 MiB were taken before: 18 more of 100 MiB fit.
    assert_eq!(ok.load(std::sync::atomic::Ordering::SeqCst), 18);
    // A finished upload no longer counts.
    let t2 = t_with(Limits {
        per_device: 1,
        ..Default::default()
    });
    let small = b"# x\n";
    let id = t2.start("x.md", small);
    assert_eq!(
        code(
            &t2.shares
                .begin(DEV, SES, &begin("y.md", small))
                .unwrap_err()
        ),
        (429, "too_many_uploads")
    );
    finished(t2.send(&id, small, 100));
    t2.shares.begin(DEV, SES, &begin("y.md", small)).unwrap();
}

#[test]
fn concurrent_pieces_of_one_upload_write_each_byte_once() {
    let t = std::sync::Arc::new(t());
    let bytes = pdf(64 * 1024);
    let id = t.start("a.pdf", &bytes);
    // Many senders racing the same pieces, each asking where it stands.
    std::thread::scope(|s| {
        for _ in 0..8 {
            let (t, id, bytes) = (t.clone(), id.clone(), bytes.clone());
            s.spawn(move || loop {
                let at = match t.shares.status(DEV, SES, &id, &t.buckets) {
                    Ok(v) if v["complete"] == true => return,
                    Ok(v) => v["offset"].as_u64().unwrap() as usize,
                    Err(e) => panic!("{e:?}"),
                };
                let end = (at + 1000).min(bytes.len());
                match t.put(&id, at as u64, &bytes[at..end]) {
                    Put::Finished(_) | Put::Again(_) => return,
                    Put::Moved(_) => {}
                    Put::Refused(r) => {
                        assert!(matches!(code(&r), (409, "offset") | (409, "busy")), "{r:?}")
                    }
                    Put::Failed(r) => panic!("{r:?}"),
                }
            });
        }
    });
    let shared = t.buckets.shared_dir(SES).unwrap();
    assert_eq!(std::fs::read(shared.join("a.pdf")).unwrap(), bytes);
    assert_eq!(std::fs::read_dir(&shared).unwrap().count(), 1, "once");
}

/// A writer that lets `rate` bytes through per tick and fails after
/// `cut_after` bytes, as a connection that drops mid-request does.
struct Throttled {
    inner: tokio::io::DuplexStream,
    left: usize,
}

impl tokio::io::AsyncWrite for Throttled {
    fn poll_write(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &[u8],
    ) -> std::task::Poll<std::io::Result<usize>> {
        if self.left == 0 {
            return std::task::Poll::Ready(Err(std::io::ErrorKind::ConnectionReset.into()));
        }
        // A slow link: at most 16 KiB a write.
        let n = buf.len().min(16 * 1024).min(self.left);
        match std::pin::Pin::new(&mut self.inner).poll_write(cx, &buf[..n]) {
            std::task::Poll::Ready(Ok(k)) => {
                self.left -= k;
                std::task::Poll::Ready(Ok(k))
            }
            other => other,
        }
    }

    fn poll_flush(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

/// Stress: a 100 MiB file over a slow link that drops again and again,
/// each piece a request read by the gateway's own parser with the
/// piece's body limit, completes, and no byte is sent more than the cut
/// pieces' worth again: it never starts over.
#[tokio::test(flavor = "multi_thread")]
async fn a_100_mib_file_over_a_cut_and_throttled_link_completes_without_starting_over() {
    use rand::{Rng, SeedableRng};
    use tokio::io::AsyncWriteExt;
    let t = std::sync::Arc::new(t());
    let mut rng = rand::rngs::StdRng::seed_from_u64(105);
    let mut bytes = vec![0u8; MAX_SIZE as usize];
    rng.fill(&mut bytes[..]);
    bytes[..5].copy_from_slice(b"%PDF-");
    let mut b = begin("big.pdf", &bytes);
    b.confirmed = true;
    let id = t.shares.begin(DEV, SES, &b).unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    let path = format!("/v1/sessions/{SES}/uploads/{id}");
    let (mut sent, mut cuts, mut asked) = (0usize, 0usize, 0usize);
    let mut at = 0usize;
    let mut done = None;
    while done.is_none() {
        // A new connection: ask where the upload stands, as the app does
        // after a break.
        if at == 0 || cuts > asked {
            asked = cuts;
            let v = t.shares.status(DEV, SES, &id, &t.buckets).unwrap();
            at = v["offset"].as_u64().unwrap() as usize;
        }
        let end = (at + CHUNK).min(bytes.len());
        let req = super::super::http::request_bytes(
            "PUT",
            &format!("{path}?offset={at}"),
            &[],
            &bytes[at..end],
        );
        // One in five requests is cut somewhere along the way.
        let cut = rng.gen_ratio(1, 5).then(|| rng.gen_range(1..req.len()));
        let (client, mut server) = tokio::io::duplex(64 * 1024);
        let mut w = Throttled {
            inner: client,
            left: cut.unwrap_or(usize::MAX),
        };
        let writer = tokio::spawn(async move {
            let r = w.write_all(&req).await;
            drop(w);
            r
        });
        let read = async {
            let head = super::super::http::read_head(&mut server).await?;
            super::super::http::read_body(&mut server, head, CHUNK).await
        };
        let got = read.await;
        let wrote = writer.await.unwrap();
        sent += match cut {
            Some(c) => c,
            None => end - at,
        };
        match got {
            Ok(r) => {
                assert!(wrote.is_ok());
                let offset: u64 = r.param("offset").unwrap().parse().unwrap();
                let (t2, id2, body) = (t.clone(), id.clone(), r.body);
                let p = tokio::task::spawn_blocking(move || {
                    t2.shares
                        .put(DEV, SES, &id2, offset, &body, &t2.buckets, SES)
                })
                .await
                .unwrap();
                match p {
                    Put::Moved(v) => at = v["offset"].as_u64().unwrap() as usize,
                    Put::Finished(v) => done = Some(v),
                    other => panic!("{other:?}"),
                }
            }
            Err(_) => {
                assert!(cut.is_some(), "only a cut request fails");
                cuts += 1;
            }
        }
    }
    assert!(cuts > 10, "the link was cut {cuts} times");
    let v = done.unwrap();
    let file = std::fs::read(v["path"].as_str().unwrap()).unwrap();
    assert!(file == bytes, "whole and right");
    // Every byte went once, plus what the cut requests carried.
    assert!(
        sent <= bytes.len() + cuts * (CHUNK + 1024),
        "never started over: {sent} sent for {} bytes, {cuts} cuts",
        bytes.len()
    );
}

/// Review (PR #194): a name is held to 255 bytes, what file systems
/// allow, as well as 128 characters: 90 CJK characters are 270 bytes. The
/// stem is cut on a character boundary and the extension kept, and the
/// file lands in the shared folder under that name.
#[test]
fn a_long_name_in_cjk_is_cut_to_255_bytes() {
    let given = format!("{}.pdf", "報".repeat(90));
    let n = clean_name(&given).unwrap();
    assert!(n.len() <= MAX_NAME_BYTES, "{} bytes", n.len());
    assert!(n.chars().count() <= MAX_NAME);
    assert_eq!(n, format!("{}.pdf", "報".repeat(83)));
    // Mixed widths never split a character.
    for k in 0..8 {
        let g = format!("{}{}.markdown", "a".repeat(k), "😀".repeat(80));
        let n = clean_name(&g).unwrap();
        assert!(n.len() <= MAX_NAME_BYTES && n.ends_with(".markdown"), "{n}");
    }
    let t = t();
    let bytes = pdf(300);
    let id = t.start(&given, &bytes);
    let v = finished(t.send(&id, &bytes, 1000));
    assert_eq!(v["name"].as_str().unwrap(), n_of(&given));
    let shared = t.buckets.shared_dir(SES).unwrap();
    assert!(shared.join(n_of(&given)).is_file());
}

fn n_of(given: &str) -> String {
    clean_name(given).unwrap()
}

/// Review (PR #194): when the whole file can't be put in the shared
/// folder, the upload is deleted with a reason, so the phone starts over
/// rather than retrying a last piece that's hashed again every time.
#[test]
fn a_file_that_cant_be_put_in_place_deletes_the_upload() {
    let t = t();
    // Something not a folder where the session's bucket goes.
    std::fs::create_dir_all(t.buckets.root()).unwrap();
    std::fs::write(t.buckets.root().join(SES), "in the way").unwrap();
    let bytes = pdf(300);
    let id = t.start("a.pdf", &bytes);
    let r = match t.send(&id, &bytes, 1000) {
        Put::Failed(r) => r,
        other => panic!("{:?}", matches!(other, Put::Refused(_))),
    };
    assert_eq!(code(&r), (500, "internal"));
    assert!(r.body["error"]["message"]
        .as_str()
        .unwrap()
        .contains("start again"));
    assert!(t.shares.record(DEV, SES, &id).is_none());
    assert!(
        std::fs::read_dir(&t.dir).unwrap().next().is_none(),
        "nothing left"
    );
    // A retry of the last piece is refused without hashing anything.
    assert!(matches!(t.put(&id, 0, &bytes), Put::Refused(_)));
}

// #393: a piece is the device's own while its upload is in progress or
// finished, and for a while after it failed; never another device's or
// another session's, nor an upload deleted or unknown. The failed uploads
// remembered are bounded.
#[test]
fn a_piece_is_owned_only_by_its_uploads_device_and_session() {
    let t = t();
    let bytes = pdf(4096);
    let id = t.start("a.pdf", &bytes);
    assert!(t.shares.owns_piece(DEV, SES, &id));
    assert!(!t.shares.owns_piece("dev2", SES, &id));
    assert!(!t.shares.owns_piece(DEV, "ses_b", &id));
    assert!(!t.shares.owns_piece(DEV, SES, "nope"));
    finished(t.send(&id, &bytes, 1024));
    assert!(t.shares.owns_piece(DEV, SES, &id), "finished");
    t.shares.delete(DEV, SES, &id).unwrap();
    assert!(!t.shares.owns_piece(DEV, SES, &id), "deleted");

    let mut b = begin("b.pdf", &bytes);
    b.sha256 = "0".repeat(64);
    let bad = t.shares.begin(DEV, SES, &b).unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(matches!(t.send(&bad, &bytes, 1024), Put::Failed(_)));
    assert!(t.shares.owns_piece(DEV, SES, &bad), "failed lately");
    assert!(!t.shares.owns_piece("dev2", SES, &bad));
    // Old enough, or pushed out by newer failures, it's forgotten.
    t.shares.failed.lock().unwrap()[0].3 -= FAILED_KEPT.as_millis() as i64 + 1;
    assert!(!t.shares.owns_piece(DEV, SES, &bad), "failed long ago");
    t.shares.failed.lock().unwrap()[0].3 = crate::session_bucket::now_ms();
    let r = Record {
        id: String::new(),
        device: "dev3".into(),
        session: SES.into(),
        name: "x.pdf".into(),
        size: 1,
        sha256: String::new(),
        created: 0,
        done: None,
    };
    for i in 0..FAILED_MAX {
        t.shares.fail(&Record {
            id: format!("f{i}"),
            ..r.clone()
        });
    }
    assert_eq!(t.shares.failed.lock().unwrap().len(), FAILED_MAX);
    assert!(!t.shares.owns_piece(DEV, SES, &bad), "pushed out");
    assert!(t
        .shares
        .owns_piece("dev3", SES, &format!("f{}", FAILED_MAX - 1)));
}
