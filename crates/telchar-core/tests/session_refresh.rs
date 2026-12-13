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
/// The history it had went through the store and back (an image through
/// the blob store, a tool call's input and its result) and still reads as
/// the same, so nothing is reset by a false difference.
#[tokio::test(flavor = "multi_thread")]
async fn a_history_only_added_to_elsewhere_keeps_the_size_measured() {
    let mut t = Two::new().await;
    std::fs::write(t.dir.path().join("notes.txt"), "the notes\n").unwrap();
    push(
        &t.script,
        [
            call_reply("call_1", "read", json!({"path": "notes.txt"}), 500),
            reply("one done", 99_000),
        ],
    );
    let image = telchar_ai::Media::base64("image/png", PNG).named("shot.png");
    t.a.prompt_with("one", vec![image], &mut Quiet)
        .await
        .unwrap();
    assert!(
        serde_json::to_string(&t.a.messages)
            .unwrap()
            .contains("the notes"),
        "the tool ran: {:?}",
        t.a.messages
    );
    let mut b = t.other();
    push(
        &t.script,
        [
            call_reply("call_2", "read", json!({"path": "notes.txt"}), 0),
            reply("two done", 0),
        ],
    );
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

/// A one-pixel PNG.
const PNG: &str =
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";

/// A subagent's session keeps the restrictions it inherited from its
/// parent when they are missing from the store (no `permissions` stored is
/// nothing to take, never a clear); a clear stored elsewhere still clears.
#[tokio::test(flavor = "multi_thread")]
async fn a_childs_inherited_rules_missing_from_the_store_stay() {
    use telchar_core::permission::{Fixed, Reply};
    use telchar_core::session::{Options, Session};
    let mut t = Two::new().await;
    push(&t.script, [reply("one done", 100)]);
    t.a.prompt("one", &mut Quiet).await.unwrap();
    let rules = vec![Rule::new("read", "*", Effect::Deny)];
    t.a.set_permissions(rules.clone()).unwrap();
    let opts = Options {
        agent: None,
        model: None,
        resume: None,
        title: Some("child".into()),
        parent: Some(t.a.id.clone()),
        id: None,
        questioner: None,
        mcp: None,
    };
    let mut child = Session::new(
        &t.l,
        t.dir.path().to_path_buf(),
        opts,
        std::sync::Arc::new(Fixed(Reply::Reject(None))),
        Some(t.db()),
    )
    .unwrap();
    assert_eq!(child.permissions(), rules);
    assert_eq!(t.db().permissions(&child.id).unwrap(), Some(rules.clone()));
    push(
        &t.script,
        [reply("child one", 100), reply("child two", 100)],
    );
    child.prompt("first", &mut Quiet).await.unwrap();
    // The inherited rules go missing from the store.
    t.db()
        .set_meta(&child.id, telchar_core::store::PERMISSIONS_META, None)
        .unwrap();
    child.prompt("second", &mut Quiet).await.unwrap();
    assert_eq!(child.permissions(), rules);
    assert!(!child.allows("read", "notes.txt"));
    // A clear stored elsewhere is taken.
    t.db().set_permissions(&child.id, &[]).unwrap();
    push(&t.script, [reply("child three", 100)]);
    child.prompt("third", &mut Quiet).await.unwrap();
    assert!(child.permissions().is_empty());
}

/// The todo lists a turn sent its sink.
#[derive(Default)]
struct Todos(Vec<Vec<telchar_core::tool::todo::Todo>>);
impl telchar_core::session::Sink for Todos {
    fn text(&mut self, _: &str) {}
    fn todos(&mut self, todos: &[telchar_core::tool::todo::Todo]) {
        self.0.push(todos.to_vec());
    }
}

fn todo_call(id: &str, content: &str) -> MainReply {
    call_reply(
        id,
        "todowrite",
        json!({"todos": [{"content": content, "status": "in_progress"}]}),
        100,
    )
}

fn contents(todos: &[telchar_core::tool::todo::Todo]) -> Vec<&str> {
    todos.iter().map(|t| t.content.as_str()).collect()
}

/// #370: todos aren't stored as such. Another process wrote a todo list:
/// this session takes it when it takes the turn back, and tells its sink
/// (the terminal's panel, the editor's plan, the phones), and a session
/// opened on it starts with it. A turn that wrote none here keeps it.
#[tokio::test(flavor = "multi_thread")]
async fn a_todo_list_written_elsewhere_is_taken_with_the_turn() {
    let mut t = Two::new().await;
    push(
        &t.script,
        [todo_call("call_a", "A's step"), reply("one done", 100)],
    );
    t.a.prompt("one", &mut Quiet).await.unwrap();
    assert_eq!(contents(&t.a.todos), ["A's step"]);
    let mut b = t.other();
    assert_eq!(contents(&b.todos), ["A's step"], "opened with the list");
    push(
        &t.script,
        [todo_call("call_b", "B's step"), reply("two done", 100)],
    );
    b.prompt("two", &mut Quiet).await.unwrap();
    drop(b);
    push(&t.script, [reply("three done", 100)]);
    let mut sink = Todos::default();
    t.a.prompt("three", &mut sink).await.unwrap();
    assert_eq!(contents(&t.a.todos), ["B's step"]);
    assert_eq!(sink.0.len(), 1, "{:?}", sink.0);
    assert_eq!(contents(&sink.0[0]), ["B's step"]);
    // Nothing new elsewhere: the list stays, and isn't sent again.
    push(&t.script, [reply("four done", 100)]);
    let mut sink = Todos::default();
    t.a.prompt("four", &mut sink).await.unwrap();
    assert_eq!(contents(&t.a.todos), ["B's step"]);
    assert!(sink.0.is_empty(), "{:?}", sink.0);
    assert_eq!(contents(&t.other().todos), ["B's step"]);
}
