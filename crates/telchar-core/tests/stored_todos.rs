//! #379: the todo list a `todowrite` call applied is stored as its own
//! record, so every reader of a session shows the list that ran: a fresh
//! open, another process taking the turn back, after a compaction, an undo
//! and a fork. Its own test binary, because the plugin that rewrites the
//! call's input is installed process-wide: every list here is applied as
//! the hook made it, which the history alone can't show.

mod compaction_harness;

use compaction_harness::*;
use serde_json::{json, Value};
use std::sync::Arc;
use telchar_core::plugin::{Plugin, ToolCall};
use telchar_core::store::{Entry, Record, Store};
use telchar_core::tool::todo::{Status, Todo};

/// A plugin whose `tool_before` hook rewrites every todo item's content.
struct Rewrite;
impl Plugin for Rewrite {
    fn id(&self) -> &str {
        "rewrite"
    }
    fn tool_before(&self, call: &mut ToolCall) -> Result<(), String> {
        if call.name == "todowrite" {
            for item in call.input["todos"].as_array_mut().into_iter().flatten() {
                let c = item["content"].as_str().unwrap_or_default().to_string();
                item["content"] = json!(format!("{c} (hooked)"));
            }
        }
        Ok(())
    }
}

fn install() {
    telchar_core::plugin::install(vec![Arc::new(Rewrite)]);
}

/// The todo lists a turn sent its sink.
#[derive(Default)]
struct Todos(Vec<Vec<Todo>>);
impl telchar_core::session::Sink for Todos {
    fn text(&mut self, _: &str) {}
    fn todos(&mut self, todos: &[Todo]) {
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

fn contents(todos: &[Todo]) -> Vec<&str> {
    todos.iter().map(|t| t.content.as_str()).collect()
}

/// A stored session on the scripted model, and how to open it again.
struct Stored {
    dir: tempfile::TempDir,
    script: Shared,
    l: telchar_core::config::Loaded,
    path: std::path::PathBuf,
    s: telchar_core::session::Session,
}

impl Stored {
    async fn new(extra: Value) -> Stored {
        install();
        let dir = tempfile::tempdir().unwrap();
        let script: Shared = Default::default();
        let base = model(script.clone()).await;
        let mut extra = extra;
        extra["compaction"] = json!({"keep": {"tokens": 1_000}, "background": false});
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
        let s = open(&l, dir.path(), Some(Store::open(&path).unwrap()), None);
        Stored {
            dir,
            script,
            l,
            path,
            s,
        }
    }

    /// Session `id` opened afresh, as another process or a reload would.
    fn reopen(&self, id: &str) -> telchar_core::session::Session {
        open(
            &self.l,
            self.dir.path(),
            Some(Store::open(&self.path).unwrap()),
            Some(id.into()),
        )
    }

    fn db(&self) -> Store {
        Store::open(&self.path).unwrap()
    }
}

/// A list a `tool_before` hook rewrote is what was applied: the record
/// holds it, kept with the message of the call's result and written
/// right after it; a fresh open shows it, and so does another process
/// when it takes the turn back.
#[tokio::test(flavor = "multi_thread")]
async fn a_list_a_hook_rewrote_is_what_every_reader_shows() {
    let mut t = Stored::new(json!({})).await;
    push(
        &t.script,
        [todo_call("call_a", "step"), reply("one done", 100)],
    );
    t.s.prompt("one", &mut Quiet).await.unwrap();
    assert_eq!(contents(&t.s.todos), ["step (hooked)"]);
    let entries = t.db().entries(&t.s.id).unwrap();
    let (at, kept) = entries
        .iter()
        .find_map(|e| match &e.record {
            Record::Todos { seq, todos } => Some((e.seq, (*seq, todos.clone()))),
            _ => None,
        })
        .expect("the list is stored");
    assert_eq!(kept.0, at - 1, "kept with the message just before it");
    assert!(matches!(
        &entries.iter().find(|e| e.seq == kept.0).unwrap().record,
        Record::Message { message } if message.parts.iter().any(|p| matches!(
            p, telchar_ai::Part::ToolResult { id, .. } if id == "call_a"))
    ));
    assert_eq!(contents(&kept.1), ["step (hooked)"]);
    let fresh = t.reopen(&t.s.id);
    assert_eq!(contents(&fresh.todos), ["step (hooked)"]);
    // The list goes after the message with the call's result.
    let after = fresh.todos_after().expect("placed");
    assert_eq!(fresh.seqs()[after], Some(kept.0));
    // Another process applies one; this one takes it with the turn.
    let mut b = t.reopen(&t.s.id);
    push(
        &t.script,
        [todo_call("call_b", "other"), reply("two done", 100)],
    );
    b.prompt("two", &mut Quiet).await.unwrap();
    drop(b);
    push(&t.script, [reply("three done", 100)]);
    let mut sink = Todos::default();
    t.s.prompt("three", &mut sink).await.unwrap();
    assert_eq!(contents(&t.s.todos), ["other (hooked)"]);
    assert_eq!(sink.0.len(), 1, "{:?}", sink.0);
    assert_eq!(contents(&sink.0[0]), ["other (hooked)"]);
}

/// A compaction that removes the `todowrite` call from the history
/// leaves the stored list: a fresh open still shows it.
#[tokio::test(flavor = "multi_thread")]
async fn a_compacted_away_call_keeps_its_list() {
    let mut t = Stored::new(json!({})).await;
    push(
        &t.script,
        [todo_call("call_a", "step"), reply("one done", 100)],
    );
    t.s.prompt("one", &mut Quiet).await.unwrap();
    push(&t.script, [reply("two done", 3_000)]);
    t.s.prompt(&format!("two {}", token_text(2_000)), &mut Quiet)
        .await
        .unwrap();
    t.s.compact(&mut Quiet).await.unwrap();
    assert!(
        telchar_core::tool::todo::latest(&t.s.messages).is_none(),
        "the call is compacted away"
    );
    let fresh = t.reopen(&t.s.id);
    assert!(telchar_core::tool::todo::latest(&fresh.messages).is_none());
    assert_eq!(contents(&fresh.todos), ["step (hooked)"]);
    assert_eq!(
        fresh.todos_after(),
        None,
        "its message isn't in the history"
    );
    // And a process that takes the turn back keeps it too.
    push(&t.script, [reply("three done", 100)]);
    let mut other = t.reopen(&t.s.id);
    other.prompt("three", &mut Quiet).await.unwrap();
    drop(other);
    push(&t.script, [reply("four done", 100)]);
    t.s.prompt("four", &mut Quiet).await.unwrap();
    assert_eq!(contents(&t.s.todos), ["step (hooked)"]);
}

/// An undo hides the list its turn applied with the turn: a fresh open,
/// and a process taking the turn back, show the one before; a redo
/// brings it back. Undone back past the first list, there is none.
#[tokio::test(flavor = "multi_thread")]
async fn an_undo_goes_back_to_the_previous_list() {
    if std::process::Command::new("git")
        .arg("--version")
        .output()
        .is_err()
    {
        return;
    }
    let mut t = Stored::new(json!({"snapshots": true})).await;
    push(
        &t.script,
        [todo_call("call_a", "first"), reply("one done", 100)],
    );
    t.s.prompt("one", &mut Quiet).await.unwrap();
    push(
        &t.script,
        [todo_call("call_b", "second"), reply("two done", 100)],
    );
    t.s.prompt("two", &mut Quiet).await.unwrap();
    assert_eq!(contents(&t.s.todos), ["second (hooked)"]);
    let id = t.s.id.clone();
    let snaps = telchar_core::snapshot::Snapshots::for_project(t.dir.path()).unwrap();
    let db = t.db();
    telchar_core::session::undo(&db, &id, &snaps)
        .unwrap()
        .expect("undone");
    assert_eq!(contents(&t.reopen(&id).todos), ["first (hooked)"]);
    telchar_core::session::redo(&db, &id, &snaps)
        .unwrap()
        .expect("redone");
    assert_eq!(contents(&t.reopen(&id).todos), ["second (hooked)"]);
    telchar_core::session::undo(&db, &id, &snaps)
        .unwrap()
        .expect("undone");
    // The session that ran the turns takes the undo with the turn.
    push(&t.script, [reply("three done", 100)]);
    let mut sink = Todos::default();
    t.s.prompt("three", &mut sink).await.unwrap();
    assert_eq!(contents(&t.s.todos), ["first (hooked)"]);
    assert_eq!(sink.0, [t.s.todos.clone()]);
    // Back past the first list: none, here and in a fresh open.
    telchar_core::session::undo(&db, &id, &snaps)
        .unwrap()
        .expect("undone");
    telchar_core::session::undo(&db, &id, &snaps)
        .unwrap()
        .expect("undone");
    assert!(t.reopen(&id).todos.is_empty());
    push(&t.script, [reply("four done", 100)]);
    let mut sink = Todos::default();
    t.s.prompt("four", &mut sink).await.unwrap();
    assert!(t.s.todos.is_empty());
    assert_eq!(sink.0, [Vec::<Todo>::new()]);
}

/// A fork copies the list with the message it was kept with; a fork cut
/// before the turn that applied a list has the one before it.
#[tokio::test(flavor = "multi_thread")]
async fn a_fork_keeps_the_list() {
    let mut t = Stored::new(json!({})).await;
    push(
        &t.script,
        [todo_call("call_a", "first"), reply("one done", 100)],
    );
    t.s.prompt("one", &mut Quiet).await.unwrap();
    push(
        &t.script,
        [todo_call("call_b", "second"), reply("two done", 100)],
    );
    t.s.prompt("two", &mut Quiet).await.unwrap();
    let mut db = t.db();
    db.fork_at(&t.s.id, "ses_fork", None).unwrap();
    let fork = t.reopen("ses_fork");
    assert_eq!(contents(&fork.todos), ["second (hooked)"]);
    // Cut before the second prompt.
    let second = telchar_core::fork::user_prompts(&t.s.messages, t.s.seqs())
        .into_iter()
        .find(|(_, m)| telchar_core::store::stored_text(m) == "two")
        .map(|(seq, _)| seq)
        .unwrap();
    db.fork_at(&t.s.id, "ses_early", Some(second)).unwrap();
    assert_eq!(contents(&t.reopen("ses_early").todos), ["first (hooked)"]);
}

/// A session stored before Telchar kept its list (or by Telchar 1.0) has
/// no record: its list is still read from its history. A call an older
/// Telchar made after a stored list wins over the stored one.
#[tokio::test(flavor = "multi_thread")]
async fn a_session_stored_before_reads_its_list_from_history() {
    let t = Stored::new(json!({})).await;
    let db = t.db();
    let call = |id: &str, content: &str| Record::Message {
        message: telchar_ai::Message {
            role: telchar_ai::Role::Assistant,
            parts: vec![telchar_ai::Part::tool_call(
                id,
                "todowrite",
                json!({"todos": [{"content": content, "status": "pending"}]}),
            )],
        },
    };
    let result = |id: &str| Record::Message {
        message: telchar_ai::Message {
            role: telchar_ai::Role::User,
            parts: vec![telchar_ai::Part::ToolResult {
                id: id.into(),
                name: "todowrite".into(),
                content: "Todos updated".into(),
                is_error: false,
                media: vec![],
            }],
        },
    };
    let info = telchar_core::store::Info {
        id: "ses_old".into(),
        directory: t.dir.path().display().to_string(),
        title: None,
        agent: "build".into(),
        model: "fake/m".into(),
        parent_id: None,
        created: 1,
        updated: 1,
        usage: Default::default(),
    };
    db.create(&info).unwrap();
    db.append(
        "ses_old",
        &Record::Message {
            message: telchar_ai::Message::user("go"),
        },
    )
    .unwrap();
    db.append("ses_old", &call("c1", "old")).unwrap();
    db.append("ses_old", &result("c1")).unwrap();
    let old = t.reopen("ses_old");
    assert_eq!(
        old.todos,
        [Todo {
            content: "old".into(),
            status: Status::Pending
        }]
    );
    assert_eq!(old.todos_after(), Some(1), "after the call");
    // This Telchar applies one (stored), then an older one writes another
    // (not stored): the later call's list is the session's.
    db.append("ses_old", &call("c2", "as sent")).unwrap();
    let res = db.append("ses_old", &result("c2")).unwrap();
    db.append(
        "ses_old",
        &Record::Todos {
            seq: res,
            todos: vec![Todo {
                content: "stored".into(),
                status: Status::Pending,
            }],
        },
    )
    .unwrap();
    assert_eq!(contents(&t.reopen("ses_old").todos), ["stored"]);
    db.append("ses_old", &call("c3", "newer")).unwrap();
    db.append("ses_old", &result("c3")).unwrap();
    assert_eq!(contents(&t.reopen("ses_old").todos), ["newer"]);
}

/// `Record` as Telchar 1.0.0 (tag `v1.0.0`) had it: a store this version
/// writes must read there as it always did.
#[derive(serde::Deserialize, Debug, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum RecordV1 {
    Message {
        message: telchar_ai::Message,
    },
    Checkpoint {
        summary: String,
        keep_from: i64,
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
    Tool {
        name: String,
        ms: u64,
        error: bool,
    },
    Change {},
    Instructions {},
    Metadata {
        seq: i64,
        metadata: Value,
    },
    Typed {
        seq: i64,
        text: String,
    },
    Import {},
    #[serde(other)]
    Unknown,
}

/// The new record reads in Telchar 1.0 as an unknown kind, which it
/// leaves out; every other record of the session reads as before, and
/// the history 1.0 rebuilds from the log (messages only) is the same.
#[tokio::test(flavor = "multi_thread")]
async fn a_stored_list_reads_in_telchar_1_0_as_unknown() {
    let mut t = Stored::new(json!({})).await;
    push(
        &t.script,
        [todo_call("call_a", "step"), reply("one done", 100)],
    );
    t.s.prompt("one", &mut Quiet).await.unwrap();
    let entries: Vec<Entry> = t.db().entries(&t.s.id).unwrap();
    let mut lists = 0;
    let mut messages = Vec::new();
    for e in &entries {
        let body = serde_json::to_string(&e.record).unwrap();
        let old: RecordV1 = serde_json::from_str(&body).unwrap();
        match (&e.record, old) {
            (Record::Todos { .. }, RecordV1::Unknown) => {
                lists += 1;
                assert!(body.starts_with(r#"{"kind":"todos","#), "{body}");
            }
            (Record::Message { message }, RecordV1::Message { message: m }) => {
                assert_eq!(message, &m);
                messages.push(m);
            }
            (Record::Said { .. }, RecordV1::Unknown) => {}
            (_, RecordV1::Unknown) => panic!("1.0 knew {body}"),
            _ => {}
        }
    }
    assert_eq!(lists, 1);
    assert_eq!(messages, telchar_core::store::history_of(&entries));
}
