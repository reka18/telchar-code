//! Opening a session's files (D105), without a network: the types, the
//! warning, the path parameter, the scope and every refusal, the answer's
//! plan (confirmation, low data, ranges, etags) and the transfer itself
//! (stalls reset, slow transfers not). All in temp folders.

use super::*;
use crate::permission::{secret_guards_for, Rule};
use serde_json::json;
use std::path::{Path, PathBuf};
use telchar_ai::{Media, Message, Part, Role};

const MIB: u64 = 1024 * 1024;

// ---------- the pieces ----------

#[test]
fn the_type_comes_from_the_name_alone() {
    for (name, want) in [
        ("a.md", "text/markdown; charset=utf-8"),
        ("A.MARKDOWN", "text/markdown; charset=utf-8"),
        ("t.csv", "text/csv; charset=utf-8"),
        ("t.tsv", "text/tab-separated-values; charset=utf-8"),
        (
            "s.xlsx",
            "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        ),
        ("r.pdf", "application/pdf"),
        ("d.mmd", "text/vnd.mermaid; charset=utf-8"),
        ("d.mermaid", "text/vnd.mermaid; charset=utf-8"),
        ("x.json", "application/json"),
        ("n.txt", "text/plain; charset=utf-8"),
        ("run.log", "text/plain; charset=utf-8"),
        ("page.html", "text/plain; charset=utf-8"),
        ("page.HTM", "text/plain; charset=utf-8"),
        ("p.png", "image/png"),
        ("p.jpg", "image/jpeg"),
        ("p.JPEG", "image/jpeg"),
        ("p.gif", "image/gif"),
        ("p.webp", "image/webp"),
        ("p.svg", "application/octet-stream"),
        ("Makefile", "application/octet-stream"),
        ("archive.tar.gz", "application/octet-stream"),
        (".pdf", "application/pdf"),
    ] {
        assert_eq!(content_type(name), want, "{name}");
    }
}

#[test]
fn the_warning_states_the_exact_size_and_the_rounded_one() {
    assert_eq!(
        warning("report.pdf", 48_211_340, Transfer::Download),
        "report.pdf is 48,211,340 bytes (48.2 MB). Downloading it uses that much data, which may count against a mobile data plan, and can take a while on a slow connection. Download it?"
    );
    assert_eq!(
        warning("report.pdf", 48_211_340, Transfer::Send),
        "report.pdf is 48,211,340 bytes (48.2 MB). Sending it uses that much data, which may count against a mobile data plan, and can take a while on a slow connection. Send it?"
    );
    for (n, t, m) in [
        (0, "0", "0.0 MB"),
        (999, "999", "0.0 MB"),
        (1_000, "1,000", "0.0 MB"),
        (49_999, "49,999", "0.0 MB"),
        (50_000, "50,000", "0.1 MB"),
        (10 * MIB + 1, "10,485,761", "10.5 MB"),
        (100 * MIB, "104,857,600", "104.9 MB"),
        (1_234_567_890, "1,234,567,890", "1234.6 MB"),
    ] {
        assert_eq!(thousands(n), t);
        assert_eq!(megabytes(n), m, "{n}");
    }
    let r = confirm_needed("a.pdf", 11 * MIB, Transfer::Download);
    assert_eq!(r.status, 409);
    let e = &r.body["error"];
    assert_eq!(e["code"], "confirm_needed");
    assert_eq!(e["name"], "a.pdf");
    assert_eq!(e["size"], 11 * MIB);
    assert_eq!(e["warning"], e["message"]);
    assert!(e["warning"]
        .as_str()
        .unwrap()
        .contains("11,534,336 bytes (11.5 MB)"));
}

#[test]
fn the_path_parameter_is_percent_decoded_and_checked() {
    let ok = |q: &str| decode_path(q).unwrap();
    assert_eq!(ok("path=%2Fa%20b%2Fc.pdf"), PathBuf::from("/a b/c.pdf"));
    assert_eq!(ok("x=1&path=r.md&confirmed=1"), PathBuf::from("r.md"));
    assert_eq!(ok("path=a+b.txt"), PathBuf::from("a+b.txt"), "+ is a plus");
    assert_eq!(ok("path=%C3%A9.md"), PathBuf::from("é.md"));
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        let p = ok("path=%FF.bin");
        assert_eq!(p.as_os_str().as_bytes(), b"\xff.bin", "any bytes");
    }
    for bad in [
        "",
        "x=1",
        "path=",
        "path=%",
        "path=%2",
        "path=%zz",
        "path=a%00b",
        &format!("path={}", "a".repeat(MAX_PATH + 1)),
    ] {
        assert!(decode_path(bad).is_err(), "{bad:?}");
    }
    assert!(decode_path(&format!("path={}", "a".repeat(MAX_PATH))).is_ok());
}

#[test]
fn ranges_are_read_as_one_range_or_the_whole_file() {
    let r = |h: &str, size| parse_range(Some(h), size);
    assert_eq!(parse_range(None, 10), Range::Whole);
    assert_eq!(r("bytes=0-", 10), Range::Part(0, 9));
    assert_eq!(r("bytes=4-", 10), Range::Part(4, 9));
    assert_eq!(r("bytes=2-5", 10), Range::Part(2, 5));
    assert_eq!(r("bytes=2-50", 10), Range::Part(2, 9));
    assert_eq!(r("bytes=-3", 10), Range::Part(7, 9));
    assert_eq!(r("bytes=-30", 10), Range::Part(0, 9));
    assert_eq!(r("bytes=10-", 10), Range::Unsatisfiable);
    assert_eq!(r("bytes=10-12", 10), Range::Unsatisfiable);
    assert_eq!(r("bytes=-0", 10), Range::Unsatisfiable);
    assert_eq!(r("bytes=0-", 0), Range::Unsatisfiable);
    assert_eq!(r("bytes=-5", 0), Range::Unsatisfiable);
    for ignored in [
        "bytes=0-1,4-5",
        "bytes=5-2",
        "bytes=a-",
        "bytes=-",
        "items=0-1",
        "bytes=1",
        "bytes=+1-",
        "bytes=99999999999999999999999-",
    ] {
        assert_eq!(r(ignored, 10), Range::Whole, "{ignored}");
    }
}

#[test]
fn the_disposition_never_breaks_the_header() {
    assert_eq!(disposition("report.pdf"), "inline; filename=\"report.pdf\"");
    assert_eq!(
        disposition("a\"b\\c\r\n.pdf"),
        "inline; filename=\"a_b_c__.pdf\"; filename*=UTF-8''a%22b%5Cc%0D%0A.pdf"
    );
    assert_eq!(
        disposition("été.md"),
        "inline; filename=\"_t_.md\"; filename*=UTF-8''%C3%A9t%C3%A9.md"
    );
    assert_eq!(http_date(0), "Thu, 01 Jan 1970 00:00:00 GMT");
    assert_eq!(
        http_date(784_111_777_000_000_000),
        "Sun, 06 Nov 1994 08:49:37 GMT"
    );
}

// ---------- what the session's tools named ----------

fn call(id: &str, name: &str, input: serde_json::Value) -> Part {
    Part::ToolCall {
        id: id.into(),
        name: name.into(),
        input,
        meta: None,
    }
}

fn result(id: &str, is_error: bool) -> Part {
    Part::ToolResult {
        id: id.into(),
        name: "x".into(),
        content: String::new(),
        is_error,
        media: vec![],
    }
}

fn msg(role: Role, parts: Vec<Part>) -> Message {
    Message { role, parts }
}

fn hosted(name: &str, input: serde_json::Value, is_error: Option<bool>) -> Part {
    Part::Hosted(telchar_ai::Hosted {
        id: "h1".into(),
        name: name.into(),
        input,
        protocol: telchar_ai::Protocol::ClaudeAgent,
        result: is_error.map(|e| telchar_ai::HostedResult {
            is_error: e,
            value: serde_json::Value::Null,
            media: vec![],
        }),
    })
}

#[test]
fn only_successful_file_tool_calls_and_attachments_name_files() {
    let folder = Path::new("/w/project");
    let messages = vec![
        msg(
            Role::User,
            vec![
                Part::text("Attached file: /etc/typed-by-the-user"),
                Part::Media(Media::base64("image/png", "AA==")),
            ],
        ),
        msg(
            Role::User,
            vec![
                Part::text("look at these"),
                Part::text("Attached file: /a/attached.pdf"),
                Part::Media(Media::base64("application/pdf", "AA==")),
                Part::text("Attached file: /a/not-followed.pdf"),
                Part::text("Attached file: /a/two\nlines.pdf"),
                Part::Media(Media::base64("application/pdf", "AA==")),
                Part::text("Attached file: relative.pdf"),
                Part::Media(Media::base64("application/pdf", "AA==")),
            ],
        ),
        msg(
            Role::Assistant,
            vec![
                call("1", "read", json!({"path": "src/a.rs"})),
                call("2", "write", json!({"path": "/out/report.xlsx"})),
                call("3", "edit", json!({"path": "~/notes.md"})),
                call("4", "read", json!({"path": "/refused/secret"})),
                call(
                    "5",
                    "patch",
                    json!({"patchText": "*** Begin Patch\n*** Add File: new.md\n+x\n*** Update File: old.md\n*** Move to: moved.md\n@@\n-a\n+b\n*** Delete File: gone.md\n*** End Patch"}),
                ),
                call("6", "shell", json!({"command": "cat /shell/arg"})),
                call("7", "read", json!({"path": "/never/answered"})),
            ],
        ),
        msg(
            Role::User,
            vec![
                result("1", false),
                result("2", false),
                result("3", false),
                result("4", true),
                result("5", false),
                result("6", false),
            ],
        ),
        msg(
            Role::Assistant,
            vec![
                hosted("Read", json!({"file_path": "/cc/read.pdf"}), Some(false)),
                hosted("Write", json!({"file_path": "out.csv"}), Some(false)),
                hosted(
                    "NotebookEdit",
                    json!({"notebook_path": "/cc/n.ipynb"}),
                    Some(false),
                ),
                hosted("Edit", json!({"file_path": "/cc/failed.md"}), Some(true)),
                hosted("Read", json!({"file_path": "/cc/pending.md"}), None),
                hosted("Bash", json!({"command": "cat /cc/bash"}), Some(false)),
            ],
        ),
    ];
    let home = dirs::home_dir().unwrap();
    let got: Vec<PathBuf> = named_in(&messages, folder);
    let want: Vec<PathBuf> = vec![
        PathBuf::from("/a/attached.pdf"),
        PathBuf::from("/w/project/src/a.rs"),
        PathBuf::from("/out/report.xlsx"),
        home.join("notes.md"),
        PathBuf::from("/w/project/new.md"),
        PathBuf::from("/w/project/old.md"),
        PathBuf::from("/w/project/moved.md"),
        PathBuf::from("/w/project/gone.md"),
        PathBuf::from("/cc/read.pdf"),
        PathBuf::from("/w/project/out.csv"),
        PathBuf::from("/cc/n.ipynb"),
    ];
    let mut a = got.clone();
    let mut b = want.clone();
    a.sort();
    b.sort();
    assert_eq!(a, b, "got {got:?}");
}

// ---------- the checks ----------

struct World {
    _dir: tempfile::TempDir,
    base: PathBuf,
    home: PathBuf,
    folder: PathBuf,
    outside: PathBuf,
    data: PathBuf,
    buckets: crate::session_bucket::Buckets,
}

fn world() -> World {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().canonicalize().unwrap();
    let home = base.join("home");
    let folder = base.join("project");
    let outside = base.join("outside");
    let data = home.join(".local/share/telchar");
    for d in [&folder, &outside, &data, &home.join(".ssh")] {
        std::fs::create_dir_all(d).unwrap();
    }
    for (p, text) in [
        (folder.join("report.md"), "# report"),
        (folder.join("sub/table.csv"), "a,b"),
        (folder.join(".env"), "KEY=1"),
        (folder.join("x.env.example"), "KEY="),
        (outside.join("named.pdf"), "%PDF-"),
        (outside.join("unnamed.pdf"), "%PDF-"),
        (home.join(".ssh/id_ed25519"), "key"),
        (data.join("auth.json"), "{}"),
        (data.join("hosting.json"), "{}"),
    ] {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }
    let buckets = crate::session_bucket::Buckets::new(data.join("sessions"));
    for id in ["ses_a", "ses_b"] {
        let d = buckets.make_shared(id).unwrap();
        std::fs::write(d.join("shared.pdf"), "%PDF-").unwrap();
    }
    World {
        _dir: dir,
        base,
        home,
        folder,
        outside,
        data,
        buckets,
    }
}

impl World {
    fn scope(&self, named: &[&Path]) -> Scope {
        Scope {
            folder: Some(self.folder.clone()),
            folder_real: Some(self.folder.clone()),
            shared_real: self.buckets.shared_dir("ses_a"),
            named: named.iter().map(|p| p.canonicalize().unwrap()).collect(),
        }
    }

    fn guards(&self) -> Guards {
        let secrets: Vec<Rule> = secret_guards_for(
            std::slice::from_ref(&self.home),
            std::slice::from_ref(&self.data),
            &[],
            &[],
        );
        let d = self.data.display().to_string();
        let protected = vec![
            format!("{d}/hosting.json"),
            d.clone(),
            format!("{d}/*"),
            format!("!{}/*", self.buckets.shared_dir("ses_a").unwrap().display()),
        ];
        Guards::from(secrets, &protected)
    }

    fn check(&self, p: &Path, named: &[&Path]) -> Result<Found, Refused> {
        check(p, &self.scope(named), &self.guards())
    }
}

#[test]
fn in_the_folder_its_shared_folder_and_named_files_open() {
    let w = world();
    for p in [
        w.folder.join("report.md"),
        PathBuf::from("report.md"),
        PathBuf::from("sub/../sub/table.csv"),
        w.buckets.shared_dir("ses_a").unwrap().join("shared.pdf"),
        w.outside.join("named.pdf"),
    ] {
        let f = w
            .check(&p, &[&w.outside.join("named.pdf")])
            .unwrap_or_else(|e| panic!("{}: {e:?}", p.display()));
        assert!(f.size > 0);
    }
    let f = w.check(Path::new("report.md"), &[]).unwrap();
    assert_eq!(f.name, "report.md");
    assert_eq!(f.real, w.folder.join("report.md"));
    assert_eq!(f.size, 8);
}

#[test]
fn out_of_scope_looks_the_same_as_missing() {
    let w = world();
    let missing = w.check(&w.folder.join("nope.md"), &[]).unwrap_err();
    let unnamed = w.check(&w.outside.join("unnamed.pdf"), &[]).unwrap_err();
    assert_eq!(missing, Refused::NotFound);
    assert_eq!(unnamed, Refused::NotFound);
    assert_eq!(missing.response(), unnamed.response(), "same answer");
    for escape in [
        PathBuf::from("../outside/unnamed.pdf"),
        PathBuf::from("sub/../../outside/unnamed.pdf"),
        w.folder.join("../outside/unnamed.pdf"),
        PathBuf::from("/../../../etc/hosts"),
        PathBuf::from("/etc/hosts"),
        // Another session's shared folder.
        w.buckets.shared_dir("ses_b").unwrap().join("shared.pdf"),
        // A named file's folder isn't named.
        w.outside.clone(),
    ] {
        assert_eq!(
            w.check(&escape, &[&w.outside.join("named.pdf")]),
            Err(Refused::NotFound),
            "{}",
            escape.display()
        );
    }
}

#[cfg(unix)]
#[test]
fn a_symlink_counts_where_it_leads() {
    let w = world();
    let link = |target: &Path, name: &str| {
        let p = w.folder.join(name);
        std::os::unix::fs::symlink(target, &p).unwrap();
        p
    };
    // Out of the folder to an unnamed file: out of scope.
    let out = link(&w.outside.join("unnamed.pdf"), "out.pdf");
    assert_eq!(w.check(&out, &[]), Err(Refused::NotFound));
    let dir = link(&w.outside, "outdir");
    assert_eq!(
        w.check(&dir.join("unnamed.pdf"), &[]),
        Err(Refused::NotFound)
    );
    // To a named file: it opens, as itself.
    let named = link(&w.outside.join("named.pdf"), "named-link.pdf");
    let f = w.check(&named, &[&w.outside.join("named.pdf")]).unwrap();
    assert_eq!(f.real, w.outside.join("named.pdf"));
    // A named symlink leading elsewhere names only where it leads.
    let sneaky = w.outside.join("sneaky.pdf");
    std::os::unix::fs::symlink(w.outside.join("unnamed.pdf"), &sneaky).unwrap();
    assert!(w.check(&sneaky, &[&sneaky]).is_ok(), "named as resolved");
    // To a secret or a protected file: refused as such, not opened.
    let secret = link(&w.home.join(".ssh/id_ed25519"), "key");
    assert!(matches!(
        w.check(&secret, &[&w.home.join(".ssh/id_ed25519")]),
        Err(Refused::Secret(_))
    ));
    let prot = link(&w.data.join("hosting.json"), "hosting.json");
    assert!(matches!(
        w.check(&prot, &[&w.data.join("hosting.json")]),
        Err(Refused::Protected(_))
    ));
    // A link in the own shared folder leading to another session's.
    let shared = w.buckets.shared_dir("ses_a").unwrap();
    std::os::unix::fs::symlink(
        w.buckets.shared_dir("ses_b").unwrap().join("shared.pdf"),
        shared.join("theirs.pdf"),
    )
    .unwrap();
    assert_eq!(
        w.check(&shared.join("theirs.pdf"), &[]),
        Err(Refused::NotFound)
    );
}

#[test]
fn secret_files_are_refused_even_in_scope() {
    let w = world();
    let r = w.check(Path::new(".env"), &[]).unwrap_err();
    let Refused::Secret(why) = &r else {
        panic!("{r:?}")
    };
    assert!(why.contains(".env"), "{why}");
    assert_eq!(r.response().status, 403);
    assert_eq!(r.response().body["error"]["code"], "secret");
    // The one carve-out of the guards.
    assert!(w.check(Path::new("x.env.example"), &[]).is_ok());
    for (p, named) in [
        (w.home.join(".ssh/id_ed25519"), true),
        (w.data.join("auth.json"), true),
    ] {
        let n: Vec<&Path> = if named { vec![p.as_path()] } else { vec![] };
        assert!(
            matches!(w.check(&p, &n), Err(Refused::Secret(_))),
            "{}",
            p.display()
        );
    }
    // Not named: not found, never "secret".
    assert_eq!(
        w.check(&w.home.join(".ssh/id_ed25519"), &[]),
        Err(Refused::NotFound)
    );
}

#[test]
fn protected_files_are_refused_even_when_named() {
    let w = world();
    let hosting = w.data.join("hosting.json");
    let r = w.check(&hosting, &[&hosting]).unwrap_err();
    assert!(matches!(r, Refused::Protected(_)), "{r:?}");
    assert_eq!(r.response().status, 403);
    assert_eq!(r.response().body["error"]["code"], "protected");
    // Anything in the data folder, but the own shared folder.
    let other = w.data.join("telchar.db");
    std::fs::write(&other, "x").unwrap();
    assert!(matches!(
        w.check(&other, &[&other]),
        Err(Refused::Protected(_))
    ));
    let theirs = w.buckets.shared_dir("ses_b").unwrap().join("shared.pdf");
    assert!(matches!(
        w.check(&theirs, &[&theirs]),
        Err(Refused::Protected(_))
    ));
    assert!(w
        .check(
            &w.buckets.shared_dir("ses_a").unwrap().join("shared.pdf"),
            &[]
        )
        .is_ok());
}

#[cfg(unix)]
#[test]
fn folders_sockets_and_devices_are_not_files() {
    let w = world();
    assert_eq!(w.check(Path::new("sub"), &[]), Err(Refused::NotAFile));
    assert_eq!(w.check(&w.folder, &[]), Err(Refused::NotAFile));
    let fifo = w.folder.join("pipe");
    let c = std::ffi::CString::new(fifo.display().to_string()).unwrap();
    // SAFETY: a valid C string for the duration of the call.
    assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
    assert_eq!(w.check(&fifo, &[]), Err(Refused::NotAFile));
    let sock = w.folder.join("s.sock");
    let _l = std::os::unix::net::UnixListener::bind(&sock).unwrap();
    assert_eq!(w.check(&sock, &[]), Err(Refused::NotAFile));
    let null = Path::new("/dev/null");
    assert_eq!(w.check(null, &[null]), Err(Refused::NotAFile));
    let r = Refused::NotAFile.response();
    assert_eq!(
        (r.status, r.body["error"]["code"].clone()),
        (404, json!("not_a_file"))
    );
    assert!(w.base.exists());
}

// Bounded property test: random paths (with `..`, links, odd bytes and
// names in and out of the folder) never open a file outside the scope.
#[cfg(unix)]
#[test]
fn random_paths_never_open_anything_out_of_scope() {
    use rand::{Rng, SeedableRng};
    let w = world();
    std::os::unix::fs::symlink(&w.outside, w.folder.join("out")).unwrap();
    std::os::unix::fs::symlink(w.outside.join("named.pdf"), w.folder.join("n.pdf")).unwrap();
    std::os::unix::fs::symlink("/", w.folder.join("root")).unwrap();
    let named = w.outside.join("named.pdf");
    let scope = w.scope(&[&named]);
    let guards = w.guards();
    let mut rng = rand::rngs::StdRng::seed_from_u64(105);
    let pieces = [
        "..",
        ".",
        "",
        "sub",
        "out",
        "n.pdf",
        "root",
        "etc",
        "hosts",
        "report.md",
        "named.pdf",
        "unnamed.pdf",
        "outside",
        "project",
        "home",
        ".ssh",
        "id_ed25519",
        "%2e%2e",
        "\u{202e}",
        "a\u{0}b",
        "table.csv",
    ];
    for _ in 0..4000 {
        let mut p = if rng.gen_bool(0.5) {
            PathBuf::new()
        } else if rng.gen_bool(0.5) {
            w.folder.clone()
        } else {
            w.base.clone()
        };
        for _ in 0..rng.gen_range(1..7) {
            p.push(pieces[rng.gen_range(0..pieces.len())]);
        }
        if let Ok(f) = check(&p, &scope, &guards) {
            assert!(
                f.real.starts_with(&w.folder) || f.real == named,
                "{} opened {}",
                p.display(),
                f.real.display()
            );
            assert!(std::fs::metadata(&f.real).unwrap().is_file());
        }
    }
}

// ---------- the answer ----------

fn found(name: &str, size: u64) -> Found {
    Found {
        real: PathBuf::from("/x").join(name),
        name: name.into(),
        size,
        modified: 1_700_000_000_123_456_789,
        #[cfg(unix)]
        dev: 1,
        #[cfg(unix)]
        ino: 2,
    }
}

fn req(headers: &[(&str, &str)]) -> Request {
    Request {
        method: "GET".into(),
        path: "/v1/sessions/ses_a/files/open".into(),
        query: String::new(),
        headers: headers
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect(),
        body: vec![],
    }
}

type Sent = (u16, Vec<(String, String)>, Option<(u64, u64)>);

fn sent(p: Plan) -> Sent {
    match p {
        Plan::Send {
            status,
            headers,
            body,
        } => (status, headers, body),
        Plan::Error(r) => panic!("an error: {}", r.body),
    }
}

fn header<'a>(h: &'a [(String, String)], k: &str) -> Option<&'a str> {
    h.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str())
}

fn error(p: Plan) -> Response {
    match p {
        Plan::Error(r) => r,
        Plan::Send { status, .. } => panic!("sent {status}"),
    }
}

#[test]
fn a_file_is_sent_with_its_type_by_name_and_safe_headers() {
    // A `.pdf` holding HTML is still a PDF to the phone.
    let f = found("report.pdf", 42);
    let (status, h, body) = sent(plan(&f, &req(&[]), false, false, false));
    assert_eq!(status, 200);
    assert_eq!(body, Some((0, 42)));
    assert_eq!(header(&h, "content-type"), Some("application/pdf"));
    assert_eq!(header(&h, "content-length"), Some("42"));
    assert_eq!(header(&h, "x-content-type-options"), Some("nosniff"));
    assert_eq!(header(&h, "cache-control"), Some("private"));
    assert_eq!(header(&h, "accept-ranges"), Some("bytes"));
    assert_eq!(
        header(&h, "content-disposition"),
        Some("inline; filename=\"report.pdf\"")
    );
    assert_eq!(header(&h, "etag"), Some(f.etag().as_str()));
    assert_eq!(
        header(&h, "last-modified"),
        Some("Tue, 14 Nov 2023 22:13:20 GMT")
    );
    let (_, h, _) = sent(plan(&found("n.md", 1), &req(&[]), false, false, false));
    assert_eq!(
        header(&h, "content-type"),
        Some("text/markdown; charset=utf-8")
    );
    // HEAD: the same head, no body.
    let (hs, hh, hb) = sent(plan(&f, &req(&[]), true, false, false));
    let (_, gh, _) = sent(plan(&f, &req(&[]), false, false, false));
    assert_eq!((hs, hb), (200, None));
    assert_eq!(hh, gh);
}

#[test]
fn a_matching_etag_is_304() {
    let f = found("r.pdf", 42);
    for inm in [
        f.etag(),
        format!("\"x\", {}", f.etag()),
        "*".into(),
        format!("W/{}", f.etag()),
    ] {
        let (status, h, body) = sent(plan(
            &f,
            &req(&[("if-none-match", &inm)]),
            false,
            false,
            false,
        ));
        assert_eq!((status, body), (304, None), "{inm}");
        assert_eq!(header(&h, "etag"), Some(f.etag().as_str()));
    }
    let (status, _, _) = sent(plan(
        &f,
        &req(&[("if-none-match", "\"other\"")]),
        false,
        false,
        false,
    ));
    assert_eq!(status, 200);
    // Another size or time is another etag.
    let mut g = f.clone();
    g.modified += 1;
    assert_ne!(f.etag(), g.etag());
    g = f.clone();
    g.size += 1;
    assert_ne!(f.etag(), g.etag());
}

#[test]
fn a_big_file_needs_confirming_and_a_huge_one_never_opens() {
    // At 10 MiB exactly: no confirmation.
    let (s, _, _) = sent(plan(
        &found("a.pdf", CONFIRM_OVER),
        &req(&[]),
        false,
        false,
        false,
    ));
    assert_eq!(s, 200);
    let big = found("a.pdf", CONFIRM_OVER + 1);
    let r = error(plan(&big, &req(&[]), false, false, false));
    assert_eq!(r.status, 409);
    assert_eq!(r.body["error"]["code"], "confirm_needed");
    assert_eq!(r.body["error"]["size"], CONFIRM_OVER + 1);
    assert!(r.body["error"]["warning"]
        .as_str()
        .unwrap()
        .contains("10,485,761 bytes (10.5 MB)"));
    let (s, _, _) = sent(plan(&big, &req(&[]), false, true, false));
    assert_eq!(s, 200);
    // A range of it needs confirming too.
    let r = error(plan(
        &big,
        &req(&[("range", "bytes=100-")]),
        false,
        false,
        false,
    ));
    assert_eq!(r.body["error"]["code"], "confirm_needed");
    let (s, _, b) = sent(plan(
        &big,
        &req(&[("range", "bytes=100-")]),
        false,
        true,
        false,
    ));
    assert_eq!((s, b), (206, Some((100, CONFIRM_OVER + 1 - 100))));
    // HEAD never asks.
    let (s, _, _) = sent(plan(&big, &req(&[]), true, false, false));
    assert_eq!(s, 200);
    // Exactly 100 MiB opens; over it, never, confirmed or not.
    let (s, _, _) = sent(plan(
        &found("a.pdf", MAX_OPEN),
        &req(&[]),
        false,
        true,
        false,
    ));
    assert_eq!(s, 200);
    let huge = found("a.pdf", MAX_OPEN + 1);
    for (head, confirmed) in [(false, false), (false, true), (true, false)] {
        let r = error(plan(&huge, &req(&[]), head, confirmed, false));
        assert_eq!(r.status, 413);
        assert_eq!(r.body["error"]["code"], "too_large");
        assert_eq!(r.body["error"]["size"], MAX_OPEN + 1);
        assert!(r.body["error"]["message"]
            .as_str()
            .unwrap()
            .contains("104,857,601 bytes"));
    }
}

#[test]
fn low_data_mode_refuses_a_download_but_not_a_head() {
    let f = found("a.pdf", 10);
    let r = error(plan(&f, &req(&[]), false, true, true));
    assert_eq!(
        (r.status, r.body["error"]["code"].clone()),
        (409, json!("low_data"))
    );
    let (s, _, _) = sent(plan(&f, &req(&[]), true, false, true));
    assert_eq!(s, 200);
}

#[test]
fn ranges_give_206_416_and_a_stale_if_range_the_whole_file() {
    let f = found("a.txt", 100);
    let (s, h, b) = sent(plan(
        &f,
        &req(&[("range", "bytes=40-")]),
        false,
        false,
        false,
    ));
    assert_eq!((s, b), (206, Some((40, 60))));
    assert_eq!(header(&h, "content-range"), Some("bytes 40-99/100"));
    assert_eq!(header(&h, "content-length"), Some("60"));
    let (s, h, b) = sent(plan(
        &f,
        &req(&[("range", "bytes=10-19")]),
        false,
        false,
        false,
    ));
    assert_eq!((s, b), (206, Some((10, 10))));
    assert_eq!(header(&h, "content-range"), Some("bytes 10-19/100"));
    let (s, h, b) = sent(plan(
        &f,
        &req(&[("range", "bytes=100-")]),
        false,
        false,
        false,
    ));
    assert_eq!((s, b), (416, None));
    assert_eq!(header(&h, "content-range"), Some("bytes */100"));
    // `if-range` with the etag: the range; with another, or a date: all.
    let etag = f.etag();
    let (s, _, _) = sent(plan(
        &f,
        &req(&[("range", "bytes=40-"), ("if-range", &etag)]),
        false,
        false,
        false,
    ));
    assert_eq!(s, 206);
    for stale in ["\"old\"", "Tue, 14 Nov 2023 22:13:20 GMT"] {
        let (s, h, b) = sent(plan(
            &f,
            &req(&[("range", "bytes=40-"), ("if-range", stale)]),
            false,
            false,
            false,
        ));
        assert_eq!((s, b), (200, Some((0, 100))), "{stale}");
        assert_eq!(header(&h, "content-range"), None);
    }
    // HEAD of a range: its head.
    let (s, h, b) = sent(plan(
        &f,
        &req(&[("range", "bytes=40-")]),
        true,
        false,
        false,
    ));
    assert_eq!((s, b), (206, None));
    assert_eq!(header(&h, "content-length"), Some("60"));
}

#[test]
fn confirmed_is_one_or_left_out() {
    let mut r = req(&[]);
    for (q, want) in [
        ("", Some(false)),
        ("confirmed=1", Some(true)),
        ("confirmed=true", Some(true)),
        ("confirmed=0", Some(false)),
        ("confirmed=yes", None),
        ("confirmed=", None),
    ] {
        r.query = q.into();
        assert_eq!(confirmed(&r).ok(), want, "{q}");
    }
}

// ---------- the transfer ----------

fn file_with(bytes: &[u8]) -> (tempfile::TempDir, std::fs::File) {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("f");
    std::fs::write(&p, bytes).unwrap();
    let f = std::fs::File::open(&p).unwrap();
    (d, f)
}

#[tokio::test]
async fn a_range_is_sent_after_its_head() {
    let data: Vec<u8> = (0..200_000u32).map(|i| (i % 251) as u8).collect();
    let (_d, f) = file_with(&data);
    let mut out: Vec<u8> = Vec::new();
    pump(
        &mut out,
        Sending {
            head: "HEAD\r\n\r\n".into(),
            body: Some((f, 1000, 150_000)),
            stall: STALL,
            _place: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(&out[..8], b"HEAD\r\n\r\n");
    assert_eq!(&out[8..], &data[1000..151_000]);
}

/// A writer that takes `step` bytes per write, after `delay`, and stops
/// taking any once `stop_after` bytes went.
struct Slow {
    taken: Vec<u8>,
    step: usize,
    delay: Duration,
    stop_after: usize,
    sleeping: Option<std::pin::Pin<Box<tokio::time::Sleep>>>,
}

impl tokio::io::AsyncWrite for Slow {
    fn poll_write(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &[u8],
    ) -> std::task::Poll<std::io::Result<usize>> {
        use std::future::Future;
        if self.taken.len() >= self.stop_after {
            return std::task::Poll::Pending;
        }
        if self.sleeping.is_none() {
            let d = self.delay;
            self.sleeping = Some(Box::pin(tokio::time::sleep(d)));
        }
        if self
            .sleeping
            .as_mut()
            .unwrap()
            .as_mut()
            .poll(cx)
            .is_pending()
        {
            return std::task::Poll::Pending;
        }
        self.sleeping = None;
        let n = buf.len().min(self.step);
        self.taken.extend_from_slice(&buf[..n]);
        std::task::Poll::Ready(Ok(n))
    }
    fn poll_flush(
        self: std::pin::Pin<&mut Self>,
        _: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::task::Poll::Ready(Ok(()))
    }
    fn poll_shutdown(
        self: std::pin::Pin<&mut Self>,
        _: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::task::Poll::Ready(Ok(()))
    }
}

#[tokio::test(start_paused = true)]
async fn a_stalled_transfer_is_cut_and_a_slow_one_is_not() {
    let data = vec![7u8; 300_000];
    // Slow but moving: a write every 50 seconds (under the 60 of a stall),
    // 32 KiB at a time, for far longer than 60 seconds in all.
    let (_d, f) = file_with(&data);
    let mut slow = Slow {
        taken: vec![],
        step: 32 * 1024,
        delay: Duration::from_secs(50),
        stop_after: usize::MAX,
        sleeping: None,
    };
    let started = tokio::time::Instant::now();
    pump(
        &mut slow,
        Sending {
            head: String::new(),
            body: Some((f, 0, data.len() as u64)),
            stall: STALL,
            _place: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(slow.taken, data);
    assert!(
        started.elapsed() > Duration::from_secs(400),
        "it took its time"
    );
    // Stalled: it stops taking bytes part way.
    let (_d, f) = file_with(&data);
    let mut stuck = Slow {
        taken: vec![],
        step: 64 * 1024,
        delay: Duration::ZERO,
        stop_after: 100_000,
        sleeping: None,
    };
    let started = tokio::time::Instant::now();
    let r = pump(
        &mut stuck,
        Sending {
            head: String::new(),
            body: Some((f, 0, data.len() as u64)),
            stall: STALL,
            _place: None,
        },
    )
    .await;
    assert!(matches!(r, Err(Cut::Stalled)), "{r:?}");
    let waited = started.elapsed();
    assert!(waited >= STALL && waited < STALL * 2, "{waited:?}");
    assert!(stuck.taken.len() < data.len());
}

#[tokio::test]
async fn a_file_that_shrank_is_cut_never_padded() {
    let (d, f) = file_with(&[1u8; 1000]);
    std::fs::OpenOptions::new()
        .write(true)
        .open(d.path().join("f"))
        .unwrap()
        .set_len(10)
        .unwrap();
    let mut out: Vec<u8> = Vec::new();
    let r = pump(
        &mut out,
        Sending {
            head: String::new(),
            body: Some((f, 0, 1000)),
            stall: STALL,
            _place: None,
        },
    )
    .await;
    assert!(matches!(r, Err(Cut::Io(_))), "{r:?}");
    assert_eq!(out.len(), 10);
}

#[test]
fn a_file_replaced_since_its_check_is_not_opened() {
    let w = world();
    let p = w.folder.join("report.md");
    let f = w.check(&p, &[]).unwrap();
    assert!(open(&f).is_ok());
    // Move the old file aside rather than deleting it: a deleted file's
    // inode can be handed straight to the new one on Linux filesystems,
    // which would make the replacement look like the checked file.
    std::fs::rename(&p, w.folder.join("report.old")).unwrap();
    std::fs::write(&p, "# report").unwrap();
    #[cfg(unix)]
    assert!(open(&f).is_err(), "another inode");
    std::fs::write(&p, "# a longer report").unwrap();
    assert!(open(&f).is_err());
}

/// Review (PR #194): a subagent's files are its root session's. A file
/// shared into the root session opens through the subagent, as the
/// gateway checks it (`scope` and `Guards::new` for the bucket's owner);
/// another session's still doesn't.
#[test]
fn a_subagent_opens_its_root_sessions_shared_files() {
    let w = world();
    let db = crate::store::Store::open(&w.base.join("s.db")).unwrap();
    let now = crate::store::now();
    for (id, parent) in [("ses_a", None), ("ses_sub", Some("ses_a")), ("ses_b", None)] {
        db.create(&crate::store::Info {
            id: id.into(),
            directory: w.folder.display().to_string(),
            title: None,
            agent: "build".into(),
            model: "m/x".into(),
            parent_id: parent.map(str::to_string),
            created: now,
            updated: now,
            usage: Default::default(),
        })
        .unwrap();
    }
    let sc = scope(Some(&db), "ses_sub", Some(&w.folder), &w.buckets);
    let owner = crate::session_bucket::owner_of(Some(&db), "ses_sub");
    assert_eq!(owner, "ses_a");
    let guards = Guards::new(&owner, &w.buckets, std::slice::from_ref(&w.data));
    let mine = w.buckets.shared_dir("ses_a").unwrap().join("shared.pdf");
    assert!(
        check(&mine, &sc, &guards).is_ok(),
        "{:?}",
        check(&mine, &sc, &guards)
    );
    let theirs = w.buckets.shared_dir("ses_b").unwrap().join("shared.pdf");
    assert!(check(&theirs, &sc, &guards).is_err());
}
