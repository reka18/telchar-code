//! #340: a provider's native compaction window keeps copies of the stored
//! prompts, which have no sequence number of their own in the history.
//! Telchar records the stored prompt each copies (`Record::Native`'s
//! `sources`),
//! so what was recorded with it (whose words it is, D113) reaches the copy:
//! [`Session::sources`] for the TUI's reload, and the phone's stored
//! history. On a scripted OpenAI Responses server that answers
//! `compaction_trigger` requests and `/responses/compact`.

mod compaction_harness;

use compaction_harness::*;
use serde_json::json;
use telchar_core::auto_mode::{MARK_BUS, MARK_USER};
use telchar_core::store::{Record, Store};

const MODEL: &str = "gpt-5.4-mini";

/// A bus request from `reviewer`, framed as the model is given it.
fn reviewer_frame() -> String {
    telchar_core::bus::framed(&telchar_core::bus::Message {
        id: "01B".into(),
        kind: telchar_core::bus::Kind::Request,
        from: "s1".into(),
        from_name: "reviewer".into(),
        to: "s2".into(),
        to_name: "me".into(),
        reply_to: None,
        body: "please review add.sh".into(),
        sent: 0,
        hop: 0,
        project: "/p".into(),
        via: None,
        from_kind: None,
        repo: None,
        task: None,
    })
}

/// Check the `origin` sender of each user message of session `id`'s
/// history as the phone gets it (`None`: the user's own). Without remote
/// access built in, there is no phone to check.
fn phone_origins(db: &Store, id: &str, want: &[Option<&str>]) {
    #[cfg(feature = "remote")]
    {
        let (messages, _) = telchar_core::remote::light::stored(db, id, i64::MAX, false);
        let got: Vec<Option<&str>> = messages
            .iter()
            .filter(|m| m["role"] == "user")
            .map(|m| {
                m.get("origin")
                    .map(|o: &serde_json::Value| o["name"].as_str().unwrap())
            })
            .collect();
        assert_eq!(got, want);
    }
    #[cfg(not(feature = "remote"))]
    let _ = (db, id, want);
}

/// The sources the store recorded for session `id`'s latest native window.
fn recorded_sources(db: &Store, id: &str) -> Vec<Option<i64>> {
    db.entries(id)
        .unwrap()
        .iter()
        .rev()
        .find_map(|e| match &e.record {
            Record::Native { sources, .. } => Some(sources.clone()),
            _ => None,
        })
        .unwrap()
}

/// A config on the scripted Responses model, compacting natively with
/// `mechanism` (`None`: the trigger), and `extra` merged in.
fn native_config(
    dir: &std::path::Path,
    base: &str,
    mechanism: Option<&str>,
    mut extra: serde_json::Value,
) -> telchar_core::config::Loaded {
    let mut c = json!({"type": "native"});
    if let Some(m) = mechanism {
        c["mechanism"] = json!(m);
    }
    extra["providers"]["fake"]["models"][MODEL]["compaction"] = c;
    loaded(dir, base, "openai-responses", MODEL, 200_000, 32_000, extra)
}

/// Record a request another agent sent, `text`, in session `id` as
/// another process would, marked as a transport's; its sequence number.
fn relay(db: &Store, id: &str, text: &str) -> i64 {
    let seq = db
        .append(
            id,
            &Record::Message {
                message: telchar_ai::Message::user(text),
            },
        )
        .unwrap();
    db.append(
        id,
        &Record::Said {
            seq,
            mark: MARK_BUS.into(),
            text: text.into(),
        },
    )
    .unwrap();
    seq
}

/// The newest prompt's message: the newest one with a mark.
fn newest_prompt(s: &telchar_core::session::Session) -> i64 {
    *s.said_marks().keys().max().unwrap()
}

/// A session compacted by a trigger: an exact frame the user typed, the
/// same frame relayed by another agent, then `next`, all kept in the
/// window. Its store, session, and the three prompts' sequence numbers.
struct Compacted {
    _dir: tempfile::TempDir,
    base: String,
    path: std::path::PathBuf,
    l: telchar_core::config::Loaded,
    s: telchar_core::session::Session,
    db: Store,
    prompts: [i64; 3],
}

async fn compacted(mechanism: Option<&str>, extra: serde_json::Value) -> (Compacted, Shared) {
    let dir = tempfile::tempdir().unwrap();
    let script: Shared = Default::default();
    let base = model(script.clone()).await;
    compacted_on(dir, script, base, mechanism, extra).await
}

/// [`compacted`] on the scripted model at `base`.
async fn compacted_on(
    dir: tempfile::TempDir,
    script: Shared,
    base: String,
    mechanism: Option<&str>,
    extra: serde_json::Value,
) -> (Compacted, Shared) {
    let l = native_config(dir.path(), &base, mechanism, extra);
    let path = dir.path().join("sessions.db");
    let db = Store::open(&path).unwrap();
    let mut s = open(&l, dir.path(), Some(Store::open(&path).unwrap()), None);
    let framed = reviewer_frame();
    s.prompt(&framed, &mut Quiet).await.unwrap();
    let typed = newest_prompt(&s);
    let relayed = relay(&db, &s.id, &framed);
    s.prompt("next", &mut Quiet).await.unwrap();
    let next = newest_prompt(&s);
    s.compact(&mut Quiet).await.unwrap();
    (
        Compacted {
            _dir: dir,
            base,
            path,
            l,
            s,
            db,
            prompts: [typed, relayed, next],
        },
        script,
    )
}

/// [`compacted`] through the endpoint, which echoes the prompts but those
/// in `left_out` (`None`: its fixed "endpoint retained" item instead).
async fn compacted_with_echo(left_out: Option<Vec<String>>) -> (Compacted, Shared) {
    let dir = tempfile::tempdir().unwrap();
    let script: Shared = Default::default();
    script.lock().unwrap().endpoint_echo = left_out;
    let base = model(script.clone()).await;
    compacted_on(dir, script, base, Some("endpoint"), json!({})).await
}

impl Compacted {
    fn reopen(&self, id: &str) -> telchar_core::session::Session {
        open(
            &self.l,
            self._dir.path(),
            Some(Store::open(&self.path).unwrap()),
            Some(id.into()),
        )
    }
}

/// A trigger compaction keeps the newest prompts as copies, each with the
/// stored prompt it copies: the live session reads them through
/// `sources`, as one opened again does, while `seqs` (a message's id for
/// fork, undo and artifacts) stays empty for them. The phone's history
/// gives an exact frame the user typed no origin, and one another agent
/// sent its sender's, inside the window as outside it. A second
/// compaction keeping the first window's copies keeps their sources.
#[tokio::test(flavor = "multi_thread")]
async fn a_native_window_keeps_the_stored_prompts_it_copies() {
    let dir = tempfile::tempdir().unwrap();
    let script: Shared = Default::default();
    let base = model(script.clone()).await;
    let mut extra = json!({});
    extra["providers"]["fake"]["models"][MODEL]["compaction"] = json!({"type": "native"});
    let l = loaded(
        dir.path(),
        &base,
        "openai-responses",
        MODEL,
        200_000,
        32_000,
        extra,
    );
    let path = dir.path().join("sessions.db");
    let db = Store::open(&path).unwrap();
    let mut s = open(&l, dir.path(), Some(Store::open(&path).unwrap()), None);
    let framed = reviewer_frame();
    // Typed (or pasted) by the user: marked as theirs.
    s.prompt(&framed, &mut Quiet).await.unwrap();
    let typed = s.seqs().iter().flatten().copied().next().unwrap();
    assert_eq!(s.said_marks()[&typed], MARK_USER);
    // A request another agent sent, recorded by another process.
    let relayed = db
        .append(
            &s.id,
            &Record::Message {
                message: telchar_ai::Message::user(framed.clone()),
            },
        )
        .unwrap();
    db.append(
        &s.id,
        &Record::Said {
            seq: relayed,
            mark: MARK_BUS.into(),
            text: framed.clone(),
        },
    )
    .unwrap();
    s.prompt("next", &mut Quiet).await.unwrap();
    // A prompt's message is the newest one with a mark.
    let next = *s.said_marks().keys().max().unwrap();
    phone_origins(&db, &s.id, &[None, Some("reviewer"), None]);

    s.compact(&mut Quiet).await.unwrap();
    let want = vec![Some(typed), Some(relayed), Some(next), None];
    assert_eq!(s.sources(), want);
    assert!(s.seqs().iter().all(Option::is_none), "{:?}", s.seqs());
    assert_eq!(recorded_sources(&db, &s.id), want);
    let reopened = open(
        &l,
        dir.path(),
        Some(Store::open(&path).unwrap()),
        Some(s.id.clone()),
    );
    assert_eq!(reopened.sources(), want);
    assert!(reopened.seqs().iter().all(Option::is_none));
    phone_origins(&db, &s.id, &[None, Some("reviewer"), None]);

    // The next window keeps the first one's copies: they still stand for
    // the stored prompts.
    s.prompt("later", &mut Quiet).await.unwrap();
    let later = *s.said_marks().keys().max().unwrap();
    s.compact(&mut Quiet).await.unwrap();
    let want = vec![Some(typed), Some(relayed), Some(next), Some(later), None];
    assert_eq!(s.sources(), want);
    assert_eq!(recorded_sources(&db, &s.id), want);
    let reopened = open(
        &l,
        dir.path(),
        Some(Store::open(&path).unwrap()),
        Some(s.id.clone()),
    );
    assert_eq!(reopened.sources(), want);
    phone_origins(&db, &s.id, &[None, Some("reviewer"), None, None]);
}

/// An endpoint compaction returns the prompts as the provider's own items.
/// Each that is exactly a prompt compacted stands for it, so the typed
/// frame and the relayed one (byte for byte the same: the user pasted
/// that very frame) keep their own marks, in the order they were
/// prompted.
#[tokio::test(flavor = "multi_thread")]
async fn an_endpoint_window_keeps_the_stored_prompts_it_echoes() {
    let (c, script) = compacted_with_echo(Some(vec![])).await;
    let [typed, relayed, next] = c.prompts;
    let window = &c.s.messages;
    assert!(window[0].is_provider_state(), "{window:?}");
    let want = vec![Some(typed), Some(relayed), Some(next), None];
    assert_eq!(c.s.sources(), want);
    assert_eq!(recorded_sources(&c.db, &c.s.id), want);
    assert_eq!(c.reopen(&c.s.id).sources(), want);
    assert_eq!(requests(&script, Kind::Native).len(), 1);
    // The phone's history leaves the provider's items out (they are its
    // state, not prompts), so it shows none of them as a request.
    phone_origins(&c.db, &c.s.id, &[]);
}

/// An endpoint item that is no prompt compacted, or one whose text the
/// window holds a different number of times than the prompts do (which
/// copy is which is unknown), stands for none.
#[tokio::test(flavor = "multi_thread")]
async fn an_endpoint_item_without_an_exact_match_stands_for_none() {
    // The provider kept only one of the two identical frames.
    let (c, _) = compacted_with_echo(Some(vec![reviewer_frame()])).await;
    assert_eq!(c.s.sources(), [None, Some(c.prompts[2]), None]);
    // Its own text, which is no prompt.
    let (c, _) = compacted_with_echo(None).await;
    assert_eq!(c.s.sources(), [None, None]);
    assert!(recorded_sources(&c.db, &c.s.id).is_empty());
}

/// A summary after a native window replaces the copies before its kept
/// tail; those it keeps still stand for their stored prompts, live.
#[tokio::test(flavor = "multi_thread")]
async fn a_summary_after_a_native_window_keeps_its_kept_copies_sources() {
    let (c, _) = compacted(None, json!({})).await;
    let [_, _, next] = c.prompts;
    // The same model, now compacting with a summary that keeps little.
    let l = loaded(
        c._dir.path(),
        &c.base,
        "openai-responses",
        MODEL,
        200_000,
        32_000,
        json!({"compaction": {"keep": {"tokens": 40}}}),
    );
    let mut s = open(
        &l,
        c._dir.path(),
        Some(Store::open(&c.path).unwrap()),
        Some(c.s.id.clone()),
    );
    s.prompt("after", &mut Quiet).await.unwrap();
    let after = newest_prompt(&s);
    s.compact(&mut Quiet).await.unwrap();
    assert!(
        s.messages[0].parts.iter().any(
            |p| matches!(p, telchar_ai::Part::Text(t) if t.starts_with("<conversation-checkpoint>"))
        ),
        "{:?}",
        s.messages
    );
    // The summary, then the kept tail: the window's copy of `next` and its
    // checkpoint, `after` and its answer.
    assert_eq!(s.seqs()[..3], [None, None, None]);
    assert_eq!(
        s.sources(),
        [None, Some(next), None, Some(after), s.seqs()[4]]
    );
}

/// A fork copies the window with its sources, and the stored prompts
/// they name: opened, it reads them as the session it came from does.
#[tokio::test(flavor = "multi_thread")]
async fn a_fork_keeps_a_native_windows_sources() {
    let (mut c, _) = compacted(None, json!({})).await;
    // A fork copies through the newest message: one after the window.
    c.s.prompt("after", &mut Quiet).await.unwrap();
    let mut db = Store::open(&c.path).unwrap();
    db.fork_at(&c.s.id, "ses_fork", None).unwrap();
    let fork = c.reopen("ses_fork");
    assert_eq!(fork.messages, c.s.messages);
    assert_eq!(fork.sources(), c.s.sources());
    assert_eq!(fork.said_marks(), c.s.said_marks());
    assert!(fork.sources()[..3].iter().all(Option::is_some));
    phone_origins(&db, "ses_fork", &[None, Some("reviewer"), None, None]);
}

/// Undo back across a native window: the stored prompts are the history
/// again, read by their own marks. Redo: the window is back with its
/// sources.
#[tokio::test(flavor = "multi_thread")]
async fn an_undo_across_a_native_window_and_a_redo_keep_the_marks() {
    if std::process::Command::new("git")
        .arg("--version")
        .output()
        .is_err()
    {
        return;
    }
    let (c, _) = compacted(None, json!({"snapshots": true})).await;
    let [typed, relayed, _] = c.prompts;
    let window = c.s.sources();
    let id = c.s.id.clone();
    let root = c._dir.path().canonicalize().unwrap();
    let snaps = telchar_core::snapshot::Snapshots::for_project(&root).unwrap();
    // The turn that prompted `next` is undone, the window with it.
    telchar_core::session::undo(&c.db, &id, &snaps)
        .unwrap()
        .unwrap();
    let undone = c.reopen(&id);
    assert_eq!(undone.sources(), undone.seqs());
    assert!(undone.seqs().contains(&Some(typed)) && undone.seqs().contains(&Some(relayed)));
    phone_origins(&c.db, &id, &[None, Some("reviewer")]);
    telchar_core::session::redo(&c.db, &id, &snaps)
        .unwrap()
        .unwrap();
    let redone = c.reopen(&id);
    assert_eq!(redone.sources(), window);
    phone_origins(&c.db, &id, &[None, Some("reviewer"), None]);
}

/// `Record` as Telchar 1.0.0 had it, for the kinds a compacted session
/// holds: a store this version writes must read there as it always did.
#[derive(serde::Deserialize, Debug, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum RecordV1 {
    Message {
        message: telchar_ai::Message,
    },
    Native {
        window: Vec<telchar_ai::Message>,
        model: String,
        keep_from: i64,
    },
    Snapshot {
        tree: String,
    },
    TurnEnd {
        tree: String,
    },
    Revert {
        from_seq: i64,
        after: String,
    },
    Redo {
        revert_seq: i64,
    },
    Step {
        model: String,
        usage: telchar_ai::Usage,
    },
    Instructions {},
    Metadata {
        seq: i64,
        metadata: serde_json::Value,
    },
    Typed {
        seq: i64,
        text: String,
    },
    #[serde(other)]
    Unknown,
}

/// A native window with its sources reads in Telchar 1.0.0 as the same
/// window, sources left out (1.0 ignores a field it doesn't know); a
/// window without sources is written exactly as 1.0 wrote it.
#[tokio::test(flavor = "multi_thread")]
async fn a_window_with_sources_reads_in_telchar_1_0_as_before() {
    let (c, _) = compacted(None, json!({})).await;
    let entries = c.db.entries(&c.s.id).unwrap();
    let mut natives = 0;
    for e in &entries {
        let body = serde_json::to_string(&e.record).unwrap();
        let old: RecordV1 = serde_json::from_str(&body).unwrap();
        match (&e.record, old) {
            (
                Record::Native {
                    window,
                    model,
                    keep_from,
                    sources,
                },
                RecordV1::Native {
                    window: w,
                    model: m,
                    keep_from: k,
                },
            ) => {
                natives += 1;
                assert!(body.contains("\"sources\""));
                assert!(!sources.is_empty());
                assert_eq!((window, model, keep_from), (&w, &m, &k));
            }
            (Record::Message { message }, RecordV1::Message { message: m }) => {
                assert_eq!(message, &m)
            }
            (Record::Said { .. }, RecordV1::Unknown) => {}
            (_, RecordV1::Unknown) => panic!("1.0 knew {body}"),
            _ => {}
        }
    }
    assert_eq!(natives, 1);
    let without = Record::Native {
        window: vec![],
        model: "m".into(),
        keep_from: 3,
        sources: Vec::new(),
    };
    assert_eq!(
        serde_json::to_string(&without).unwrap(),
        r#"{"kind":"native","window":[],"model":"m","keep_from":3}"#
    );
}
