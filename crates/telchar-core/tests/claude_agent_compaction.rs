//! Claude Code compacting its own context on its own tools (D96, #177),
//! against the fake `claude` (see `claude_fake`) driven through the
//! `auto-compact` recording, taken from a real session: the compacting
//! turn's boundary and summary aren't part of Telchar's reply, the next
//! request continues Claude's session, and a branch of the compacted
//! session (an undo, a side call) keeps what Claude Code had in context:
//! its summary, the messages the compaction kept, and what came after,
//! though Claude Code's transcript puts attachments on the chain between
//! them.
//!
//! No real `claude`, config, home or data: every test runs in its own
//! temporary folder, one at a time.

mod claude_fake;
mod plugin_support;

use claude_fake::{expect_interrupt, expect_startup, part, Fake, Run, Step};
use futures_util::StreamExt;
use plugin_support::serial;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;
use telchar_ai::claude_agent::{self as agent, registry, Io, Pool, Registry, Timing};
use telchar_ai::{Error, Event, Message, Part, Protocol, Provider, Request, Role};

const REC: &str = "auto-compact";
const DEADLINE: Duration = Duration::from_secs(30);

async fn within<T>(what: &str, f: impl std::future::Future<Output = T>) -> T {
    tokio::time::timeout(DEADLINE, f)
        .await
        .unwrap_or_else(|_| panic!("{what} within {DEADLINE:?}"))
}

fn guarded_startup() -> Step {
    let mut s = expect_startup();
    s.reply["hooks_applied"] = json!(true);
    s.reply["hook_on_failure_supported"] = json!(true);
    s
}

/// The user turn of part `name`, with what Claude Code keeps only in its
/// transcript (the attachments) in its place among the replies.
fn turn(name: &str) -> Step {
    let lines = part(REC, name);
    let mut s = claude_fake::turn_part(REC, name);
    s.replies = lines
        .iter()
        .filter(|l| l["from"] == "claude" || l["from"] == "transcript")
        .map(|l| l["message"].clone())
        .collect();
    s
}

fn sdk_text(name: &str) -> String {
    part(REC, name)
        .iter()
        .find(|l| l["from"] == "sdk")
        .map(|l| {
            l["message"]["message"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .to_string()
        })
        .unwrap()
}

fn reply_text(name: &str) -> String {
    part(REC, name)
        .iter()
        .find(|l| l["message"]["type"] == "result")
        .map(|l| l["message"]["result"].as_str().unwrap().to_string())
        .unwrap()
}

fn summary_text() -> String {
    part(REC, "compact")
        .iter()
        .find(|l| l["message"]["type"] == "user" && l["from"] == "claude")
        .map(|l| {
            l["message"]["message"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .to_string()
        })
        .unwrap()
}

fn io_for(dir: &std::path::Path) -> Io {
    let mut env = BTreeMap::new();
    env.insert("PATH".into(), std::env::var("PATH").unwrap_or_default());
    env.insert("HOME".into(), dir.join("home").display().to_string());
    env.insert(
        "CLAUDE_CONFIG_DIR".into(),
        dir.join("claude").display().to_string(),
    );
    env.insert(
        "FAKE_CLAUDE_SOCKET".into(),
        dir.join("s").display().to_string(),
    );
    Io {
        which: Arc::new(|| Some(claude_fake::executable())),
        env: Arc::new(move || env.clone()),
        storage: dir.join("storage"),
        observe: None,
        recheck: false,
    }
}

struct Test {
    dir: tempfile::TempDir,
    fake: Fake,
    registry: Registry,
    _server: tokio::task::JoinHandle<()>,
}

type Parts = Vec<Result<Event, String>>;

fn text(parts: &Parts) -> String {
    parts
        .iter()
        .filter_map(|p| match p {
            Ok(Event::TextDelta(d)) => Some(d.as_str()),
            _ => None,
        })
        .collect()
}

fn error(parts: &Parts) -> Option<String> {
    parts.iter().find_map(|p| p.as_ref().err().cloned())
}

impl Test {
    fn new(script: Vec<Step>) -> Test {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("work")).unwrap();
        let fake = Fake::new(script, false, &dir.path().join("claude"));
        let server = fake.serve(&dir.path().join("s"));
        let pool = Pool {
            prewarm: false,
            spare: 0,
            max_processes: 4,
        };
        let registry = Registry::with_pool(io_for(dir.path()), Timing::default(), pool);
        Test {
            dir,
            fake,
            registry,
            _server: server,
        }
    }

    fn request(&self, messages: Vec<Message>) -> registry::Request {
        let mut options = serde_json::Map::new();
        options.insert(
            agent::DIRECTORY_OPTION.into(),
            json!(self.dir.path().join("work")),
        );
        options.insert(agent::TOOLS_OPTION.into(), json!(agent::OWN_TOOLS));
        let hosting = self.dir.path().join("hosting.json").display().to_string();
        options.insert(agent::PROTECTED_OPTION.into(), json!([hosting]));
        let req = Request {
            model: "haiku".into(),
            system: "You are a concise test assistant.".into(),
            messages,
            options: telchar_ai::Options::from_map(options),
            headers: vec![
                (agent::SESSION_HEADER.to_string(), "compact-1".to_string()),
                (agent::KIND_HEADER.to_string(), "primary".to_string()),
            ],
            ..Default::default()
        };
        let p = Provider {
            protocol: Protocol::ClaudeAgent,
            name: agent::ID.into(),
            ..Default::default()
        };
        agent::agent_request(&p, &req).unwrap()
    }

    async fn reply(&self, messages: Vec<Message>) -> Parts {
        let mut s = agent::stream_with(&self.registry, self.request(messages));
        within("the reply finished", async {
            let mut out = Vec::new();
            while let Some(e) = s.next().await {
                out.push(e.map_err(|e: Error| e.to_string()));
            }
            out
        })
        .await
    }
}

fn assistant(t: &str) -> Message {
    Message {
        role: Role::Assistant,
        parts: vec![Part::text(t)],
    }
}

/// The text of the user and assistant entries of the transcript `run`
/// resumed, in order.
fn resumed(fake: &Fake, run: &Run) -> Vec<String> {
    let id = run.arg("--resume=").expect("a branch is resumed");
    let path = fake.transcript(&id).expect("the branch's transcript");
    std::fs::read_to_string(path)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str::<Value>(l).unwrap())
        .filter(|e| e["type"] == "user" || e["type"] == "assistant")
        .map(|e| {
            e["message"]["content"][0]["text"]
                .as_str()
                .unwrap_or("")
                .to_string()
        })
        .collect()
}

// Claude Code compacts before the second request: Telchar's reply is only
// what its model said (the boundary and the summary are Claude Code's
// context, not the reply), and the next request continues the compacted
// session with only the new prompt. Undoing that request and sending
// another branches from the compacting turn's reply: the branch holds the
// summary, the messages the compaction kept (the first reply and the
// prompt that compacted) and the reply, in Claude Code's order, though
// attachments sit between them on the transcript's chain.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_compacted_session_continues_and_branches_with_what_claude_kept() {
    let _serial = serial();
    let t = Test::new(vec![
        guarded_startup(),
        turn("first"),
        turn("compact"),
        turn("after"),
        expect_interrupt(),
        guarded_startup(),
        claude_fake::expect_turn(),
        expect_interrupt(),
    ]);
    let (first, second, third) = (sdk_text("first"), sdk_text("compact"), sdk_text("after"));
    let (a1, a2) = (reply_text("first"), reply_text("compact"));
    let mut history = vec![Message::user(&first)];
    let parts = t.reply(history.clone()).await;
    assert_eq!(error(&parts), None);
    assert_eq!(text(&parts), a1);
    history.push(assistant(&a1));
    history.push(Message::user(&second));
    let parts = t.reply(history.clone()).await;
    assert_eq!(error(&parts), None);
    assert_eq!(text(&parts), a2, "the summary isn't part of the reply");
    history.push(assistant(&a2));
    let mut next = history.clone();
    next.push(Message::user(&third));
    let parts = t.reply(next).await;
    assert_eq!(error(&parts), None);
    let run = t.fake.run(0);
    let sent = run.users().last().unwrap()["message"]["content"].to_string();
    assert!(sent.contains(&third), "{sent}");
    assert!(
        !sent.contains("conversation-checkpoint") && !sent.contains(&first),
        "continued, nothing sent again: {sent}"
    );
    assert_eq!(t.fake.runs().len(), 1);
    // Undo the third request, send another: a branch from the reply.
    history.push(Message::user("A replacement question"));
    let parts = t.reply(history).await;
    assert_eq!(error(&parts), None);
    let branch = t.fake.run(1);
    let sent = branch.users().last().unwrap()["message"]["content"].to_string();
    assert!(sent.contains("A replacement question"), "{sent}");
    assert!(
        !sent.contains("conversation-checkpoint"),
        "branched: {sent}"
    );
    let held: Vec<String> = resumed(&t.fake, &branch).into_iter().take(4).collect();
    assert_eq!(
        held,
        [summary_text(), a1, second, a2],
        "the branch holds what Claude Code had in context"
    );
    within("the registry closed", t.registry.close()).await;
    if let Err(e) = t.fake.check() {
        panic!("{e}");
    }
}
