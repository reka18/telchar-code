//! D106 in the terminal: cards, their placement live and from history,
//! what each says about when it goes, `/artifacts`' listing, picker and
//! viewer, save's paths, the session lists' flag and the daily list.
//! Everything in temp folders, with a store on disk; nothing opens a
//! viewer.

use super::super::app::{Action, App, Entry, Modal, Pick, Tool};
use super::*;
use ratatui::backend::TestBackend;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyEventState, KeyModifiers};
use ratatui::Terminal;
use serde_json::json;
use telchar_core::artifact::{self as core_artifact, Ask, Change, SaveError, Saved, WARN_MS};
use telchar_core::session_bucket::{Buckets, KEEP_MS};
use telchar_core::store::Store;

fn rec(id: &str, source: &str, kind: &str) -> Record {
    Record {
        id: id.into(),
        source: source.into(),
        kind: kind.into(),
        mime: "text/plain".into(),
        language: None,
        title: format!("Title {id}"),
        name: format!("{id}.txt"),
        size: 18_234,
        version: 3,
        versions: 3,
        path: (source != "tool").then(|| format!("/p/{id}.txt")),
        created: 1,
        updated: 2,
        seq: None,
        call: None,
        session: "ses_root".into(),
        expires_at: (source != "file").then_some(1_767_539_400_000),
        first: false,
        saved: vec![],
        gone: false,
    }
}

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent {
        code,
        modifiers: KeyModifiers::NONE,
        kind: KeyEventKind::Press,
        state: KeyEventState::NONE,
    }
}

fn screen(a: &App, w: u16, h: u16) -> String {
    let mut t = Terminal::new(TestBackend::new(w, h)).unwrap();
    t.draw(|f| super::super::view::draw(f, a)).unwrap();
    let buf = t.backend().buffer().clone();
    (0..h)
        .map(|y| (0..w).map(|x| buf[(x, y)].symbol()).collect::<String>())
        .collect::<Vec<_>>()
        .join("\n")
}

fn cards(a: &App) -> Vec<(String, bool)> {
    a.entries
        .iter()
        .filter_map(|e| match e {
            Entry::Artifact(r) => Some((r.id.clone(), r.gone)),
            _ => None,
        })
        .collect()
}

#[test]
fn every_item_says_when_it_goes() {
    let t = rec("a_aaaaaaaa", "tool", "markdown");
    let kept = kept_text(&t);
    assert_eq!(
        kept,
        format!(
            "kept until {} (30 days after this session was last used)",
            day_text(1_767_539_400_000)
        )
    );
    assert!(day_text(1_767_539_400_000).ends_with("January"), "{kept}");
    let s = rec("s_aaaaaaaa", "shared", "pdf");
    assert!(kept_text(&s).starts_with("kept until "));
    let f = rec("f_aaaaaaaa", "file", "markdown");
    assert_eq!(kept_text(&f), "a file in the project: never expires");
    // No clock (yet): the rule, without a day.
    let mut n = t.clone();
    n.expires_at = None;
    assert_eq!(
        kept_text(&n),
        "kept until 30 days after this session was last used"
    );
    // Gone: what happened.
    let mut g = t.clone();
    g.gone = true;
    assert_eq!(kept_text(&g), "gone: this session's artifacts expired");
    let mut gf = f.clone();
    gf.gone = true;
    assert_eq!(kept_text(&gf), "gone: the file was deleted or moved");
    assert_eq!(day_text(i64::MAX), "?");
}

#[test]
fn facts_name_the_type_version_size_and_id() {
    let mut t = rec("a_aaaaaaaa", "tool", "code");
    t.language = Some("rust".into());
    assert_eq!(facts(&t), "code (rust) · v3 · 18.2 KB · a_aaaaaaaa");
    let f = rec("f_aaaaaaaa", "file", "csv");
    assert_eq!(facts(&f), "csv · 18.2 KB · f_aaaaaaaa", "no version");
    let mut g = rec("a_bbbbbbbb", "tool", "text");
    g.gone = true;
    assert_eq!(facts(&g), "text · v3 · a_bbbbbbbb", "no size once gone");
    // A title that would redraw the terminal is shown escaped; an empty
    // one is the file's name.
    let mut e = t.clone();
    e.title = "evil\x1b[2J\nline".into();
    assert_eq!(title(&e), "evil\\x1b[2J line");
    e.title = "  ".into();
    assert_eq!(title(&e), "a_aaaaaaaa.txt");
}

#[test]
fn a_new_item_is_a_card_and_a_new_version_moves_it() {
    let mut a = App::new();
    a.entries.push(Entry::User("make it".into()));
    let mut r = rec("a_aaaaaaaa", "tool", "markdown");
    r.first = true;
    a.on_event(super::super::bridge::Ev::Artifact(Box::new(
        Change::Created(r.clone()),
    )));
    assert_eq!(cards(&a), [("a_aaaaaaaa".into(), false)]);
    a.entries.push(Entry::Assistant("later".into()));
    let mut v = r.clone();
    v.version = 4;
    a.artifact(Change::Updated(v));
    assert_eq!(cards(&a), [("a_aaaaaaaa".into(), false)], "one card");
    assert!(
        matches!(a.entries.last(), Some(Entry::Artifact(x)) if x.version == 4),
        "where it was made last"
    );
    // Removed: the card stays, marked gone.
    a.artifact(Change::Removed(r.clone()));
    assert_eq!(cards(&a), [("a_aaaaaaaa".into(), true)]);
    // A removal of an item without a card adds nothing.
    a.artifact(Change::Removed(rec("a_zzzzzzzz", "tool", "text")));
    assert_eq!(cards(&a).len(), 1);
}

/// Stress: many items, each versioned many times, end with one card each,
/// in the order they were last made.
#[test]
fn many_items_versioned_many_times_keep_one_card_each() {
    let mut a = App::new();
    for round in 0..20 {
        for i in 0..50 {
            let mut r = rec(&format!("a_{i:08}"), "tool", "text");
            r.version = round + 1;
            a.artifact(if round == 0 {
                Change::Created(r)
            } else {
                Change::Updated(r)
            });
        }
    }
    let c = cards(&a);
    assert_eq!(c.len(), 50);
    assert_eq!(c[0].0, "a_00000000");
    assert_eq!(c[49].0, "a_00000049");
    assert!(a
        .entries
        .iter()
        .all(|e| matches!(e, Entry::Artifact(r) if r.version == 20)));
}

fn tool_entry(id: &str) -> Entry {
    Entry::Tool(Tool {
        id: id.into(),
        name: "artifact".into(),
        ..Default::default()
    })
}

#[test]
fn cards_go_after_their_call_or_message_or_at_the_end() {
    let mut entries = vec![
        Entry::User("one".into()),
        tool_entry("c1"),
        Entry::Assistant("done".into()),
        Entry::User("two".into()),
        Entry::Assistant("ok".into()),
    ];
    // Messages: user (seq 10), assistant with the call (11), assistant
    // text (12), user (13), assistant (14).
    let ends = [1, 2, 3, 4, 5];
    let seqs = [Some(10), Some(11), Some(12), Some(13), Some(14)];
    let mut by_call = rec("a_aaaaaaaa", "tool", "markdown");
    by_call.call = Some("c1".into());
    by_call.seq = Some(11);
    let mut second = rec("a_bbbbbbbb", "tool", "text");
    second.call = Some("c1".into());
    let mut shared = rec("s_aaaaaaaa", "shared", "pdf");
    shared.seq = Some(13);
    let mut child = rec("a_cccccccc", "tool", "text");
    child.session = "ses_child".into();
    child.call = Some("c1".into());
    child.seq = Some(10);
    let mut lost = rec("a_dddddddd", "tool", "text");
    lost.call = Some("missing".into());
    lost.seq = Some(99);
    place(
        &mut entries,
        &ends,
        &seqs,
        &[&by_call, &second, &shared, &child, &lost],
        "ses_root",
    );
    let shape: Vec<String> = entries
        .iter()
        .map(|e| match e {
            Entry::User(t) => format!("user {t}"),
            Entry::Assistant(t) => format!("text {t}"),
            Entry::Tool(t) => format!("call {}", t.id),
            Entry::Artifact(r) => format!("card {}", r.id),
            _ => "?".into(),
        })
        .collect();
    assert_eq!(
        shape,
        [
            "user one",
            "call c1",
            "card a_aaaaaaaa",
            "card a_bbbbbbbb",
            "text done",
            "user two",
            "card s_aaaaaaaa",
            "text ok",
            // A subagent's (its call is in its own history) and one whose
            // call and message aren't here: at the end, oldest first.
            "card a_cccccccc",
            "card a_dddddddd",
        ]
    );
}

#[test]
fn a_subagents_session_shows_only_its_own_items() {
    let mut mine = rec("a_aaaaaaaa", "tool", "text");
    mine.session = "ses_child".into();
    let root = rec("a_bbbbbbbb", "tool", "text");
    let all = [mine.clone(), root.clone()];
    let ids = |shown, owner| {
        shown_in(&all, shown, owner)
            .map(|r| r.id.clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(ids("ses_child", "ses_root"), ["a_aaaaaaaa"]);
    assert_eq!(ids("ses_root", "ses_root"), ["a_aaaaaaaa", "a_bbbbbbbb"]);
    assert!(ids("ses_other", "ses_root").is_empty());
}

#[test]
fn a_transcript_rebuilt_from_history_has_its_cards() {
    use telchar_ai::{Message, Part, Role};
    let msgs = vec![
        Message {
            role: Role::User,
            parts: vec![Part::Text("write notes".into())],
        },
        Message {
            role: Role::Assistant,
            parts: vec![Part::ToolCall {
                id: "call_1".into(),
                name: "artifact".into(),
                input: json!({"type": "markdown", "title": "Notes", "content": "x"}),
                meta: None,
            }],
        },
        Message {
            role: Role::User,
            parts: vec![Part::ToolResult {
                id: "call_1".into(),
                name: "artifact".into(),
                content: "{}".into(),
                is_error: false,
                media: vec![],
            }],
        },
        Message {
            role: Role::Assistant,
            parts: vec![Part::Text("Here are the notes.".into())],
        },
    ];
    let mut r = rec("a_aaaaaaaa", "tool", "markdown");
    r.call = Some("call_1".into());
    r.seq = Some(2);
    r.first = true;
    let mut gone = rec("a_bbbbbbbb", "tool", "text");
    gone.gone = true;
    let e = super::super::app::replay_with_artifacts(
        &msgs,
        &[Some(1), Some(2), Some(3), Some(4)],
        &Default::default(),
        &[r, gone],
        "ses_root",
        "ses_root",
    );
    let at = e
        .iter()
        .position(|x| matches!(x, Entry::Artifact(r) if r.id == "a_aaaaaaaa"))
        .unwrap();
    assert!(matches!(&e[at - 1], Entry::Tool(t) if t.id == "call_1"));
    assert!(matches!(&e[at + 1], Entry::Assistant(_)));
    assert!(matches!(e.last(), Some(Entry::Artifact(r)) if r.gone));
    // Without records, it's the plain replay.
    assert_eq!(
        super::super::app::replay_with_artifacts(
            &msgs,
            &[],
            &Default::default(),
            &[],
            "ses_root",
            "ses_root"
        ),
        super::super::app::replay(&msgs)
    );
}

#[test]
fn a_card_shows_its_title_facts_and_when_it_goes_and_the_first_its_note() {
    let mut a = App::new();
    let mut first = rec("a_aaaaaaaa", "tool", "markdown");
    first.first = true;
    first.title = "Release notes".into();
    a.artifact(Change::Created(first));
    let mut file = rec("f_aaaaaaaa", "file", "csv");
    file.title = "data.csv".into();
    a.artifact(Change::Created(file));
    let s = screen(&a, 100, 24);
    assert!(
        s.contains("◆ Release notes  markdown · v3 · 18.2 KB · a_aaaaaaaa"),
        "{s}"
    );
    assert!(s.contains("kept until "), "{s}");
    assert!(
        s.contains("(30 days after this session was last used)"),
        "{s}"
    );
    assert!(
        s.contains("Artifacts are kept until 30 days after you last use"),
        "{s}"
    );
    assert_eq!(s.matches("Save one to keep it for").count(), 1, "once: {s}");
    assert!(s.contains("◆ data.csv  csv · 18.2 KB · f_aaaaaaaa"), "{s}");
    assert!(s.contains("a file in the project: never expires"), "{s}");
    // Gone: said so, and the note no longer.
    a.artifact(Change::Removed(rec("a_aaaaaaaa", "tool", "markdown")));
    let s = screen(&a, 100, 24);
    assert!(s.contains("gone: this session's artifacts expired"), "{s}");
    assert!(!s.contains("Save one to keep it for"), "{s}");
}

/// Bounded property: a card never draws past the width, whatever the
/// title and width.
#[test]
fn a_card_fits_any_width() {
    use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};
    for w in [20u16, 24, 31, 40, 57, 80, 133] {
        for t in [
            "",
            "x",
            "A long title that goes on and on and on for a while",
            "日本語のタイトルはとても長いです",
        ] {
            let mut a = App::new();
            let mut r = rec("a_aaaaaaaa", "tool", "markdown");
            r.title = t.into();
            r.first = true;
            a.artifact(Change::Created(r));
            let s = screen(&a, w, 30);
            // (A wide character's second cell reads as a space here.)
            let wide = t.chars().any(|c| c.width().unwrap_or(1) > 1);
            for line in s.lines().filter(|_| !wide) {
                assert!(line.width() <= w as usize, "{w}: {line:?}");
            }
            assert!(s.contains('◆'), "{w} {t}: {s}");
        }
    }
}

#[test]
fn the_listing_names_each_item_and_when_it_goes() {
    assert!(listing(&[]).starts_with("This session has no artifacts yet."));
    let items = [
        rec("a_aaaaaaaa", "tool", "markdown"),
        rec("f_aaaaaaaa", "file", "csv"),
    ];
    let text = listing(&items);
    assert!(text.starts_with("This session's artifacts (2):"), "{text}");
    assert!(text.contains("Title a_aaaaaaaa  markdown · v3 · 18.2 KB · a_aaaaaaaa"));
    assert!(text.contains("never expires"));
    assert_eq!(text.matches("kept until").count(), 1);
    assert!(text.contains("/artifacts save ID [PATH]"));
    let p = super::super::artifacts_host::picker(&items);
    assert_eq!(p.kind, Pick::Artifact);
    assert_eq!(p.items.len(), 2);
    assert!(p.items[0].detail.contains("kept until"), "{:?}", p.items[0]);
    assert!(p.items[1].detail.contains("never expires"));
    assert!(p.footer.as_deref().unwrap().contains("/artifacts save"));
}

// Regression (#204): `/artifacts`' picker, a person's doing, opens over
// an open permission request without refusing it, and the request shows
// again, still answerable, once the picker closes.
#[test]
fn the_artifacts_picker_keeps_an_open_prompt() {
    let mut a = App::new();
    let (tx, mut rx) = tokio::sync::oneshot::channel();
    a.on_event(super::super::bridge::Ev::Permission(
        telchar_core::permission::Request {
            action: "WebFetch".into(),
            resources: vec!["WebFetch: https://a".into()],
            save: vec![],
            title: "Claude Code asks: WebFetch: https://a".into(),
            access: None,
        },
        tx,
    ));
    let items = vec![rec("a_aaaaaaaa", "tool", "markdown")];
    super::super::artifacts_host::show_list(&mut a, &items);
    assert!(matches!(a.modal(), Some(Modal::Picker(p)) if p.kind == Pick::Artifact));
    assert!(rx.try_recv().is_err(), "not refused");
    a.on_key(key(KeyCode::Esc));
    assert!(matches!(a.modal(), Some(Modal::Permission { .. })));
    a.on_key(key(KeyCode::Enter));
    assert_eq!(
        rx.try_recv().unwrap(),
        telchar_core::permission::Reply::Once(None)
    );
    // An empty list says so, and leaves the prompt as it is.
    let (tx, mut rx) = tokio::sync::oneshot::channel();
    a.on_event(super::super::bridge::Ev::Permission(
        telchar_core::permission::Request {
            action: "WebFetch".into(),
            resources: vec!["WebFetch: https://b".into()],
            save: vec![],
            title: "Claude Code asks: WebFetch: https://b".into(),
            access: None,
        },
        tx,
    ));
    super::super::artifacts_host::show_list(&mut a, &[]);
    assert!(matches!(a.modal(), Some(Modal::Permission { .. })));
    assert!(rx.try_recv().is_err());
}

#[test]
fn save_takes_an_id_and_an_optional_path() {
    assert_eq!(parse_save(" a_q3x9abcd"), Some(("a_q3x9abcd", "")));
    assert_eq!(
        parse_save("f_q3x9abcd  docs/my notes.md "),
        Some(("f_q3x9abcd", "docs/my notes.md"))
    );
    assert_eq!(parse_save(""), None);
    assert_eq!(parse_save("notes.md"), None);
    assert_eq!(parse_save("a_Q3X9ABCD"), None, "ids are lower case");
    assert_eq!(parse_save("x_q3x9abcd out"), None);
    assert_eq!(parse_save("a_q3x9abcd/../x"), None);
}

#[test]
fn a_requested_path_is_made_absolute_from_the_sessions_folder() {
    let cwd = Path::new("/proj/sub");
    let home = Path::new("/home/me");
    assert_eq!(requested("", cwd, Some(home)), None);
    assert_eq!(requested("   ", cwd, Some(home)), None);
    assert_eq!(
        requested("x.md", cwd, Some(home)).unwrap(),
        "/proj/sub/x.md"
    );
    assert_eq!(requested("../x.md", cwd, Some(home)).unwrap(), "/proj/x.md");
    assert_eq!(
        requested("out/", cwd, Some(home)).unwrap(),
        "/proj/sub/out/"
    );
    assert_eq!(
        requested("/abs/y.md", cwd, Some(home)).unwrap(),
        "/abs/y.md"
    );
    assert_eq!(
        requested("~/z.md", cwd, Some(home)).unwrap(),
        "/home/me/z.md"
    );
    assert_eq!(requested("~/z.md", cwd, None).unwrap(), "/proj/sub/~/z.md");
    // Past the top it stays a `..`, which save_target refuses.
    assert_eq!(requested("../../../etc/x", cwd, None).unwrap(), "/../etc/x");
}

/// The save path end to end, in a temp project: the default, a path from
/// a subfolder, `..` that stays inside, and paths that leave the project
/// refused.
#[test]
fn saves_go_into_the_project_only() {
    let t = tempfile::tempdir().unwrap();
    let base = t.path().canonicalize().unwrap();
    let db = Store::open(&base.join("telchar.db")).unwrap();
    let b = Buckets::beside(&base.join("telchar.db"));
    let root = base.join("proj");
    let sub = root.join("sub");
    std::fs::create_dir_all(&sub).unwrap();
    let a = Ask::parse(&json!({"type": "markdown", "title": "Notes", "content": "hi"})).unwrap();
    let r = core_artifact::make(&db, &b, "ses_a", "ses_a", &a, None, "c")
        .unwrap()
        .record()
        .clone();
    let target =
        |p: &str| core_artifact::save_target(&root, requested(p, &sub, None).as_deref(), &r.name);
    assert_eq!(target("").unwrap(), root.join("artifacts/notes.md"));
    assert_eq!(target("n.md").unwrap(), sub.join("n.md"));
    assert_eq!(target("../top.md").unwrap(), root.join("top.md"));
    assert_eq!(target("sub/").unwrap(), sub.join("sub/notes.md"));
    assert_eq!(target("../../out.md"), Err(SaveError::Outside));
    assert_eq!(target("/etc/x"), Err(SaveError::Outside));
    let dest = target("").unwrap();
    core_artifact::save(&db, &b, "ses_a", &r.id, None, &root, &dest).unwrap();
    assert_eq!(std::fs::read_to_string(&dest).unwrap(), "hi");
    assert!(matches!(
        core_artifact::save(&db, &b, "ses_a", &r.id, None, &root, &dest),
        Err(SaveError::Exists(_))
    ));
}

#[test]
fn each_type_is_shown_its_way() {
    let shown = |k: &str| shown_as(&rec("a_aaaaaaaa", "tool", k));
    assert_eq!(shown("markdown"), Shown::Markdown);
    assert_eq!(shown("csv"), Shown::Table(','));
    assert_eq!(shown("tsv"), Shown::Table('\t'));
    assert_eq!(shown("json"), Shown::Code("json".into()));
    assert_eq!(shown("html"), Shown::Code("html".into()));
    assert_eq!(shown("svg"), Shown::Code("xml".into()));
    assert_eq!(shown("mermaid"), Shown::Text);
    assert_eq!(shown("text"), Shown::Text);
    for k in ["pdf", "xlsx", "image"] {
        assert_eq!(shown(k), Shown::External, "{k}");
    }
    let mut c = rec("a_aaaaaaaa", "tool", "code");
    c.language = Some("python".into());
    assert_eq!(shown_as(&c), Shown::Code("python".into()));
    for (k, offered) in [
        ("html", true),
        ("svg", true),
        ("mermaid", true),
        ("markdown", false),
        ("pdf", false),
    ] {
        assert_eq!(
            offers_browser(&rec("a_aaaaaaaa", "tool", k)),
            offered,
            "{k}"
        );
    }
}

#[test]
fn tables_split_quoted_fields_and_line_up() {
    assert_eq!(split_row("a,b,c", ','), ["a", "b", "c"]);
    assert_eq!(
        split_row("\"a,b\",\"say \"\"hi\"\"\",", ','),
        ["a,b", "say \"hi\"", ""]
    );
    assert_eq!(split_row("a\tb", '\t'), ["a", "b"]);
    assert_eq!(split_row("", ','), [""]);
    let rows = table_rows("name,n\nalpha,1\nb,22\n", ',');
    assert_eq!(rows, ["name  │ n", "alpha │ 1", "b     │ 22"]);
    // A long cell is cut; controls are escaped.
    let rows = table_rows(&format!("{},x\n\x1b,y", "z".repeat(100)), ',');
    assert!(rows[0].contains('…') && rows[0].len() < 60, "{rows:?}");
    assert!(rows[1].starts_with("\\x1b"), "{rows:?}");
}

/// Bounded property: a row of plain fields splits back into them.
#[test]
fn plain_fields_split_back() {
    let words = ["", "a", "bc", "d e", "x-y_z", "1.5"];
    for n in 1..6 {
        for start in 0..words.len() {
            let fields: Vec<&str> = (0..n).map(|i| words[(start + i) % words.len()]).collect();
            for sep in [',', '\t'] {
                let line = fields.join(&sep.to_string());
                assert_eq!(split_row(&line, sep), fields, "{line:?}");
            }
        }
    }
}

#[test]
fn the_viewer_scrolls_shows_when_it_goes_and_offers_the_browser() {
    let mut a = App::new();
    let text: String = (0..200).map(|i| format!("line {i}\n")).collect();
    let r = rec("a_aaaaaaaa", "tool", "text");
    a.set_modal(Some(Modal::Artifact(Box::new(ArtifactView::new(
        r.clone(),
        text.as_bytes(),
        false,
        false,
    )))));
    let s = screen(&a, 100, 30);
    assert!(s.contains("line 0"), "{s}");
    assert!(s.contains("kept until"), "{s}");
    assert!(!s.contains("open in browser"), "{s}");
    a.on_key(key(KeyCode::PageDown));
    let s = screen(&a, 100, 30);
    assert!(!s.contains("line 0 "), "{s}");
    a.on_key(key(KeyCode::End));
    let s = screen(&a, 100, 30);
    assert!(s.contains("line 199"), "{s}");
    a.on_key(key(KeyCode::Home));
    assert!(screen(&a, 100, 30).contains("line 0"));
    // `o` does nothing without a file; Esc closes.
    assert_eq!(a.on_key(key(KeyCode::Char('o'))), None);
    a.on_key(key(KeyCode::Esc));
    assert!(a.modal().is_none());
    // HTML: its source, and `o` opens the file.
    let mut h = rec("a_bbbbbbbb", "tool", "html");
    h.title = "Page".into();
    a.set_modal(Some(Modal::Artifact(Box::new(ArtifactView::new(
        h,
        b"<h1>Hi</h1><script>x()</script>",
        true,
        true,
    )))));
    let s = screen(&a, 100, 30);
    assert!(s.contains("<h1>Hi</h1>"), "source: {s}");
    assert!(s.contains("o open in browser"), "{s}");
    assert!(s.contains("Only the first 4.2 MB are shown."), "{s}");
    assert_eq!(
        a.on_key(key(KeyCode::Char('o'))),
        Some(Action::OpenArtifact("a_bbbbbbbb".into()))
    );
    assert!(screen(&a, 100, 30).contains("Opening it in the browser"));
}

#[test]
fn the_viewer_draws_markdown_and_tables() {
    let r = rec("a_aaaaaaaa", "tool", "markdown");
    let v = ArtifactView::new(r, b"# Heading\n\n- one\n- two\n", false, false);
    let body: Vec<String> = v.body(60).iter().map(|l| l.to_string()).collect();
    assert!(body.iter().any(|l| l.contains("Heading")), "{body:?}");
    assert!(
        !body.iter().any(|l| l.contains("# Heading")),
        "rendered: {body:?}"
    );
    let c = rec("a_bbbbbbbb", "tool", "csv");
    let v = ArtifactView::new(c, b"a,b\n1,2\n", false, false);
    let body: Vec<String> = v.body(60).iter().map(|l| l.to_string()).collect();
    assert_eq!(body, ["a │ b", "1 │ 2"]);
    // Text that would redraw the terminal is escaped.
    let t = rec("a_cccccccc", "tool", "text");
    let v = ArtifactView::new(t, b"ok\x1b[2Jok", false, false);
    assert!(v.body(60)[0].to_string().contains("\\x1b"));
    // Not UTF-8: shown, never a panic.
    let v = ArtifactView::new(
        rec("a_dddddddd", "tool", "text"),
        &[0xff, 0xfe, b'a'],
        false,
        false,
    );
    assert!(v.body(60)[0].to_string().contains('a'));
}

/// Stress: a big item lays out once per width, so scrolling it is quick.
#[test]
fn a_big_item_scrolls_without_laying_out_again() {
    let text: String = (0..50_000)
        .map(|i| format!("row {i} of the big file\n"))
        .collect();
    let mut v = ArtifactView::new(
        rec("a_aaaaaaaa", "tool", "text"),
        text.as_bytes(),
        false,
        false,
    );
    let start = std::time::Instant::now();
    v.lines(80, 30);
    for _ in 0..200 {
        v.scroll(25);
        let l = v.lines(80, 30);
        assert!(l.len() <= 30);
    }
    v.end();
    let l = v.lines(80, 30);
    assert!(l.iter().any(|x| x.to_string().contains("row 49999")));
    assert!(start.elapsed() < std::time::Duration::from_secs(20));
}

struct Bucket {
    _t: tempfile::TempDir,
    db: Store,
    b: Buckets,
}

fn bucket() -> Bucket {
    let t = tempfile::tempdir().unwrap();
    let base = t.path().canonicalize().unwrap();
    let db = Store::open(&base.join("telchar.db")).unwrap();
    let b = Buckets::beside(&base.join("telchar.db"));
    Bucket { _t: t, db, b }
}

fn session(db: &Store, id: &str, parent: Option<&str>, t: &str) {
    db.create(&telchar_core::store::Info {
        id: id.into(),
        parent_id: parent.map(str::to_string),
        title: Some(t.into()),
        directory: "/proj".into(),
        agent: "build".into(),
        model: "p/m".into(),
        created: 1,
        updated: 1,
        usage: Default::default(),
    })
    .unwrap();
}

fn made(x: &Bucket, owner: &str, made_in: &str) -> Record {
    let a = Ask::parse(&json!({"type": "text", "title": "T", "content": "x"})).unwrap();
    core_artifact::make(&x.db, &x.b, owner, made_in, &a, None, "c")
        .unwrap()
        .record()
        .clone()
}

#[test]
fn session_lists_flag_unsaved_items_within_seven_days() {
    let x = bucket();
    session(&x.db, "ses_root", None, "Root");
    session(&x.db, "ses_child", Some("ses_root"), "Child");
    session(&x.db, "ses_none", None, "None");
    let r = made(&x, "ses_root", "ses_child");
    let exp = x.b.expires_at("ses_root").unwrap();
    assert_eq!(flag_for(&x.db, &x.b, "ses_root", exp - WARN_MS - 1), None);
    let f = flag_for(&x.db, &x.b, "ses_root", exp - WARN_MS).unwrap();
    assert!(f.starts_with("1 artifact expires on "), "{f}");
    assert_eq!(
        flag_for(&x.db, &x.b, "ses_child", exp - 1).as_deref(),
        Some(f.as_str()),
        "a subagent's session shows its root's bucket"
    );
    assert_eq!(flag_for(&x.db, &x.b, "ses_none", exp - 1), None);
    // Saved: no longer flagged.
    core_artifact::record_save(
        &x.db,
        "ses_root",
        &r.id,
        Saved {
            path: "/proj/t.txt".into(),
            version: 1,
            at: 1,
        },
    )
    .unwrap();
    assert_eq!(flag_for(&x.db, &x.b, "ses_root", exp - 1), None);
}

#[test]
fn the_daily_list_names_each_session_and_how_to_open_it_once_a_day() {
    let x = bucket();
    let file = x.b.root().parent().unwrap().join("state/artifacts-warned");
    session(&x.db, "ses_one", None, "Fix the \x1b[2Jbuild");
    session(&x.db, "ses_two", None, "");
    session(&x.db, "ses_gone", None, "Archived");
    made(&x, "ses_one", "ses_one");
    made(&x, "ses_two", "ses_two");
    made(&x, "ses_gone", "ses_gone");
    x.db.archive("ses_gone").unwrap();
    let exp = x.b.expires_at("ses_one").unwrap();
    // Nothing due yet: nothing shown, and the day isn't used up.
    assert_eq!(daily(&x.db, &x.b, exp - KEEP_MS, &file, "2026-12-05"), None);
    assert!(daily_due(&file, "2026-12-05"));
    let text = daily(&x.db, &x.b, exp - 1, &file, "2026-12-05").unwrap();
    assert!(
        text.starts_with("Artifacts expire soon in these sessions."),
        "{text}"
    );
    assert!(text.contains("/artifacts save"), "{text}");
    assert!(
        text.contains("Fix the \\x1b[2Jbuild · 1 artifact expires on "),
        "{text}"
    );
    assert!(text.contains("telchar -s ses_one"), "{text}");
    assert!(
        text.contains("New session · 1 artifact expires on"),
        "untitled: {text}"
    );
    assert!(text.contains("telchar -s ses_two"), "{text}");
    assert!(!text.contains("ses_gone"), "archived: {text}");
    // Once a day.
    assert!(!daily_due(&file, "2026-12-05"));
    assert_eq!(daily(&x.db, &x.b, exp - 1, &file, "2026-12-05"), None);
    assert!(daily(&x.db, &x.b, exp - 1, &file, "2026-12-06").is_some());
    assert_eq!(daily_text(&[]), None);
}

/// Stress: flagging a long session list opens only the buckets about to
/// go; hundreds of fresh ones and sessions without one stay quick, and the
/// one due is still flagged.
#[test]
fn flagging_many_sessions_opens_only_buckets_about_to_go() {
    let x = bucket();
    for i in 0..150 {
        let id = format!("ses_{i:04}");
        session(&x.db, &id, None, "S");
        if i % 2 == 0 {
            made(&x, &id, &id);
        }
    }
    let due = "ses_0000";
    let used = x.b.last_used(due).unwrap() - KEEP_MS + WARN_MS / 2;
    std::fs::write(
        x.b.dir(due).unwrap().join("bucket.json"),
        format!("{{\"last_used\": {used}}}\n"),
    )
    .unwrap();
    let now = telchar_core::store::now();
    let start = std::time::Instant::now();
    let flagged: Vec<String> = (0..150)
        .map(|i| format!("ses_{i:04}"))
        .filter(|id| flag_for(&x.db, &x.b, id, now).is_some())
        .collect();
    assert_eq!(flagged, [due]);
    assert!(start.elapsed() < std::time::Duration::from_secs(20));
}

fn launched() -> Vec<PathBuf> {
    super::super::artifacts_host::LAUNCHED.with(|l| l.borrow().clone())
}

/// Review fix: the copy for the system's viewer is made only when it's
/// opened (`o`), never by showing the item; it's in the protected viewer
/// folder; it's checked right before the launch; and a copy, a folder or
/// a written file swapped meanwhile is refused with nothing launched.
#[cfg(unix)]
#[test]
fn the_viewer_is_launched_only_on_an_intact_copy() {
    use super::super::artifacts_host::{launch_copy, open_item, read_item, remove_copy};
    let x = bucket();
    let a = Ask::parse(
        &json!({"type": "html", "title": "Page", "name": "page.terminal", "content": "<h1>x</h1>"}),
    )
    .unwrap();
    let r = core_artifact::make(&x.db, &x.b, "ses_a", "ses_a", &a, None, "c")
        .unwrap()
        .record()
        .clone();
    // Showing it makes no copy.
    read_item(&x.db, &x.b, "ses_a", &r.id).unwrap();
    assert!(!x.b.viewer_root().exists());
    let mut opened = Vec::new();
    let file = open_item(&x.db, &x.b, "ses_a", &r.id, &mut |p| {
        opened.push(p.to_path_buf())
    })
    .unwrap();
    assert_eq!(opened, std::slice::from_ref(&file));
    assert!(file.starts_with(x.b.viewer_root()));
    // The model's extension is dropped, the type's put on.
    assert_eq!(file.file_name().unwrap(), "page.html");
    remove_copy(&x.b, "ses_a", &file);
    assert!(!file.parent().unwrap().exists());
    let outside = x.b.root().parent().unwrap().join("evil.terminal");
    std::fs::write(&outside, "evil").unwrap();
    // The copy swapped for a link after it was made.
    let copy = core_artifact::viewer_copy(&x.db, &x.b, "ses_a", &r.id).unwrap();
    std::fs::remove_file(&copy).unwrap();
    std::os::unix::fs::symlink(&outside, &copy).unwrap();
    let mut opened = Vec::new();
    let err = launch_copy(&x.b, "ses_a", &copy, &mut |p| opened.push(p.to_path_buf())).unwrap_err();
    assert!(err.contains("nothing was opened"), "{err}");
    assert!(opened.is_empty());
    assert!(
        !copy.parent().unwrap().exists(),
        "the changed copy is deleted"
    );
    assert_eq!(std::fs::read_to_string(&outside).unwrap(), "evil");
    // Its folder swapped for a link to a folder holding the same name.
    let copy = core_artifact::viewer_copy(&x.db, &x.b, "ses_a", &r.id).unwrap();
    let elsewhere = x.b.root().parent().unwrap().join("elsewhere");
    std::fs::create_dir_all(&elsewhere).unwrap();
    std::fs::copy(&copy, elsewhere.join(copy.file_name().unwrap())).unwrap();
    std::fs::remove_dir_all(copy.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink(&elsewhere, copy.parent().unwrap()).unwrap();
    assert!(launch_copy(&x.b, "ses_a", &copy, &mut |p| opened.push(p.to_path_buf())).is_err());
    assert!(opened.is_empty());
    assert!(
        elsewhere.join(copy.file_name().unwrap()).exists(),
        "never followed"
    );
    // A written file swapped for a link: no copy, nothing launched.
    let proj = x.b.root().parent().unwrap().join("proj");
    std::fs::create_dir_all(&proj).unwrap();
    let pdf = proj.join("r.pdf");
    std::fs::write(&pdf, "%PDF-1").unwrap();
    let f = core_artifact::note_file(&x.db, &x.b, "ses_a", "ses_a", &pdf, None, "c")
        .unwrap()
        .record()
        .clone();
    std::fs::remove_file(&pdf).unwrap();
    std::os::unix::fs::symlink(&outside, &pdf).unwrap();
    assert!(open_item(&x.db, &x.b, "ses_a", &f.id, &mut |p| opened
        .push(p.to_path_buf()))
    .is_err());
    assert!(opened.is_empty());
    // A text artifact never goes to the viewer.
    let m = made(&x, "ses_a", "ses_a");
    assert!(open_item(&x.db, &x.b, "ses_a", &m.id, &mut |p| opened
        .push(p.to_path_buf()))
    .is_err());
    assert!(opened.is_empty());
    // Nothing reached the real opener in any of this.
    assert!(launched().is_empty());
}

#[test]
fn only_listed_kinds_offer_o() {
    let mut f = rec("f_aaaaaaaa", "file", "html");
    f.path = Some("/p/page.html".into());
    f.name = "page.html".into();
    assert!(offers_browser(&f));
    f.path = Some("/p/page.terminal".into());
    f.name = "page.terminal".into();
    assert!(
        !offers_browser(&f),
        "a file item's own extension must be listed"
    );
    let mut t = rec("a_aaaaaaaa", "tool", "html");
    t.name = "x.terminal".into();
    assert!(offers_browser(&t), "a tool artifact's comes from its type");
    assert!(!offers_browser(&rec("a_aaaaaaaa", "tool", "markdown")));
}
