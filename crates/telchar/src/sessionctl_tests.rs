use super::*;
use telchar_ai::Usage;

fn info(id: &str, parent: Option<&str>, created: i64) -> Info {
    Info {
        id: id.into(),
        directory: "/p".into(),
        title: Some(format!("t-{id}")),
        agent: "build".into(),
        model: "p/m".into(),
        parent_id: parent.map(str::to_string),
        created,
        updated: created,
        usage: Usage::default(),
    }
}

fn shape(t: &[(usize, Info)]) -> Vec<(usize, &str)> {
    t.iter().map(|(d, i)| (*d, i.id.as_str())).collect()
}

fn loc(path: &str, from_env: bool) -> Location {
    Location {
        path: PathBuf::from(path),
        from_env,
    }
}

#[test]
fn children_follow_their_parent_oldest_first_nested() {
    // Newest first, as the store lists them.
    let list = vec![
        info("b", None, 50),
        info("b1", Some("b"), 51),
        info("a2", Some("a"), 30),
        info("a1x", Some("a1"), 25),
        info("a1", Some("a"), 20),
        info("a", None, 10),
    ];
    let t = tree(list);
    assert_eq!(
        shape(&t),
        [
            (0, "b"),
            (1, "b1"),
            (0, "a"),
            (1, "a1"),
            (2, "a1x"),
            (1, "a2"),
        ]
    );
}

#[test]
fn a_child_listed_without_its_parent_starts_its_own_tree_and_names_it() {
    let t = tree(vec![info("c", Some("gone"), 2), info("c1", Some("c"), 3)]);
    assert_eq!(shape(&t), [(0, "c"), (1, "c1")]);
    let l = line(0, &t[0].1, "2026-11-30 10:00", false);
    assert!(l.ends_with("(subagent of gone)"), "{l}");
    // Under its parent, it doesn't repeat the parent.
    let l = line(1, &t[1].1, "2026-11-30 10:00", false);
    assert!(
        l.starts_with("  └ c1  ") && !l.contains("subagent of"),
        "{l}"
    );
    let l = line(3, &t[1].1, "w", false);
    assert!(l.starts_with("      └ c1  "), "{l:?}");
}

#[test]
fn a_loop_of_parents_still_lists_each_session_once() {
    let t = tree(vec![
        info("x", Some("y"), 1),
        info("y", Some("x"), 2),
        info("s", Some("s"), 3),
        info("r", None, 4),
    ]);
    assert_eq!(shape(&t), [(0, "r"), (0, "x"), (1, "y"), (0, "s")]);
}

#[test]
fn an_empty_list_is_an_empty_tree() {
    assert!(tree(vec![]).is_empty());
}

/// Bounded property: for random parent links (missing parents, loops,
/// self-parents, duplicates of creation time), every session appears
/// exactly once, a depth-0 entry is one whose parent isn't listed or a
/// loop's entry, and every deeper entry sits under its parent.
#[test]
fn every_session_appears_once_under_its_parent_whatever_the_links() {
    let mut seed: u64 = 0x5eed_cafe;
    let mut next = |n: u64| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed % n
    };
    for _ in 0..300 {
        let n = next(40) as usize;
        let list: Vec<Info> = (0..n)
            .map(|i| {
                let parent = match next(4) {
                    0 => None,
                    1 => Some(format!("missing{}", next(3))),
                    _ => Some(format!("s{}", next(n as u64 + 1))),
                };
                info(&format!("s{i}"), parent.as_deref(), next(5) as i64)
            })
            .collect();
        let ids: Vec<String> = list.iter().map(|i| i.id.clone()).collect();
        let t = tree(list);
        let mut got: Vec<String> = t.iter().map(|(_, i)| i.id.clone()).collect();
        got.sort();
        let mut want = ids.clone();
        want.sort();
        assert_eq!(got, want);
        // Each entry at depth d > 0 follows an ancestor chain: the
        // nearest earlier entry at depth d - 1 is its parent.
        for (k, (d, i)) in t.iter().enumerate() {
            if *d == 0 {
                continue;
            }
            let parent = t[..k]
                .iter()
                .rev()
                .find(|(pd, _)| *pd == d - 1)
                .map(|(_, p)| p.id.as_str());
            assert_eq!(parent, i.parent_id.as_deref(), "{:?}", shape(&t));
        }
    }
}

/// Bounded stress: a chain thousands of subagents deep doesn't recurse.
#[test]
fn a_very_deep_chain_is_listed_without_recursion() {
    let n = 20_000;
    let mut list: Vec<Info> = (1..n)
        .map(|i| info(&format!("s{i}"), Some(&format!("s{}", i - 1)), i as i64))
        .collect();
    list.push(info("s0", None, 0));
    let t = tree(list);
    assert_eq!(t.len(), n);
    assert!(t.iter().enumerate().all(|(k, (d, _))| *d == k));
}

#[test]
fn the_missing_message_names_the_full_path_and_what_chose_it() {
    let m = missing(&loc("/run/7/telchar.db", true));
    assert_eq!(
        m,
        "there's no session database at /run/7/telchar.db (set by TELCHAR_DB)"
    );
    let m = missing(&loc("/h/.local/share/telchar/telchar.db", false));
    assert!(
        m.starts_with("there's no session database at /h/.local/share/telchar/telchar.db")
            && m.contains("set TELCHAR_DB"),
        "{m}"
    );
    // A relative TELCHAR_DB is shown as the full path it means.
    let m = missing(&loc("rel/telchar.db", true));
    let cwd = std::env::current_dir().unwrap();
    assert!(
        m.contains(&cwd.join("rel/telchar.db").display().to_string()),
        "{m}"
    );
}

#[test]
fn an_empty_list_says_where_it_looked_and_what_else_to_try() {
    let l = loc("/d/telchar.db", false);
    assert_eq!(
        none_listed(&l, false, false, None),
        "No sessions for this folder in /d/telchar.db (--all lists every folder's)."
    );
    assert_eq!(
        none_listed(&l, true, false, None),
        "No sessions in /d/telchar.db."
    );
    assert_eq!(
        none_listed(&l, true, true, Some("fix")),
        "No archived sessions matching \"fix\" in /d/telchar.db."
    );
}

/// Paths and titles are printed on one line, whatever they hold: escape
/// sequences, line breaks and bidirectional overrides come out as visible
/// escapes; unicode and very long paths come out whole.
#[test]
fn paths_and_titles_are_printed_safely() {
    let evil = "/tmp/a\x1b]0;owned\x07b\n\rfake line\u{202e}gpj.db";
    let s = shown(Path::new(evil));
    assert!(!s.chars().any(|c| c.is_control()), "{s:?}");
    assert!(!s.contains('\u{202e}'), "{s:?}");
    assert!(s.contains("\\x1b") && s.contains("\\n") && s.contains("\\r"));
    let m = missing(&loc(evil, true));
    assert!(!m.chars().any(|c| c.is_control()), "{m:?}");
    let uni = "/tmp/ünï cødé/日本語/🦀.db";
    assert_eq!(shown(Path::new(uni)), uni);
    let long = format!("/{}", "ä".repeat(5000) + "/x".repeat(2000).as_str());
    let m = missing(&loc(&long, true));
    assert!(m.contains(&long), "a long path is never cut");
    let d = describe(&loc(&long, true));
    assert!(d.starts_with(&long) && d.contains("set by TELCHAR_DB; not created yet"));
    let mut i = info("s\x1b[2J", None, 1);
    i.title = Some("title\x1b[31m\nsecond".into());
    i.directory = "/p\x07".into();
    let l = line(0, &i, "w", true);
    // Only the dimming this line adds itself.
    let stripped = l.replace("\x1b[2m", "").replace("\x1b[0m", "");
    assert!(!stripped.chars().any(|c| c.is_control()), "{l:?}");
    let n = none_listed(&loc(uni, true), true, false, Some("x\x1b[1my"));
    assert!(
        !n.chars().any(|c| c.is_control()) && n.contains(uni),
        "{n:?}"
    );
}

#[test]
fn describe_says_what_chose_the_path_and_whether_it_is_there() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("telchar.db");
    let l = loc(p.to_str().unwrap(), false);
    assert!(describe(&l).ends_with("(the data folder's; TELCHAR_DB isn't set; not created yet)"));
    std::fs::write(&p, b"").unwrap();
    let l = loc(p.to_str().unwrap(), true);
    assert_eq!(
        describe(&l),
        format!("{}  (set by TELCHAR_DB)", p.display())
    );
}

/// Opening only what's there creates nothing: not the file, not its
/// folder.
#[test]
fn open_existing_on_a_missing_database_creates_nothing() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("no/such/telchar.db");
    assert!(open_existing(&loc(p.to_str().unwrap(), true))
        .unwrap()
        .is_none());
    assert!(!d.path().join("no").exists());
}

/// D106: a session's bucket in `session list`: the JSON carries it when it
/// has items, a line flags unsaved items expiring within 7 days (yellow
/// only on a terminal), a subagent's session shows its root's bucket.
#[test]
fn the_list_shows_a_bucket_and_flags_one_about_to_expire() {
    use telchar_core::artifact::{self, Ask, Summary};
    use telchar_core::session_bucket::{Buckets, KEEP_MS};
    let t = tempfile::tempdir().unwrap();
    let path = t.path().canonicalize().unwrap().join("telchar.db");
    let db = Store::open(&path).unwrap();
    let buckets = Buckets::beside(&path);
    let root = info("ses_root", None, 1);
    let child = info("ses_child", Some("ses_root"), 2);
    let other = info("ses_other", None, 3);
    for s in [&root, &child, &other] {
        db.create(s).unwrap();
    }
    assert!(bucket(&db, &buckets, &root).is_none());
    let v = with_bucket(&root, None).unwrap();
    assert!(v.get("bucket").is_none());
    assert_eq!(v["id"], "ses_root");
    let a = Ask::parse(&serde_json::json!({"type": "text", "title": "T", "content": "x"})).unwrap();
    artifact::make(&db, &buckets, "ses_root", "ses_child", &a, None, "c").unwrap();
    let b = bucket(&db, &buckets, &root).unwrap();
    assert_eq!((b.items, b.unsaved), (1, 1));
    assert_eq!(bucket(&db, &buckets, &child), Some(b.clone()), "the root's");
    assert!(bucket(&db, &buckets, &other).is_none());
    let v = with_bucket(&root, Some(&b)).unwrap();
    assert_eq!(v["bucket"]["items"], 1);
    assert_eq!(v["bucket"]["unsaved"], 1);
    let exp = b.expires_at.unwrap();
    assert_eq!(exp, buckets.last_used("ses_root").unwrap() + KEEP_MS);
    // Fresh: no flag. Within 7 days: flagged, plain off a terminal.
    assert_eq!(flag(&b, exp - artifact::WARN_MS - 1, false), None);
    let plain = flag(&b, exp - artifact::WARN_MS, false).unwrap();
    assert!(plain.starts_with("  · 1 artifact expires on "), "{plain}");
    assert!(!plain.contains('\x1b'));
    let yellow = flag(&b, exp - 1, true).unwrap();
    assert!(yellow.contains("\x1b[33m") && yellow.ends_with("\x1b[0m"));
    // Nothing unsaved: never flagged.
    let saved = Summary { unsaved: 0, ..b };
    assert_eq!(flag(&saved, exp - 1, true), None);
}

/// D109: `session list` counts each session's background agents from the
/// rows their holders recorded: a live holder's count, a crashed holder's
/// left out (and cleared), and the line's flag only with some running.
#[test]
fn the_list_counts_recorded_background_agents() {
    use telchar_core::store::Holder;
    let t = tempfile::tempdir().unwrap();
    let db = Store::open(&t.path().join("telchar.db")).unwrap();
    assert!(agent_counts(&db).is_empty(), "no table yet");
    let me = telchar_core::claude_agents::this_holder();
    let rows = |n: usize| {
        (0..n)
            .map(|i| (format!("a{i}"), format!("Agent {i}"), i as i64))
            .collect::<Vec<_>>()
    };
    db.set_agents("ses_a", me, &rows(2)).unwrap();
    db.set_agents("ses_b", me, &rows(1)).unwrap();
    let crashed = Holder {
        pid: u32::MAX - 3,
        start: 9,
    };
    db.set_agents("ses_c", crashed, &rows(4)).unwrap();
    let n = agent_counts(&db);
    assert_eq!(n.get("ses_a"), Some(&2));
    assert_eq!(n.get("ses_b"), Some(&1));
    assert_eq!(n.get("ses_c"), None, "a crashed holder's aren't counted");
    assert!(db
        .agents(&|_| true)
        .unwrap()
        .iter()
        .all(|r| r.session_id != "ses_c"));
    assert_eq!(agents_flag(0), "");
    assert_eq!(agents_flag(1), "  · 1 background agent running");
    assert_eq!(agents_flag(2), "  · 2 background agents running");
    // A description can't break the line: only the count is shown.
    db.set_agents("ses_a", me, &[("x".into(), "evil\n\x1b[2Jline".into(), 0)])
        .unwrap();
    assert_eq!(agent_counts(&db).get("ses_a"), Some(&1));
}
