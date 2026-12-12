//! #340: a provider's native compaction window keeps copies of the stored
//! prompts, which have no sequence number of their own in the history.
//! Telchar records the stored prompt each copies (`Record::WindowSources`),
//! so what was recorded with it (whose words it is, D113) reaches the copy:
//! [`Session::sources`] for the TUI's reload, and the phone's stored
//! history. On a scripted OpenAI Responses server that answers
//! `compaction_trigger` requests.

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
    let entries = db.entries(id).unwrap();
    let native = entries
        .iter()
        .rev()
        .find(|e| matches!(e.record, Record::Native { .. }))
        .unwrap()
        .seq;
    entries
        .iter()
        .find_map(|e| match &e.record {
            Record::WindowSources { native: n, seqs } if *n == native => Some(seqs.clone()),
            _ => None,
        })
        .unwrap_or_default()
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
