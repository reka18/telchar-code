//! #341: two sessions on one store, as two Telchars on one session are.
//! When one takes the turn after the other moved the session on (or
//! changed it without a record), it goes on with what the other recorded:
//! the title, the session's own permission rules, and what compaction
//! measured for a history the other replaced. And it never writes what it
//! had over what the other recorded. (The metadata plugins keep with
//! prompts is in `oc_context_hooks.rs`, which has the plugin.)

mod compaction_harness;

use compaction_harness::*;
use serde_json::json;
use telchar_core::permission::{Effect, Rule};
use telchar_core::store::{Record, Store};

/// Two sessions on one store, on the scripted model with a 100k window:
/// `a` started the session; [`Two::other`] continues it as another
/// process would. Compaction keeps a short tail, and writes no summary in
/// the background.
struct Two {
    dir: tempfile::TempDir,
    script: Shared,
    l: telchar_core::config::Loaded,
    path: std::path::PathBuf,
    a: telchar_core::session::Session,
}

impl Two {
    async fn new() -> Two {
        let dir = tempfile::tempdir().unwrap();
        let script: Shared = Default::default();
        let base = model(script.clone()).await;
        // A short kept tail, so a small history after a summary is still
        // worth compacting when it measures as too big.
        let extra = json!({"compaction": {"keep": {"tokens": 1_000}, "background": false}});
        let l = loaded(
            dir.path(),
            &base,
            "openai-chat",
            "m",
            100_000,
            10_000,
            extra,
        );
        let path = dir.path().join("sessions.db");
        let a = open(&l, dir.path(), Some(Store::open(&path).unwrap()), None);
        Two {
            dir,
            script,
            l,
            path,
            a,
        }
    }

    /// Another process's session on the same stored session.
    fn other(&self) -> telchar_core::session::Session {
        open(
            &self.l,
            self.dir.path(),
            Some(Store::open(&self.path).unwrap()),
            Some(self.a.id.clone()),
        )
    }

    fn db(&self) -> Store {
        Store::open(&self.path).unwrap()
    }

    fn checkpoints(&self) -> usize {
        self.db()
            .entries(&self.a.id)
            .unwrap()
            .iter()
            .filter(|e| matches!(e.record, Record::Checkpoint { .. }))
            .count()
    }
}

/// Another process renames the session (a plugin's rename, from another
/// window): this session shows it once it takes the turn, and a command's
/// exchange recorded after it doesn't put the old title back.
#[tokio::test(flavor = "multi_thread")]
async fn a_rename_elsewhere_is_taken_and_never_written_over() {
    let mut t = Two::new().await;
    push(&t.script, [reply("one done", 100), reply("two done", 100)]);
    t.a.prompt("one", &mut Quiet).await.unwrap();
    assert_eq!(t.a.title.as_deref(), Some("t"));
    let b = t.other();
    t.db().set_title(&b.id, "Renamed elsewhere").unwrap();
    drop(b);
    t.a.prompt("two", &mut Quiet).await.unwrap();
    assert_eq!(t.a.title.as_deref(), Some("Renamed elsewhere"));
    // A native command's exchange (`/review`) writes the title only when
    // the store has none.
    t.db().set_title(&t.a.id, "Renamed again").unwrap();
    t.a.append_exchange("/review", "looks fine", &Default::default())
        .unwrap();
    let stored = t.db().get(&t.a.id).unwrap().unwrap().title;
    assert_eq!(stored.as_deref(), Some("Renamed again"));
    assert_eq!(t.a.title.as_deref(), Some("Renamed again"));
}

/// Another process sets the session's own permission rules: they are in
/// force here from the next turn, and stay stored as it set them.
#[tokio::test(flavor = "multi_thread")]
async fn permission_rules_set_elsewhere_are_in_force_from_the_next_turn() {
    let mut t = Two::new().await;
    push(&t.script, [reply("one done", 100), reply("two done", 100)]);
    t.a.prompt("one", &mut Quiet).await.unwrap();
    assert!(t.a.allows("read", "notes.txt"));
    let rules = vec![Rule::new("read", "*", Effect::Deny)];
    let mut b = t.other();
    b.set_permissions(rules.clone()).unwrap();
    drop(b);
    t.a.prompt("two", &mut Quiet).await.unwrap();
    assert_eq!(t.a.permissions(), rules);
    assert!(!t.a.allows("read", "notes.txt"));
    assert_eq!(t.db().permissions(&t.a.id).unwrap(), Some(rules.clone()));
    // Cleared elsewhere: cleared here too.
    let mut b = t.other();
    b.set_permissions(vec![]).unwrap();
    drop(b);
    push(&t.script, [reply("three done", 100)]);
    t.a.prompt("three", &mut Quiet).await.unwrap();
    assert!(t.a.permissions().is_empty());
    assert!(t.a.allows("read", "notes.txt"));
}

/// Another process compacted the session and went on: the size this
/// session measured for the history it had is not the new history's, so
/// it doesn't compact the other's fresh summary again at once.
#[tokio::test(flavor = "multi_thread")]
async fn a_compaction_elsewhere_drops_the_size_measured_before_it() {
    let mut t = Two::new().await;
    // Near the window: this session's next turn would compact.
    push(&t.script, [reply("one done", 99_000)]);
    t.a.prompt("one", &mut Quiet).await.unwrap();
    let mut b = t.other();
    b.compact(&mut Quiet).await.unwrap();
    push(&t.script, [reply("three done", 3_000)]);
    b.prompt(&format!("three {}", token_text(2_000)), &mut Quiet)
        .await
        .unwrap();
    drop(b);
    assert_eq!(t.checkpoints(), 1);
    let summaries = requests(&t.script, Kind::Summary).len();
    push(&t.script, [reply("four done", 1_200)]);
    t.a.prompt("four", &mut Quiet).await.unwrap();
    assert_eq!(requests(&t.script, Kind::Summary).len(), summaries);
    assert_eq!(t.checkpoints(), 1, "the other's summary stays the last");
    let first = serde_json::to_string(&t.a.messages[0]).unwrap();
    assert!(first.contains("manual summary"), "the other's: {first}");
}

/// The other process only added to the history: what this session
/// measured still applies, and its next turn compacts as it would have.
#[tokio::test(flavor = "multi_thread")]
async fn a_history_only_added_to_elsewhere_keeps_the_size_measured() {
    let mut t = Two::new().await;
    push(&t.script, [reply("one done", 99_000)]);
    t.a.prompt("one", &mut Quiet).await.unwrap();
    let mut b = t.other();
    push(&t.script, [reply("two done", 0)]);
    b.prompt("two", &mut Quiet).await.unwrap();
    drop(b);
    t.script
        .lock()
        .unwrap()
        .summaries
        .push_back("## Goal\nsummed up here".into());
    push(&t.script, [reply("three done", 1_000)]);
    t.a.prompt("three", &mut Quiet).await.unwrap();
    assert_eq!(t.checkpoints(), 1);
}
