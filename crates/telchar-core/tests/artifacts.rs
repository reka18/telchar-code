//! The `artifact` tool and a session's bucket (D106) end to end, through a
//! scripted model: the tool and its prompt section are offered only where
//! they should be, a call makes an artifact and a new version, the answer
//! is short, written renderable files become items, deleted ones leave,
//! and every change reaches the sink. The store, the data folder and the
//! project are temporary folders.

mod scripted;

use scripted::*;
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use telchar_core::artifact::Change;
use telchar_core::session::Sink;

/// A sink recording the artifact events.
#[derive(Default, Clone)]
struct Events(Arc<Mutex<Vec<Event>>>);

/// One event: its action, the item's id, title and seq.
type Event = (String, String, String, Option<i64>);

impl Sink for Events {
    fn text(&mut self, _: &str) {}
    fn artifact(&mut self, c: &Change) {
        let r = c.record();
        self.0
            .lock()
            .unwrap()
            .push((c.action().into(), r.id.clone(), r.title.clone(), r.seq));
    }
}

fn system(body: &Value) -> String {
    body["messages"][0]["content"]
        .as_str()
        .unwrap_or_default()
        .to_string()
}

async fn with_store(extra: Value) -> T {
    start(Setup {
        store: true,
        extra,
        ..Default::default()
    })
    .await
}

#[tokio::test(flavor = "multi_thread")]
async fn the_tool_and_its_guidance_are_offered_with_a_store_and_hidden_by_a_deny() {
    let mut t = with_store(json!({})).await;
    assert!(t.s.artifact_offered());
    t.push([text("hi")]);
    t.prompt("hello").await.unwrap();
    let body = &t.requests()[0];
    assert!(tool_names(body).contains(&"artifact".to_string()));
    let sys = system(body);
    assert_eq!(sys.matches("# Artifacts").count(), 1, "{sys}");

    // No store: no bucket to keep it in.
    let mut t = start(Setup::default()).await;
    assert!(!t.s.artifact_offered());
    t.push([text("hi")]);
    t.prompt("hello").await.unwrap();
    let body = &t.requests()[0];
    assert!(!tool_names(body).contains(&"artifact".to_string()));
    assert!(!system(body).contains("# Artifacts"));

    // A deny hides it, the guidance with it.
    let mut t = with_store(
        json!({"permissions": [{"action": "artifact", "resource": "*", "effect": "deny"}]}),
    )
    .await;
    assert!(!t.s.artifact_offered());
    t.push([text("hi")]);
    t.prompt("hello").await.unwrap();
    let body = &t.requests()[0];
    assert!(!tool_names(body).contains(&"artifact".to_string()));
    assert!(!system(body).contains("# Artifacts"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_call_makes_an_artifact_then_a_new_version() {
    let mut t = with_store(json!({})).await;
    t.push([
        call(
            "c1",
            "artifact",
            json!({"type": "markdown", "title": "Release notes", "content": "# 1.0\n"}),
        ),
        text("Made it."),
    ]);
    let ev = Events::default();
    let mut sink = ev.clone();
    t.s.prompt("write the notes", &mut sink).await.unwrap();
    let r = results(&t.s);
    assert_eq!(r.len(), 1);
    assert!(!r[0].2, "{}", r[0].1);
    let answer: Value = serde_json::from_str(&r[0].1).unwrap();
    let id = answer["id"].as_str().unwrap().to_string();
    assert_eq!(answer, json!({"id": id, "version": 1, "bytes": 6}));
    let items = t.s.artifacts();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].title, "Release notes");
    assert_eq!(items[0].call.as_deref(), Some("c1"));
    assert_eq!(items[0].session, t.s.id);
    assert!(
        items[0].seq.is_some(),
        "placed at the message holding the call"
    );
    assert!(items[0].first);
    assert_eq!(
        ev.0.lock().unwrap().clone(),
        [(
            "created".to_string(),
            id.clone(),
            "Release notes".to_string(),
            items[0].seq
        )]
    );

    // The same id: a new version, not a new artifact.
    t.push([
        call(
            "c2",
            "artifact",
            json!({"id": id, "type": "markdown", "title": "Release notes", "content": "# 1.0.1\n"}),
        ),
        text("Updated."),
    ]);
    t.s.prompt("fix it", &mut sink).await.unwrap();
    let r = results(&t.s);
    let answer: Value = serde_json::from_str(&r[1].1).unwrap();
    assert_eq!(answer["version"], 2);
    assert_eq!(t.s.artifacts().len(), 1);
    assert_eq!(ev.0.lock().unwrap()[1].0, "updated");

    // A refused call is an error the model reads, and makes nothing.
    t.push([
        call(
            "c3",
            "artifact",
            json!({"id": id, "type": "html", "title": "x", "content": "<p>"}),
        ),
        text("Sorry."),
    ]);
    t.s.prompt("make it html", &mut sink).await.unwrap();
    let r = results(&t.s);
    assert!(
        r[2].2 && r[2].1.contains("must keep its type"),
        "{:?}",
        r[2]
    );
    assert_eq!(ev.0.lock().unwrap().len(), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn written_renderable_files_become_items_and_deleted_ones_leave() {
    let mut t = with_store(json!({})).await;
    let report = t.dir.path().canonicalize().unwrap().join("report.md");
    t.push([
        calls(&[
            (
                "w1",
                "write",
                &json!({"path": "report.md", "content": "# r"}).to_string(),
            ),
            (
                "w2",
                "write",
                &json!({"path": "main.rs", "content": "fn main(){}"}).to_string(),
            ),
        ]),
        text("Wrote them."),
    ]);
    let ev = Events::default();
    let mut sink = ev.clone();
    t.s.prompt("write", &mut sink).await.unwrap();
    assert!(report.exists());
    let items = t.s.artifacts();
    assert_eq!(items.len(), 1, "{items:?}");
    assert_eq!(items[0].source, "file");
    assert_eq!(items[0].path.as_deref(), Some(report.to_str().unwrap()));
    assert_eq!(items[0].expires_at, None);
    assert_eq!(items[0].call.as_deref(), Some("w1"));
    assert_eq!(ev.0.lock().unwrap().len(), 1);
    let id = items[0].id.clone();

    // Deleted by the shell, which the bucket doesn't watch: the turn's end
    // finds it gone and tells the sink, once.
    t.push([
        call("s1", "shell", json!({"command": "rm report.md"})),
        text("Deleted."),
    ]);
    t.s.prompt("delete it", &mut sink).await.unwrap();
    assert!(!report.exists(), "{:?}", results(&t.s));
    let seen = ev.0.lock().unwrap().clone();
    assert_eq!(seen.len(), 2, "{seen:?}");
    assert_eq!(
        (seen[1].0.as_str(), seen[1].1.as_str()),
        ("removed", id.as_str())
    );
    assert!(t.s.artifacts().is_empty());
    assert!(t.s.removed_artifacts().is_empty(), "told once");
    t.push([text("Nothing.")]);
    t.s.prompt("again", &mut sink).await.unwrap();
    assert_eq!(ev.0.lock().unwrap().len(), 2);
}

/// An artifact whose bucket expired while the session was closed: the
/// session's next turn tells its stream `removed`.
#[tokio::test(flavor = "multi_thread")]
async fn an_expired_bucket_is_told_at_the_next_turn() {
    use telchar_core::session_bucket::Buckets;
    let mut t = with_store(json!({})).await;
    t.push([
        call(
            "c1",
            "artifact",
            json!({"type": "text", "title": "Soon gone", "content": "x"}),
        ),
        text("Made."),
    ]);
    let ev = Events::default();
    let mut sink = ev.clone();
    t.s.prompt("make", &mut sink).await.unwrap();
    let id = t.s.artifacts()[0].id.clone();
    let b = Buckets::here();
    // Its clock long past (other tests' buckets, fresh, aren't swept).
    let clock = b
        .dir(&t.s.id)
        .unwrap()
        .join(telchar_core::session_bucket::CLOCK);
    std::fs::write(&clock, "{\"last_used\": 1000}\n").unwrap();
    assert!(b.sweep_at(telchar_core::store::now()).contains(&t.s.id));
    t.push([text("Hello again.")]);
    t.s.prompt("back", &mut sink).await.unwrap();
    let seen = ev.0.lock().unwrap().clone();
    assert_eq!(
        seen.last().map(|e| (e.0.as_str(), e.1.as_str())),
        Some(("removed", id.as_str()))
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_read_only_session_may_still_make_artifacts() {
    let mut t = start(Setup {
        store: true,
        agent: Some("explore"),
        ..Default::default()
    })
    .await;
    assert!(t.s.artifact_offered());
    t.push([
        call(
            "c1",
            "artifact",
            json!({"type": "csv", "title": "Findings", "content": "a,b\n"}),
        ),
        text("Done."),
    ]);
    t.prompt("look around").await.unwrap();
    let r = results(&t.s);
    assert!(!r[0].2, "{}", r[0].1);
    assert_eq!(t.s.artifacts().len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_subagents_session_keeps_its_artifacts_in_its_roots_bucket() {
    use telchar_core::permission::{Fixed, Reply};
    use telchar_core::session::{Options, Session};
    let mut t = with_store(json!({})).await;
    t.push([text("hi")]);
    t.prompt("hello").await.unwrap();
    let root = t.s.id.clone();
    let mut child = Session::new(
        &t.loaded(),
        t.dir.path().canonicalize().unwrap(),
        Options {
            agent: None,
            model: None,
            resume: None,
            title: Some("child".into()),
            parent: Some(root.clone()),
            id: None,
            questioner: None,
            mcp: None,
        },
        Arc::new(Fixed(Reply::Once(None))),
        Some(t.store()),
    )
    .unwrap();
    t.push([
        call(
            "k1",
            "artifact",
            json!({"type": "text", "title": "From the child", "content": "x"}),
        ),
        text("Done."),
    ]);
    let mut sink = Events::default();
    child.prompt("make one", &mut sink).await.unwrap();
    let theirs = t.s.artifacts();
    assert_eq!(theirs.len(), 1, "the root sees it");
    assert_eq!(theirs[0].session, child.id, "made in the child");
    assert_eq!(child.artifacts().len(), 1);
}
