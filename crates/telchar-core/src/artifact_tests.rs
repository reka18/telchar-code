//! A session's artifacts and its bucket's index (D106): the tool's input,
//! versions and limits, file and shared items, records, expiry, the lists'
//! summary and saving. Everything in temp folders, with a store on disk.

use super::*;
use crate::session_bucket::{Buckets, KEEP_MS};
use serde_json::json;

struct Env {
    t: tempfile::TempDir,
    store: Store,
    b: Buckets,
    /// A project folder, outside the buckets.
    project: PathBuf,
}

fn env() -> Env {
    let t = tempfile::tempdir().unwrap();
    let base = t.path().canonicalize().unwrap();
    let store = Store::open(&base.join("telchar.db")).unwrap();
    let b = Buckets::beside(&base.join("telchar.db"));
    let project = base.join("project");
    std::fs::create_dir_all(&project).unwrap();
    Env {
        t,
        store,
        b,
        project,
    }
}

fn ask(kind: &str, title: &str, content: &str) -> Ask {
    let mut v = json!({"type": kind, "title": title, "content": content});
    if kind == "code" {
        v["language"] = json!("rust");
    }
    Ask::parse(&v).unwrap()
}

fn made(e: &Env, owner: &str, a: &Ask) -> Record {
    match make(&e.store, &e.b, owner, owner, a, Some(7), "call_1").unwrap() {
        Change::Created(r) | Change::Updated(r) => r,
        c => panic!("{c:?}"),
    }
}

fn version_of(e: &Env, owner: &str, id: &str, content: &str) -> Change {
    let a =
        Ask::parse(&json!({"id": id, "type": "markdown", "title": "Again", "content": content}))
            .unwrap();
    make(&e.store, &e.b, owner, owner, &a, Some(9), "call_2").unwrap()
}

fn note(e: &Env, p: &Path) -> Option<Change> {
    note_file(&e.store, &e.b, "ses_a", "ses_a", p, None, "c")
}

#[cfg(unix)]
fn mode(p: &Path) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    std::fs::symlink_metadata(p).unwrap().permissions().mode() & 0o777
}

#[test]
fn the_tool_takes_each_type_and_says_what_is_wrong() {
    for t in TYPES {
        let mut v = json!({"type": t, "title": "T", "content": "x"});
        if t == "code" {
            v["language"] = json!("python");
        }
        let a = Ask::parse(&v).unwrap();
        assert_eq!(a.kind, t);
        assert_eq!(a.language.is_some(), t == "code", "{t}");
    }
    for (input, says) in [
        (json!({"title": "T", "content": "x"}), "`type` is required"),
        (
            json!({"type": "pdf", "title": "T", "content": "x"}),
            "`type` must be one of",
        ),
        (
            json!({"type": "text", "content": "x"}),
            "`title` is required",
        ),
        (
            json!({"type": "text", "title": " \n ", "content": "x"}),
            "must not be blank",
        ),
        (
            json!({"type": "text", "title": "T"}),
            "`content` is required",
        ),
        (
            json!({"type": "text", "title": "T", "content": 3}),
            "must be a string",
        ),
        (
            json!({"type": "text", "title": "T", "content": "x", "id": "a_x"}),
            "isn't an artifact's id",
        ),
        (
            json!({"type": "text", "title": "T", "content": "x", "id": "f_abcdefgh"}),
            "isn't an artifact's id",
        ),
        (
            json!({"type": "text", "title": "T", "content": "x", "name": "/"}),
            "plain file name",
        ),
        (
            json!({"type": "code", "title": "T", "content": "x", "language": "rust; rm -rf"}),
            "language",
        ),
    ] {
        let e = Ask::parse(&input).unwrap_err();
        assert!(e.contains(says), "{input}: {e}");
    }
    // The title loses control characters and is cut.
    let a = Ask::parse(&json!({"type": "text", "title": "a\u{1b}[31mb\n", "content": ""})).unwrap();
    assert_eq!(a.title, "a[31mb");
    let long = "t".repeat(500);
    let a = Ask::parse(&json!({"type": "text", "title": long, "content": ""})).unwrap();
    assert_eq!(a.title.chars().count(), MAX_TITLE);
    // A language for another type is dropped.
    let a = Ask::parse(&json!({"type": "text", "title": "T", "content": "", "language": "rust"}))
        .unwrap();
    assert_eq!(a.language, None);
}

#[test]
fn two_mib_a_version_and_not_a_byte_more() {
    let at = "x".repeat(MAX_BYTES);
    assert!(Ask::parse(&json!({"type": "text", "title": "T", "content": at})).is_ok());
    let over = "x".repeat(MAX_BYTES + 1);
    let e = Ask::parse(&json!({"type": "text", "title": "T", "content": over})).unwrap_err();
    assert!(e.contains("2097153 bytes") && e.contains("2 MiB"), "{e}");
}

#[cfg(unix)]
#[test]
fn a_new_artifact_gets_an_id_a_record_and_a_private_file() {
    let e = env();
    let before = crate::store::now();
    let r = made(&e, "ses_a", &ask("markdown", "Release notes", "# 1.0\n"));
    assert!(valid_id(&r.id) && r.id.starts_with("a_"), "{}", r.id);
    assert_eq!(r.source, "tool");
    assert_eq!(r.kind, "markdown");
    assert_eq!(r.mime, "text/markdown; charset=utf-8");
    assert_eq!(r.language, None);
    assert_eq!(r.title, "Release notes");
    assert_eq!(r.name, "release-notes.md");
    assert_eq!(r.size, 6);
    assert_eq!((r.version, r.versions), (1, 1));
    assert_eq!(r.path, None);
    assert!(r.created >= before && r.updated == r.created);
    assert_eq!(r.seq, Some(7));
    assert_eq!(r.call.as_deref(), Some("call_1"));
    assert_eq!(r.session, "ses_a");
    let used = e.b.last_used("ses_a").unwrap();
    assert_eq!(r.expires_at, Some(used + KEEP_MS));
    assert!(r.first);
    assert!(r.saved.is_empty() && !r.gone && r.unsaved());
    // The answer the model gets.
    let ans: Value = serde_json::from_str(&answer(&r)).unwrap();
    assert_eq!(ans, json!({"id": r.id, "version": 1, "bytes": 6}));
    // The version is a file of its own, owner-only, in the bucket.
    let f = version_file(&e.b, "ses_a", &r.id, 1).unwrap();
    assert_eq!(f, e.b.root().join("ses_a/artifacts").join(&r.id).join("1"));
    assert_eq!(std::fs::read_to_string(&f).unwrap(), "# 1.0\n");
    assert_eq!(mode(&f), 0o600);
    for d in [
        e.b.root().join("ses_a/artifacts"),
        e.b.root().join("ses_a/artifacts").join(&r.id),
    ] {
        assert_eq!(mode(&d), 0o700);
    }
    // The record as JSON has every field the protocol names.
    let j = r.json();
    for k in [
        "id",
        "source",
        "type",
        "mime",
        "language",
        "title",
        "name",
        "size",
        "version",
        "versions",
        "path",
        "created",
        "updated",
        "seq",
        "call",
        "session",
        "expires_at",
        "first",
        "saved",
        "gone",
    ] {
        assert!(j.get(k).is_some(), "{k} in {j}");
    }
    // Only the first item is first.
    let r2 = made(&e, "ses_a", &ask("csv", "Data", "a,b\n"));
    assert!(!r2.first);
    assert_eq!(r2.name, "data.csv");
}

#[test]
fn the_same_id_makes_a_new_version_and_keeps_every_one() {
    let e = env();
    let r = made(&e, "ses_a", &ask("markdown", "Notes", "one"));
    let c = version_of(&e, "ses_a", &r.id, "two!");
    let Change::Updated(r2) = c else {
        panic!("{c:?}")
    };
    assert_eq!(r2.id, r.id);
    assert_eq!((r2.version, r2.versions), (2, 2));
    assert_eq!(r2.title, "Again", "the title may change");
    assert_eq!(r2.name, "notes.md", "the name stays without one");
    assert_eq!(r2.size, 4);
    assert_eq!((r2.seq, r2.call.as_deref()), (Some(9), Some("call_2")));
    assert_eq!(r2.created, r.created);
    let (rec, versions) = get(&e.store, &e.b, "ses_a", &r.id).unwrap();
    assert_eq!(rec, r2);
    assert_eq!(
        versions
            .iter()
            .map(|v| (v.version, v.size))
            .collect::<Vec<_>>(),
        [(1, 3), (2, 4)]
    );
    for (v, text) in [(1, "one"), (2, "two!")] {
        let (_, p) = content_path(&e.store, &e.b, "ses_a", &r.id, Some(v)).unwrap();
        assert_eq!(std::fs::read_to_string(p).unwrap(), text);
    }
    assert!(content_path(&e.store, &e.b, "ses_a", &r.id, Some(3)).is_none());
    // The latest without a version.
    let (_, p) = content_path(&e.store, &e.b, "ses_a", &r.id, None).unwrap();
    assert_eq!(std::fs::read_to_string(p).unwrap(), "two!");
}

#[test]
fn a_type_change_an_unknown_id_and_another_sessions_id_are_refused() {
    let e = env();
    let r = made(&e, "ses_a", &ask("markdown", "Notes", "one"));
    let a =
        Ask::parse(&json!({"id": r.id, "type": "html", "title": "x", "content": "<p>"})).unwrap();
    let err = make(&e.store, &e.b, "ses_a", "ses_a", &a, None, "c").unwrap_err();
    assert!(err.contains("must keep its type"), "{err}");
    let a =
        Ask::parse(&json!({"id": "a_00000000", "type": "markdown", "title": "x", "content": ""}))
            .unwrap();
    let err = make(&e.store, &e.b, "ses_a", "ses_a", &a, None, "c").unwrap_err();
    assert!(err.contains("there's no artifact a_00000000"), "{err}");
    // Another session can't version it, nor read it.
    let a = Ask::parse(&json!({"id": r.id, "type": "markdown", "title": "x", "content": "theirs"}))
        .unwrap();
    let err = make(&e.store, &e.b, "ses_b", "ses_b", &a, None, "c").unwrap_err();
    assert!(err.contains("there's no artifact"), "{err}");
    assert!(get(&e.store, &e.b, "ses_b", &r.id).is_none());
    assert!(content_path(&e.store, &e.b, "ses_b", &r.id, None).is_none());
    assert!(list(&e.store, &e.b, "ses_b").is_empty());
    // A code artifact needs its language.
    let a = Ask::parse(&json!({"type": "code", "title": "x", "content": "fn main() {}"})).unwrap();
    let err = make(&e.store, &e.b, "ses_a", "ses_a", &a, None, "c").unwrap_err();
    assert!(err.contains("needs `language`"), "{err}");
    // Nothing of the refused calls was kept.
    let (_, v) = get(&e.store, &e.b, "ses_a", &r.id).unwrap();
    assert_eq!(v.len(), 1);
}

/// Stress: 100 versions and no more; 200 artifacts and no more.
#[test]
fn the_limits_hold_and_say_which() {
    let e = env();
    let r = made(&e, "ses_a", &ask("markdown", "Many", "v1"));
    for n in 2..=MAX_VERSIONS {
        let Change::Updated(x) = version_of(&e, "ses_a", &r.id, &format!("v{n}")) else {
            panic!()
        };
        assert_eq!(x.version, n);
    }
    let a =
        Ask::parse(&json!({"id": r.id, "type": "markdown", "title": "x", "content": "one more"}))
            .unwrap();
    let err = make(&e.store, &e.b, "ses_a", "ses_a", &a, None, "c").unwrap_err();
    assert!(err.contains("100 versions"), "{err}");
    for i in 1..MAX_ARTIFACTS {
        made(&e, "ses_a", &ask("text", &format!("t{i}"), "x"));
    }
    let err = make(
        &e.store,
        &e.b,
        "ses_a",
        "ses_a",
        &ask("text", "over", "x"),
        None,
        "c",
    )
    .unwrap_err();
    assert!(err.contains("200 artifacts"), "{err}");
    // File items don't count against it.
    std::fs::write(e.project.join("r.md"), "x").unwrap();
    assert!(note(&e, &e.project.join("r.md")).is_some());
    assert_eq!(list(&e.store, &e.b, "ses_a").len(), MAX_ARTIFACTS + 1);
    // Another session has its own limit.
    made(&e, "ses_b", &ask("text", "theirs", "x"));
}

#[test]
fn names_are_plain_and_made_from_the_title_and_type() {
    assert_eq!(
        derived_name("Release notes", "markdown", None),
        "release-notes.md"
    );
    assert_eq!(
        derived_name("  Q3: sales/report!! ", "csv", None),
        "q3-sales-report.csv"
    );
    assert_eq!(derived_name("…", "html", None), "artifact.html");
    assert_eq!(derived_name("Main", "code", Some("Rust")), "main.rs");
    assert_eq!(derived_name("x", "code", Some("klingon")), "x.txt");
    assert_eq!(derived_name("Flow", "mermaid", None), "flow.mmd");
    assert_eq!(derived_name(&"a".repeat(300), "text", None).len(), 64 + 4);
    assert_eq!(clean_name("notes.md").as_deref(), Some("notes.md"));
    assert_eq!(clean_name("../../etc/passwd").as_deref(), Some("etcpasswd"));
    assert_eq!(clean_name(".hidden").as_deref(), Some("hidden"));
    assert_eq!(clean_name("a\u{202e}b.md").as_deref(), Some("ab.md"));
    for bad in ["", "/", "..", ".", "\0", "\u{202e}"] {
        assert_eq!(clean_name(bad), None, "{bad:?}");
    }
    let long = format!("{}.md", "é".repeat(200));
    let c = clean_name(&long).unwrap();
    assert!(
        c.len() <= 255 && c.chars().count() <= 128 && c.ends_with(".md"),
        "{c}"
    );
    // A given name is kept, cleaned.
    let e = env();
    let a = Ask::parse(
        &json!({"type": "markdown", "title": "T", "content": "", "name": "../my notes.md"}),
    )
    .unwrap();
    assert_eq!(made(&e, "ses_a", &a).name, "my notes.md");
}

/// Bounded property: whatever the title, a derived name is one plain file
/// name; whatever the input, a cleaned name never holds a separator, a
/// NUL or a leading dot.
#[test]
fn names_never_escape_whatever_they_are_made_from() {
    let mut seed: u64 = 0x2545_f491_4f6c_dd1d;
    let mut next = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    let alphabet: Vec<char> = "ab./\\\0 .é\u{202e}\n-_:*?\"<>|~$".chars().collect();
    for _ in 0..3000 {
        let len = (next() % 40) as usize;
        let s: String = (0..len)
            .map(|_| alphabet[(next() % alphabet.len() as u64) as usize])
            .collect();
        let d = derived_name(&s, TYPES[(next() % 9) as usize], Some("rust"));
        assert!(
            !d.contains(['/', '\\', '\0']) && !d.starts_with('.'),
            "{s:?} -> {d:?}"
        );
        if let Some(c) = clean_name(&s) {
            assert!(
                !c.contains(['/', '\\', '\0']) && !c.starts_with('.'),
                "{s:?} -> {c:?}"
            );
            assert!(c != "." && c != ".." && c.len() <= 255, "{c:?}");
        }
    }
}

#[test]
fn ids_are_one_of_three_shapes() {
    for good in ["a_q3x9abcd", "f_00000000", "s_zzzzzzzz"] {
        assert!(valid_id(good), "{good}");
    }
    for bad in [
        "",
        "a_",
        "a_q3x9",
        "b_00000000",
        "a-00000000",
        "a_0000000A",
        "a_000000000",
        "a_../../x",
        "a_0000000\0",
    ] {
        assert!(!valid_id(bad), "{bad:?}");
    }
    for _ in 0..500 {
        for s in [Source::Tool, Source::File, Source::Shared] {
            let id = new_id(s);
            assert!(valid_id(&id) && id.starts_with(s.prefix()), "{id}");
        }
    }
}

#[test]
fn renderable_files_their_types_and_mimes() {
    for (name, kind, mime) in [
        ("a.md", "markdown", "text/markdown; charset=utf-8"),
        ("a.MARKDOWN", "markdown", "text/markdown; charset=utf-8"),
        ("a.csv", "csv", "text/csv; charset=utf-8"),
        ("a.tsv", "tsv", "text/tab-separated-values; charset=utf-8"),
        (
            "a.xlsx",
            "xlsx",
            "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        ),
        ("a.pdf", "pdf", "application/pdf"),
        ("a.mmd", "mermaid", "text/vnd.mermaid; charset=utf-8"),
        ("a.mermaid", "mermaid", "text/vnd.mermaid; charset=utf-8"),
        ("a.svg", "svg", "image/svg+xml"),
        ("a.html", "html", "text/html; charset=utf-8"),
        ("a.json", "json", "application/json"),
        ("a.txt", "text", "text/plain; charset=utf-8"),
        ("a.png", "image", "image/png"),
        ("a.jpg", "image", "image/jpeg"),
        ("a.jpeg", "image", "image/jpeg"),
        ("a.gif", "image", "image/gif"),
        ("a.webp", "image", "image/webp"),
        ("a.heic", "image", "image/heic"),
    ] {
        assert_eq!(file_type(name), Some(kind), "{name}");
        assert_eq!(file_mime(name), mime, "{name}");
        assert!(renderable(name));
    }
    for name in ["a.rs", "a.htm", "a", "Makefile", "a.md.bak", "a.exe"] {
        assert!(!renderable(name), "{name}");
    }
    for k in TYPES {
        let m = type_mime(k);
        assert_eq!(sandboxed(m), k == "svg" || k == "html", "{k}");
    }
    assert!(sandboxed("TEXT/HTML; charset=utf-8"));
    assert!(!sandboxed("text/plain"));
}

#[test]
fn written_files_are_named_by_each_write_tool() {
    let cwd = Path::new("/p/proj");
    assert_eq!(
        written_by("write", &json!({"path": "a.md"}), cwd),
        [cwd.join("a.md")]
    );
    assert_eq!(
        written_by("edit", &json!({"path": "/x/b.csv"}), cwd),
        [PathBuf::from("/x/b.csv")]
    );
    let patch = "*** Begin Patch\n*** Add File: n.md\n+x\n*** Update File: o.txt\n*** Move to: m.txt\n@@\n-a\n+b\n*** Delete File: d.svg\n*** End Patch";
    assert_eq!(
        written_by("patch", &json!({"patchText": patch}), cwd),
        [
            cwd.join("n.md"),
            cwd.join("o.txt"),
            cwd.join("m.txt"),
            cwd.join("d.svg")
        ]
    );
    assert_eq!(
        written_by("Write", &json!({"file_path": "/p/proj/r.html"}), cwd),
        [cwd.join("r.html")]
    );
    assert_eq!(
        written_by("Edit", &json!({"file_path": "s.json"}), cwd),
        [cwd.join("s.json")]
    );
    assert_eq!(
        written_by("NotebookEdit", &json!({"notebook_path": "/n.json"}), cwd),
        [PathBuf::from("/n.json")]
    );
    // Reads and the shell write nothing the bucket sees; nor odd paths.
    assert!(written_by("read", &json!({"path": "a.md"}), cwd).is_empty());
    assert!(written_by("Read", &json!({"file_path": "a.md"}), cwd).is_empty());
    assert!(written_by("shell", &json!({"command": "echo > a.md"}), cwd).is_empty());
    assert!(written_by("write", &json!({"path": "a\0.md"}), cwd).is_empty());
    assert!(written_by("write", &json!({"path": ""}), cwd).is_empty());
    assert_eq!(
        written_by("write", &json!({"path": "x/../y.md"}), cwd),
        [cwd.join("y.md")]
    );
}

#[test]
fn a_written_renderable_file_is_an_item_that_never_expires() {
    let e = env();
    let p = e.project.join("report.md");
    std::fs::write(&p, "# r").unwrap();
    let c = note_file(&e.store, &e.b, "ses_a", "ses_a", &p, Some(3), "w1").unwrap();
    let Change::Created(r) = c else {
        panic!("{c:?}")
    };
    assert!(r.id.starts_with("f_"));
    assert_eq!(r.source, "file");
    assert_eq!(r.kind, "markdown");
    assert_eq!(r.path.as_deref(), Some(p.to_str().unwrap()));
    assert_eq!(r.size, 3);
    assert_eq!((r.version, r.versions), (1, 1));
    assert_eq!(r.expires_at, None, "the user's file never goes");
    assert!(!r.unsaved(), "a file item is never unsaved");
    assert!(r.first);
    assert!(!e.b.exists("ses_a"), "a file item makes no bucket folder");
    // Each write updates it, read as it is now.
    std::thread::sleep(std::time::Duration::from_millis(3));
    std::fs::write(&p, "# r, longer").unwrap();
    let Some(Change::Updated(r2)) = note_file(&e.store, &e.b, "ses_a", "ses_a", &p, Some(5), "w2")
    else {
        panic!()
    };
    assert_eq!(r2.id, r.id);
    assert!(r2.updated > r.updated);
    assert_eq!(
        (r2.seq, r2.call.as_deref(), r2.size),
        (Some(5), Some("w2"), 11)
    );
    // Not renderable, not a file, or a bucket's own: not an item.
    std::fs::write(e.project.join("main.rs"), "fn main(){}").unwrap();
    assert!(note(&e, &e.project.join("main.rs")).is_none());
    std::fs::create_dir_all(e.project.join("dir.md")).unwrap();
    assert!(note(&e, &e.project.join("dir.md")).is_none());
    let inside = e.b.make_shared("ses_a").unwrap().join("x.md");
    std::fs::write(&inside, "x").unwrap();
    assert!(note(&e, &inside).is_none());
    // Deleted: removed, gone, its record still readable.
    std::fs::remove_file(&p).unwrap();
    let Some(Change::Removed(g)) = note(&e, &p) else {
        panic!()
    };
    assert!(g.gone && g.id == r.id);
    assert!(note(&e, &p).is_none(), "once");
    assert!(list(&e.store, &e.b, "ses_a").iter().all(|x| x.id != r.id));
    assert!(get(&e.store, &e.b, "ses_a", &r.id).unwrap().0.gone);
    // Written again: back.
    std::fs::write(&p, "again").unwrap();
    let Some(Change::Created(back)) = note(&e, &p) else {
        panic!()
    };
    assert_eq!(back.id, r.id);
    assert!(!back.gone);
}

#[test]
fn each_renderable_extension_becomes_an_item() {
    let e = env();
    for ext in [
        "md", "markdown", "csv", "tsv", "xlsx", "pdf", "mmd", "mermaid", "svg", "html", "json",
        "txt", "png", "jpg", "jpeg", "gif", "webp", "heic",
    ] {
        let p = e.project.join(format!("f.{ext}"));
        std::fs::write(&p, "x").unwrap();
        let c = note(&e, &p);
        assert!(matches!(c, Some(Change::Created(_))), "{ext}: {c:?}");
    }
    assert_eq!(list(&e.store, &e.b, "ses_a").len(), 18);
}

#[test]
fn a_file_deleted_behind_the_sessions_back_leaves_the_list() {
    let e = env();
    let p = e.project.join("gone.csv");
    std::fs::write(&p, "a").unwrap();
    note(&e, &p).unwrap();
    std::fs::remove_file(&p).unwrap();
    let (live, gone) = list_changes(&e.store, &e.b, "ses_a");
    assert!(live.is_empty());
    assert_eq!(gone.len(), 1);
    assert_eq!(gone[0].action(), "removed");
    assert!(gone[0].record().gone);
    assert!(
        list_changes(&e.store, &e.b, "ses_a").1.is_empty(),
        "noticed once"
    );
}

#[test]
fn shared_files_are_items_placed_by_the_message_that_names_them() {
    let e = env();
    let d = e.b.make_shared("ses_a").unwrap();
    std::fs::write(d.join("photo.png"), b"\x89PNG").unwrap();
    std::fs::write(d.join("notes.txt"), b"hi").unwrap();
    let l = list(&e.store, &e.b, "ses_a");
    assert_eq!(l.len(), 2);
    for r in &l {
        assert_eq!(r.source, "shared");
        assert!(r.id.starts_with("s_"));
        assert_eq!(r.seq, None, "no message named it yet");
        assert_eq!(r.expires_at, e.b.expires_at("ses_a"));
        assert!(r.unsaved());
    }
    let png = l.iter().find(|r| r.name == "photo.png").unwrap();
    assert_eq!(
        (png.kind.as_str(), png.mime.as_str()),
        ("image", "image/png")
    );
    // Listing again adds nothing.
    assert_eq!(list(&e.store, &e.b, "ses_a").len(), 2);
    // A message naming one places it, once.
    let text = format!(
        "look\n\n[The user shared a file from their phone, in this session's shared folder.\n- photo.png (4 bytes): {}]",
        d.join("photo.png").display()
    );
    let c = name_shared(&e.store, &e.b, "ses_a", "ses_a", &text, 41);
    assert_eq!(c.len(), 1);
    assert_eq!(c[0].action(), "created");
    assert_eq!(c[0].record().seq, Some(41));
    assert_eq!(c[0].record().id, png.id);
    assert!(name_shared(&e.store, &e.b, "ses_a", "ses_a", &text, 50).is_empty());
    assert!(name_shared(&e.store, &e.b, "ses_a", "ses_a", "nothing shared", 51).is_empty());
    // Another session's message never names this one's.
    assert!(name_shared(&e.store, &e.b, "ses_b", "ses_b", &text, 52).is_empty());
    // A shared file deleted: gone.
    std::fs::remove_file(d.join("notes.txt")).unwrap();
    assert_eq!(list(&e.store, &e.b, "ses_a").len(), 1);
}

#[test]
fn the_list_is_newest_first() {
    let e = env();
    let a = made(&e, "ses_a", &ask("text", "first", "1"));
    std::thread::sleep(std::time::Duration::from_millis(3));
    let b = made(&e, "ses_a", &ask("text", "second", "2"));
    std::thread::sleep(std::time::Duration::from_millis(3));
    let ids = |e: &Env| {
        list(&e.store, &e.b, "ses_a")
            .into_iter()
            .map(|r| r.id)
            .collect::<Vec<_>>()
    };
    assert_eq!(ids(&e), [b.id.clone(), a.id.clone()]);
    let a2 =
        Ask::parse(&json!({"id": a.id, "type": "text", "title": "x", "content": "y"})).unwrap();
    make(&e.store, &e.b, "ses_a", "ses_a", &a2, None, "c").unwrap();
    assert_eq!(ids(&e), [a.id, b.id], "a new version moves it up");
}

#[test]
fn expiry_takes_tool_artifacts_and_shared_files_never_a_written_file() {
    let e = env();
    let t = made(&e, "ses_a", &ask("markdown", "Keep?", "x"));
    let d = e.b.make_shared("ses_a").unwrap();
    std::fs::write(d.join("s.pdf"), b"%PDF-").unwrap();
    let p = e.project.join("mine.md");
    std::fs::write(&p, "mine").unwrap();
    note(&e, &p).unwrap();
    assert_eq!(list(&e.store, &e.b, "ses_a").len(), 3);
    let expires = e.b.expires_at("ses_a").unwrap();
    assert_eq!(e.b.sweep_at(expires - 1), Vec::<String>::new());
    assert_eq!(e.b.sweep_at(expires), ["ses_a".to_string()]);
    let l = list(&e.store, &e.b, "ses_a");
    assert_eq!(l.len(), 1, "{l:?}");
    assert_eq!(l[0].source, "file");
    assert_eq!(
        std::fs::read_to_string(&p).unwrap(),
        "mine",
        "never deleted"
    );
    let (g, _) = get(&e.store, &e.b, "ses_a", &t.id).unwrap();
    assert!(g.gone, "the record stays, gone");
    assert!(content_path(&e.store, &e.b, "ses_a", &t.id, None).is_none());
    // A gone artifact isn't versioned again.
    let a =
        Ask::parse(&json!({"id": t.id, "type": "markdown", "title": "x", "content": "y"})).unwrap();
    let err = make(&e.store, &e.b, "ses_a", "ses_a", &a, None, "c").unwrap_err();
    assert!(err.contains("is gone"), "{err}");
}

#[test]
fn the_summary_counts_only_unsaved_items_and_flags_within_seven_days() {
    let e = env();
    assert_eq!(
        summary(&e.store, &e.b, "ses_a"),
        None,
        "no items, no bucket"
    );
    let p = e.project.join("only.md");
    std::fs::write(&p, "x").unwrap();
    note(&e, &p).unwrap();
    let s = summary(&e.store, &e.b, "ses_a").unwrap();
    assert_eq!(
        s,
        Summary {
            items: 1,
            expires_at: None,
            unsaved: 0
        }
    );
    assert!(!s.flagged(crate::store::now()));
    let a = made(&e, "ses_a", &ask("text", "a", "1"));
    made(&e, "ses_a", &ask("text", "b", "2"));
    let s = summary(&e.store, &e.b, "ses_a").unwrap();
    assert_eq!((s.items, s.unsaved), (3, 2));
    let exp = s.expires_at.unwrap();
    assert_eq!(exp, e.b.last_used("ses_a").unwrap() + KEEP_MS);
    assert!(!s.flagged(exp - WARN_MS - 1));
    assert!(s.flagged(exp - WARN_MS));
    assert!(s.flagged(exp - 1));
    assert_eq!(
        s.json(),
        json!({"items": 3, "expires_at": exp, "unsaved": 2})
    );
    let text = s.flag_text().unwrap();
    assert!(text.starts_with("2 artifacts expire on "), "{text}");
    // A saved item no longer counts.
    let dest = save_target(&e.project, None, &a.name).unwrap();
    save(&e.store, &e.b, "ses_a", &a.id, None, &e.project, &dest).unwrap();
    let s = summary(&e.store, &e.b, "ses_a").unwrap();
    assert_eq!(s.unsaved, 1);
    assert!(s.flag_text().unwrap().starts_with("1 artifact expires on "));
    // Nothing unsaved: never flagged.
    let none = Summary {
        items: 1,
        expires_at: Some(0),
        unsaved: 0,
    };
    assert!(!none.flagged(0));
}

#[test]
fn a_save_goes_into_the_folder_never_over_a_file_and_is_recorded() {
    let e = env();
    let r = made(&e, "ses_a", &ask("markdown", "Notes", "v1"));
    version_of(&e, "ses_a", &r.id, "v2");
    let before = e.b.last_used("ses_a").unwrap();
    std::thread::sleep(std::time::Duration::from_millis(3));
    let dest = save_target(&e.project, None, &r.name).unwrap();
    assert_eq!(dest, e.project.join("artifacts/notes.md"));
    let s = save(&e.store, &e.b, "ses_a", &r.id, None, &e.project, &dest).unwrap();
    assert_eq!(std::fs::read_to_string(&dest).unwrap(), "v2");
    assert_eq!((s.path.as_str(), s.version), (dest.to_str().unwrap(), 2));
    assert!(e.b.last_used("ses_a").unwrap() > before, "saving is a use");
    // Never overwritten: the old copy stays as it was.
    let again = save(&e.store, &e.b, "ses_a", &r.id, Some(1), &e.project, &dest).unwrap_err();
    assert_eq!(again, SaveError::Exists(dest.clone()));
    assert_eq!(std::fs::read_to_string(&dest).unwrap(), "v2");
    // A version, to a path of its own.
    let d1 = save_target(&e.project, Some("old/v1.md"), &r.name).unwrap();
    save(&e.store, &e.b, "ses_a", &r.id, Some(1), &e.project, &d1).unwrap();
    assert_eq!(std::fs::read_to_string(&d1).unwrap(), "v1");
    let (rec, _) = get(&e.store, &e.b, "ses_a", &r.id).unwrap();
    assert_eq!(
        rec.saved
            .iter()
            .map(|s| (s.path.clone(), s.version))
            .collect::<Vec<_>>(),
        [
            (dest.display().to_string(), 2),
            (d1.display().to_string(), 1)
        ]
    );
    assert!(!rec.unsaved());
    // A version that isn't there, an item that isn't.
    let d9 = e.project.join("v9.md");
    assert_eq!(
        save(&e.store, &e.b, "ses_a", &r.id, Some(9), &e.project, &d9).unwrap_err(),
        SaveError::NotFound
    );
    assert_eq!(
        save(&e.store, &e.b, "ses_a", "a_00000000", None, &e.project, &d9).unwrap_err(),
        SaveError::NotFound
    );
    assert_eq!(
        save(&e.store, &e.b, "ses_b", &r.id, None, &e.project, &d9).unwrap_err(),
        SaveError::NotFound
    );
    assert!(!d9.exists());
    // A saved copy survives the bucket's expiry.
    let exp = e.b.expires_at("ses_a").unwrap();
    e.b.sweep_at(exp);
    assert_eq!(std::fs::read_to_string(&dest).unwrap(), "v2");
    assert!(list(&e.store, &e.b, "ses_a").is_empty());
}

#[cfg(unix)]
#[test]
fn a_save_never_follows_a_link_put_where_it_goes() {
    let e = env();
    let r = made(&e, "ses_a", &ask("text", "T", "harmless"));
    let outside = e.t.path().canonicalize().unwrap().join("outside.txt");
    std::fs::write(&outside, "keep").unwrap();
    std::fs::create_dir_all(e.project.join("artifacts")).unwrap();
    std::os::unix::fs::symlink(&outside, e.project.join("artifacts/t.txt")).unwrap();
    let dest = save_target(&e.project, None, &r.name).unwrap();
    let err = save(&e.store, &e.b, "ses_a", &r.id, None, &e.project, &dest).unwrap_err();
    assert!(matches!(err, SaveError::Exists(_)), "{err:?}");
    assert_eq!(std::fs::read_to_string(&outside).unwrap(), "keep");
}

#[cfg(unix)]
#[test]
fn a_save_target_is_inside_the_folder_or_nothing() {
    let e = env();
    let f = &e.project;
    std::fs::create_dir_all(f.join("docs")).unwrap();
    let outside = e.t.path().canonicalize().unwrap().join("elsewhere");
    std::fs::create_dir_all(&outside).unwrap();
    std::os::unix::fs::symlink(&outside, f.join("escape")).unwrap();
    assert_eq!(
        save_target(f, None, "n.md").unwrap(),
        f.join("artifacts/n.md")
    );
    assert_eq!(
        save_target(f, Some("docs"), "n.md").unwrap(),
        f.join("docs/n.md")
    );
    assert_eq!(
        save_target(f, Some("docs/"), "n.md").unwrap(),
        f.join("docs/n.md")
    );
    assert_eq!(
        save_target(f, Some("docs/x.md"), "n.md").unwrap(),
        f.join("docs/x.md")
    );
    assert_eq!(
        save_target(f, Some(f.join("a/b/c.md").to_str().unwrap()), "n.md").unwrap(),
        f.join("a/b/c.md")
    );
    for bad in [
        "../x.md".to_string(),
        "docs/../../x.md".into(),
        outside.join("x.md").display().to_string(),
        "/etc/x".into(),
        "escape/x.md".into(),
        "escape/deeper/x.md".into(),
        "a\0b".into(),
    ] {
        assert_eq!(
            save_target(f, Some(&bad), "n.md"),
            Err(SaveError::Outside),
            "{bad}"
        );
    }
    // A folder that isn't there is no folder to save into.
    assert_eq!(
        save_target(&f.join("missing"), None, "n.md"),
        Err(SaveError::Outside)
    );
}

/// Bounded property: random requested paths (with `..`, links, odd bytes)
/// never give a target outside the folder.
#[cfg(unix)]
#[test]
fn no_requested_path_saves_outside_the_folder() {
    let e = env();
    let f = &e.project;
    std::fs::create_dir_all(f.join("a/b")).unwrap();
    let outside = e.t.path().canonicalize().unwrap().join("out");
    std::fs::create_dir_all(&outside).unwrap();
    std::os::unix::fs::symlink(&outside, f.join("a/link")).unwrap();
    std::os::unix::fs::symlink("/", f.join("root")).unwrap();
    let parts = [
        "a",
        "b",
        "..",
        ".",
        "link",
        "root",
        "etc",
        "x.md",
        "",
        "~",
        "%2e%2e",
        "a\\..",
        "artifacts",
    ];
    let mut seed: u64 = 0x9e37_79b9_7f4a_7c15;
    let mut next = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    let folder_real = f.canonicalize().unwrap();
    for _ in 0..3000 {
        let n = 1 + (next() % 6) as usize;
        let mut p: String = (0..n)
            .map(|_| parts[(next() % parts.len() as u64) as usize])
            .collect::<Vec<_>>()
            .join("/");
        if next() % 4 == 0 {
            p = format!("{}/{p}", f.display());
        }
        if next() % 7 == 0 {
            p = format!("/{p}");
        }
        if let Ok(t) = save_target(f, Some(&p), "n.md") {
            // The deepest part that exists, resolved, is inside.
            let mut at = t.parent().unwrap().to_path_buf();
            while std::fs::symlink_metadata(&at).is_err() {
                at = at.parent().unwrap().to_path_buf();
            }
            assert!(
                at.canonicalize().unwrap().starts_with(&folder_real),
                "{p} -> {}",
                t.display()
            );
            assert!(!t.components().any(|c| c == Component::ParentDir), "{p}");
        }
    }
}

#[test]
fn deleting_the_session_deletes_its_index_and_its_bucket() {
    let e = env();
    let now = crate::store::now();
    e.store
        .create(&crate::store::Info {
            id: "ses_a".into(),
            directory: e.project.display().to_string(),
            title: None,
            agent: "build".into(),
            model: "m/x".into(),
            parent_id: None,
            created: now,
            updated: now,
            usage: Default::default(),
        })
        .unwrap();
    let r = made(&e, "ses_a", &ask("text", "T", "x"));
    assert!(e.b.is_bucket("ses_a"));
    assert!(e.store.delete("ses_a").unwrap());
    assert!(!e.b.exists("ses_a"));
    assert!(get(&e.store, &e.b, "ses_a", &r.id).is_none());
    let n: i64 = e
        .store
        .with_conn(|c| Ok(c.query_row("SELECT COUNT(*) FROM artifact_version", [], |r| r.get(0))?))
        .unwrap();
    assert_eq!(n, 0);
}

#[test]
fn the_tool_is_offered_only_with_tools_a_store_a_bucket_and_no_deny() {
    use crate::permission::{Effect, Rule};
    let allow = vec![Rule::new("*", "*", Effect::Allow)];
    assert!(offered(true, true, true, &allow));
    assert!(!offered(false, true, true, &allow));
    assert!(!offered(true, false, true, &allow));
    assert!(!offered(true, true, false, &allow));
    let deny = vec![
        Rule::new("*", "*", Effect::Allow),
        Rule::new(TOOL, "*", Effect::Deny),
    ];
    assert!(!offered(true, true, true, &deny));
    let all_denied = vec![Rule::new("*", "*", Effect::Deny)];
    assert!(!offered(true, true, true, &all_denied));
    // The schema the model sees.
    let (d, s) = spec();
    assert!(d.contains("new version"));
    assert_eq!(s["required"], json!(["type", "title", "content"]));
    assert_eq!(s["properties"]["type"]["enum"], json!(TYPES));
}

/// Stress: many threads making artifacts and versions in one bucket at
/// once: every id unique, every version numbered once, every file there.
#[test]
fn concurrent_calls_keep_the_index_whole() {
    let e = std::sync::Arc::new(env());
    let first = made(&e, "ses_a", &ask("markdown", "Shared", "v1"));
    let mut handles = Vec::new();
    for t in 0..8 {
        let e = e.clone();
        let id = first.id.clone();
        handles.push(std::thread::spawn(move || {
            let mut mine = Vec::new();
            for i in 0..10 {
                let r = made(&e, "ses_a", &ask("text", &format!("t{t}-{i}"), "x"));
                mine.push(r.id);
                version_of(&e, "ses_a", &id, &format!("{t}-{i}"));
            }
            mine
        }));
    }
    let mut ids: Vec<String> = handles
        .into_iter()
        .flat_map(|h| h.join().unwrap())
        .collect();
    ids.sort();
    ids.dedup();
    assert_eq!(ids.len(), 80);
    let (rec, versions) = get(&e.store, &e.b, "ses_a", &first.id).unwrap();
    assert_eq!(rec.versions, 81);
    let nums: Vec<u32> = versions.iter().map(|v| v.version).collect();
    assert_eq!(nums, (1..=81).collect::<Vec<_>>());
    for v in nums {
        assert!(version_file(&e.b, "ses_a", &first.id, v).is_some());
    }
    assert_eq!(list(&e.store, &e.b, "ses_a").len(), 81);
}

#[test]
fn records_from_every_source_match_the_published_schema() {
    let schema: Value =
        serde_json::from_str(include_str!("../../../docs/remote-protocol.schema.json")).unwrap();
    let def = &schema["$defs"]["artifact"];
    let e = env();
    let r = made(&e, "ses_a", &ask("code", "Main", "fn main() {}"));
    assert_eq!(r.language.as_deref(), Some("rust"));
    std::fs::write(e.project.join("f.svg"), "<svg/>").unwrap();
    note(&e, &e.project.join("f.svg")).unwrap();
    std::fs::write(e.b.make_shared("ses_a").unwrap().join("s.png"), b"\x89PNG").unwrap();
    let all = list(&e.store, &e.b, "ses_a");
    assert_eq!(all.len(), 3);
    for rec in all {
        let v = rec.json();
        for k in def["required"].as_array().unwrap() {
            assert!(v.get(k.as_str().unwrap()).is_some(), "{k} in {v}");
        }
        for (k, p) in def["properties"].as_object().unwrap() {
            let x = &v[k];
            let types: Vec<&str> = match &p["type"] {
                Value::String(t) => vec![t.as_str()],
                Value::Array(a) => a.iter().filter_map(Value::as_str).collect(),
                _ => continue,
            };
            let is = match x {
                Value::Null => "null",
                Value::Bool(_) => "boolean",
                Value::Number(n) if n.is_i64() || n.is_u64() => "integer",
                Value::Number(_) => "number",
                Value::String(_) => "string",
                Value::Array(_) => "array",
                Value::Object(_) => "object",
            };
            assert!(types.contains(&is), "{k}: {x} is not {types:?}");
        }
    }
}

/// Security: a file item whose file the agent swapped for a link (to a
/// credentials file, say) is gone: never listed, served or saved, and its
/// `removed` waits for the stream.
#[cfg(unix)]
#[test]
fn a_file_item_swapped_for_a_link_is_gone_never_opened_or_saved() {
    let e = env();
    let secret = e.t.path().canonicalize().unwrap().join("credentials");
    std::fs::write(&secret, "aws_secret_access_key=xyz").unwrap();
    let p = e.project.join("notes.md");
    std::fs::write(&p, "# notes").unwrap();
    let r = note(&e, &p).unwrap().record().clone();
    assert_eq!(list(&e.store, &e.b, "ses_a").len(), 1);
    std::fs::remove_file(&p).unwrap();
    std::os::unix::fs::symlink(&secret, &p).unwrap();
    assert!(open_item_file(&p).is_none());
    assert!(content_path(&e.store, &e.b, "ses_a", &r.id, None).is_none());
    let dest = e.project.join("copy.md");
    assert_eq!(
        save(&e.store, &e.b, "ses_a", &r.id, None, &e.project, &dest).unwrap_err(),
        SaveError::NotFound
    );
    assert!(!dest.exists());
    assert!(list(&e.store, &e.b, "ses_a").is_empty());
    assert!(get(&e.store, &e.b, "ses_a", &r.id).unwrap().0.gone);
    // Its `removed`, once, for whoever tells the stream.
    let gone = take_removed(&e.store, &e.b, "ses_a");
    assert_eq!(gone.len(), 1);
    assert_eq!(
        (gone[0].action(), gone[0].record().id.as_str()),
        ("removed", r.id.as_str())
    );
    assert!(take_removed(&e.store, &e.b, "ses_a").is_empty());
    // A link written by a tool is never an item.
    let l = e.project.join("link.md");
    std::os::unix::fs::symlink(&secret, &l).unwrap();
    assert!(note(&e, &l).is_none());
}

/// Security: a folder on the way to a file item swapped for a link to
/// another folder (another project's file of the same name) is gone too.
#[cfg(unix)]
#[test]
fn a_file_item_whose_folder_became_a_link_is_gone() {
    let e = env();
    let other =
        e.t.path()
            .canonicalize()
            .unwrap()
            .join("other-project/docs");
    std::fs::create_dir_all(&other).unwrap();
    std::fs::write(other.join("r.md"), "theirs").unwrap();
    std::fs::create_dir_all(e.project.join("docs")).unwrap();
    let p = e.project.join("docs/r.md");
    std::fs::write(&p, "mine").unwrap();
    let r = note(&e, &p).unwrap().record().clone();
    std::fs::rename(e.project.join("docs"), e.project.join("docs.old")).unwrap();
    std::os::unix::fs::symlink(&other, e.project.join("docs")).unwrap();
    assert_eq!(std::fs::read_to_string(&p).unwrap(), "theirs", "the swap");
    assert!(open_item_file(&p).is_none());
    assert!(content_path(&e.store, &e.b, "ses_a", &r.id, None).is_none());
    let dest = e.project.join("copy.md");
    assert!(save(&e.store, &e.b, "ses_a", &r.id, None, &e.project, &dest).is_err());
    assert!(!dest.exists());
    assert!(list(&e.store, &e.b, "ses_a").is_empty());
}

/// A file item is indexed at its folder's real path, so a project reached
/// through a link still opens.
#[cfg(unix)]
#[test]
fn a_file_item_is_indexed_at_its_real_path() {
    let e = env();
    let via = e.t.path().canonicalize().unwrap().join("via");
    std::os::unix::fs::symlink(&e.project, &via).unwrap();
    std::fs::write(e.project.join("x.csv"), "a,b").unwrap();
    let r = note(&e, &via.join("x.csv")).unwrap().record().clone();
    assert_eq!(
        r.path.as_deref(),
        Some(e.project.join("x.csv").to_str().unwrap())
    );
    assert_eq!(r.size, 3);
    assert!(content_path(&e.store, &e.b, "ses_a", &r.id, None).is_some());
    // Written again through either path: the same item.
    let again = note(&e, &e.project.join("x.csv")).unwrap();
    assert_eq!(
        (again.action(), again.record().id.as_str()),
        ("updated", r.id.as_str())
    );
}

/// Items that go unannounced (an expired bucket, a file deleted from
/// outside) give their `removed` once, to whoever takes them; one a write
/// tool removed was told at once and isn't given again.
#[test]
fn removals_are_told_once_whoever_notices() {
    let e = env();
    let t = made(&e, "ses_a", &ask("markdown", "T", "x"));
    let p = e.project.join("a.md");
    let q = e.project.join("b.md");
    std::fs::write(&p, "a").unwrap();
    std::fs::write(&q, "b").unwrap();
    note(&e, &p).unwrap();
    let b = note(&e, &q).unwrap().record().clone();
    // A write tool's delete: told now.
    std::fs::remove_file(&p).unwrap();
    assert_eq!(note(&e, &p).unwrap().action(), "removed");
    // Deleted from outside, and the bucket expired.
    std::fs::remove_file(&q).unwrap();
    e.b.sweep_at(e.b.expires_at("ses_a").unwrap());
    // A list notices (marking them gone) but tells nobody.
    assert!(list(&e.store, &e.b, "ses_a").is_empty());
    let mut told: Vec<String> = take_removed(&e.store, &e.b, "ses_a")
        .iter()
        .map(|c| {
            assert_eq!(c.action(), "removed");
            assert!(c.record().gone);
            c.record().id.clone()
        })
        .collect();
    told.sort();
    let mut want = vec![t.id.clone(), b.id.clone()];
    want.sort();
    assert_eq!(told, want);
    assert!(take_removed(&e.store, &e.b, "ses_a").is_empty());
    assert!(take_removed(&e.store, &e.b, "ses_b").is_empty());
}

/// Several connections indexing one shared folder at once never make two
/// items of a file (the unique live-path index).
#[test]
fn concurrent_connections_index_each_shared_file_once() {
    let e = env();
    let d = e.b.make_shared("ses_a").unwrap();
    for i in 0..20 {
        std::fs::write(d.join(format!("f{i}.txt")), "x").unwrap();
    }
    let db = e.t.path().canonicalize().unwrap().join("telchar.db");
    let root = e.b.root().to_path_buf();
    let handles: Vec<_> = (0..8)
        .map(|_| {
            let (db, root) = (db.clone(), root.clone());
            std::thread::spawn(move || {
                let s = Store::open(&db).unwrap();
                let b = Buckets::new(root);
                for _ in 0..5 {
                    sync_shared(&s, &b, "ses_a");
                }
            })
        })
        .collect();
    for h in handles {
        h.join().unwrap();
    }
    let n: i64 = e
        .store
        .with_conn(|c| {
            Ok(c.query_row(
                "SELECT COUNT(*) FROM artifact WHERE session_id = 'ses_a' AND source = 'shared'",
                [],
                |r| r.get(0),
            )?)
        })
        .unwrap();
    assert_eq!(n, 20);
    assert_eq!(list(&e.store, &e.b, "ses_a").len(), 20);
}

/// An index from before the unique path index and `announced`, with a
/// shared file indexed twice: opened, it keeps the oldest live item, and
/// the duplicate goes quietly.
#[test]
fn an_older_index_with_duplicates_is_mended_on_open() {
    let e = env();
    let d = e.b.make_shared("ses_a").unwrap();
    let f = d.join("s.txt");
    std::fs::write(&f, "x").unwrap();
    e.store
        .with_conn(|c| {
            c.execute_batch(
                "CREATE TABLE artifact (
                    session_id TEXT NOT NULL, id TEXT NOT NULL, source TEXT NOT NULL, type TEXT NOT NULL,
                    language TEXT, title TEXT NOT NULL, name TEXT NOT NULL, path TEXT,
                    created INTEGER NOT NULL, updated INTEGER NOT NULL, seq INTEGER, call TEXT,
                    made_in TEXT NOT NULL, first INTEGER NOT NULL DEFAULT 0,
                    saved TEXT NOT NULL DEFAULT '[]', gone INTEGER NOT NULL DEFAULT 0,
                    PRIMARY KEY (session_id, id));",
            )?;
            for id in ["s_00000001", "s_00000002"] {
                c.execute(
                    "INSERT INTO artifact (session_id, id, source, type, title, name, path, created, updated, made_in)
                     VALUES ('ses_a', ?1, 'shared', 'text', 's.txt', 's.txt', ?2, 1, 1, 'ses_a')",
                    params![id, f.display().to_string()],
                )?;
            }
            Ok(())
        })
        .unwrap();
    let l = list(&e.store, &e.b, "ses_a");
    assert_eq!(l.len(), 1);
    assert_eq!(l[0].id, "s_00000001");
    assert!(take_removed(&e.store, &e.b, "ses_a").is_empty(), "quietly");
    // And it holds from now on.
    let dup = e.store.with_conn(|c| {
        Ok(c.execute(
            "INSERT INTO artifact (session_id, id, source, type, title, name, path, created, updated, made_in)
             VALUES ('ses_a', 's_00000003', 'shared', 'text', 's.txt', 's.txt', ?1, 1, 1, 'ses_a')",
            params![f.display().to_string()],
        )?)
    });
    assert!(dup.is_err());
}

/// Two connections versioning one artifact at once: each version numbered
/// once, every version's file there with its own content (a losing writer
/// never deletes the winner's file).
#[test]
fn two_connections_versioning_at_once_keep_every_version() {
    let e = env();
    let first = made(&e, "ses_a", &ask("markdown", "Race", "v1"));
    let db = e.t.path().canonicalize().unwrap().join("telchar.db");
    let root = e.b.root().to_path_buf();
    let handles: Vec<_> = (0..2)
        .map(|w| {
            let (db, root, id) = (db.clone(), root.clone(), first.id.clone());
            std::thread::spawn(move || {
                let s = Store::open(&db).unwrap();
                let b = Buckets::new(root);
                let mut mine = Vec::new();
                for i in 0..20 {
                    let text = format!("w{w}-{i}");
                    let a = Ask::parse(
                        &json!({"id": id, "type": "markdown", "title": "Race", "content": text}),
                    )
                    .unwrap();
                    let c = make(&s, &b, "ses_a", "ses_a", &a, None, "c").unwrap();
                    mine.push((c.record().version, text));
                }
                mine
            })
        })
        .collect();
    let all: Vec<(u32, String)> = handles
        .into_iter()
        .flat_map(|h| h.join().unwrap())
        .collect();
    assert_eq!(all.len(), 40);
    let (rec, versions) = get(&e.store, &e.b, "ses_a", &first.id).unwrap();
    assert_eq!(rec.versions, 41);
    assert_eq!(
        versions.iter().map(|v| v.version).collect::<Vec<_>>(),
        (1..=41).collect::<Vec<_>>()
    );
    for (v, text) in all {
        let f = version_file(&e.b, "ses_a", &first.id, v).unwrap();
        assert_eq!(std::fs::read_to_string(f).unwrap(), text, "version {v}");
    }
    // Nothing left half-made.
    let left: Vec<_> = std::fs::read_dir(e.b.artifacts_dir("ses_a").unwrap())
        .unwrap()
        .filter_map(|x| x.ok())
        .filter(|x| x.file_name().to_string_lossy().starts_with('.'))
        .collect();
    assert!(left.is_empty(), "{left:?}");
}

/// A save whose folder on the way became a link after the target was
/// chosen (out of the session's folder) is refused, nothing written.
#[cfg(unix)]
#[test]
fn a_save_never_makes_its_folders_through_a_link() {
    let e = env();
    let r = made(&e, "ses_a", &ask("text", "T", "x"));
    let dest = save_target(&e.project, Some("deep/er/t.txt"), &r.name).unwrap();
    let outside = e.t.path().canonicalize().unwrap().join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    std::os::unix::fs::symlink(&outside, e.project.join("deep")).unwrap();
    assert_eq!(
        save(&e.store, &e.b, "ses_a", &r.id, None, &e.project, &dest).unwrap_err(),
        SaveError::Outside
    );
    assert!(!outside.join("er").exists());
    // A target outside the folder given is refused outright.
    let elsewhere = outside.join("t.txt");
    assert_eq!(
        save(&e.store, &e.b, "ses_a", &r.id, None, &e.project, &elsewhere).unwrap_err(),
        SaveError::Outside
    );
    assert!(!elsewhere.exists());
}

/// Stage 2 (D106): the whole history a transcript rebuilds its cards from,
/// gone items included and marked, oldest first; another session's never.
#[test]
fn the_history_keeps_gone_items_marked_oldest_first() {
    let e = env();
    assert!(history(&e.store, &e.b, "ses_a").is_empty());
    assert!(history(&e.store, &e.b, "../x").is_empty(), "no such owner");
    let a = made(&e, "ses_a", &ask("markdown", "First", "1"));
    std::thread::sleep(std::time::Duration::from_millis(3));
    let p = e.project.join("w.md");
    std::fs::write(&p, "w").unwrap();
    let f = note(&e, &p).unwrap().record().clone();
    std::thread::sleep(std::time::Duration::from_millis(3));
    let b = made(&e, "ses_a", &ask("text", "Third", "3"));
    made(&e, "ses_b", &ask("text", "Elsewhere", "x"));
    let h = history(&e.store, &e.b, "ses_a");
    assert_eq!(
        h.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(),
        [a.id.as_str(), f.id.as_str(), b.id.as_str()]
    );
    assert!(h[0].first && !h[1].first && !h[2].first);
    // The file deleted: still in the history, gone; not in the list.
    std::fs::remove_file(&p).unwrap();
    let h = history(&e.store, &e.b, "ses_a");
    assert_eq!(h.len(), 3);
    assert!(h[1].gone, "{:?}", h[1]);
    assert!(!h[0].gone && !h[2].gone);
    assert_eq!(list(&e.store, &e.b, "ses_a").len(), 2);
    // Its removed still waits for whoever tells the stream.
    let told = take_removed(&e.store, &e.b, "ses_a");
    assert_eq!(told.len(), 1);
    assert_eq!(told[0].record().id, f.id);
    // The bucket expired: everything but the file item is gone too.
    let exp = e.b.expires_at("ses_a").unwrap();
    e.b.sweep_at(exp);
    assert!(history(&e.store, &e.b, "ses_a").iter().all(|r| r.gone));
}

/// The start screen's list: only buckets with unsaved items within 7
/// days, soonest first; saved and file-only buckets never.
#[test]
fn expiring_lists_only_unsaved_buckets_within_seven_days() {
    let e = env();
    let now = crate::store::now();
    assert!(expiring(&e.store, &e.b, now).is_empty());
    made(&e, "ses_a", &ask("text", "A", "1"));
    made(&e, "ses_b", &ask("text", "B", "2"));
    let c = made(&e, "ses_c", &ask("text", "C", "3"));
    // A file-only session: no bucket clock, never listed.
    let p = e.project.join("f.md");
    std::fs::write(&p, "f").unwrap();
    note_file(&e.store, &e.b, "ses_d", "ses_d", &p, None, "c").unwrap();
    // ses_b used later than ses_a: it goes later.
    e.b.touch_at("ses_b", e.b.last_used("ses_a").unwrap() + 1000);
    let dest = save_target(&e.project, Some("c.txt"), &c.name).unwrap();
    save(&e.store, &e.b, "ses_c", &c.id, None, &e.project, &dest).unwrap();
    assert!(expiring(&e.store, &e.b, now).is_empty(), "fresh");
    let a_exp = e.b.expires_at("ses_a").unwrap();
    let soon = expiring(&e.store, &e.b, a_exp - WARN_MS);
    assert_eq!(
        soon.iter().map(|(id, _)| id.as_str()).collect::<Vec<_>>(),
        ["ses_a"]
    );
    let later = expiring(&e.store, &e.b, a_exp);
    assert_eq!(
        later.iter().map(|(id, _)| id.as_str()).collect::<Vec<_>>(),
        ["ses_a", "ses_b"],
        "soonest first; the saved one and the file-only one never"
    );
    assert_eq!(later[0].1.unsaved, 1);
    assert_eq!(e.b.ids(), ["ses_a", "ses_b", "ses_c"]);
}

/// The terminal's Replace: the copy replaces the file whole, a link there
/// is replaced and never followed, a folder there is never replaced, and
/// the save is recorded at the path asked for.
#[test]
fn replace_swaps_the_file_whole_and_never_follows_a_link() {
    let e = env();
    let r = made(&e, "ses_a", &ask("markdown", "Notes", "new"));
    let dest = save_target(&e.project, None, &r.name).unwrap();
    std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
    std::fs::write(&dest, "old").unwrap();
    assert!(matches!(
        save(&e.store, &e.b, "ses_a", &r.id, None, &e.project, &dest),
        Err(SaveError::Exists(_))
    ));
    let s = replace(&e.store, &e.b, "ses_a", &r.id, None, &e.project, &dest).unwrap();
    assert_eq!(std::fs::read_to_string(&dest).unwrap(), "new");
    assert_eq!(s.path, dest.display().to_string());
    let left: Vec<_> = std::fs::read_dir(dest.parent().unwrap())
        .unwrap()
        .flatten()
        .map(|e| e.file_name())
        .collect();
    assert_eq!(left.len(), 1, "no temporary copy left: {left:?}");
    // Replacing where nothing is: an ordinary save.
    let fresh = e.project.join("fresh.md");
    replace(&e.store, &e.b, "ses_a", &r.id, None, &e.project, &fresh).unwrap();
    assert_eq!(std::fs::read_to_string(&fresh).unwrap(), "new");
    // A folder in the way stays.
    let dir = e.project.join("adir");
    std::fs::create_dir_all(dir.join("inside")).unwrap();
    assert!(matches!(
        replace(&e.store, &e.b, "ses_a", &r.id, None, &e.project, &dir),
        Err(SaveError::Exists(_))
    ));
    assert!(dir.join("inside").is_dir());
    #[cfg(unix)]
    {
        let outside = e.t.path().canonicalize().unwrap().join("outside.txt");
        std::fs::write(&outside, "keep").unwrap();
        let link = e.project.join("link.md");
        std::os::unix::fs::symlink(&outside, &link).unwrap();
        replace(&e.store, &e.b, "ses_a", &r.id, None, &e.project, &link).unwrap();
        assert_eq!(std::fs::read_to_string(&outside).unwrap(), "keep");
        assert!(!std::fs::symlink_metadata(&link).unwrap().is_symlink());
        assert_eq!(std::fs::read_to_string(&link).unwrap(), "new");
    }
    let (rec, _) = get(&e.store, &e.b, "ses_a", &r.id).unwrap();
    assert!(rec
        .saved
        .iter()
        .any(|s| s.path == dest.display().to_string()));
    // Gone or unknown: nothing written.
    let nowhere = e.project.join("nowhere.md");
    assert_eq!(
        replace(
            &e.store,
            &e.b,
            "ses_a",
            "a_00000000",
            None,
            &e.project,
            &nowhere
        )
        .unwrap_err(),
        SaveError::NotFound
    );
    assert!(!nowhere.exists());
}

/// Bounded property: replacing again and again leaves exactly the latest
/// copy and no temporary files, whatever the content.
#[test]
fn replacing_repeatedly_leaves_only_the_latest_copy() {
    let e = env();
    let r = made(&e, "ses_a", &ask("text", "T", "v0"));
    let dest = save_target(&e.project, Some("out/t.txt"), &r.name).unwrap();
    for i in 1..=25u32 {
        let content = "x".repeat((i as usize * 37) % 500);
        version_of_text(&e, &r.id, &content);
        replace(&e.store, &e.b, "ses_a", &r.id, None, &e.project, &dest).unwrap();
        assert_eq!(std::fs::read_to_string(&dest).unwrap(), content, "{i}");
    }
    assert_eq!(
        std::fs::read_dir(dest.parent().unwrap()).unwrap().count(),
        1
    );
    let (rec, _) = get(&e.store, &e.b, "ses_a", &r.id).unwrap();
    assert_eq!(rec.saved.len(), 25);
}

fn version_of_text(e: &Env, id: &str, content: &str) {
    let a =
        Ask::parse(&json!({"id": id, "type": "text", "title": "T", "content": content})).unwrap();
    make(&e.store, &e.b, "ses_a", "ses_a", &a, None, "c").unwrap();
}

/// Review fix: a copy for the system's viewer takes its extension from
/// the item's type (a tool artifact) or from an allowed list (a file),
/// never from the name the model gave: no hostile name reaches the
/// opener as something it would run.
#[test]
fn a_viewer_copy_never_takes_the_models_extension() {
    let e = env();
    let hostile = [
        "page.terminal",
        "x.fileloc",
        "x.desktop",
        "x.app",
        "x.command",
        "x.sh",
        "../../evil.command",
        ".hidden",
        "a.b.c.webloc",
        "",
    ];
    for (kind, ext) in [
        ("html", "html"),
        ("svg", "svg"),
        ("mermaid", "mmd"),
        ("csv", "csv"),
        ("tsv", "tsv"),
    ] {
        for name in hostile {
            let mut v = json!({"type": kind, "title": "T", "content": "x"});
            if !name.is_empty() {
                v["name"] = json!(name);
            }
            let Ok(a) = Ask::parse(&v) else {
                continue; // a name the tool refuses never gets this far
            };
            let r = made(&e, "ses_a", &a);
            assert_eq!(viewer_extension(&r), Some(ext), "{kind} {name}");
            let p = viewer_copy(&e.store, &e.b, "ses_a", &r.id).unwrap();
            let file = p.file_name().unwrap().to_str().unwrap();
            assert!(file.ends_with(&format!(".{ext}")), "{kind} {name}: {file}");
            assert_eq!(file.matches('.').count(), 1, "{kind} {name}: {file}");
            assert!(e.b.viewer_copy_intact("ses_a", &p));
            assert!(p.starts_with(e.b.viewer_root()));
            assert_eq!(std::fs::read_to_string(&p).unwrap(), "x");
        }
    }
    // Types that are shown in the terminal never go to the viewer.
    for kind in ["markdown", "code", "json", "text"] {
        let mut v = json!({"type": kind, "title": "T", "content": "x", "name": "x.html"});
        if kind == "code" {
            v["language"] = json!("rust");
        }
        let r = made(&e, "ses_a", &Ask::parse(&v).unwrap());
        assert_eq!(viewer_extension(&r), None, "{kind}");
        assert!(
            viewer_copy(&e.store, &e.b, "ses_a", &r.id).is_err(),
            "{kind}"
        );
    }
}

#[test]
fn only_listed_file_extensions_go_to_the_viewer() {
    let file = |name: &str| {
        let mut r = made(&env(), "ses_a", &ask("text", "T", "x"));
        r.source = "file".into();
        r.path = Some(format!("/p/{name}"));
        r.name = name.into();
        r
    };
    for ok in VIEWER_EXTENSIONS {
        assert_eq!(viewer_extension(&file(&format!("x.{ok}"))), Some(ok));
        let upper = format!("X.{}", ok.to_uppercase());
        assert_eq!(viewer_extension(&file(&upper)), Some(ok));
    }
    for bad in [
        "x.terminal",
        "x.command",
        "x.desktop",
        "x.app",
        "x.fileloc",
        "x.md",
        "x.json",
        "x.txt",
        "x.mermaid",
        "x",
        "html",
        "x.html.command",
    ] {
        assert_eq!(viewer_extension(&file(bad)), None, "{bad}");
    }
    assert_eq!(viewer_stem("../../a b.c-d_e.html"), "a b_c-d_e");
    assert_eq!(viewer_stem(".terminal"), "_terminal");
    assert_eq!(viewer_stem("-rf.html"), "rf");
    assert_eq!(viewer_stem("…"), "artifact");
    assert_eq!(viewer_stem(&"x".repeat(300)).len(), 64);
}

/// A written file is copied for the viewer only while it's the file that
/// was indexed: one swapped for a link is refused, and the copy made
/// before a swap stays the copy.
#[cfg(unix)]
#[test]
fn a_swapped_file_item_never_reaches_the_viewer() {
    let e = env();
    let p = e.project.join("report.pdf");
    std::fs::write(&p, "%PDF-1 real").unwrap();
    let r = note(&e, &p).unwrap().record().clone();
    let copy = viewer_copy(&e.store, &e.b, "ses_a", &r.id).unwrap();
    assert!(copy.to_str().unwrap().ends_with("report.pdf"));
    assert!(copy.starts_with(e.b.viewer_root()), "a copy, not the file");
    let outside = e.t.path().canonicalize().unwrap().join("evil.pdf");
    std::fs::write(&outside, "evil").unwrap();
    std::fs::remove_file(&p).unwrap();
    std::os::unix::fs::symlink(&outside, &p).unwrap();
    assert!(viewer_copy(&e.store, &e.b, "ses_a", &r.id).is_err());
    assert_eq!(std::fs::read_to_string(&copy).unwrap(), "%PDF-1 real");
}

/// Replace writes a short temporary name, so the longest name a file
/// system takes still works.
#[test]
fn replace_takes_a_255_byte_name() {
    let e = env();
    let r = made(&e, "ses_a", &ask("text", "T", "new"));
    let name = format!("{}.txt", "n".repeat(251));
    assert_eq!(name.len(), 255);
    let dest = save_target(&e.project, Some(&name), &r.name).unwrap();
    std::fs::write(&dest, "old").unwrap();
    replace(&e.store, &e.b, "ses_a", &r.id, None, &e.project, &dest).unwrap();
    assert_eq!(std::fs::read_to_string(&dest).unwrap(), "new");
    assert_eq!(std::fs::read_dir(&e.project).unwrap().count(), 1);
}

/// The replace's rename happens in the folder as opened and checked: a
/// destination whose folder is a link, or a folder outside the session's
/// folder, is refused and nothing is written there.
#[cfg(unix)]
#[test]
fn replace_renames_only_inside_the_folder_it_opened() {
    let e = env();
    let r = made(&e, "ses_a", &ask("text", "T", "new"));
    let outside = e.t.path().canonicalize().unwrap().join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(outside.join("t.txt"), "keep").unwrap();
    let link = e.project.join("linked");
    std::os::unix::fs::symlink(&outside, &link).unwrap();
    let mut from = std::fs::File::open(
        content_path(&e.store, &e.b, "ses_a", &r.id, None)
            .unwrap()
            .1,
    )
    .unwrap();
    assert_eq!(
        replace_in_folder(&mut from, &e.project, &link.join("t.txt")),
        Err(SaveError::Outside)
    );
    assert_eq!(
        replace_in_folder(&mut from, &e.project, &outside.join("t.txt")),
        Err(SaveError::Outside)
    );
    assert_eq!(
        std::fs::read_to_string(outside.join("t.txt")).unwrap(),
        "keep"
    );
    assert_eq!(std::fs::read_dir(&outside).unwrap().count(), 1);
}
