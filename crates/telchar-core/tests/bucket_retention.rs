//! A session's bucket (D105, D106) and its last-used clock, end to end:
//! an automation's turn into a session doesn't move it, a person's use
//! does (frontends call `Session::touch_bucket`), a subagent's session uses
//! its root session's bucket, and deleting a session deletes its bucket.
//! The session store and the data folder are in a temporary folder.

use serde_json::json;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use telchar_core::automation::{self as au, Action, Runner, Target, Trigger};
use telchar_core::config::{Config, Loaded};
use telchar_core::permission::{Asker, Reply, Request};
use telchar_core::session::{Options, Session};
use telchar_core::session_bucket::{self as sb, Buckets};
use telchar_core::store::Store;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// A model that answers every request "ok".
async fn model() -> String {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let (mut s, _) = l.accept().await.unwrap();
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut tmp = [0u8; 8192];
                loop {
                    let n = s.read(&mut tmp).await.unwrap();
                    if n == 0 {
                        return;
                    }
                    buf.extend_from_slice(&tmp[..n]);
                    let text = String::from_utf8_lossy(&buf).to_string();
                    if let Some(i) = text.find("\r\n\r\n") {
                        let len: usize = text[..i]
                            .lines()
                            .find_map(|l| {
                                l.to_lowercase()
                                    .strip_prefix("content-length:")
                                    .map(|v| v.trim().parse().unwrap())
                            })
                            .unwrap_or(0);
                        if buf.len() >= i + 4 + len {
                            break;
                        }
                    }
                }
                let chunk =
                    json!({"choices": [{"delta": {"content": "ok"}, "finish_reason": "stop"}]});
                let sse = format!("data: {chunk}\n\ndata: [DONE]\n\n");
                let _ = s.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{sse}", sse.len()).as_bytes()).await;
            });
        }
    });
    format!("http://{addr}/v1")
}

fn loaded(base: &str, dir: &Path) -> anyhow::Result<Loaded> {
    let config: Config = serde_json::from_value(json!({
        "model": "fake/m", "snapshots": false,
        "providers": {"fake": {"protocol": "openai-chat", "settings": {"baseURL": base, "apiKey": "x"}}},
    }))?;
    Ok(Loaded {
        config,
        files: vec![],
        root: dir.to_path_buf(),
        ..Default::default()
    })
}

struct Deny;

impl Asker for Deny {
    fn ask(&self, _: &Request) -> Reply {
        Reply::Reject(None)
    }
}

fn session(
    l: &Loaded,
    dir: &Path,
    db: &Path,
    resume: Option<&str>,
    parent: Option<&str>,
) -> Session {
    Session::new(
        l,
        dir.to_path_buf(),
        Options {
            agent: None,
            model: None,
            resume: resume.map(str::to_string),
            title: Some("t".into()),
            parent: parent.map(str::to_string),
            id: None,
            questioner: None,
            mcp: None,
        },
        Arc::new(Deny),
        Some(Store::open(db).unwrap()),
    )
    .unwrap()
}

/// Set the bucket's clock to `ms` (it never goes back on its own).
fn set_clock(b: &Buckets, id: &str, ms: i64) {
    std::fs::write(
        b.dir(id).unwrap().join(sb::CLOCK),
        format!("{{\"last_used\": {ms}}}\n"),
    )
    .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn automations_never_move_the_clock_a_persons_use_does_and_deleting_deletes() {
    // The only test in this file: the process's data folder and session
    // store are temporary before anything reads them.
    let data = tempfile::tempdir().unwrap();
    let data_dir: PathBuf = data.path().canonicalize().unwrap();
    std::env::set_var("XDG_DATA_HOME", &data_dir);
    let db = data_dir.join("telchar/telchar.db");
    std::fs::create_dir_all(db.parent().unwrap()).unwrap();
    std::env::set_var("TELCHAR_DB", &db);
    assert_eq!(sb::root(), data_dir.join("telchar/sessions"));
    let buckets = Buckets::here();

    let project = tempfile::tempdir().unwrap();
    let dir = project.path().canonicalize().unwrap();
    let base = model().await;
    let l = loaded(&base, &dir).unwrap();
    let s = session(&l, &dir, &db, None, None);
    let sid = s.id.clone();
    assert_eq!(s.bucket_owner(), Some(sid.as_str()));
    // Stored, so the automation can reach it.
    drop(s);
    let st = Store::open(&db).unwrap();
    if st.get(&sid).unwrap().is_none() {
        let now = telchar_core::store::now();
        st.create(&telchar_core::store::Info {
            id: sid.clone(),
            directory: dir.display().to_string(),
            title: Some("t".into()),
            agent: "build".into(),
            model: "fake/m".into(),
            parent_id: None,
            created: now,
            updated: now,
            usage: Default::default(),
        })
        .unwrap();
    }
    let shared = buckets.make_shared(&sid).unwrap();
    std::fs::write(shared.join("a.pdf"), b"%PDF-1").unwrap();
    set_clock(&buckets, &sid, 1_000);

    // An automation's turn into the session: no use.
    let runner = Runner::new(db.clone(), {
        let base = base.clone();
        Arc::new(move |d: &Path| loaded(&base, d))
    });
    let a = au::create(
        &st,
        au::New {
            name: "ping".into(),
            directory: dir.display().to_string(),
            session_id: None,
            trigger: Trigger::Every {
                every: "1 hour".into(),
                tz: None,
            },
            action: Action::Prompt {
                prompt: "anything new?".into(),
                to: Target::Session {
                    session: sid.clone(),
                },
            },
        },
    )
    .unwrap();
    st.with_conn(|c| {
        Ok(c.execute(
            "UPDATE automation SET next_due = ?2 WHERE id = ?1",
            rusqlite::params![a.id, telchar_core::store::now() - 1],
        )?)
    })
    .unwrap();
    assert_eq!(runner.tick().await.unwrap(), 1);
    let run = &au::runs(&st, &a.id).unwrap()[0];
    assert_eq!(run.outcome, "fired", "{}", run.detail);
    assert_eq!(
        buckets.last_used(&sid),
        Some(1_000),
        "an automation's turn isn't a use"
    );

    // A person's use, as the frontends report it: the clock moves on.
    let s = session(&l, &dir, &db, Some(&sid), None);
    s.touch_bucket();
    let used = buckets.last_used(&sid).unwrap();
    assert!(used > 1_000);
    assert_eq!(buckets.expires_at(&sid), Some(used + sb::KEEP_MS));

    // A subagent's session uses its root session's bucket.
    let child = session(&l, &dir, &db, None, Some(&sid));
    assert_eq!(child.bucket_owner(), Some(sid.as_str()));
    set_clock(&buckets, &sid, 2_000);
    child.touch_bucket();
    assert!(buckets.last_used(&sid).unwrap() > 2_000);

    // Expiry deletes the files.
    let other = "ses_expired";
    buckets.make_shared(other).unwrap();
    set_clock(&buckets, other, 1);
    let gone = buckets.sweep();
    assert_eq!(gone, [other.to_string()]);
    assert!(!buckets.exists(other));
    assert!(shared.join("a.pdf").exists(), "a used bucket stays");

    // Deleting the session deletes its bucket.
    drop(s);
    drop(child);
    assert!(st.delete(&sid).unwrap());
    assert!(!buckets.exists(&sid));
    assert!(!shared.exists());
}
