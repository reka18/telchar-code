use super::*;

fn bucket_with(files: &[(&str, &[u8])]) -> (tempfile::TempDir, Buckets) {
    let tmp = tempfile::tempdir().unwrap();
    let b = Buckets::new(tmp.path().join("sessions"));
    let shared = b.make_shared("ses_a").unwrap();
    for (name, bytes) in files {
        std::fs::write(shared.join(name), bytes).unwrap();
    }
    (tmp, b)
}

#[test]
fn sizes_and_dates_read_as_the_phone_says_them() {
    assert_eq!(size_text(0), "0 bytes");
    assert_eq!(size_text(999), "999 bytes");
    assert_eq!(size_text(1_000), "1.0 KB");
    assert_eq!(size_text(48_211_340), "48.2 MB");
    let d = date_text(1_767_312_000_000);
    assert_eq!(d.len(), 10, "{d}");
    assert!(d.starts_with("2026-01-0"), "{d}");
}

#[test]
fn the_list_shows_each_file_its_size_id_and_when_it_goes() {
    let (t, b) = bucket_with(&[("report.pdf", &[7u8; 2_500_000]), ("notes.md", b"# n\n")]);
    let db = Store::open(&t.path().join("telchar.db")).unwrap();
    let text = listing(&db, &b, "ses_a");
    let until = super::super::artifacts::day_text(b.expires_at("ses_a").unwrap());
    assert!(
        text.contains(&format!(
            "kept until {until} (30 days after this session was last used)"
        )),
        "{text}"
    );
    assert_eq!(text.matches("kept until").count(), 2, "on each row: {text}");
    assert!(text.contains("report.pdf  2.5 MB  s_"), "{text}");
    assert!(text.contains("notes.md  4 bytes  s_"), "{text}");
    assert!(
        text.find("notes.md").unwrap() < text.find("report.pdf").unwrap(),
        "by name"
    );
    assert!(text.contains("/shared save NAME [PATH]"));
    // No bucket, or an empty one: said so.
    assert!(listing(&db, &b, "ses_none").starts_with("No files were shared"));
    let (t2, empty) = bucket_with(&[]);
    let db2 = Store::open(&t2.path().join("telchar.db")).unwrap();
    assert!(listing(&db2, &empty, "ses_a").starts_with("No files were shared"));
}

/// D106: an id names a shared file too, and a save is recorded on its
/// item, which no longer counts as unsaved.
#[test]
fn a_shared_save_by_id_is_recorded_on_its_item() {
    let (t, b) = bucket_with(&[("a b.md", b"x"), ("r.pdf", b"%PDF-1")]);
    let db = Store::open(&t.path().join("telchar.db")).unwrap();
    let items = shared_items(&db, &b, "ses_a");
    assert_eq!(items.len(), 2);
    let ab = items.iter().find(|r| r.name == "a b.md").unwrap();
    assert_eq!(
        by_id(&format!("{} out/", ab.id), &items).as_deref(),
        Some("a b.md out/")
    );
    assert_eq!(by_id(&ab.id, &items).as_deref(), Some("a b.md"));
    assert_eq!(by_id("s_00000000", &items), None);
    assert_eq!(
        by_id("a b.md", &items),
        None,
        "a name is left to parse_save"
    );
    assert_eq!(by_id("", &items), None);
    let before = telchar_core::artifact::summary(&db, &b, "ses_a").unwrap();
    assert_eq!(before.unsaved, 2);
    let dest = t.path().join("copy.md");
    b.save("ses_a", "a b.md", &dest, false).unwrap();
    record_shared_save(&db, &b, "ses_a", "a b.md", &dest);
    let after = telchar_core::artifact::summary(&db, &b, "ses_a").unwrap();
    assert_eq!(after.unsaved, 1);
    let (rec, _) = telchar_core::artifact::get(&db, &b, "ses_a", &ab.id).unwrap();
    assert_eq!(rec.saved[0].path, dest.display().to_string());
    // A name that isn't shared records nothing.
    record_shared_save(&db, &b, "ses_a", "missing.md", &dest);
    assert_eq!(
        telchar_core::artifact::summary(&db, &b, "ses_a")
            .unwrap()
            .unsaved,
        1
    );
}

#[test]
fn save_takes_a_name_with_spaces_and_an_optional_path() {
    let (_t, b) = bucket_with(&[
        ("report.pdf", b"%PDF-1"),
        ("report (1).pdf", b"%PDF-2"),
        ("a b.md", b"x"),
    ]);
    let files = b.shared("ses_a");
    assert_eq!(
        parse_save(" report.pdf", &files),
        Some(("report.pdf".into(), ""))
    );
    assert_eq!(
        parse_save("report (1).pdf docs/r.pdf", &files),
        Some(("report (1).pdf".into(), "docs/r.pdf"))
    );
    assert_eq!(
        parse_save("a b.md  out dir/", &files),
        Some(("a b.md".into(), "out dir/"))
    );
    assert_eq!(parse_save("report.pdfx", &files), None);
    assert_eq!(parse_save("missing.md", &files), None);
    assert_eq!(parse_save("", &files), None);
}

#[test]
fn save_goes_to_artifacts_by_default_or_where_told() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("proj");
    let cwd = root.join("sub");
    std::fs::create_dir_all(cwd.join("docs")).unwrap();
    assert_eq!(
        save_target("r.pdf", "", &cwd, &root),
        root.join("artifacts/r.pdf")
    );
    assert_eq!(
        save_target("r.pdf", "docs", &cwd, &root),
        cwd.join("docs/r.pdf"),
        "an existing folder"
    );
    assert_eq!(
        save_target("r.pdf", "new/", &cwd, &root),
        cwd.join("new/r.pdf")
    );
    assert_eq!(
        save_target("r.pdf", "docs/x.pdf", &cwd, &root),
        cwd.join("docs/x.pdf")
    );
    assert_eq!(
        save_target("r.pdf", "/abs/x.pdf", &cwd, &root),
        PathBuf::from("/abs/x.pdf")
    );
}

/// Saving copies the file out, never over a file unless replacing was
/// chosen, and moves the bucket's clock on.
#[test]
fn saving_copies_out_and_never_overwrites_unasked() {
    let (t, b) = bucket_with(&[("r.md", b"shared")]);
    let dest = t.path().join("proj/artifacts/r.md");
    b.touch_at("ses_a", 1_000);
    assert_eq!(b.save("ses_a", "r.md", &dest, false).unwrap(), dest);
    assert_eq!(std::fs::read(&dest).unwrap(), b"shared");
    assert!(b.last_used("ses_a").unwrap() > 1_000, "saving is a use");
    std::fs::write(&dest, "mine").unwrap();
    assert!(matches!(
        b.save("ses_a", "r.md", &dest, false),
        Err(SaveError::Exists(p)) if p == dest
    ));
    assert_eq!(std::fs::read(&dest).unwrap(), b"mine");
    b.save("ses_a", "r.md", &dest, true).unwrap();
    assert_eq!(std::fs::read(&dest).unwrap(), b"shared");
}

#[test]
fn shared_is_a_builtin_that_takes_arguments() {
    assert_eq!(super::super::builtin("shared", ""), Some("shared"));
    assert_eq!(super::super::builtin("Shared", "save r.md"), Some("shared"));
    assert!(super::super::app::BUILTIN_COMMANDS
        .iter()
        .any(|(n, d)| *n == "shared" && d.contains("save")));
}
