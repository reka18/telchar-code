//! Claude Code's background agents outlive their turn (D109, stage 1),
//! against the fake `claude` (see `claude_fake`) driven through the
//! `background-agent` recording: the task table fed between turns and
//! during them, the turn Claude Code starts by itself never taken for
//! Telchar's reply, the process outliving them and eviction waiting for them, Esc
//! sparing them (`perTaskStopAffordance`), `stop_task`, and their prompts
//! relayed between turns with the agent named, or refused as nobody can
//! answer now.
//!
//! No real `claude`, config, home, keychain or launchd: every test runs in
//! its own temporary folder. Tests share the process-wide relay map and
//! the global registry's environment, so they run one at a time.

mod claude_fake;
mod plugin_support;

use claude_fake::{
    exchange_part, expect_interrupt, expect_startup, expect_turn, part_replies, turn, turn_part,
    Fake, Gate, Run, Step,
};
use futures_util::StreamExt;
use plugin_support::{options, serial};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;
use telchar_ai::claude_agent::{self as agent, registry, relay, Io, Pool, Registry, Timing};
use telchar_ai::{Error, Event, Message, Part, Protocol, Provider, Request, Role};

const REC: &str = "background-agent";
const AGENT: &str = "a7f3c2e9b1d4e6f8";
const DEADLINE: Duration = Duration::from_secs(30);
const FIRST: &str = "Review the parser in the background, then tell me what it found.";
const LAUNCHED: &str = "Started the review in the background.";
const FOLLOWUP: &str = "What was the marker? Reply only with it.";

async fn within<T>(what: &str, f: impl std::future::Future<Output = T>) -> T {
    tokio::time::timeout(DEADLINE, f)
        .await
        .unwrap_or_else(|_| panic!("{what} within {DEADLINE:?}"))
}

/// Wait (polling, under the deadline) until `f` holds.
async fn until(what: &str, f: impl Fn() -> bool) {
    within(what, async {
        while !f() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
}

fn guarded_startup() -> Step {
    let mut s = expect_startup();
    s.reply["hooks_applied"] = json!(true);
    s.reply["hook_on_failure_supported"] = json!(true);
    s
}

fn check(fake: &Fake) {
    if let Err(e) = fake.check() {
        panic!("{e}");
    }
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

/// A registry of its own over the fake.
struct Test {
    dir: tempfile::TempDir,
    fake: Fake,
    registry: Registry,
    _server: tokio::task::JoinHandle<()>,
}

impl Test {
    fn new(script: Vec<Step>, pool: Pool, timing: Timing) -> Test {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("work")).unwrap();
        let fake = Fake::new(script, false, &dir.path().join("claude"));
        let server = fake.serve(&dir.path().join("s"));
        let registry = Registry::with_pool(io_for(dir.path()), timing, pool);
        Test {
            dir,
            fake,
            registry,
            _server: server,
        }
    }

    fn hosting(&self) -> String {
        self.dir.path().join("hosting.json").display().to_string()
    }

    fn request(&self, session: &str, messages: Vec<Message>) -> registry::Request {
        self.request_with(session, messages, true)
    }

    fn request_with(&self, session: &str, messages: Vec<Message>, own: bool) -> registry::Request {
        let mut options = serde_json::Map::new();
        options.insert(
            agent::DIRECTORY_OPTION.into(),
            json!(self.dir.path().join("work")),
        );
        if own {
            options.insert(agent::TOOLS_OPTION.into(), json!(agent::OWN_TOOLS));
            options.insert(agent::PROTECTED_OPTION.into(), json!([self.hosting()]));
        }
        let req = Request {
            model: "haiku".into(),
            system: "You are a concise test assistant.".into(),
            messages,
            options: telchar_ai::Options::from_map(options),
            headers: vec![
                (agent::SESSION_HEADER.to_string(), session.to_string()),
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

    fn stream(&self, session: &str, messages: Vec<Message>) -> telchar_ai::EventStream {
        agent::stream_with(&self.registry, self.request(session, messages))
    }

    async fn reply(&self, session: &str, messages: Vec<Message>) -> Parts {
        within(
            "the reply finished",
            collect(self.stream(session, messages)),
        )
        .await
    }

    /// Telchar's first turn on `session`: it starts the background agent.
    async fn launch(&self, session: &str) -> Arc<Run> {
        let parts = self.reply(session, vec![Message::user(FIRST)]).await;
        assert_eq!(error(&parts), None);
        assert_eq!(text(&parts), LAUNCHED);
        let run = self.fake.runs().last().cloned().unwrap();
        until("the agent is listed", || {
            self.registry.agents(session).len() == 1
        })
        .await;
        run
    }

    async fn close(&self) {
        within("the registry closed", self.registry.close()).await;
    }
}

fn followup() -> Vec<Message> {
    vec![
        Message::user(FIRST),
        Message {
            role: Role::Assistant,
            parts: vec![Part::text(LAUNCHED)],
        },
        Message::user(FOLLOWUP),
    ]
}

type Parts = Vec<Result<Event, String>>;

async fn collect(mut s: telchar_ai::EventStream) -> Parts {
    let mut out = Vec::new();
    while let Some(e) = s.next().await {
        out.push(e.map_err(|e: Error| e.to_string()));
    }
    out
}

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

fn pool(max_processes: usize) -> Pool {
    Pool {
        prewarm: false,
        spare: 0,
        max_processes,
    }
}

/// Short spare and parked-turn times, so a wait of [`LONG_IDLE`] is long
/// past either (#257: a session's process has no idle limit of its own).
fn short() -> Timing {
    Timing {
        spare: Duration::from_millis(50),
        parked: Duration::from_millis(50),
        ..Timing::default()
    }
}

/// Long past [`short`]'s times (and under a second).
const LONG_IDLE: Duration = Duration::from_millis(600);

/// A Claude Code message of the recording's part `name`, its control
/// request id made unique so several tests' answers can't mix.
fn request_in(name: &str, id: &str) -> Value {
    let mut m = part_replies(REC, name)
        .into_iter()
        .find(|m| m["type"] == "control_request")
        .unwrap_or_else(|| panic!("no control request in {name}"));
    m["request_id"] = json!(id);
    m
}

/// Push a control request and take Telchar's answer.
async fn ask(run: &Run, m: &Value) -> Value {
    run.push(m).await;
    let id = m["request_id"].as_str().unwrap();
    run.answer(id, DEADLINE)
        .await
        .unwrap_or_else(|| panic!("no answer to {id}"))
}

// ---------------------------------------------------------------------------
// The task table and the turn Claude Code starts by itself

// The table follows the task events during Telchar's turn (the agent's
// start) and between turns (its progress, a waiting note that is not its
// end, and its end); the agents list shows only running background agents.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_task_table_follows_events_during_and_between_turns() {
    let _serial = serial();
    let t = Test::new(
        vec![
            guarded_startup(),
            turn_part(REC, "launch"),
            expect_interrupt(),
        ],
        pool(4),
        Timing::default(),
    );
    let run = t.launch("bg-table").await;
    let a = &t.registry.agents("bg-table")[0];
    assert_eq!(a.id, AGENT);
    assert_eq!(a.description, "Review the parser");
    assert_eq!(a.kind, "local_agent");
    assert_eq!(a.subagent_type.as_deref(), Some("general-purpose"));
    assert_eq!(
        a.tool_use_id.as_deref(),
        Some("toolu_01BgAgentReviewParser")
    );
    assert!(a.background && a.running);

    run.push_all(&part_replies(REC, "progress")).await;
    until("progress is read between turns", || {
        t.registry.agents("bg-table")[0].tokens == 9800
    })
    .await;
    let a = &t.registry.agents("bg-table")[0];
    assert_eq!(a.tool_uses, 7);
    assert_eq!(a.last_tool.as_deref(), Some("Bash"));
    assert_eq!(a.summary.as_deref(), Some("Running the parser's tests"));

    run.push_all(&part_replies(REC, "waiting")).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(t.registry.agents("bg-table").len(), 1, "still waiting");

    run.push_all(&part_replies(REC, "end")).await;
    until("the agent ended", || {
        t.registry.agents("bg-table").is_empty()
    })
    .await;
    let all = t.registry.tasks("bg-table");
    assert_eq!(all.len(), 1);
    assert_eq!(all[0].status.as_deref(), Some("completed"));
    assert_eq!(all[0].tokens, 15400);
    assert!(t.registry.agents("no-such-session").is_empty());
    t.close().await;
    check(&t.fake);
}

// The turn Claude Code starts by itself when the agent ends is never read
// as the reply to Telchar's next prompt, which gets its own.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_claude_started_turn_is_never_taken_for_telchars_reply() {
    let _serial = serial();
    let t = Test::new(
        vec![
            guarded_startup(),
            turn_part(REC, "launch"),
            turn_part(REC, "next"),
            expect_interrupt(),
        ],
        pool(4),
        Timing::default(),
    );
    let run = t.launch("bg-own").await;
    run.push_all(&part_replies(REC, "end")).await;
    run.push_all(&part_replies(REC, "own-turn")).await;
    until("Claude Code's own turn ended", || {
        t.registry.own_turns("bg-own") == 1
    })
    .await;
    let parts = t.reply("bg-own", followup()).await;
    assert_eq!(error(&parts), None);
    assert_eq!(text(&parts), "COPPER-OTTER");
    assert!(!format!("{parts:?}").contains("OWN-TURN-REPORT"));
    t.close().await;
    check(&t.fake);
}

// A prompt sent while Claude Code's own turn runs waits for that turn's
// result before it is sent, then gets its own reply.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_prompt_sent_during_a_claude_started_turn_waits_for_it() {
    let _serial = serial();
    let t = Test::new(
        vec![
            guarded_startup(),
            turn_part(REC, "launch"),
            turn_part(REC, "next"),
            expect_interrupt(),
        ],
        pool(4),
        Timing::default(),
    );
    let run = t.launch("bg-wait").await;
    run.push_all(&part_replies(REC, "end")).await;
    let own = part_replies(REC, "own-turn");
    let at = own.iter().position(|m| m["type"] == "result").unwrap();
    run.push_all(&own[..at]).await;
    // Pushed is not yet read: until Telchar has read the turn's start, the
    // prompt would go out ahead of it, which is the racing case below
    // (#314).
    until("Claude Code's own turn runs", || {
        t.registry.own_turn_running("bg-wait")
    })
    .await;
    let s = t.stream("bg-wait", followup());
    let reply = tokio::spawn(collect(s));
    tokio::time::sleep(Duration::from_millis(300)).await;
    let users = run.users();
    assert_eq!(
        users.len(),
        1,
        "the prompt waits for Claude's turn: {users:?}"
    );
    run.push_all(&own[at..]).await;
    let parts = within("the reply finished", reply).await.unwrap();
    assert_eq!(text(&parts), "COPPER-OTTER");
    assert_eq!(run.users().len(), 2);
    t.close().await;
    check(&t.fake);
}

// Claude Code had already begun its own turn when Telchar's user message
// arrived: it finishes that turn first (unstamped), then answers Telchar's
// (stamped). Telchar's reply is the second.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_claude_started_turn_racing_the_prompt_is_not_its_reply() {
    let _serial = serial();
    let mut next = turn_part(REC, "next");
    let mut replies = part_replies(REC, "own-turn");
    replies.extend(next.replies);
    next.replies = replies;
    let t = Test::new(
        vec![
            guarded_startup(),
            turn_part(REC, "launch"),
            next,
            expect_interrupt(),
        ],
        pool(4),
        Timing::default(),
    );
    t.launch("bg-race").await;
    let parts = t.reply("bg-race", followup()).await;
    assert_eq!(error(&parts), None);
    assert_eq!(text(&parts), "COPPER-OTTER");
    assert_eq!(t.registry.own_turns("bg-race"), 1);
    t.close().await;
    check(&t.fake);
}

// ---------------------------------------------------------------------------
// Keeping the process alive

// The process runs on while the agent runs, through Claude Code's own
// turn on its report, and after both: a session's process has no idle
// limit (#257).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_process_outlives_its_background_agents() {
    let _serial = serial();
    let t = Test::new(
        vec![
            guarded_startup(),
            turn_part(REC, "launch"),
            expect_interrupt(),
        ],
        pool(4),
        short(),
    );
    let run = t.launch("bg-idle").await;
    tokio::time::sleep(LONG_IDLE).await;
    assert!(!run.closed.is_open(), "stopped under a running agent");
    assert_eq!(t.registry.live(), 1);
    run.push_all(&part_replies(REC, "end")).await;
    let own = part_replies(REC, "own-turn");
    let at = own.iter().position(|m| m["type"] == "result").unwrap();
    run.push_all(&own[..at]).await;
    tokio::time::sleep(LONG_IDLE).await;
    assert!(
        !run.closed.is_open(),
        "stopped under Claude Code's own turn"
    );
    run.push_all(&own[at..]).await;
    until("the agent ended", || {
        t.registry.agents("bg-idle").is_empty()
    })
    .await;
    tokio::time::sleep(LONG_IDLE).await;
    assert!(!run.closed.is_open(), "stopped once idle");
    assert_eq!(t.registry.live(), 1);
    t.close().await;
    check(&t.fake);
}

// A process with a background agent is never stopped for room: another
// session's request waits, then fails naming the session whose agents hold
// the slot. Once the agent ends, the next request makes room as before.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn eviction_skips_a_process_with_background_agents() {
    let _serial = serial();
    let b_turn = turn_part(REC, "next");
    let t = Test::new(
        vec![
            guarded_startup(),
            turn_part(REC, "launch"),
            expect_interrupt(), // A stopped for room once its agent ended
            guarded_startup(),
            b_turn,
            expect_interrupt(),
        ],
        pool(1),
        Timing {
            queue: Duration::from_millis(400),
            ..Timing::default()
        },
    );
    let run = t.launch("bg-evict-a").await;
    let failed = t.reply("bg-evict-b", vec![Message::user(FOLLOWUP)]).await;
    let e = error(&failed).unwrap();
    assert!(e.contains("claude_agent.max_processes"), "{e}");
    assert!(e.contains("bg-evict-a (1 background agent)"), "{e}");
    assert!(!run.closed.is_open());
    assert_eq!(t.fake.runs().len(), 1, "no process started for B");

    run.push_all(&part_replies(REC, "end")).await;
    until("the agent ended", || {
        t.registry.agents("bg-evict-a").is_empty()
    })
    .await;
    let parts = t.reply("bg-evict-b", vec![Message::user(FOLLOWUP)]).await;
    assert_eq!(error(&parts), None);
    assert!(run.closed.is_open(), "A was stopped for room");
    assert!(t.fake.peak() <= 1);
    t.close().await;
    check(&t.fake);
}

// Esc during a turn interrupts only the turn: Telchar declared the per-task
// stop, sends Claude Code's interrupt, and neither stops the process nor
// forgets the agent.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn esc_interrupts_the_turn_and_spares_the_agent() {
    let _serial = serial();
    let held = Gate::default();
    let next = turn_part(REC, "next").before_result(&held);
    let t = Test::new(
        vec![
            guarded_startup(),
            turn_part(REC, "launch"),
            next.clone(),
            expect_interrupt(), // Esc
            expect_interrupt(), // close
        ],
        pool(4),
        Timing::default(),
    );
    let run = t.launch("bg-esc").await;
    assert_eq!(run.initialize()["perTaskStopAffordance"], json!(true));
    let s = t.stream("bg-esc", followup());
    within("the turn started", next.started.wait()).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    drop(s);
    until("the interrupt was sent", || {
        !run.requests("interrupt").is_empty()
    })
    .await;
    held.open();
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(!run.closed.is_open());
    assert_eq!(t.registry.agents("bg-esc").len(), 1, "the agent runs on");
    assert!(run.requests("stop_task").is_empty());
    t.close().await;
    check(&t.fake);
}

// The per-task stop is declared only with Claude Code's own tools.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn only_own_tools_declare_the_per_task_stop() {
    let _serial = serial();
    let t = Test::new(
        vec![
            expect_startup(),
            claude_fake::expect_turn(),
            expect_interrupt(),
        ],
        pool(4),
        Timing::default(),
    );
    let req = t.request_with("bg-telchar-tools", vec![Message::user("hi")], false);
    let _ = within("the reply", collect(agent::stream_with(&t.registry, req))).await;
    assert!(t
        .fake
        .run(0)
        .initialize()
        .get("perTaskStopAffordance")
        .is_none());
    t.close().await;
    check(&t.fake);
}

// `stop_task` stops one agent; an id no running task has is refused
// without asking Claude Code. Closing the registry still stops the process
// (and its agents with it).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stop_task_stops_one_agent_and_close_still_stops_everything() {
    let _serial = serial();
    let t = Test::new(
        vec![
            guarded_startup(),
            turn_part(REC, "launch"),
            exchange_part(REC, "stop"),
            expect_interrupt(),
        ],
        pool(4),
        Timing::default(),
    );
    let run = t.launch("bg-stop").await;
    let e = t
        .registry
        .stop_task("bg-stop", "not-a-task")
        .await
        .unwrap_err();
    assert!(e.contains("No running Claude Code task"), "{e}");
    assert!(t.registry.stop_task("bg-nobody", AGENT).await.is_err());
    assert!(run.requests("stop_task").is_empty());
    within("stopped", t.registry.stop_task("bg-stop", AGENT))
        .await
        .unwrap();
    assert_eq!(run.requests("stop_task")[0]["request"]["task_id"], AGENT);
    // `task_updated` said killed, which already ends the agent; the
    // notification after it, stopped. They are applied one at a time, so
    // wait for the notification's status rather than for the agent to end
    // (#231).
    until("the agent's status became stopped", || {
        t.registry
            .tasks("bg-stop")
            .first()
            .is_some_and(|t| t.status.as_deref() == Some("stopped"))
    })
    .await;
    assert!(t.registry.agents("bg-stop").is_empty());
    assert_eq!(t.registry.tasks("bg-stop").len(), 1);
    t.close().await;
    assert!(run.closed.is_open());
    check(&t.fake);
}

// Closing with an agent still running stops the process all the same.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn close_stops_a_process_with_running_agents() {
    let _serial = serial();
    let t = Test::new(
        vec![
            guarded_startup(),
            turn_part(REC, "launch"),
            expect_interrupt(),
        ],
        pool(4),
        Timing::default(),
    );
    let run = t.launch("bg-close").await;
    t.close().await;
    assert!(run.closed.is_open());
    assert!(t.registry.agents("bg-close").is_empty());
    within(
        "every slot was given back",
        t.registry.live_until(|n| n == 0),
    )
    .await;
    check(&t.fake);
}

// ---------------------------------------------------------------------------
// Prompts between turns: the provider side

/// A relay that records what it was asked and answers `answer`.
struct Recorder {
    answer: relay::Answer,
    asked: Mutex<Vec<relay::Ask>>,
    questions: Mutex<Vec<relay::By>>,
    /// Dismiss questions rather than answer them.
    dismiss: bool,
}

impl Recorder {
    fn new(answer: relay::Answer) -> Arc<Recorder> {
        Arc::new(Recorder {
            answer,
            asked: Mutex::default(),
            questions: Mutex::default(),
            dismiss: false,
        })
    }

    fn dismissing(answer: relay::Answer) -> Arc<Recorder> {
        Arc::new(Recorder {
            dismiss: true,
            ..Arc::into_inner(Recorder::new(answer)).unwrap()
        })
    }

    fn by(&self) -> Vec<relay::By> {
        self.asked
            .lock()
            .unwrap()
            .iter()
            .map(|a| a.by.clone())
            .collect()
    }
}

fn agent_by(d: &str) -> relay::By {
    relay::By::Agent(d.to_string())
}

impl relay::Relay for Recorder {
    fn permission(&self, ask: &relay::Ask) -> relay::Answer {
        self.asked.lock().unwrap().push(ask.clone());
        self.answer.clone()
    }
    fn question(&self, _: &[relay::Question]) -> Option<Vec<Vec<String>>> {
        Some(vec![vec!["Yes".into()]])
    }
    fn questions_for(&self, by: &relay::By, qs: &[relay::Question]) -> relay::Asked {
        self.questions.lock().unwrap().push(by.clone());
        if self.dismiss {
            return relay::Asked::Dismissed;
        }
        relay::Asked::Answered(vec![vec![qs[0].options[0].0.clone()]])
    }
}

// A grant Claude Code holds for the session ("for this session", #257)
// lasts between turns: however long the session sits idle, its next turn
// runs in the process that holds it, never in a new one resuming without
// it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_session_grant_survives_between_turns() {
    let _serial = serial();
    let t = Test::new(
        vec![
            guarded_startup(),
            expect_turn(),
            turn("text", 1),
            expect_interrupt(), // close
        ],
        pool(4),
        short(),
    );
    let first = vec![Message::user("Remember COPPER-OTTER.")];
    let parts = t.reply("bg-grant", first.clone()).await;
    assert_eq!(error(&parts), None);
    assert_eq!(text(&parts), "COPPER-OTTER");
    let run = t.fake.run(0);
    let r = Recorder::new(relay::Answer::Session(None));
    let _reg = relay::register("bg-grant", r.clone());
    let grant = json!({"type": "control_request", "request_id": "grant-1", "request": {
        "subtype": "can_use_tool", "tool_name": "Bash", "tool_use_id": "toolu_grant",
        "input": {"command": "npm test"},
        "permission_suggestions": [{"type": "addRules",
            "rules": [{"toolName": "Bash", "ruleContent": "npm test:*"}],
            "behavior": "allow", "destination": "localSettings"}]}});
    let a = ask(&run, &grant).await;
    let granted = &a["response"]["updatedPermissions"][0];
    assert_eq!(granted["destination"], "session", "{a}");
    assert_eq!(granted["rules"][0]["ruleContent"], "npm test:*", "{a}");

    tokio::time::sleep(LONG_IDLE).await;
    assert!(!run.closed.is_open(), "stopped while idle");
    let mut next = first;
    next.push(Message {
        role: Role::Assistant,
        parts: vec![Part::text("COPPER-OTTER")],
    });
    next.push(Message::user(FOLLOWUP));
    let parts = t.reply("bg-grant", next).await;
    assert_eq!(error(&parts), None);
    assert_eq!(text(&parts), "COPPER-OTTER");
    // The process that took the grant took the next turn too.
    assert_eq!(t.fake.runs().len(), 1, "no new process");
    assert!(run.arg("--resume=").is_none());
    let received = run.received();
    let at = |f: &dyn Fn(&Value) -> bool| received.iter().position(f).unwrap();
    let granted_at = at(&|m| m["response"]["request_id"] == "grant-1");
    let users: Vec<usize> = received
        .iter()
        .enumerate()
        .filter(|(_, m)| m["type"] == "user")
        .map(|(i, _)| i)
        .collect();
    assert_eq!(users.len(), 2);
    assert!(users[0] < granted_at && granted_at < users[1]);
    t.close().await;
    check(&t.fake);
}

// With no front end holding the session, a background agent's prompt
// between turns is refused as nobody can answer now, without interrupting,
// and so is a forged agent id's and a question; another session's relay
// never answers it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn with_nobody_to_answer_a_background_prompt_is_refused_and_the_agent_goes_on() {
    let _serial = serial();
    let t = Test::new(
        vec![
            guarded_startup(),
            turn_part(REC, "launch"),
            expect_interrupt(),
        ],
        pool(4),
        Timing::default(),
    );
    let run = t.launch("bg-nobody").await;
    let other = Recorder::new(relay::Answer::Once(None));
    let _other = relay::register("bg-nobody-other", other.clone());
    for (name, id) in [("ask", "n-1"), ("forged", "n-2"), ("question", "n-3")] {
        let a = ask(&run, &request_in(name, id)).await;
        let r = &a["response"];
        assert_eq!(r["behavior"], "deny", "{name}: {a}");
        assert_eq!(r["interrupt"], false, "{name}: {a}");
        let want = if name == "question" {
            relay::NOBODY_NOW_QUESTION
        } else {
            relay::NOBODY_NOW
        };
        assert_eq!(r["message"], want, "{name}");
    }
    assert!(other.asked.lock().unwrap().is_empty());
    assert_eq!(t.registry.agents("bg-nobody").len(), 1);
    t.close().await;
    check(&t.fake);
}

// With a relay registered, a background agent's prompt between turns is
// relayed with its agent named; a forged id gets the plain heading; the
// question names the agent too.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_background_prompt_between_turns_is_relayed_naming_its_agent() {
    let _serial = serial();
    let t = Test::new(
        vec![
            guarded_startup(),
            turn_part(REC, "launch"),
            expect_interrupt(),
        ],
        pool(4),
        Timing::default(),
    );
    let run = t.launch("bg-relay").await;
    let r = Recorder::new(relay::Answer::Once(None));
    let reg = relay::register("bg-relay", r.clone());
    let a = ask(&run, &request_in("ask", "r-1")).await;
    assert_eq!(a["response"]["behavior"], "allow", "{a}");
    assert_eq!(
        a["response"]["updatedInput"]["command"],
        "cargo test -p parser"
    );
    let a = ask(&run, &request_in("forged", "r-2")).await;
    assert_eq!(a["response"]["behavior"], "allow");
    let a = ask(&run, &request_in("question", "r-3")).await;
    assert_eq!(
        a["response"]["updatedInput"]["answers"]["Should I also review the lexer?"],
        "Yes"
    );
    let asked = r.asked.lock().unwrap().clone();
    assert_eq!(asked[0].by, agent_by("Review the parser"));
    assert_eq!(asked[0].title, "Bash: cargo test -p parser");
    assert_eq!(
        asked[1].by,
        relay::By::Other,
        "a forged id gets no agent's name"
    );
    assert_eq!(
        r.questions.lock().unwrap().clone(),
        vec![agent_by("Review the parser")]
    );
    // Once the agent ended, its id is still no prompt of the turn on
    // screen's.
    run.push_all(&part_replies(REC, "end")).await;
    until("the agent ended", || {
        t.registry.agents("bg-relay").is_empty()
    })
    .await;
    ask(&run, &request_in("ask", "r-4")).await;
    assert_eq!(r.by()[2], agent_by("Review the parser"));
    // A relay that says nobody can answer: refused, not interrupted.
    drop(reg);
    let nobody = Recorder::new(relay::Answer::Nobody);
    let _reg = relay::register("bg-relay", nobody.clone());
    let a = ask(&run, &request_in("ask", "r-5")).await;
    assert_eq!(a["response"]["interrupt"], false);
    assert_eq!(a["response"]["message"], relay::NOBODY_NOW);
    t.close().await;
    check(&t.fake);
}

// The guard on the hosting files holds a background agent's write between
// turns, under bypassPermissions; its call of Telchar's own tool is refused
// at once rather than left waiting for a step.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_guard_and_telchars_tools_hold_between_turns() {
    let _serial = serial();
    let t = Test::new(
        vec![
            guarded_startup(),
            turn_part(REC, "launch"),
            expect_interrupt(),
        ],
        pool(4),
        Timing::default(),
    );
    let run = t.launch("bg-guard").await;
    let mut hook = request_in("hook", "h-1");
    hook["request"]["input"]["tool_input"]["file_path"] = json!(t.hosting());
    hook["request"]["input"]["cwd"] = json!(t.dir.path().join("work"));
    let a = ask(&run, &hook).await;
    let out = &a["response"]["hookSpecificOutput"];
    assert_eq!(out["permissionDecision"], "deny", "{a}");

    let started = std::time::Instant::now();
    let a = ask(&run, &request_in("telchar-tool", "h-2")).await;
    let out = &a["response"]["hookSpecificOutput"];
    assert_eq!(out["permissionDecision"], "deny", "{a}");
    assert_eq!(out["permissionDecisionReason"], registry::MAIN_ONLY);
    assert!(started.elapsed() < Duration::from_secs(5), "never waits");
    t.close().await;
    check(&t.fake);
}

// ---------------------------------------------------------------------------
// Edge and stress

// Agents starting and ending at random moments, with the spare and
// parked-turn times short: the process is never stopped, while one runs or
// after the last one ended.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn agents_starting_and_ending_never_stop_the_process() {
    let _serial = serial();
    let t = Test::new(
        vec![
            guarded_startup(),
            turn_part(REC, "launch"),
            expect_interrupt(),
        ],
        pool(4),
        short(),
    );
    let run = t.launch("bg-race-idle").await;
    let mut seed: u64 = 0x2545_F491_4F6C_DD1D;
    let mut next = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    for i in 0..25 {
        let id = format!("race-{i}");
        run.push(
            &json!({"type": "system", "subtype": "task_started", "task_id": id,
            "description": "race", "task_type": "local_agent", "is_backgrounded": true,
            "uuid": "u", "session_id": "s"}),
        )
        .await;
        tokio::time::sleep(Duration::from_millis(next() % 60)).await;
        assert!(!run.closed.is_open(), "stopped with agent {i} running");
        run.push(
            &json!({"type": "system", "subtype": "task_notification", "task_id": id,
            "status": "completed", "summary": "", "output_file": "", "uuid": "u",
            "session_id": "s"}),
        )
        .await;
        tokio::time::sleep(Duration::from_millis(next() % 10)).await;
        assert!(!run.closed.is_open(), "stopped after agent {i}");
    }
    assert!(!run.closed.is_open());
    run.push_all(&part_replies(REC, "end")).await;
    until("every agent ended", || {
        t.registry.agents("bg-race-idle").is_empty()
    })
    .await;
    tokio::time::sleep(LONG_IDLE).await;
    assert!(!run.closed.is_open(), "stopped once idle");
    t.close().await;
    check(&t.fake);
}

// Stress, bounded: three sessions, each with 60 background agents whose
// events (start, progress, a move to the background, end) arrive in random
// order, interleaved across sessions. Every count settles at zero and no
// session ever sees another's agents.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn many_agents_across_sessions_settle_without_mixing() {
    let _serial = serial();
    let mut script = Vec::new();
    for _ in 0..3 {
        script.push(guarded_startup());
        script.push(turn_part(REC, "launch"));
    }
    for _ in 0..3 {
        script.push(expect_interrupt());
    }
    let t = Test::new(script, pool(4), Timing::default());
    let sessions = ["bg-stress-0", "bg-stress-1", "bg-stress-2"];
    let mut runs = Vec::new();
    for s in sessions {
        runs.push(t.launch(s).await);
    }
    let mut seed: u64 = 0x9E37_79B9_7F4A_7C15;
    let mut next = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    // Each agent's events in order; agents interleaved at random.
    let mut queues: Vec<(usize, Vec<Value>)> = Vec::new();
    for (si, _) in sessions.iter().enumerate() {
        for i in 0..60 {
            let id = format!("s{si}-agent-{i}");
            let bg = next() % 2 == 0;
            let mut events = vec![json!({"type": "system", "subtype": "task_started",
                "task_id": id, "description": format!("agent {i}"), "task_type": "local_agent",
                "is_backgrounded": bg, "uuid": "u", "session_id": "s"})];
            events.push(
                json!({"type": "system", "subtype": "task_progress", "task_id": id,
                "usage": {"total_tokens": i, "tool_uses": 1, "duration_ms": 1},
                "uuid": "u", "session_id": "s"}),
            );
            if !bg {
                events.push(
                    json!({"type": "system", "subtype": "task_updated", "task_id": id,
                    "patch": {"is_backgrounded": true}, "uuid": "u", "session_id": "s"}),
                );
            }
            let status = ["completed", "failed", "stopped"][(next() % 3) as usize];
            events.push(
                json!({"type": "system", "subtype": "task_notification", "task_id": id,
                "status": status,
                "summary": "", "output_file": "", "uuid": "u", "session_id": "s"}),
            );
            events.reverse();
            queues.push((si, events));
        }
    }
    let mut peak = [0usize; 3];
    while !queues.is_empty() {
        let k = (next() as usize) % queues.len();
        let (si, ev) = &mut queues[k];
        let si = *si;
        runs[si].push(&ev.pop().unwrap()).await;
        if ev.is_empty() {
            queues.swap_remove(k);
        }
        if next() % 16 == 0 {
            for (i, s) in sessions.iter().enumerate() {
                let agents = t.registry.agents(s);
                peak[i] = peak[i].max(agents.len());
                let prefix = format!("s{i}-");
                assert!(
                    agents
                        .iter()
                        .all(|a| a.id == AGENT || a.id.starts_with(&prefix)),
                    "another session's agent in {s}"
                );
            }
        }
    }
    for (i, s) in sessions.iter().enumerate() {
        until("the stress agents ended", || {
            t.registry.agents(s).len() == 1 && t.registry.tasks(s).len() == 61
        })
        .await;
        assert!(peak[i] <= 61);
        runs[i].push_all(&part_replies(REC, "end")).await;
        until("the recorded agent ended", || {
            t.registry.agents(s).is_empty()
        })
        .await;
    }
    t.close().await;
    check(&t.fake);
}

// ---------------------------------------------------------------------------
// Prompts between turns: Telchar's session (Q2)

use telchar_core::config::{Config, Loaded};
use telchar_core::permission::{Asker, Reply};
use telchar_core::session::{Session, Sink};

fn data() -> &'static std::path::Path {
    static DATA: OnceLock<tempfile::TempDir> = OnceLock::new();
    DATA.get_or_init(|| tempfile::tempdir().unwrap()).path()
}

struct Env {
    dir: tempfile::TempDir,
    fake: Fake,
    _server: tokio::task::JoinHandle<()>,
}

/// The global registry over the fake (Telchar's session reaches Claude
/// Code through it).
fn start(script: Vec<Step>) -> Env {
    let dir = tempfile::tempdir().unwrap();
    let fake = Fake::new(script, true, &dir.path().join("claude"));
    let server = fake.serve(&dir.path().join("s"));
    std::env::set_var("XDG_DATA_HOME", data());
    std::env::set_var(agent::PATH_VAR, claude_fake::executable());
    std::env::set_var("CLAUDE_CONFIG_DIR", dir.path().join("claude"));
    std::env::set_var("FAKE_CLAUDE_SOCKET", dir.path().join("s"));
    std::env::set_var("HOME", dir.path().join("home"));
    std::env::set_var("TELCHAR_CONFIG_DIR", dir.path().join("config"));
    std::env::set_var("XDG_CONFIG_HOME", dir.path().join("config"));
    Env {
        dir,
        fake,
        _server: server,
    }
}

fn loaded(dir: &std::path::Path) -> Loaded {
    let config: Config =
        serde_json::from_value(json!({"model": "claude-agent/haiku", "snapshots": false})).unwrap();
    Loaded {
        config,
        files: vec![],
        root: dir.to_path_buf(),
        ..Default::default()
    }
}

async fn close_global() {
    within("the registry closed", agent::global().close()).await;
}

struct Asked {
    reply: Reply,
    titles: Mutex<Vec<String>>,
}

impl Asked {
    fn new(reply: Reply) -> Arc<Asked> {
        Arc::new(Asked {
            reply,
            titles: Mutex::default(),
        })
    }
    fn titles(&self) -> Vec<String> {
        self.titles.lock().unwrap().clone()
    }
}

impl Asker for Asked {
    fn ask(&self, req: &telchar_core::permission::Request) -> Reply {
        self.titles.lock().unwrap().push(req.title.clone());
        self.reply.clone()
    }
}

#[derive(Default)]
struct Seen(String);

impl Sink for Seen {
    fn text(&mut self, d: &str) {
        self.0.push_str(d);
    }
}

fn session(e: &Env, asker: Arc<dyn Asker>) -> Session {
    Session::new(
        &loaded(e.dir.path()),
        e.dir.path().to_path_buf(),
        options(),
        asker,
        None,
    )
    .unwrap()
}

async fn launch_in(s: &mut Session, fake: &Fake) -> Arc<Run> {
    let mut seen = Seen::default();
    within("the turn finished", s.prompt(FIRST, &mut seen))
        .await
        .unwrap();
    assert_eq!(seen.0, LAUNCHED);
    let run = fake.run(0);
    let id = s.id.clone();
    until("the agent is listed", || {
        agent::global().agents(&id).len() == 1
    })
    .await;
    assert_eq!(s.claude_agents().len(), 1);
    run
}

/// A session whose front end lets it go stops its agents first (item 4).
/// A session's script, and the gate that holds the stop of its process
/// once the session is let go (#257): until it opens, what the process ran
/// can still be read.
fn session_script() -> (Vec<Step>, Gate) {
    let stopping = Gate::default();
    (
        vec![
            guarded_startup(),
            turn_part(REC, "launch"),
            exchange_part(REC, "stop"),
            expect_interrupt().hold(&stopping),
        ],
        stopping,
    )
}

/// Let the session go, as its last front end does, and wait until its
/// agents were stopped and say why, and its process is being stopped.
async fn let_go(s: Session, run: &Run) {
    let id = s.id.clone();
    drop(s);
    until("the agent was stopped", || {
        !run.requests("stop_task").is_empty() && agent::global().agents(&id).is_empty()
    })
    .await;
    let tasks = agent::global().tasks(&id);
    assert_eq!(tasks[0].why.as_deref(), Some(registry::CLOSED_SESSION));
    until("its process is being stopped", || {
        !run.requests("interrupt").is_empty()
    })
    .await;
}

/// Let the process of a session let go stop, and wait until it did.
async fn gone(stopping: &Gate, run: &Run) {
    stopping.open();
    within("the process stopped", run.closed.wait()).await;
}

// Where nobody answers between turns (a headless agent's session in this
// stage, or any front end that doesn't say it answers), the session's relay
// refuses a background agent's prompt as nobody can answer now, without
// asking anyone and without interrupting.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_session_that_answers_nobody_between_turns_refuses() {
    let _serial = serial();
    let (script, stopping) = session_script();
    let e = start(script);
    let asker = Asked::new(Reply::Once(None));
    let mut s = session(&e, asker.clone());
    let run = launch_in(&mut s, &e.fake).await;
    let a = ask(&run, &request_in("ask", "q2-1")).await;
    assert_eq!(a["response"]["behavior"], "deny");
    assert_eq!(a["response"]["interrupt"], false);
    assert_eq!(a["response"]["message"], relay::NOBODY_NOW);
    let a = ask(&run, &request_in("question", "q2-2")).await;
    assert_eq!(a["response"]["message"], relay::NOBODY_NOW_QUESTION);
    assert!(asker.titles().is_empty(), "nobody was asked");
    let_go(s, &run).await;
    gone(&stopping, &run).await;
    close_global().await;
    check(&e.fake);
}

// A front end that answers between turns (the terminal UI, `serve`, an
// editor, `run`) is asked, with the agent named in the heading; a refusal
// never interrupts a background agent (Esc and a reasonless "no" included),
// and an asker that found nobody (no client, timed out) gets "Nobody can
// approve this now".
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_session_that_answers_between_turns_asks_naming_the_agent() {
    let _serial = serial();
    for (reply, behavior, interrupt, message) in [
        (Reply::Once(None), "allow", None, None),
        // Esc, an editor's cancel, or a "no" without a reason: the agent is
        // told no and goes on, never interrupted (item 5).
        (Reply::Reject(None), "deny", Some(false), None),
        (
            Reply::Reject(Some(telchar_core::permission::NO_CLIENT.into())),
            "deny",
            Some(false),
            Some(relay::NOBODY_NOW),
        ),
        (
            Reply::Reject(Some(telchar_core::remote::tap::timeout_reason(
                Duration::from_secs(1800),
            ))),
            "deny",
            Some(false),
            Some(relay::NOBODY_NOW),
        ),
    ] {
        let (script, stopping) = session_script();
        let e = start(script);
        let asker = Asked::new(reply.clone());
        let mut s = session(&e, asker.clone());
        s.answer_claude_between_turns();
        let run = launch_in(&mut s, &e.fake).await;
        let a = ask(&run, &request_in("ask", "q2-3")).await;
        let r = &a["response"];
        assert_eq!(r["behavior"], behavior, "{reply:?}: {a}");
        if let Some(i) = interrupt {
            assert_eq!(r["interrupt"], i, "{reply:?}");
        }
        if let Some(m) = message {
            assert_eq!(r["message"], m, "{reply:?}");
        }
        assert_eq!(
            asker.titles(),
            vec![
                "Background agent \"Review the parser\" asks: Bash: cargo test -p parser"
                    .to_string()
            ],
            "{reply:?}"
        );
        // A forged agent id is headed as any Claude Code prompt.
        ask(&run, &request_in("forged", "q2-4")).await;
        assert!(
            asker.titles()[1].starts_with(telchar_core::permission::CLAUDE_CODE_ASKS),
            "{:?}",
            asker.titles()
        );
        let_go(s, &run).await;
        gone(&stopping, &run).await;
        close_global().await;
        check(&e.fake);
    }
}

// The relay lasts as long as the front end holds the session: a rebuild
// that adopts the jobs handle (cancel, undo, a model switch) takes over the
// prompts, and letting the session go unregisters it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_relay_survives_a_rebuild_and_goes_with_the_session() {
    let _serial = serial();
    let (script, stopping) = session_script();
    let e = start(script);
    let first = Asked::new(Reply::Once(None));
    let mut s = session(&e, first.clone());
    s.answer_claude_between_turns();
    let run = launch_in(&mut s, &e.fake).await;
    let id = s.id.clone();
    let jobs = s.jobs();
    drop(s);
    // Still held by the front end's jobs handle.
    ask(&run, &request_in("ask", "rb-1")).await;
    assert_eq!(first.titles().len(), 1);

    let second = Asked::new(Reply::Once(None));
    let mut rebuilt = session(&e, second.clone());
    rebuilt.set_id(&id);
    rebuilt.adopt_jobs(jobs.clone());
    let a = ask(&run, &request_in("ask", "rb-2")).await;
    assert_eq!(a["response"]["behavior"], "allow");
    assert_eq!(second.titles().len(), 1, "the rebuilt session asks");
    assert_eq!(first.titles().len(), 1);

    assert!(
        run.requests("stop_task").is_empty(),
        "a rebuild stops nothing"
    );
    drop(jobs);
    let_go(rebuilt, &run).await;
    assert!(relay::get(&id).is_none(), "unregistered with the session");
    let a = ask(&run, &request_in("ask", "rb-3")).await;
    assert_eq!(a["response"]["message"], relay::NOBODY_NOW);
    gone(&stopping, &run).await;
    close_global().await;
    check(&e.fake);
}

// ---------------------------------------------------------------------------
// Review fixes (PR #209)

/// Wait until Claude Code's own turn (pushed so far) is running.
async fn own_turn_running(t: &Test, session: &str, run: &Run, upto: &str) {
    let own = part_replies(REC, upto);
    let at = own.iter().position(|m| m["type"] == "result").unwrap();
    run.push_all(&own[..at]).await;
    // The agent's end and the turn's first frames have been read.
    until("Claude Code's own turn runs", || {
        t.registry.agents(session).is_empty() && t.registry.own_turn_running(session)
    })
    .await;
    tokio::time::sleep(Duration::from_millis(100)).await;
}

// Item 1: a turn Claude Code started by itself calling one of Telchar's own
// tools (no agent_id) is refused at once rather than hung; its other
// prompts are headed as that turn's and, with a "no", never interrupt. The
// turn then ends and Telchar's next prompt is answered.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_claude_started_turns_telchar_tool_call_is_refused_at_once() {
    let _serial = serial();
    let t = Test::new(
        vec![
            guarded_startup(),
            turn_part(REC, "launch"),
            turn_part(REC, "next"),
            expect_interrupt(),
        ],
        pool(4),
        Timing::default(),
    );
    let run = t.launch("bg-own-tool").await;
    run.push_all(&part_replies(REC, "end")).await;
    let r = Recorder::new(relay::Answer::Deny(None));
    let _reg = relay::register("bg-own-tool", r.clone());
    let part = part_replies(REC, "own-telchar-tool");
    let at = part
        .iter()
        .position(|m| m["type"] == "control_request")
        .unwrap();
    run.push_all(&part[..at]).await;
    let started = std::time::Instant::now();
    let a = ask(&run, &request_in("own-telchar-tool", "own-1")).await;
    let out = &a["response"]["hookSpecificOutput"];
    assert_eq!(out["permissionDecision"], "deny", "{a}");
    assert_eq!(out["permissionDecisionReason"], registry::MAIN_ONLY);
    assert!(started.elapsed() < Duration::from_secs(5), "never waits");
    // Its permission prompt: headed as Claude Code's own turn, and a "no"
    // doesn't interrupt it.
    let mut perm = part
        .iter()
        .find(|m| m["request_id"] == "perm-own")
        .cloned()
        .unwrap();
    perm["request_id"] = json!("own-2");
    let a = ask(&run, &perm).await;
    assert_eq!(a["response"]["behavior"], "deny");
    assert_eq!(a["response"]["interrupt"], false, "{a}");
    assert_eq!(r.by(), vec![relay::By::Own]);
    let rest: Vec<Value> = part
        .iter()
        .filter(|m| m["type"] != "control_request")
        .skip(at)
        .cloned()
        .collect();
    run.push_all(&rest).await;
    until("Claude Code's own turn ended", || {
        t.registry.own_turns("bg-own-tool") == 1
    })
    .await;
    let parts = t.reply("bg-own-tool", followup()).await;
    assert_eq!(text(&parts), "COPPER-OTTER");
    t.close().await;
    check(&t.fake);
}

// Item 1, the race: Telchar's prompt is out but Claude Code's own turn runs
// first; that turn's Telchar tool call is refused at once, and Telchar's
// turn is answered after it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_telchar_tool_call_racing_telchars_prompt_is_refused() {
    let _serial = serial();
    let mut next = turn_part(REC, "next");
    let replies = std::mem::take(&mut next.replies);
    let t = Test::new(
        vec![
            guarded_startup(),
            turn_part(REC, "launch"),
            next,
            expect_interrupt(),
        ],
        pool(4),
        Timing::default(),
    );
    let run = t.launch("bg-race-tool").await;
    run.push_all(&part_replies(REC, "end")).await;
    let reply = tokio::spawn(collect(t.stream("bg-race-tool", followup())));
    until("Telchar's prompt was sent", || run.users().len() == 2).await;
    let part = part_replies(REC, "own-telchar-tool");
    let at = part
        .iter()
        .position(|m| m["type"] == "control_request")
        .unwrap();
    run.push_all(&part[..at]).await;
    let a = ask(&run, &request_in("own-telchar-tool", "race-1")).await;
    assert_eq!(
        a["response"]["hookSpecificOutput"]["permissionDecisionReason"],
        registry::MAIN_ONLY,
        "{a}"
    );
    let rest: Vec<Value> = part
        .iter()
        .filter(|m| m["type"] != "control_request")
        .skip(at)
        .cloned()
        .collect();
    run.push_all(&rest).await;
    run.push_all(&replies).await;
    let parts = within("the reply finished", reply).await.unwrap();
    assert_eq!(error(&parts), None);
    assert_eq!(text(&parts), "COPPER-OTTER");
    assert_eq!(t.registry.own_turns("bg-race-tool"), 1);
    t.close().await;
    check(&t.fake);
}

// Item 2: Esc on a prompt still waiting for Claude Code's own turn calls it
// off: it is never sent, and the next prompt is answered as usual.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn esc_while_waiting_for_a_claude_started_turn_sends_nothing() {
    let _serial = serial();
    let t = Test::new(
        vec![
            guarded_startup(),
            turn_part(REC, "launch"),
            turn_part(REC, "next"),
            expect_interrupt(),
        ],
        pool(4),
        Timing::default(),
    );
    let run = t.launch("bg-esc-wait").await;
    run.push_all(&part_replies(REC, "end")).await;
    own_turn_running(&t, "bg-esc-wait", &run, "own-turn").await;
    let s = t.stream("bg-esc-wait", followup());
    let waiting = tokio::spawn(collect(s));
    tokio::time::sleep(Duration::from_millis(200)).await;
    waiting.abort();
    let _ = waiting.await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(run.users().len(), 1, "the called-off prompt was never sent");
    assert!(run.requests("interrupt").is_empty(), "nothing to interrupt");
    let own = part_replies(REC, "own-turn");
    let at = own.iter().position(|m| m["type"] == "result").unwrap();
    run.push_all(&own[at..]).await;
    let parts = t.reply("bg-esc-wait", followup()).await;
    assert_eq!(text(&parts), "COPPER-OTTER");
    assert_eq!(run.users().len(), 2);
    t.close().await;
    check(&t.fake);
}

// Item 2: closing (quit, or the restart after /login) while a prompt waits
// for Claude Code's own turn doesn't hang on it, and sends nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn close_while_a_prompt_waits_for_a_claude_started_turn() {
    let _serial = serial();
    let t = Test::new(
        vec![
            guarded_startup(),
            turn_part(REC, "launch"),
            expect_interrupt(),
        ],
        pool(4),
        Timing::default(),
    );
    let run = t.launch("bg-close-wait").await;
    run.push_all(&part_replies(REC, "end")).await;
    own_turn_running(&t, "bg-close-wait", &run, "own-turn").await;
    let waiting = tokio::spawn(collect(t.stream("bg-close-wait", followup())));
    tokio::time::sleep(Duration::from_millis(200)).await;
    t.close().await;
    let parts = within("the waiting prompt ended", waiting).await.unwrap();
    assert_eq!(text(&parts), "", "no reply: {parts:?}");
    assert_eq!(run.users().len(), 1);
    assert!(run.closed.is_open());
    check(&t.fake);
}

// Item 3: Claude Code's own turn had begun when Telchar's prompt came and
// folded it in; only its result names Telchar's message (in
// `user_message_uuids`). That result ends Telchar's turn, with the whole
// turn as its reply, and the next prompt is answered as usual.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_claude_started_turn_that_folds_telchars_prompt_answers_it() {
    let _serial = serial();
    let t = Test::new(
        vec![
            guarded_startup(),
            turn_part(REC, "launch"),
            turn_part(REC, "fold"),
            turn_part(REC, "next"),
            expect_interrupt(),
        ],
        pool(4),
        Timing::default(),
    );
    t.launch("bg-fold").await;
    let parts = t.reply("bg-fold", followup()).await;
    assert_eq!(error(&parts), None);
    assert_eq!(
        text(&parts),
        "FOLDED-REPLY: the review found two bugs; the marker is COPPER-OTTER."
    );
    assert_eq!(t.registry.own_turns("bg-fold"), 1);
    let mut again = followup();
    again.push(Message {
        role: Role::Assistant,
        parts: vec![Part::text(text(&parts))],
    });
    again.push(Message::user(FOLLOWUP));
    let parts = t.reply("bg-fold", again).await;
    assert_eq!(text(&parts), "COPPER-OTTER");
    t.close().await;
    check(&t.fake);
}

// Nit (a): an agent the background agent started (nested, `parent_task_id`)
// asks as a background agent, under its own name; its Telchar tool call is
// refused at once; with nobody to answer it is refused without interrupt.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_nested_agent_asks_as_a_background_agent() {
    let _serial = serial();
    let t = Test::new(
        vec![
            guarded_startup(),
            turn_part(REC, "launch"),
            expect_interrupt(),
        ],
        pool(4),
        Timing::default(),
    );
    let run = t.launch("bg-nested").await;
    let part = part_replies(REC, "nested");
    run.push(&part[0]).await;
    until("the nested agent is known", || {
        t.registry.tasks("bg-nested").len() == 2
    })
    .await;
    let a = ask(&run, &request_in("nested", "nest-0")).await;
    assert_eq!(a["response"]["message"], relay::NOBODY_NOW);
    assert_eq!(a["response"]["interrupt"], false);
    let r = Recorder::new(relay::Answer::Deny(None));
    let _reg = relay::register("bg-nested", r.clone());
    let a = ask(&run, &request_in("nested", "nest-1")).await;
    assert_eq!(a["response"]["interrupt"], false, "{a}");
    assert_eq!(r.by(), vec![agent_by("Check the lexer")]);
    let mut hook = part
        .iter()
        .find(|m| m["request_id"] == "hook-nested")
        .cloned()
        .unwrap();
    hook["request_id"] = json!("nest-2");
    let a = ask(&run, &hook).await;
    assert_eq!(
        a["response"]["hookSpecificOutput"]["permissionDecisionReason"],
        registry::MAIN_ONLY
    );
    t.close().await;
    check(&t.fake);
}

// Item 5: a background agent's prompt refused by a person ("no" without a
// reason) or its questions dismissed never interrupt: the agent is told no
// and goes on.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn refusing_a_background_agent_never_interrupts() {
    let _serial = serial();
    let t = Test::new(
        vec![
            guarded_startup(),
            turn_part(REC, "launch"),
            expect_interrupt(),
        ],
        pool(4),
        Timing::default(),
    );
    let run = t.launch("bg-no").await;
    let r = Recorder::dismissing(relay::Answer::Deny(None));
    let _reg = relay::register("bg-no", r.clone());
    let a = ask(&run, &request_in("ask", "no-1")).await;
    assert_eq!(a["response"]["behavior"], "deny");
    assert_eq!(a["response"]["interrupt"], false, "{a}");
    let a = ask(&run, &request_in("question", "no-2")).await;
    assert_eq!(a["response"]["behavior"], "deny");
    assert_eq!(a["response"]["interrupt"], false, "{a}");
    assert_eq!(t.registry.agents("bg-no").len(), 1);
    t.close().await;
    check(&t.fake);
}

// Nit (e): once the process stopped, `tasks()` lists nothing, as
// `agents()`; nit (c) is in the task table's tests.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stopped_process_lists_no_tasks() {
    let _serial = serial();
    let t = Test::new(
        vec![
            guarded_startup(),
            turn_part(REC, "launch"),
            expect_interrupt(),
        ],
        pool(4),
        Timing::default(),
    );
    let run = t.launch("bg-gone").await;
    run.push_all(&part_replies(REC, "end")).await;
    assert!(!t.registry.tasks("bg-gone").is_empty());
    until("the agent ended", || {
        t.registry.agents("bg-gone").is_empty()
    })
    .await;
    within("the session closed", t.registry.session_closed("bg-gone")).await;
    within("the process stopped", run.closed.wait()).await;
    until("its tasks are gone", || {
        t.registry.tasks("bg-gone").is_empty()
    })
    .await;
    assert!(t.registry.agents("bg-gone").is_empty());
    assert!(t.registry.stop_task("bg-gone", AGENT).await.is_err());
    t.close().await;
    check(&t.fake);
}

// Item 4: letting the session go (its last front end closed) stops its
// agents with `stop_task`, noting why, then its process (#257).
// A session another session's relay serves isn't touched.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn closing_the_session_stops_its_agents() {
    let _serial = serial();
    let (script, stopping) = session_script();
    let e = start(script);
    let asker = Asked::new(Reply::Once(None));
    let mut s = session(&e, asker.clone());
    s.answer_claude_between_turns();
    let run = launch_in(&mut s, &e.fake).await;
    let id = s.id.clone();
    let_go(s, &run).await;
    // The notification after `task_updated`'s killed says stopped (#390).
    until("the agent's end was reported", || {
        agent::global()
            .tasks(&id)
            .first()
            .is_some_and(|k| k.summary.as_deref() == Some("Stopped by the user."))
    })
    .await;
    let task = agent::global().tasks(&id)[0].clone();
    assert_eq!(task.status.as_deref(), Some("stopped"));
    assert_eq!(run.requests("stop_task")[0]["request"]["task_id"], AGENT);
    // Then its process stops too (#257), the reason in the log.
    gone(&stopping, &run).await;
    let log =
        std::fs::read_to_string(agent::global().io().storage.join(registry::PROCESS_LOG)).unwrap();
    assert!(
        log.contains(&format!(
            "session={id} pid={} stopped: session closed",
            run.pid
        )),
        "{log}"
    );
    close_global().await;
    check(&e.fake);
}

// ---------------------------------------------------------------------------
// Stage 3: showing agents, stopping them, the leaving questions and Q6

impl Test {
    /// A request like [`Test::request`] with system prompt `system`: another
    /// agent's, which needs a new process (Q6).
    fn request_sys(
        &self,
        session: &str,
        messages: Vec<Message>,
        system: &str,
    ) -> registry::Request {
        let mut options = serde_json::Map::new();
        options.insert(
            agent::DIRECTORY_OPTION.into(),
            json!(self.dir.path().join("work")),
        );
        options.insert(agent::TOOLS_OPTION.into(), json!(agent::OWN_TOOLS));
        options.insert(agent::PROTECTED_OPTION.into(), json!([self.hosting()]));
        // The agent's role is part of Claude Code's system prompt.
        options.insert(agent::AGENT_OPTION.into(), json!(system));
        let req = Request {
            model: "haiku".into(),
            system: "You are a concise test assistant.".into(),
            messages,
            options: telchar_ai::Options::from_map(options),
            headers: vec![
                (agent::SESSION_HEADER.to_string(), session.to_string()),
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
}

/// A background shell's `task_started`: listed, never an agent.
fn shell_started(id: &str) -> Value {
    json!({"type": "system", "subtype": "task_started", "task_id": id,
           "description": "npm run dev", "task_type": "local_bash",
           "is_backgrounded": true, "session_id": "s", "uuid": format!("u-{id}")})
}

// The panel's ctrl+d and a device's stop (`stop_agent`): a running agent is
// stopped with `stop_task` and the reason recorded; an id that's unknown,
// a background shell's, or another session's agent is refused without
// asking Claude Code; once ended, it says so.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stopping_one_agent_records_why_and_refuses_anything_else() {
    use registry::AgentStop;
    let _serial = serial();
    let t = Test::new(
        vec![
            guarded_startup(),
            turn_part(REC, "launch"),
            exchange_part(REC, "stop"),
            expect_interrupt(),
        ],
        pool(4),
        Timing::default(),
    );
    let run = t.launch("bg-s3-stop").await;
    run.push(&shell_started("bash-1")).await;
    until("the shell is listed", || {
        t.registry.tasks("bg-s3-stop").len() == 2
    })
    .await;
    for (session, id) in [
        ("bg-s3-stop", "no-such-task"),
        ("bg-s3-stop", "bash-1"),
        ("bg-s3-other", AGENT),
        ("bg-s3-stop", "../../etc"),
        ("bg-s3-stop", ""),
    ] {
        let r = t.registry.stop_agent(session, id, "x").await;
        assert_eq!(r, Ok(AgentStop::Unknown), "{session} {id}");
    }
    assert!(run.requests("stop_task").is_empty());
    let r = within(
        "stopped",
        t.registry
            .stop_agent("bg-s3-stop", AGENT, registry::STOPPED_HERE),
    )
    .await;
    assert_eq!(r, Ok(AgentStop::Stopped));
    assert_eq!(run.requests("stop_task")[0]["request"]["task_id"], AGENT);
    until("the agent ended", || {
        t.registry.agents("bg-s3-stop").is_empty()
    })
    .await;
    let task = t
        .registry
        .tasks("bg-s3-stop")
        .into_iter()
        .find(|k| k.id == AGENT)
        .unwrap();
    assert_eq!(task.why.as_deref(), Some(registry::STOPPED_HERE));
    assert_eq!(
        t.registry.stop_agent("bg-s3-stop", AGENT, "x").await,
        Ok(AgentStop::Ended)
    );
    assert_eq!(run.requests("stop_task").len(), 1);
    t.close().await;
    check(&t.fake);
}

// Q3: going ahead with leaving stops every agent with `stop_task`, each
// noted why first; a session with none asks Claude Code nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn leaving_stops_each_agent_noting_why() {
    let _serial = serial();
    let t = Test::new(
        vec![
            guarded_startup(),
            turn_part(REC, "launch"),
            exchange_part(REC, "stop"),
            expect_interrupt(),
        ],
        pool(4),
        Timing::default(),
    );
    let run = t.launch("bg-s3-leave").await;
    assert_eq!(t.registry.stop_agents("bg-s3-none", "x").await, 0);
    t.registry
        .note_agents("bg-s3-leave", registry::CLOSED_SESSION);
    assert_eq!(
        t.registry.agents("bg-s3-leave")[0].why.as_deref(),
        Some(registry::CLOSED_SESSION),
        "noted before the stop is even sent"
    );
    let n = within(
        "stopped",
        t.registry
            .stop_agents("bg-s3-leave", registry::CLOSED_SESSION),
    )
    .await;
    assert_eq!(n, 1);
    // `task_updated` said killed, which already ends the agent; the
    // notification after it, stopped. They are applied one at a time, so
    // wait for the notification rather than for the agent to end (#390,
    // as #231).
    until("the agent's end was reported", || {
        t.registry
            .tasks("bg-s3-leave")
            .first()
            .is_some_and(|k| k.summary.as_deref() == Some("Stopped by the user."))
    })
    .await;
    assert!(t.registry.agents("bg-s3-leave").is_empty());
    assert_eq!(run.requests("stop_task").len(), 1);
    assert_eq!(
        t.registry.tasks("bg-s3-leave")[0].status.as_deref(),
        Some("stopped")
    );
    t.close().await;
    check(&t.fake);
}

// Q6, elsewhere than the terminal: a change that needs a new process (the
// system prompt of another agent) keeps the current process while a
// background agent runs, saying so once; the reply comes from that same
// process, and the agent goes on.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_restart_waits_for_the_agents() {
    let _serial = serial();
    let t = Test::new(
        vec![
            guarded_startup(),
            turn_part(REC, "launch"),
            turn_part(REC, "next"),
            expect_interrupt(),
        ],
        pool(4),
        Timing::default(),
    );
    let run = t.launch("bg-s3-q6").await;
    assert_eq!(t.registry.take_deferred("bg-s3-q6"), None);
    let r = t.request_sys("bg-s3-q6", followup(), "You are the plan agent.");
    let parts = within(
        "the reply finished",
        collect(agent::stream_with(&t.registry, r)),
    )
    .await;
    assert_eq!(error(&parts), None);
    assert_eq!(text(&parts), "COPPER-OTTER");
    assert_eq!(t.fake.runs().len(), 1, "the process was kept");
    assert!(!run.closed.is_open());
    assert_eq!(t.registry.agents("bg-s3-q6").len(), 1, "the agent goes on");
    let n = t.registry.take_deferred("bg-s3-q6").expect("said why");
    assert!(
        n.contains("1 background agent") && n.contains("once they end"),
        "{n}"
    );
    assert_eq!(t.registry.take_deferred("bg-s3-q6"), None, "said once");
    assert!(run.requests("stop_task").is_empty());
    t.close().await;
    check(&t.fake);
}

// Q6 in the terminal, agreed: the agents stop (noted why) and the change
// restarts Claude Code at the next request, though the stop's end may not
// have been read yet.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_agreed_restart_stops_the_agents_and_restarts() {
    let _serial = serial();
    let t = Test::new(
        vec![
            guarded_startup(),
            turn_part(REC, "launch"),
            exchange_part(REC, "stop"),
            expect_interrupt(),
            guarded_startup(),
            turn_part(REC, "next"),
            expect_interrupt(),
        ],
        pool(4),
        Timing::default(),
    );
    let run = t.launch("bg-s3-q6b").await;
    within("agreed", t.registry.allow_restart("bg-s3-q6b")).await;
    assert_eq!(run.requests("stop_task").len(), 1);
    let r = t.request_sys("bg-s3-q6b", followup(), "You are the plan agent.");
    let parts = within(
        "the reply finished",
        collect(agent::stream_with(&t.registry, r)),
    )
    .await;
    assert_eq!(error(&parts), None);
    assert_eq!(t.fake.runs().len(), 2, "a new process");
    within("the old one stopped", run.closed.wait()).await;
    assert_eq!(t.registry.take_deferred("bg-s3-q6b"), None);
    t.close().await;
    check(&t.fake);
}

// `telchar session list` reads what runs from the session database: the
// process holding the session records each running agent there, removes
// it when it ends, and clears them all when the session is let go.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn running_agents_are_recorded_for_session_list() {
    let _serial = serial();
    let t = Test::new(
        vec![
            guarded_startup(),
            turn_part(REC, "launch"),
            expect_interrupt(),
        ],
        pool(4),
        Timing::default(),
    );
    let db = Arc::new(telchar_core::store::Store::open(&t.dir.path().join("t.db")).unwrap());
    let rec = telchar_core::claude_agents::Recorder::start_in(
        "bg-s3-rows",
        db.clone(),
        t.registry.clone(),
    )
    .unwrap();
    let rows = |db: &telchar_core::store::Store| telchar_core::claude_agents::recorded(db);
    assert!(rows(&db).is_empty());
    let run = t.launch("bg-s3-rows").await;
    until("the agent is recorded", || rows(&db).len() == 1).await;
    let r = &rows(&db)[0];
    assert_eq!(
        (r.session_id.as_str(), r.task_id.as_str()),
        ("bg-s3-rows", AGENT)
    );
    assert_eq!(r.description, "Review the parser");
    assert_eq!(r.holder, telchar_core::claude_agents::this_holder());
    run.push(&shell_started("bash-2")).await;
    run.push_all(&part_replies(REC, "end")).await;
    until("its row is gone", || rows(&db).is_empty()).await;
    drop(rec);
    assert!(rows(&db).is_empty());
    t.close().await;
    check(&t.fake);
}

// Letting the session go clears its rows while the agent still runs, and
// nothing the recorder was writing puts them back: churn many recorders
// whose writes race their drop, and every one ends cleared.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn letting_go_clears_rows_and_no_write_puts_them_back() {
    let _serial = serial();
    let t = Test::new(
        vec![
            guarded_startup(),
            turn_part(REC, "launch"),
            expect_interrupt(),
        ],
        pool(4),
        Timing::default(),
    );
    let db = Arc::new(telchar_core::store::Store::open(&t.dir.path().join("t.db")).unwrap());
    let rows = |db: &telchar_core::store::Store| telchar_core::claude_agents::recorded(db);
    let _run = t.launch("bg-s3-race").await;
    let rec = telchar_core::claude_agents::Recorder::start_in(
        "bg-s3-race",
        db.clone(),
        t.registry.clone(),
    )
    .unwrap();
    until("the agent is recorded", || rows(&db).len() == 1).await;
    drop(rec);
    until("cleared on letting go", || rows(&db).is_empty()).await;
    // Bounded stress: 50 recorders dropped as soon as (or before) their
    // first write starts.
    for i in 0..50u64 {
        let rec = telchar_core::claude_agents::Recorder::start_in(
            "bg-s3-race",
            db.clone(),
            t.registry.clone(),
        )
        .unwrap();
        if i % 2 == 0 {
            tokio::task::yield_now().await;
        }
        drop(rec);
    }
    until("cleared after the churn", || rows(&db).is_empty()).await;
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    assert!(rows(&db).is_empty(), "no late write restored a row");
    t.close().await;
    check(&t.fake);
}

/// A device's view of the test registry.
struct Source(Registry);

impl telchar_core::remote::tap::AgentSource for Source {
    fn tasks(&self, session: &str) -> Vec<agent::tasks::Task> {
        self.0.tasks(session)
    }
    fn changes(&self, session: &str) -> tokio::sync::watch::Receiver<u64> {
        self.0.wake(session)
    }
    fn stop<'a>(
        &'a self,
        session: &'a str,
        id: &'a str,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<registry::AgentStop, String>> + Send + 'a>,
    > {
        Box::pin(self.0.stop_agent(session, id, registry::STOPPED_REMOTE))
    }
}

// The phone's list and stop, answered from the registry over the fake: the
// running agent with its progress, not the background shell; another
// session lists nothing; an unknown or shell id is 404; a stop of the
// agent asks Claude Code and records a device stopped it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_phone_lists_and_stops_agents_from_the_registry() {
    use telchar_core::remote::tap::{agents_answer, Command};
    let _serial = serial();
    let t = Test::new(
        vec![
            guarded_startup(),
            turn_part(REC, "launch"),
            exchange_part(REC, "stop"),
            expect_interrupt(),
        ],
        pool(4),
        Timing::default(),
    );
    let run = t.launch("bg-s3-phone").await;
    run.push(&shell_started("bash-3")).await;
    run.push_all(&part_replies(REC, "progress")).await;
    until("progress", || {
        t.registry.agents("bg-s3-phone")[0].tokens == 9800
    })
    .await;
    let src = Source(t.registry.clone());
    let list = agents_answer(&src, "bg-s3-phone", &Command::Agents)
        .await
        .unwrap();
    let a = list.as_array().unwrap();
    assert_eq!(a.len(), 1, "{list}");
    assert_eq!(a[0]["id"], AGENT);
    assert_eq!(a[0]["description"], "Review the parser");
    assert_eq!(a[0]["type"], "general-purpose");
    assert_eq!(a[0]["tokens"], 9800);
    assert_eq!(a[0]["tool_uses"], 7);
    assert_eq!(a[0]["last_tool"], "Bash");
    assert!(a[0]["started"].as_u64().unwrap() > 0);
    let other = agents_answer(&src, "bg-s3-elsewhere", &Command::Agents)
        .await
        .unwrap();
    assert_eq!(other, json!([]));
    for id in ["bash-3", "nope"] {
        let e = agents_answer(&src, "bg-s3-phone", &Command::StopAgent(id.into()))
            .await
            .unwrap_err();
        assert_eq!(e.status, 404, "{id}");
    }
    let e = agents_answer(&src, "bg-s3-elsewhere", &Command::StopAgent(AGENT.into()))
        .await
        .unwrap_err();
    assert_eq!(e.status, 404);
    assert!(run.requests("stop_task").is_empty());
    let ok = agents_answer(&src, "bg-s3-phone", &Command::StopAgent(AGENT.into()))
        .await
        .unwrap();
    assert_eq!(ok, json!({"stopped": true}));
    until("the agent ended", || {
        t.registry.agents("bg-s3-phone").is_empty()
    })
    .await;
    assert_eq!(
        t.registry.tasks("bg-s3-phone")[0].why.as_deref(),
        Some(registry::STOPPED_REMOTE)
    );
    let again = agents_answer(&src, "bg-s3-phone", &Command::StopAgent(AGENT.into()))
        .await
        .unwrap();
    assert_eq!(again, json!({"stopped": false}));
    t.close().await;
    check(&t.fake);
}

/// `followup()`, its reply and one more prompt.
fn followup_again(prompt: &str) -> Vec<Message> {
    let mut m = followup();
    m.push(Message {
        role: Role::Assistant,
        parts: vec![Part::text("COPPER-OTTER")],
    });
    m.push(Message::user(prompt));
    m
}

// Q6, elsewhere than the terminal: the held change applies at the first
// request after the agents end, with a new process (the old one stopped).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_held_change_applies_at_the_first_request_after_the_agents_end() {
    let _serial = serial();
    let t = Test::new(
        vec![
            guarded_startup(),
            turn_part(REC, "launch"),
            turn_part(REC, "next"),
            expect_interrupt(),
            guarded_startup(),
            turn_part(REC, "next"),
            expect_interrupt(),
        ],
        pool(4),
        Timing::default(),
    );
    let run = t.launch("bg-s3-q6c").await;
    let held = t.request_sys("bg-s3-q6c", followup(), "You are the plan agent.");
    let parts = within("held", collect(agent::stream_with(&t.registry, held))).await;
    assert_eq!(error(&parts), None);
    assert_eq!(t.fake.runs().len(), 1, "held while the agent runs");
    assert!(t.registry.take_deferred("bg-s3-q6c").is_some());
    run.push_all(&part_replies(REC, "end")).await;
    until("the agent ended", || {
        t.registry.agents("bg-s3-q6c").is_empty()
    })
    .await;
    let next = t.request_sys(
        "bg-s3-q6c",
        followup_again("Anything else?"),
        "You are the plan agent.",
    );
    let parts = within("applied", collect(agent::stream_with(&t.registry, next))).await;
    assert_eq!(error(&parts), None);
    assert_eq!(t.fake.runs().len(), 2, "the change took a new process");
    within("the old one stopped", run.closed.wait()).await;
    assert_eq!(t.registry.take_deferred("bg-s3-q6c"), None, "nothing stale");
    t.close().await;
    check(&t.fake);
}

// Q6: a held change taken back (the next request matches the process
// again) drops its notice if not yet shown, and a later held change says
// so again.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_held_change_taken_back_is_said_again_next_time() {
    let _serial = serial();
    let t = Test::new(
        vec![
            guarded_startup(),
            turn_part(REC, "launch"),
            turn_part(REC, "next"),
            turn_part(REC, "next"),
            turn_part(REC, "next"),
            expect_interrupt(),
        ],
        pool(4),
        Timing::default(),
    );
    let run = t.launch("bg-s3-q6d").await;
    let plan = "You are the plan agent.";
    let r = t.request_sys("bg-s3-q6d", followup(), plan);
    assert_eq!(
        error(&within("held", collect(agent::stream_with(&t.registry, r))).await),
        None
    );
    // Taken back before the notice was shown: dropped.
    let r = t.request("bg-s3-q6d", followup_again("Back to building."));
    assert_eq!(
        error(&within("back", collect(agent::stream_with(&t.registry, r))).await),
        None
    );
    assert_eq!(t.registry.take_deferred("bg-s3-q6d"), None, "dropped");
    // Held again: said again.
    let mut m = followup_again("Back to building.");
    m.push(Message {
        role: Role::Assistant,
        parts: vec![Part::text("COPPER-OTTER")],
    });
    m.push(Message::user("Plan it after all."));
    let r = t.request_sys("bg-s3-q6d", m, plan);
    assert_eq!(
        error(&within("again", collect(agent::stream_with(&t.registry, r))).await),
        None
    );
    assert!(
        t.registry.take_deferred("bg-s3-q6d").is_some(),
        "said again"
    );
    assert_eq!(t.fake.runs().len(), 1, "one process throughout");
    assert!(run.requests("stop_task").is_empty());
    t.close().await;
    check(&t.fake);
}

// ---------------------------------------------------------------------------
// A history change while background agents run (#212, D109 Q6)

/// What an undo or a compaction leaves: a history Claude's saved session
/// doesn't start with, so the request would start a new Claude session.
fn rewritten() -> Vec<Message> {
    vec![Message::user(FOLLOWUP)]
}

// #212: a request whose history changed (here a compaction's, which starts
// a new Claude session) while a background agent runs neither stops Claude
// Code nor the agent: the registry says it's held, and the process, the
// agent and nothing else go on.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_history_change_never_stops_running_agents_unasked() {
    let _serial = serial();
    let t = Test::new(
        vec![
            guarded_startup(),
            turn_part(REC, "launch"),
            expect_interrupt(),
        ],
        pool(4),
        Timing::default(),
    );
    let run = t.launch("bg-212").await;
    let parts = t.reply("bg-212", rewritten()).await;
    assert!(
        error(&parts).is_some_and(|e| e.contains(registry::HISTORY_HELD)),
        "{parts:?}"
    );
    assert_eq!(t.fake.runs().len(), 1, "no new process");
    assert!(!run.closed.is_open(), "Claude Code was stopped");
    assert_eq!(t.registry.agents("bg-212").len(), 1, "the agent goes on");
    assert!(run.requests("stop_task").is_empty());
    assert_eq!(run.users().len(), 1, "nothing was sent");
    t.close().await;
    check(&t.fake);
}

fn held(parts: &Parts) -> bool {
    error(parts).is_some_and(|e| e.contains(registry::HISTORY_HELD))
}

// #212: an undo (Telchar's history drops the last turn, so Claude's saved
// session must be branched) is held too while the agent runs.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_undo_is_held_while_agents_run() {
    let _serial = serial();
    let t = Test::new(
        vec![
            guarded_startup(),
            turn_part(REC, "launch"),
            turn_part(REC, "next"),
            expect_interrupt(),
        ],
        pool(4),
        Timing::default(),
    );
    let run = t.launch("bg-212u").await;
    let parts = t.reply("bg-212u", followup()).await;
    assert_eq!(text(&parts), "COPPER-OTTER");
    // The last turn undone, another prompt instead.
    let mut undone = followup();
    undone.pop();
    undone.push(Message::user("Something else instead."));
    let parts = t.reply("bg-212u", undone).await;
    assert!(held(&parts), "{parts:?}");
    assert!(!run.closed.is_open());
    assert_eq!(t.fake.runs().len(), 1);
    assert_eq!(t.registry.agents("bg-212u").len(), 1);
    assert_eq!(run.users().len(), 2, "nothing more was sent");
    t.close().await;
    check(&t.fake);
}

// #212 in the terminal, agreed: the agents stop, each noted "Claude Code
// restarted for a change", and the history change then takes a new
// process at once, though the stop's report is still expected.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_agreed_history_change_stops_the_agents_with_the_reason() {
    let _serial = serial();
    let t = Test::new(
        vec![
            guarded_startup(),
            turn_part(REC, "launch"),
            exchange_part(REC, "stop"),
            expect_interrupt(),
            guarded_startup(),
            turn_part(REC, "next"),
            expect_interrupt(),
        ],
        pool(4),
        Timing::default(),
    );
    let run = t.launch("bg-212a").await;
    within("agreed", t.registry.allow_restart("bg-212a")).await;
    until("the agent stopped", || {
        t.registry.agents("bg-212a").is_empty()
    })
    .await;
    let task = &t.registry.tasks("bg-212a")[0];
    assert_eq!(task.why.as_deref(), Some(registry::STOPPED_RESTART));
    assert!(t.registry.settling("bg-212a"), "its report is expected");
    let parts = t.reply("bg-212a", rewritten()).await;
    assert_eq!(error(&parts), None);
    assert_eq!(text(&parts), "COPPER-OTTER");
    assert_eq!(t.fake.runs().len(), 2, "a new process");
    within("the old one stopped", run.closed.wait()).await;
    t.close().await;
    check(&t.fake);
}

// Once the agent ended and Claude Code's own turn with its report did too,
// a history change takes a new process as before #212.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_history_change_after_the_agents_end_goes_ahead() {
    let _serial = serial();
    let t = Test::new(
        vec![
            guarded_startup(),
            turn_part(REC, "launch"),
            expect_interrupt(),
            guarded_startup(),
            turn_part(REC, "next"),
            expect_interrupt(),
        ],
        pool(4),
        Timing::default(),
    );
    let run = t.launch("bg-212e").await;
    run.push_all(&part_replies(REC, "end")).await;
    // Between the agent's end and the turn its report starts: still held.
    until("the agent ended", || {
        t.registry.agents("bg-212e").is_empty()
    })
    .await;
    let parts = t.reply("bg-212e", rewritten()).await;
    assert!(held(&parts), "the report's turn is expected: {parts:?}");
    run.push_all(&part_replies(REC, "own-turn")).await;
    until("Claude Code's own turn ended", || {
        t.registry.own_turns("bg-212e") == 1
    })
    .await;
    assert!(!t.registry.settling("bg-212e"));
    let parts = t.reply("bg-212e", rewritten()).await;
    assert_eq!(error(&parts), None);
    assert_eq!(text(&parts), "COPPER-OTTER");
    assert_eq!(t.fake.runs().len(), 2);
    t.close().await;
    check(&t.fake);
}

// Only background agents and workflows hold a history change: a background
// shell (a dev server, which may never end) doesn't, as for eviction and
// `telchar run` (D109).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_background_shell_never_holds_a_history_change() {
    let _serial = serial();
    let t = Test::new(
        vec![
            guarded_startup(),
            turn_part(REC, "launch"),
            expect_interrupt(),
            guarded_startup(),
            turn_part(REC, "next"),
            expect_interrupt(),
        ],
        pool(4),
        Timing::default(),
    );
    let run = t.launch("bg-212s").await;
    run.push_all(&part_replies(REC, "end")).await;
    run.push_all(&part_replies(REC, "own-turn")).await;
    run.push(
        &json!({"type": "system", "subtype": "task_started", "task_id": "sh1",
        "description": "npm run dev", "task_type": "local_bash",
        "tool_use_id": "toolu_sh1", "is_backgrounded": true}),
    )
    .await;
    until("the shell is listed", || {
        t.registry
            .tasks("bg-212s")
            .iter()
            .any(|t| t.id == "sh1" && t.running)
    })
    .await;
    until("settled", || !t.registry.settling("bg-212s")).await;
    let parts = t.reply("bg-212s", rewritten()).await;
    assert_eq!(error(&parts), None);
    assert_eq!(t.fake.runs().len(), 2);
    t.close().await;
    check(&t.fake);
}

// New input after what Claude saw is never held: the agent's process
// answers it, and the agent goes on (the regression guard on the hold).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn new_input_is_never_held_by_running_agents() {
    let _serial = serial();
    let t = Test::new(
        vec![
            guarded_startup(),
            turn_part(REC, "launch"),
            turn_part(REC, "next"),
            expect_interrupt(),
        ],
        pool(4),
        Timing::default(),
    );
    let run = t.launch("bg-212n").await;
    let parts = t.reply("bg-212n", followup()).await;
    assert_eq!(error(&parts), None);
    assert_eq!(text(&parts), "COPPER-OTTER");
    assert_eq!(t.fake.runs().len(), 1);
    assert!(!run.closed.is_open());
    assert_eq!(t.registry.agents("bg-212n").len(), 1);
    t.close().await;
    check(&t.fake);
}

// What a held history change says: the agents counted and named, a name
// Claude Code's model wrote kept to one line; and what a change that
// couldn't wait says it stopped.
#[test]
fn the_history_notices_count_and_stay_on_one_line() {
    let mut table = agent::tasks::Table::default();
    for (id, d) in [("a", "Review\nthe parser"), ("b", "Check the lexer")] {
        table.apply(
            &json!({"type": "system", "subtype": "task_started", "task_id": id,
            "description": d, "task_type": "local_agent", "tool_use_id": format!("toolu_{id}"),
            "is_backgrounded": true}),
        );
    }
    let agents: Vec<_> = table.all().into_iter().filter(|t| t.holds()).collect();
    let n = registry::history_wait_notice(&agents);
    assert!(
        n.starts_with(
            "waiting for 2 background agents: \"Review the parser\", \"Check the lexer\". "
        ),
        "{n}"
    );
    assert!(!n.contains('\n'));
    assert!(
        registry::history_wait_notice(&agents[..1]).starts_with("waiting for 1 background agent: ")
    );
    assert_eq!(
        registry::history_stopped_notice(1),
        "stopped 1 background agent: the compaction after Claude Code rejected the prompt as too long needs a new Claude Code process to go on"
    );
    assert!(registry::history_stopped_notice(2).starts_with("stopped 2 background agents: "));
    // A long name is cut to 60 characters, controls never pass.
    let mut long = agents[0].clone();
    long.description = format!("{}\x1b[2J", "x".repeat(200));
    let n = registry::history_wait_notice(&[long]);
    assert!(n.contains(&format!("\"{}…\"", "x".repeat(60))), "{n}");
    assert!(!n.contains('\x1b'));
}

// #212: an agent started after the terminal's user agreed (before any
// shown turn) isn't covered either: the next history change is held, and
// the stop's notes stay on the agreed agent only.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_agreement_covers_only_the_agents_it_saw() {
    let _serial = serial();
    let t = Test::new(
        vec![
            guarded_startup(),
            turn_part(REC, "launch"),
            exchange_part(REC, "stop"),
            expect_interrupt(),
        ],
        pool(4),
        Timing::default(),
    );
    let run = t.launch("bg-212p").await;
    within("agreed", t.registry.allow_restart("bg-212p")).await;
    run.push(
        &json!({"type": "system", "subtype": "task_started", "task_id": "late",
        "description": "Started later", "task_type": "local_agent",
        "tool_use_id": "toolu_late", "is_backgrounded": true}),
    )
    .await;
    until("the late agent runs", || {
        t.registry.agents("bg-212p").iter().any(|a| a.id == "late")
    })
    .await;
    let parts = t.reply("bg-212p", rewritten()).await;
    assert!(held(&parts), "{parts:?}");
    assert!(!run.closed.is_open());
    let late = t
        .registry
        .tasks("bg-212p")
        .into_iter()
        .find(|t| t.id == "late")
        .unwrap();
    assert!(late.running && late.why.is_none(), "{late:?}");
    t.close().await;
    check(&t.fake);
}

// ---------------------------------------------------------------------------
// Prompts Claude Code withdraws (#203)

/// Claude Code withdrawing control request `id`.
fn cancel_of(id: &str) -> Value {
    json!({"type": "control_cancel_request", "request_id": id})
}

/// Telchar's answers to control request `id` so far.
fn answers_to(run: &Run, id: &str) -> usize {
    run.received()
        .iter()
        .filter(|m| m["type"] == "control_response" && m["response"]["request_id"] == id)
        .count()
}

/// No answer to `id` comes within a while.
async fn never_answered(run: &Run, id: &str) {
    assert_eq!(
        run.answer(id, Duration::from_millis(500)).await,
        None,
        "{id} was answered"
    );
}

/// A relay that shows each prompt until Claude Code withdraws it, then
/// answers anyway (a person answering the stale prompt late), or closes it
/// (`late: false`).
struct Holding {
    late: bool,
    shown: std::sync::atomic::AtomicUsize,
    withdrawn: std::sync::atomic::AtomicUsize,
}

impl Holding {
    fn new(late: bool) -> Arc<Holding> {
        Arc::new(Holding {
            late,
            shown: Default::default(),
            withdrawn: Default::default(),
        })
    }
    fn shown(&self) -> usize {
        self.shown.load(std::sync::atomic::Ordering::SeqCst)
    }
    fn withdrawn(&self) -> usize {
        self.withdrawn.load(std::sync::atomic::Ordering::SeqCst)
    }
    /// Wait (blocking) until `cancel` fires; false if it never does.
    fn hold(&self, cancel: &relay::Cancel) -> bool {
        use std::sync::atomic::Ordering;
        self.shown.fetch_add(1, Ordering::SeqCst);
        let start = std::time::Instant::now();
        while !cancel.is_cancelled() {
            if start.elapsed() > DEADLINE {
                return false;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        self.withdrawn.fetch_add(1, Ordering::SeqCst);
        true
    }
}

impl relay::Relay for Holding {
    fn permission(&self, _: &relay::Ask) -> relay::Answer {
        relay::Answer::Once(None)
    }
    fn question(&self, qs: &[relay::Question]) -> Option<Vec<Vec<String>>> {
        Some(vec![vec![qs[0].options[0].0.clone()]])
    }
    fn permission_until(&self, _: &relay::Ask, cancel: &relay::Cancel) -> Option<relay::Answer> {
        if !self.hold(cancel) {
            return Some(relay::Answer::Deny(None));
        }
        self.late.then_some(relay::Answer::Once(None))
    }
    fn questions_until(
        &self,
        _: &relay::By,
        qs: &[relay::Question],
        cancel: &relay::Cancel,
    ) -> Option<relay::Asked> {
        if !self.hold(cancel) {
            return Some(relay::Asked::Dismissed);
        }
        self.late
            .then(|| relay::Asked::Answered(vec![vec![qs[0].options[0].0.clone()]]))
    }
}

// A background agent's prompt and question that Claude Code withdraws
// while they show are closed, and never answered: not when the relay
// closes them, and not when someone answers them late. A cancel for an id
// that isn't open (unknown, or withdrawn already) changes nothing, and the
// next prompt is answered as before.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_prompt_claude_code_withdraws_is_closed_and_never_answered() {
    let _serial = serial();
    let t = Test::new(
        vec![
            guarded_startup(),
            turn_part(REC, "launch"),
            expect_interrupt(),
        ],
        pool(4),
        Timing::default(),
    );
    let run = t.launch("bg-withdraw").await;
    for late in [false, true] {
        let r = Holding::new(late);
        let reg = relay::register("bg-withdraw", r.clone());
        for (n, (part, id)) in [
            ("ask", format!("w-{late}-1")),
            ("question", format!("w-{late}-2")),
        ]
        .into_iter()
        .enumerate()
        {
            run.push(&request_in(part, &id)).await;
            until("the prompt shows", || r.shown() == n + 1).await;
            run.push(&cancel_of(&id)).await;
            until("the prompt was withdrawn", || r.withdrawn() == n + 1).await;
            never_answered(&run, &id).await;
            // Withdrawn again, or an id never sent: nothing.
            run.push(&cancel_of(&id)).await;
            run.push(&cancel_of("no-such-request")).await;
        }
        drop(reg);
    }
    // Still answering: a prompt nobody withdraws gets its answer.
    let r = Recorder::new(relay::Answer::Once(None));
    let _reg = relay::register("bg-withdraw", r.clone());
    let a = ask(&run, &request_in("ask", "w-after")).await;
    assert_eq!(a["response"]["behavior"], "allow", "{a}");
    assert_eq!(answers_to(&run, "w-after"), 1);
    // A cancel after the answer changes nothing either.
    run.push(&cancel_of("w-after")).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(answers_to(&run, "w-after"), 1);
    assert_eq!(t.registry.agents("bg-withdraw").len(), 1);
    t.close().await;
    check(&t.fake);
}

/// A relay that answers `once` after `delay`, noting for each prompt (by
/// its command) whether Claude Code had withdrawn it by then.
struct Noting {
    delay: Duration,
    seen: Mutex<Vec<(String, bool)>>,
}

impl Noting {
    fn new(delay: Duration) -> Arc<Noting> {
        Arc::new(Noting {
            delay,
            seen: Mutex::default(),
        })
    }
    fn seen(&self) -> Vec<(String, bool)> {
        self.seen.lock().unwrap().clone()
    }
}

impl relay::Relay for Noting {
    fn permission(&self, _: &relay::Ask) -> relay::Answer {
        relay::Answer::Once(None)
    }
    fn question(&self, _: &[relay::Question]) -> Option<Vec<Vec<String>>> {
        None
    }
    fn permission_until(&self, ask: &relay::Ask, cancel: &relay::Cancel) -> Option<relay::Answer> {
        std::thread::sleep(self.delay);
        let id = ask.input["command"]
            .as_str()
            .unwrap_or_default()
            .to_string();
        self.seen.lock().unwrap().push((id, cancel.is_cancelled()));
        Some(relay::Answer::Once(None))
    }
}

/// A background agent's prompt with its own request id, its command the
/// id too, so a relay can tell them apart.
fn ask_with_id(id: &str) -> Value {
    let mut m = request_in("ask", id);
    m["request"]["input"]["command"] = json!(id);
    m
}

// A cancel racing the answer: a request whose cancel won (the relay saw it
// withdrawn) is never answered, and none is answered twice. Withdrawn
// before the relay answers, it's never answered at all; prompts nobody
// withdrew are all answered.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_cancel_racing_an_answer_answers_at_most_once() {
    let _serial = serial();
    let t = Test::new(
        vec![
            guarded_startup(),
            turn_part(REC, "launch"),
            expect_interrupt(),
        ],
        pool(4),
        Timing::default(),
    );
    let run = t.launch("bg-race").await;
    for (round, delay) in [(0, Duration::ZERO), (1, Duration::from_millis(300))] {
        let r = Noting::new(delay);
        let reg = relay::register("bg-race", r.clone());
        let ids: Vec<String> = (0..24).map(|i| format!("race-{round}-{i}")).collect();
        for (i, id) in ids.iter().enumerate() {
            run.push(&ask_with_id(id)).await;
            // Every other one withdrawn at once, racing the relay's answer.
            if i % 2 == 0 {
                run.push(&cancel_of(id)).await;
            }
        }
        for (i, id) in ids.iter().enumerate() {
            if i % 2 == 1 {
                assert!(run.answer(id, DEADLINE).await.is_some(), "{id}");
            }
        }
        // A prompt withdrawn before it reached the relay never shows;
        // the rest have answered (or not) after the relay's delay.
        tokio::time::sleep(delay + Duration::from_millis(300)).await;
        assert!(r.seen().len() >= ids.len() / 2);
        for (id, cancelled) in r.seen() {
            let n = answers_to(&run, &id);
            assert!(n <= 1, "{id} answered twice");
            if cancelled {
                assert_eq!(n, 0, "{id}: its cancel won, yet it was answered");
            }
        }
        if delay > Duration::ZERO {
            for (i, id) in ids.iter().enumerate() {
                if i % 2 == 0 {
                    assert_eq!(answers_to(&run, id), 0, "{id} withdrawn, yet answered");
                }
            }
        }
        drop(reg);
    }
    t.close().await;
    check(&t.fake);
}

// Claude Code exiting while its prompt shows: nobody is left to answer it,
// so it closes wherever it shows, as if withdrawn.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_prompt_closes_when_claude_code_exits() {
    let _serial = serial();
    let t = Test::new(
        vec![guarded_startup(), turn_part(REC, "launch")],
        pool(4),
        Timing::default(),
    );
    let run = t.launch("bg-exit").await;
    let r = Holding::new(false);
    let _reg = relay::register("bg-exit", r.clone());
    run.push(&request_in("ask", "exit-1")).await;
    until("the prompt shows", || r.shown() == 1).await;
    assert_eq!(r.withdrawn(), 0);
    run.exit(1).await;
    until("the prompt closed", || r.withdrawn() == 1).await;
    t.close().await;
    check(&t.fake);
}

/// The front end's side of a relayed prompt, as the terminal's is: it
/// waits for its race, noting who settled it, or until released, then
/// answers `once`.
#[derive(Default)]
struct Racing {
    shown: Mutex<Vec<String>>,
    closed_by: Mutex<Vec<telchar_core::race::Answerer>>,
    release: std::sync::atomic::AtomicBool,
}

impl Racing {
    fn shown(&self) -> usize {
        self.shown.lock().unwrap().len()
    }
    fn closed_by(&self) -> Vec<telchar_core::race::Answerer> {
        self.closed_by.lock().unwrap().clone()
    }
    fn release(&self) {
        self.release
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }
}

impl Asker for Racing {
    fn ask(&self, _: &telchar_core::permission::Request) -> Reply {
        unreachable!("a relayed prompt is asked racing")
    }
    fn ask_racing(
        &self,
        req: &telchar_core::permission::Request,
        _by: Option<&str>,
        race: &telchar_core::race::Race<Reply>,
    ) -> Option<Reply> {
        self.shown.lock().unwrap().push(req.title.clone());
        let start = std::time::Instant::now();
        while start.elapsed() < DEADLINE {
            if let Some((_, by)) = race.wait(Duration::from_millis(5)) {
                self.closed_by.lock().unwrap().push(by);
                return None;
            }
            if self.release.load(std::sync::atomic::Ordering::SeqCst) {
                return Some(Reply::Once(None));
            }
        }
        Some(Reply::Reject(None))
    }
}

// Telchar's session: of two background prompts waiting between turns, the
// one Claude Code withdraws is closed where it shows (its race won by
// "withdrawn", Claude Code) and nothing goes back for it; the other still
// waits, and its answer goes back as before.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_session_closes_a_prompt_claude_code_withdraws() {
    let _serial = serial();
    let (script, stopping) = session_script();
    let e = start(script);
    let asker = Arc::new(Racing::default());
    let mut s = session(&e, asker.clone());
    s.answer_claude_between_turns();
    let run = launch_in(&mut s, &e.fake).await;
    run.push(&request_in("ask", "sw-1")).await;
    run.push(&request_in("ask", "sw-2")).await;
    until("both prompts wait", || asker.shown() == 2).await;
    run.push(&cancel_of("sw-2")).await;
    until("the withdrawn prompt closed", || {
        asker.closed_by().len() == 1
    })
    .await;
    let by = &asker.closed_by()[0];
    assert!(by.is_withdrawn(), "{by:?}");
    assert_eq!(by.name, "Claude Code");
    never_answered(&run, "sw-2").await;
    assert_eq!(answers_to(&run, "sw-1"), 0, "the other still waits");
    asker.release();
    let a = run.answer("sw-1", DEADLINE).await.expect("answered");
    assert_eq!(a["response"]["behavior"], "allow", "{a}");
    assert_eq!(answers_to(&run, "sw-2"), 0);
    let_go(s, &run).await;
    gone(&stopping, &run).await;
    close_global().await;
    check(&e.fake);
}

// ---------------------------------------------------------------------------
// A withdrawal racing the terminal's answer (#238)

/// What the test tells a [`Claiming`] asker to do next.
enum Move {
    /// Answer `once`, settling the race as the terminal does.
    Claim,
    /// Hand the answer back (or `None`, if the claim lost).
    Return,
}

/// One prompt a [`Claiming`] asker shows: its title, its race, and where
/// the test steers it. `told` gets what the asker told its user: true for
/// "answered", false for the withdrawn notice (when its claim lost, or
/// when its answer was taken back afterwards).
struct Showing {
    title: String,
    race: telchar_core::race::Race<Reply>,
    steps: std::sync::mpsc::Sender<Move>,
    told: tokio::sync::mpsc::UnboundedReceiver<bool>,
}

/// The terminal's side of a prompt, as `telchar run`'s and the TUI's
/// are: its answer settles the race itself, one a withdrawal beat tells
/// its user so, and so does one taken back after it was given. The test
/// decides when it answers and when the answer goes back, so each
/// interleaving is exact, not timed.
struct Claiming(Mutex<tokio::sync::mpsc::UnboundedSender<Showing>>);

impl Claiming {
    fn new() -> (Arc<Claiming>, tokio::sync::mpsc::UnboundedReceiver<Showing>) {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        (Arc::new(Claiming(Mutex::new(tx))), rx)
    }
}

impl Asker for Claiming {
    fn ask(&self, _: &telchar_core::permission::Request) -> Reply {
        unreachable!("a relayed prompt is asked racing")
    }
    fn ask_racing(
        &self,
        req: &telchar_core::permission::Request,
        _by: Option<&str>,
        race: &telchar_core::race::Race<Reply>,
    ) -> Option<Reply> {
        let (steps, rx) = std::sync::mpsc::channel();
        let (told_tx, told) = tokio::sync::mpsc::unbounded_channel();
        let showing = Showing {
            title: req.title.clone(),
            race: race.clone(),
            steps,
            told,
        };
        if self.0.lock().unwrap().send(showing).is_err() {
            return None;
        }
        let mut claimed = None;
        while let Ok(step) = rx.recv_timeout(DEADLINE) {
            match step {
                Move::Claim => {
                    let won =
                        race.settle(Reply::Once(None), telchar_core::race::Answerer::terminal());
                    let _ = told_tx.send(won);
                    let told = told_tx.clone();
                    race.on_revoked(move |_| {
                        let _ = told.send(false);
                    });
                    claimed = Some(won);
                }
                Move::Return => return claimed.unwrap_or(false).then_some(Reply::Once(None)),
            }
        }
        None
    }
}

impl Showing {
    /// Answer it; what the asker told its user.
    async fn claim(&mut self) -> bool {
        self.steps.send(Move::Claim).unwrap();
        self.told_next().await
    }
    /// What the asker told its user next.
    async fn told_next(&mut self) -> bool {
        within("the asker told its user", self.told.recv())
            .await
            .unwrap()
    }
    /// Let the answer go back.
    fn give_back(&self) {
        self.steps.send(Move::Return).unwrap();
    }
}

/// The next prompt the asker shows, which must be `id`'s.
async fn showing(rx: &mut tokio::sync::mpsc::UnboundedReceiver<Showing>, id: &str) -> Showing {
    let s = within("the prompt shows", rx.recv()).await.unwrap();
    assert!(s.title.contains(id), "{} is not {id}'s", s.title);
    s
}

/// Push a prompt and answer it at once; it must be answered "allow". It
/// also shows that every line pushed before it was read.
async fn probe(run: &Run, rx: &mut tokio::sync::mpsc::UnboundedReceiver<Showing>, id: &str) {
    run.push(&ask_with_id(id)).await;
    let mut p = showing(rx, id).await;
    assert!(p.claim().await);
    p.give_back();
    let a = run
        .answer(id, DEADLINE)
        .await
        .expect("the probe was answered");
    assert_eq!(a["response"]["behavior"], "allow", "{a}");
}

// #238: Claude Code's `control_cancel_request` against the terminal's
// answer, in each order, through Telchar's session and the process layer.
// A cancel read before the answer is sent always wins.
// - Withdrawn before the answer: the prompt closes (its race won by
//   "withdrawn"), the late answer loses and the asker says it was
//   withdrawn, and nothing goes back.
// - Withdrawn after the asker settled its answer (and said "answered"),
//   before it went back: the asker is told afterwards that it was
//   withdrawn, and nothing goes back.
// - Withdrawn after the answer went back: nothing changes, and the asker
//   is told nothing more.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_withdrawal_before_the_answer_is_sent_always_wins_and_says_so() {
    let _serial = serial();
    let (script, stopping) = session_script();
    let e = start(script);
    let (asker, mut shown) = Claiming::new();
    let mut s = session(&e, asker.clone());
    s.answer_claude_between_turns();
    let run = launch_in(&mut s, &e.fake).await;

    // Before the answer.
    run.push(&ask_with_id("cr-before")).await;
    let mut p = showing(&mut shown, "cr-before").await;
    run.push(&cancel_of("cr-before")).await;
    until("the prompt was withdrawn", || {
        p.race.won().is_some_and(|(_, by)| by.is_withdrawn())
    })
    .await;
    assert!(!p.claim().await, "the asker says it was withdrawn");
    p.give_back();

    // Between settling the answer and sending it.
    run.push(&ask_with_id("cr-between")).await;
    let mut p = showing(&mut shown, "cr-between").await;
    assert!(p.claim().await, "the asker said it was answered");
    run.push(&cancel_of("cr-between")).await;
    assert!(!p.told_next().await, "then that it was withdrawn");
    assert_eq!(
        p.race.revoked(),
        Some(telchar_core::race::Answerer::withdrawn("Claude Code"))
    );
    p.give_back();

    // After the answer went back.
    run.push(&ask_with_id("cr-after")).await;
    let mut p = showing(&mut shown, "cr-after").await;
    assert!(p.claim().await);
    p.give_back();
    let a = run.answer("cr-after", DEADLINE).await.expect("answered");
    assert_eq!(a["response"]["behavior"], "allow", "{a}");
    run.push(&cancel_of("cr-after")).await;
    // Read in order: once the probe is answered, the cancel was handled,
    // and both withdrawn prompts were taken off the list long before.
    probe(&run, &mut shown, "cr-probe").await;
    assert!(p.told.try_recv().is_err(), "told nothing more");
    assert_eq!(p.race.revoked(), None);

    for (id, n) in [("cr-before", 0), ("cr-between", 0), ("cr-after", 1)] {
        assert_eq!(answers_to(&run, id), n, "{id}");
    }
    let_go(s, &run).await;
    gone(&stopping, &run).await;
    close_global().await;
    check(&e.fake);
}

// D119: `/compact` after a history change while a background agent runs
// would need a new process: it's refused in its own words, with nothing
// sent or stopped.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn slash_compact_after_a_history_change_waits_for_the_agents() {
    let _serial = serial();
    let t = Test::new(
        vec![
            guarded_startup(),
            turn_part(REC, "launch"),
            expect_interrupt(),
        ],
        pool(4),
        Timing::default(),
    );
    let run = t.launch("bg-compact-held").await;
    let mut command = t.request("bg-compact-held", vec![Message::user("Something else.")]);
    command.command = Some(agent::COMPACT_COMMAND.into());
    let parts = within(
        "the refusal",
        collect(agent::stream_with(&t.registry, command)),
    )
    .await;
    let e = error(&parts).unwrap_or_default();
    assert!(e.contains(registry::COMMAND_HELD), "{e}");
    assert_eq!(run.users().len(), 1, "nothing sent");
    assert!(run.requests("stop_task").is_empty());
    assert!(!run.closed.is_open());
    assert_eq!(t.registry.agents("bg-compact-held").len(), 1);
    t.close().await;
    check(&t.fake);
}
