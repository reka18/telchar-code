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
        if call.input.to_string().contains("refuse me") {
            return Err("refused by the test plugin".into());
        }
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
    assert_eq!(
        kept.1,
        [json!({"content": "step (hooked)", "status": "in_progress"})]
    );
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
            todos: vec![json!({"content": "stored", "status": "pending"})],
        },
    )
    .unwrap();
    assert_eq!(contents(&t.reopen("ses_old").todos), ["stored"]);
    db.append("ses_old", &call("c3", "newer")).unwrap();
    db.append("ses_old", &result("c3")).unwrap();
    assert_eq!(contents(&t.reopen("ses_old").todos), ["newer"]);
}

/// `Record` as Telchar 1.0.0 (tag `v1.0.0`) had it, field for field: a
/// store this version writes must read there as it always did.
#[allow(dead_code)]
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
    Change {
        call: String,
        path: std::path::PathBuf,
        old: Option<String>,
        new: String,
    },
    Instructions {
        #[serde(default)]
        changed: std::collections::BTreeMap<String, Value>,
        #[serde(default)]
        removed: Vec<String>,
        #[serde(default)]
        text: Option<String>,
        #[serde(default)]
        baseline: bool,
        #[serde(default)]
        fork: bool,
    },
    Metadata {
        seq: i64,
        metadata: Value,
    },
    Typed {
        seq: i64,
        text: String,
    },
    Import {
        store: String,
        session: String,
        #[serde(default)]
        title: Option<String>,
        #[serde(default)]
        folder: Option<String>,
        #[serde(default)]
        source_updated: Option<i64>,
        mode: String,
        turns: (u32, u32),
        redacted: u32,
        #[serde(default)]
        model: Option<String>,
        text: String,
        #[serde(default)]
        media: Vec<telchar_ai::Media>,
    },
    #[serde(other)]
    Unknown,
}

/// The rows of session `id` as the store holds them: (seq, body).
fn raw(db: &Store, id: &str) -> Vec<(i64, String)> {
    db.with_conn(|c| {
        let mut st =
            c.prepare("SELECT seq, body FROM record WHERE session_id = ?1 ORDER BY seq")?;
        let rows = st.query_map([id], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    })
    .unwrap()
}

/// The new record, as the store wrote it, reads in Telchar 1.0 as an
/// unknown kind, which it leaves out; every other row reads as the kind it
/// is, and its messages are the ones this Telchar reads.
#[tokio::test(flavor = "multi_thread")]
async fn a_stored_list_reads_in_telchar_1_0_as_unknown() {
    let mut t = Stored::new(json!({})).await;
    push(
        &t.script,
        [todo_call("call_a", "step"), reply("one done", 100)],
    );
    t.s.prompt("one", &mut Quiet).await.unwrap();
    let db = t.db();
    let entries: Vec<Entry> = db.entries(&t.s.id).unwrap();
    let rows = raw(&db, &t.s.id);
    assert_eq!(rows.len(), entries.len());
    let mut lists = 0;
    for ((seq, body), e) in rows.iter().zip(&entries) {
        assert_eq!(*seq, e.seq);
        let old: RecordV1 =
            serde_json::from_str(body).unwrap_or_else(|err| panic!("1.0 can't read {body}: {err}"));
        match (&e.record, old) {
            (Record::Todos { .. }, RecordV1::Unknown) => {
                lists += 1;
                let v: Value = serde_json::from_str(body).unwrap();
                assert_eq!(v["kind"], "todos", "{body}");
            }
            (Record::Message { message }, RecordV1::Message { message: m }) => {
                assert_eq!(message, &m)
            }
            (Record::Said { .. }, RecordV1::Unknown) => {}
            (_, RecordV1::Unknown) => panic!("1.0 knew {body}"),
            _ => {}
        }
    }
    assert_eq!(lists, 1);
}

/// A list this Telchar can't read (a newer one's status) never makes the
/// session unreadable: it is passed over, and the history's list stands.
/// An extra field on an item is read past.
#[tokio::test(flavor = "multi_thread")]
async fn a_list_from_a_newer_telchar_never_breaks_the_session() {
    let mut t = Stored::new(json!({})).await;
    push(
        &t.script,
        [todo_call("call_a", "step"), reply("one done", 100)],
    );
    t.s.prompt("one", &mut Quiet).await.unwrap();
    let id = t.s.id.clone();
    let db = t.db();
    let result = db
        .entries(&id)
        .unwrap()
        .iter()
        .find_map(|e| match e.record {
            Record::Todos { seq, .. } => Some(seq),
            _ => None,
        })
        .unwrap();
    let write = |todos: Value| {
        db.with_conn(|c| {
            let seq: i64 = c.query_row(
                "SELECT MAX(seq) + 1 FROM record WHERE session_id = ?1",
                [&id],
                |r| r.get(0),
            )?;
            let body = json!({"kind": "todos", "seq": result, "todos": todos}).to_string();
            c.execute(
                "INSERT INTO record (session_id, seq, created, body) VALUES (?1, ?2, 0, ?3)",
                rusqlite::params![id, seq, body],
            )?;
            Ok(())
        })
        .unwrap()
    };
    write(json!([{"content": "newer", "status": "blocked"}]));
    assert!(db.entries(&id).is_ok());
    // Passed over: the stored list before it stands.
    assert_eq!(contents(&t.reopen(&id).todos), ["step (hooked)"]);
    write(json!([{"content": "extra", "status": "pending", "priority": "high"}]));
    assert_eq!(contents(&t.reopen(&id).todos), ["extra"]);
    // The session goes on, reading it on a refresh too.
    push(&t.script, [reply("two done", 100)]);
    t.s.prompt("two", &mut Quiet).await.unwrap();
    assert_eq!(contents(&t.s.todos), ["extra"]);
}

/// Two `todowrite` calls in one step: the last list is the one stored.
/// A call that is refused or fails after one that took leaves that one.
#[tokio::test(flavor = "multi_thread")]
async fn a_step_stores_the_last_list_that_took() {
    let mut t = Stored::new(json!({})).await;
    let list = |c: &str| json!({"todos": [{"content": c, "status": "pending"}]});
    push(
        &t.script,
        [
            calls_reply(
                &[
                    ("c1", "todowrite", list("first")),
                    ("c2", "todowrite", list("second")),
                ],
                100,
            ),
            reply("one done", 100),
        ],
    );
    t.s.prompt("one", &mut Quiet).await.unwrap();
    let id = t.s.id.clone();
    let stored = |t: &Stored| {
        t.db()
            .entries(&id)
            .unwrap()
            .iter()
            .filter_map(|e| match &e.record {
                Record::Todos { todos, .. } => Some(todos.clone()),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(
        stored(&t),
        [vec![
            json!({"content": "second (hooked)", "status": "pending"})
        ]]
    );
    assert_eq!(contents(&t.reopen(&id).todos), ["second (hooked)"]);
    for (bad, why) in [
        (json!({"todos": 5}), "fails"),
        (list("refuse me"), "refused"),
    ] {
        push(
            &t.script,
            [
                calls_reply(
                    &[("c3", "todowrite", list(why)), ("c4", "todowrite", bad)],
                    100,
                ),
                reply("done", 100),
            ],
        );
        t.s.prompt(why, &mut Quiet).await.unwrap();
        let want = format!("{why} (hooked)");
        assert_eq!(contents(&t.s.todos), [want.as_str()]);
        assert_eq!(
            stored(&t).last().unwrap(),
            &vec![json!({"content": want, "status": "pending"})],
            "{why}"
        );
        assert_eq!(contents(&t.reopen(&id).todos), [want.as_str()]);
    }
}

/// A session stored before Telchar kept its list, compacted here: the
/// list its history gave is stored before the call goes, so a fresh open
/// and a process taking the turn back keep it.
#[tokio::test(flavor = "multi_thread")]
async fn an_old_session_compacted_here_keeps_its_list() {
    let t = Stored::new(json!({})).await;
    let db = t.db();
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
    let message = |role, parts| Record::Message {
        message: telchar_ai::Message { role, parts },
    };
    for r in [
        Record::Message {
            message: telchar_ai::Message::user("go"),
        },
        message(
            telchar_ai::Role::Assistant,
            vec![telchar_ai::Part::tool_call(
                "c1",
                "todowrite",
                json!({"todos": [{"content": "old", "status": "pending"}]}),
            )],
        ),
        message(
            telchar_ai::Role::User,
            vec![telchar_ai::Part::ToolResult {
                id: "c1".into(),
                name: "todowrite".into(),
                content: "Todos updated".into(),
                is_error: false,
                media: vec![],
            }],
        ),
        message(
            telchar_ai::Role::Assistant,
            vec![telchar_ai::Part::text("Planned.")],
        ),
    ] {
        db.append("ses_old", &r).unwrap();
    }
    let mut a = t.reopen("ses_old");
    assert_eq!(contents(&a.todos), ["old"]);
    push(&t.script, [reply("two done", 3_000)]);
    a.prompt(&format!("two {}", token_text(2_000)), &mut Quiet)
        .await
        .unwrap();
    a.compact(&mut Quiet).await.unwrap();
    assert!(telchar_core::tool::todo::latest(&a.messages).is_none());
    assert_eq!(contents(&a.todos), ["old"]);
    assert_eq!(contents(&t.reopen("ses_old").todos), ["old"]);
    // Another process moves it on; this one keeps the list.
    let mut b = t.reopen("ses_old");
    push(&t.script, [reply("three done", 100)]);
    b.prompt("three", &mut Quiet).await.unwrap();
    drop(b);
    push(&t.script, [reply("four done", 100)]);
    let mut sink = Todos::default();
    a.prompt("four", &mut sink).await.unwrap();
    assert_eq!(contents(&a.todos), ["old"]);
    assert!(sink.0.is_empty(), "{:?}", sink.0);
}
