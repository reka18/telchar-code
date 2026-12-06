//! The session's bucket (D105, D106): its folders, its last-used clock,
//! expiry, deletion, the shared files' list and saving one out. All in
//! temp folders.

use super::*;

const DAY: i64 = 24 * 3600 * 1000;

fn buckets() -> (tempfile::TempDir, Buckets) {
    let t = tempfile::tempdir().unwrap();
    let b = Buckets::new(t.path().canonicalize().unwrap().join(DIR));
    (t, b)
}

#[cfg(unix)]
fn mode(p: &Path) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    std::fs::symlink_metadata(p).unwrap().permissions().mode() & 0o777
}

#[test]
fn only_plain_ids_name_a_bucket() {
    let (_t, b) = buckets();
    for good in ["ses_19a3f0c2b1d4e5", "a", "A-b_9"] {
        assert!(b.dir(good).is_some(), "{good}");
    }
    for bad in [
        "",
        ".",
        "..",
        "../x",
        "a/b",
        "a\\b",
        "a b",
        "é",
        "a\0",
        &"x".repeat(129),
    ] {
        assert_eq!(b.dir(bad), None, "{bad:?}");
        assert!(b.make(bad).is_err(), "{bad:?}");
        assert!(!b.touch(bad));
    }
}

#[cfg(unix)]
#[test]
fn a_bucket_is_owner_only_and_starts_its_clock() {
    let (_t, b) = buckets();
    let before = now_ms();
    let d = b.make_shared("ses_a").unwrap();
    assert_eq!(d, b.root().join("ses_a/shared"));
    for p in [b.root().to_path_buf(), b.root().join("ses_a"), d.clone()] {
        assert_eq!(mode(&p), 0o700, "{}", p.display());
    }
    assert_eq!(mode(&b.root().join("ses_a").join(CLOCK)), 0o600);
    let used = b.last_used("ses_a").unwrap();
    assert!(used >= before && used <= now_ms());
    assert_eq!(b.expires_at("ses_a"), Some(used + KEEP_MS));
    assert_eq!(KEEP_MS, 30 * DAY);
}

#[test]
fn the_clock_moves_on_never_back_and_only_with_a_bucket() {
    let (_t, b) = buckets();
    // No bucket: nothing is made, nothing to expire.
    assert!(!b.touch("ses_a"));
    assert!(!b.root().exists());
    assert_eq!(b.expires_at("ses_a"), None);
    b.make("ses_a").unwrap();
    let t0 = b.last_used("ses_a").unwrap();
    assert!(b.touch_at("ses_a", t0 + 5 * DAY));
    assert_eq!(b.last_used("ses_a"), Some(t0 + 5 * DAY));
    assert_eq!(b.expires_at("ses_a"), Some(t0 + 35 * DAY));
    assert!(!b.touch_at("ses_a", t0 + DAY), "never back");
    assert_eq!(b.last_used("ses_a"), Some(t0 + 5 * DAY));
    // Making it again keeps the clock.
    b.make_shared("ses_a").unwrap();
    assert_eq!(b.last_used("ses_a"), Some(t0 + 5 * DAY));
}

/// Review (PR #194): a folder without a valid clock isn't a bucket. Its
/// age never counts: the sweep and a session's deletion leave it alone,
/// a touch doesn't make it one, and a broken clock isn't rewritten.
#[test]
fn a_folder_without_a_valid_clock_is_never_deleted() {
    let (_t, b) = buckets();
    std::fs::create_dir_all(b.root()).unwrap();
    // A folder Telchar didn't make, named like a session, and one not.
    let foreign = b.root().join("ses_foreign");
    std::fs::create_dir_all(foreign.join("work")).unwrap();
    std::fs::write(foreign.join("work/notes.md"), "mine").unwrap();
    let other = b.root().join("photos");
    std::fs::create_dir_all(&other).unwrap();
    // A bucket whose clock broke, and one whose clock went missing.
    let broken = b.make("ses_broken").unwrap();
    std::fs::write(broken.join(CLOCK), "not json").unwrap();
    let missing = b.make("ses_missing").unwrap();
    std::fs::remove_file(missing.join(CLOCK)).unwrap();
    for id in ["ses_foreign", "ses_broken", "ses_missing", "photos"] {
        assert_eq!(b.last_used(id), None, "{id}");
        assert_eq!(b.expires_at(id), None, "{id}");
        assert!(!b.is_bucket(id), "{id}");
        assert!(!b.touch_at(id, now_ms() + DAY), "{id}: not made a bucket");
    }
    assert_eq!(
        std::fs::read_to_string(broken.join(CLOCK)).unwrap(),
        "not json"
    );
    assert!(b.sweep_at(now_ms() + 100 * 365 * DAY).is_empty());
    for id in ["ses_foreign", "ses_broken", "ses_missing", "photos"] {
        assert!(!b.delete(id).unwrap(), "{id}");
    }
    assert_eq!(
        std::fs::read_to_string(foreign.join("work/notes.md")).unwrap(),
        "mine"
    );
    assert!(other.exists() && broken.exists() && missing.exists());
}

/// Review (PR #194): the buckets' folder sits beside whatever database
/// `$TELCHAR_DB` names. A folder already beside a database placed
/// elsewhere is never swept, nor deleted with a session of its name.
#[test]
fn folders_beside_a_database_placed_elsewhere_survive() {
    let t = tempfile::tempdir().unwrap();
    let db = t.path().join("elsewhere/my.db");
    std::fs::create_dir_all(db.parent().unwrap()).unwrap();
    let theirs = t.path().join("elsewhere/sessions/ses_x");
    std::fs::create_dir_all(&theirs).unwrap();
    std::fs::write(theirs.join("data.csv"), "a,b").unwrap();
    let b = Buckets::beside(&db);
    assert_eq!(b.root(), t.path().join("elsewhere/sessions"));
    assert!(b.sweep_at(i64::MAX / 2).is_empty());
    let store = crate::store::Store::open(&db).unwrap();
    let now = crate::store::now();
    store
        .create(&crate::store::Info {
            id: "ses_x".into(),
            directory: "/w".into(),
            title: None,
            agent: "build".into(),
            model: "m/x".into(),
            parent_id: None,
            created: now,
            updated: now,
            usage: Default::default(),
        })
        .unwrap();
    assert!(store.delete("ses_x").unwrap());
    assert_eq!(
        std::fs::read_to_string(theirs.join("data.csv")).unwrap(),
        "a,b"
    );
}

#[test]
fn expiry_deletes_only_buckets_whose_clock_ran_out() {
    let (_t, b) = buckets();
    let now = now_ms();
    for (id, used) in [
        ("ses_old", now - 31 * DAY),
        ("ses_edge", now - 30 * DAY),
        ("ses_new", now - 29 * DAY),
    ] {
        b.make_shared(id).unwrap();
        std::fs::write(b.shared_dir(id).unwrap().join("a.pdf"), "%PDF-").unwrap();
        // The clock written as it was then.
        write_private(
            &b.dir(id).unwrap().join(CLOCK),
            format!("{{\"last_used\": {used}}}").as_bytes(),
        )
        .unwrap();
    }
    // Something that isn't a bucket is left alone.
    std::fs::write(b.root().join("notes.txt"), "x").unwrap();
    std::fs::create_dir_all(b.root().join("bad name")).unwrap();
    assert_eq!(b.sweep_at(now), ["ses_edge", "ses_old"]);
    assert!(!b.root().join("ses_old").exists());
    assert!(!b.root().join("ses_edge").exists());
    assert!(b.shared_dir("ses_new").unwrap().join("a.pdf").exists());
    assert!(b.root().join("notes.txt").exists());
    assert!(b.root().join("bad name").exists());
    assert!(b.sweep_at(now).is_empty());
    // Using it keeps it: 29 days later, touched, it outlives the next check.
    assert!(b.touch_at("ses_new", now));
    assert!(b.sweep_at(now + 29 * DAY).is_empty());
    assert_eq!(b.sweep_at(now + 30 * DAY), ["ses_new"]);
}

#[cfg(unix)]
#[test]
fn a_link_in_the_buckets_folder_is_never_followed() {
    let (t, b) = buckets();
    let elsewhere = t.path().join("elsewhere");
    std::fs::create_dir_all(elsewhere.join("shared")).unwrap();
    std::fs::write(elsewhere.join("shared/keep.pdf"), "%PDF-").unwrap();
    std::fs::write(elsewhere.join(CLOCK), "{\"last_used\": 0}").unwrap();
    std::fs::create_dir_all(b.root()).unwrap();
    std::os::unix::fs::symlink(&elsewhere, b.root().join("ses_link")).unwrap();
    assert!(!b.exists("ses_link"));
    assert_eq!(b.last_used("ses_link"), None);
    assert!(b.shared("ses_link").is_empty());
    assert!(!b.touch("ses_link"));
    assert!(b.sweep_at(now_ms()).is_empty());
    assert!(b.make("ses_link").is_err(), "a link isn't a bucket");
    // Deleting the session leaves the link and what it points to alone:
    // a link is never a bucket.
    assert!(!b.delete("ses_link").unwrap());
    assert!(elsewhere.join("shared/keep.pdf").exists());
    assert!(std::fs::symlink_metadata(b.root().join("ses_link")).is_ok());
}

#[test]
fn deleting_a_bucket_deletes_everything_in_it() {
    let (_t, b) = buckets();
    let d = b.make_shared("ses_a").unwrap();
    std::fs::write(d.join("a.pdf"), "%PDF-").unwrap();
    b.make("ses_b").unwrap();
    assert!(b.delete("ses_a").unwrap());
    assert!(!b.root().join("ses_a").exists());
    assert!(b.exists("ses_b"));
    assert!(!b.delete("ses_a").unwrap());
    assert!(!b.delete("../x").unwrap());
}

#[cfg(unix)]
#[test]
fn the_shared_list_holds_regular_files_only() {
    let (t, b) = buckets();
    let d = b.make_shared("ses_a").unwrap();
    std::fs::write(d.join("b.csv"), "a,b\n").unwrap();
    std::fs::write(d.join("a.pdf"), "%PDF-1.7").unwrap();
    std::fs::create_dir(d.join("folder")).unwrap();
    let outside = t.path().join("secret.txt");
    std::fs::write(&outside, "x").unwrap();
    std::os::unix::fs::symlink(&outside, d.join("link.txt")).unwrap();
    let got = b.shared("ses_a");
    let names: Vec<&str> = got.iter().map(|f| f.name.as_str()).collect();
    assert_eq!(names, ["a.pdf", "b.csv"]);
    assert_eq!(got[0].bytes, 8);
    assert_eq!(got[0].path, d.join("a.pdf"));
    assert!(got[0].modified > 0);
    assert!(b.shared("ses_none").is_empty());
}

#[cfg(unix)]
#[test]
fn saving_copies_never_overwrites_unasked_and_moves_the_clock() {
    let (t, b) = buckets();
    let d = b.make_shared("ses_a").unwrap();
    std::fs::write(d.join("report.pdf"), "%PDF-new").unwrap();
    write_private(&b.dir("ses_a").unwrap().join(CLOCK), b"{\"last_used\": 1}").unwrap();
    let project = t.path().join("project");
    let dest = project.join("artifacts/report.pdf");
    assert_eq!(
        b.save("ses_a", "report.pdf", &dest, false),
        Ok(dest.clone())
    );
    assert_eq!(std::fs::read_to_string(&dest).unwrap(), "%PDF-new");
    assert!(b.last_used("ses_a").unwrap() > 1, "saving is a use");
    // There already: refused, untouched, unless asked.
    std::fs::write(&dest, "mine").unwrap();
    assert_eq!(
        b.save("ses_a", "report.pdf", &dest, false),
        Err(SaveError::Exists(dest.clone()))
    );
    assert_eq!(std::fs::read_to_string(&dest).unwrap(), "mine");
    assert_eq!(b.save("ses_a", "report.pdf", &dest, true), Ok(dest.clone()));
    assert_eq!(std::fs::read_to_string(&dest).unwrap(), "%PDF-new");
    // Nothing left over from the replace.
    let left: Vec<_> = std::fs::read_dir(dest.parent().unwrap())
        .unwrap()
        .flatten()
        .collect();
    assert_eq!(left.len(), 1);
    // Names that leave the folder, links, folders and missing files.
    std::os::unix::fs::symlink("/etc/hosts", d.join("hosts")).unwrap();
    std::fs::create_dir(d.join("dir")).unwrap();
    for bad in [
        "../bucket.json",
        "..",
        ".",
        "",
        "hosts",
        "dir",
        "nope.pdf",
        "a/b",
    ] {
        assert_eq!(
            b.save("ses_a", bad, &project.join("x"), false),
            Err(SaveError::NotFound),
            "{bad:?}"
        );
    }
    assert!(!project.join("x").exists());
}

#[test]
fn a_subagent_reads_its_root_sessions_bucket() {
    let st = crate::store::Store::memory().unwrap();
    let mk = |id: &str, parent: Option<&str>| {
        st.create(&crate::store::Info {
            id: id.into(),
            directory: "/p".into(),
            title: None,
            agent: "build".into(),
            model: "m/x".into(),
            parent_id: parent.map(str::to_string),
            created: 0,
            updated: 0,
            usage: Default::default(),
        })
        .unwrap()
    };
    mk("ses_root", None);
    mk("ses_child", Some("ses_root"));
    mk("ses_grandchild", Some("ses_child"));
    assert_eq!(owner_of(Some(&st), "ses_grandchild"), "ses_root");
    assert_eq!(owner_of(Some(&st), "ses_child"), "ses_root");
    assert_eq!(owner_of(Some(&st), "ses_root"), "ses_root");
    assert_eq!(owner_of(Some(&st), "ses_unknown"), "ses_unknown");
    assert_eq!(owner_of(None, "ses_child"), "ses_child");
}

#[test]
fn the_entries_name_the_folder_and_the_own_shared_folder() {
    let (_t, b) = buckets();
    std::fs::create_dir_all(b.root()).unwrap();
    let r = b.root().display().to_string();
    assert_eq!(protected_entries(b.root()), [r.clone(), format!("{r}/*")]);
    assert_eq!(private_entries(b.root(), None), [format!("?{r}/*")]);
    assert_eq!(
        private_entries(b.root(), Some("ses_a")),
        [
            format!("?{r}/*"),
            format!("?!{r}/ses_a/shared/*"),
            // Its own artifacts too (D106).
            format!("?!{r}/ses_a/artifacts/*"),
        ]
    );
    // An id that isn't one opens nothing.
    assert_eq!(
        private_entries(b.root(), Some("../ses_a")),
        [format!("?{r}/*")]
    );
}

#[test]
fn the_buckets_sit_beside_the_session_database() {
    assert_eq!(
        Buckets::beside(Path::new("/d/telchar.db")).root(),
        Path::new("/d/sessions")
    );
    assert_eq!(
        root(),
        crate::store::default_path().parent().unwrap().join(DIR)
    );
}

/// Review (PR #194): a bucket that can't be deleted never keeps the
/// session's rows, or its parent's, behind: deleting is best effort, after
/// the rows are gone.
#[cfg(unix)]
#[test]
fn a_bucket_that_cant_be_deleted_doesnt_stop_the_sessions_deletion() {
    use std::os::unix::fs::PermissionsExt;
    let t = tempfile::tempdir().unwrap();
    let db = t.path().join("s.db");
    let store = crate::store::Store::open(&db).unwrap();
    let now = crate::store::now();
    for (id, parent) in [("ses_p", None), ("ses_c", Some("ses_p"))] {
        store
            .create(&crate::store::Info {
                id: id.into(),
                directory: "/w".into(),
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
    let b = Buckets::beside(&db);
    let stuck = b.make_shared("ses_c").unwrap();
    std::fs::write(stuck.join("f.pdf"), "%PDF-").unwrap();
    std::fs::set_permissions(&stuck, std::fs::Permissions::from_mode(0o500)).unwrap();
    let mine = b.make_shared("ses_p").unwrap();
    let r = store.delete("ses_p");
    std::fs::set_permissions(&stuck, std::fs::Permissions::from_mode(0o700)).unwrap();
    assert!(r.unwrap(), "deleted");
    assert!(store.get("ses_p").unwrap().is_none());
    assert!(store.get("ses_c").unwrap().is_none());
    assert!(!mine.exists(), "the parent's bucket went");
}

/// D106: copies for the system's viewer: each in a new owner-only folder
/// under `.viewer/<session>/`, never through a link on the way; checked
/// as intact; swept after a day or once the bucket's gone, and deleted
/// with the session's bucket. `.viewer` is never taken for a bucket.
#[test]
fn viewer_copies_live_in_private_folders_and_go() {
    let (_t, b) = buckets();
    b.make("ses_a").unwrap();
    let f1 = b.make_viewer_folder("ses_a", "a_00000001").unwrap();
    let f2 = b.make_viewer_folder("ses_a", "a_00000001").unwrap();
    assert_ne!(f1, f2, "a new folder each time");
    assert_eq!(f1.parent().unwrap(), b.viewer_dir("ses_a").unwrap());
    #[cfg(unix)]
    for d in [b.viewer_root(), b.viewer_dir("ses_a").unwrap(), f1.clone()] {
        assert_eq!(mode(&d), 0o700, "{}", d.display());
    }
    let copy = f1.join("x.html");
    std::fs::write(&copy, "x").unwrap();
    assert!(b.viewer_copy_intact("ses_a", &copy));
    assert!(!b.viewer_copy_intact("ses_b", &copy), "another session's");
    assert!(!b.viewer_copy_intact("ses_a", &f1.join("missing.html")));
    assert!(!b.viewer_copy_intact("ses_a", &b.root().join("x.html")));
    // Not ids: refused.
    assert!(b.make_viewer_folder("../x", "a_00000001").is_err());
    assert!(b.make_viewer_folder("ses_a", "../a").is_err());
    // Never a bucket, never swept as one.
    assert!(!b.ids().iter().any(|i| i.starts_with('.')));
    assert_eq!(b.sweep_at(i64::MAX - DAY).len(), 1, "only ses_a");
    assert!(!b.viewer_root().join("ses_a").exists(), "with its bucket");
    // Old copies go, new ones stay; a session without a bucket loses all.
    b.make("ses_c").unwrap();
    let old = b.make_viewer_folder("ses_c", "a_00000002").unwrap();
    let now = now_ms();
    assert_eq!(b.sweep_viewer_at(now), 0);
    assert!(old.exists());
    assert_eq!(b.sweep_viewer_at(now + VIEWER_KEEP_MS + 1000), 1);
    assert!(!old.exists());
    let orphan = b.viewer_root().join("ses_gone");
    std::fs::create_dir_all(orphan.join("a_00000003-x")).unwrap();
    b.sweep_viewer_at(now);
    assert!(!orphan.exists());
    // Deleting a session deletes its copies.
    let f = b.make_viewer_folder("ses_c", "a_00000004").unwrap();
    assert!(b.delete("ses_c").unwrap());
    assert!(!f.exists());
}

#[cfg(unix)]
#[test]
fn a_viewer_copy_with_a_link_on_the_way_is_not_intact() {
    let (t, b) = buckets();
    b.make("ses_a").unwrap();
    let f = b.make_viewer_folder("ses_a", "a_00000001").unwrap();
    let copy = f.join("x.html");
    std::fs::write(&copy, "x").unwrap();
    // The copy swapped for a link.
    let outside = t.path().join("outside.terminal");
    std::fs::write(&outside, "evil").unwrap();
    std::fs::remove_file(&copy).unwrap();
    std::os::unix::fs::symlink(&outside, &copy).unwrap();
    assert!(!b.viewer_copy_intact("ses_a", &copy));
    // Its folder swapped for a link to a folder holding the same name.
    let elsewhere = t.path().join("elsewhere");
    std::fs::create_dir_all(&elsewhere).unwrap();
    std::fs::write(elsewhere.join("x.html"), "evil").unwrap();
    std::fs::remove_dir_all(&f).unwrap();
    std::os::unix::fs::symlink(&elsewhere, &f).unwrap();
    assert!(!b.viewer_copy_intact("ses_a", &f.join("x.html")));
    // The session's folder made a link: new folders are refused.
    let sd = b.viewer_dir("ses_a").unwrap();
    std::fs::remove_dir_all(&sd).unwrap();
    std::os::unix::fs::symlink(&elsewhere, &sd).unwrap();
    assert!(b.make_viewer_folder("ses_a", "a_00000001").is_err());
}
