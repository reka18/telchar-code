//! The turn Claude Code starts by itself when a background agent ends (D109,
//! stage 2), against the fake `claude` (see `claude_fake`) driven through
//! the `background-agent` recording: adopted as a resumed turn shown live,
//! the agent's report recorded in Telchar's history before its reply (read
//! from Claude Code's transcript) so the next request continues Claude's
//! session, a turn nobody showed kept for the next front end, a report
//! Claude Code folded into Telchar's own turn recorded after its reply, and
//! one-shot callers (`telchar run`, a headless agent's request) waiting for
//! the agents with the request open.
//!
//! No real `claude`, config, home, keychain or launchd: every test runs in
//! its own temporary folder. Tests share the process-wide relay map and the
//! global registry's environment, so they run one at a time.

mod claude_fake;
mod plugin_support;

use claude_fake::{
    exchange_part, expect_interrupt, expect_startup, part_replies, part_transcript, turn_part,
    Fake, Run, Step,
};
use futures_util::StreamExt;
use plugin_support::{options, serial};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;
use telchar_ai::claude_agent::{
    self as agent, registry, relay, report, Io, Pool, Registry, Timing,
};
use telchar_ai::{Error, Event, Message, Part, Protocol, Provider, Request, Role};
use telchar_core::config::{Config, Loaded};
use telchar_core::permission::{Asker, Reply};
use telchar_core::session::{IdleWake, Session, Sink};

const REC: &str = "background-agent";
const AGENT: &str = "a7f3c2e9b1d4e6f8";
const DEADLINE: Duration = Duration::from_secs(30);
const FIRST: &str = "Review the parser in the background, then tell me what it found.";
const LAUNCHED: &str = "Started the review in the background.";
const FOLLOWUP: &str = "What was the marker? Reply only with it.";
const OWN: &str = "OWN-TURN-REPORT: the background review found two bugs in the parser.";
const OWN_REPLY_UUID: &str = "00000000-0000-4000-8000-000000000035";
const REPORT_UUID: &str = "00000000-0000-4000-8000-000000000090";
const HEADING: &str = "background agent \"Review the parser\" finished";

async fn within<T>(what: &str, f: impl std::future::Future<Output = T>) -> T {
    tokio::time::timeout(DEADLINE, f)
        .await
        .unwrap_or_else(|_| panic!("{what} within {DEADLINE:?}"))
}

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

/// Claude Code's copy of the agent's report, as its transcript keeps it.
fn transcript_report() -> Value {
    part_transcript(REC, "report").remove(0)
}

fn transcript_text() -> String {
    transcript_report()["message"]["content"]
        .as_str()
        .unwrap()
        .to_string()
}

/// The agent ends, Claude Code queues its report (in its transcript only)
/// and runs its own turn with it.
async fn agent_ends_and_claude_answers(run: &Run) {
    run.push_all(&part_replies(REC, "end")).await;
    run.note(&transcript_report());
    run.push_all(&part_replies(REC, "own-turn")).await;
}

/// A second background agent, started beside the recorded one.
fn second_agent(id: &str) -> Value {
    let mut m = part_replies(REC, "launch")
        .into_iter()
        .find(|m| m["subtype"] == "task_started")
        .unwrap();
    m["task_id"] = json!(id);
    m["tool_use_id"] = json!(format!("toolu_{id}"));
    m["description"] = json!(format!("Agent {id}"));
    m
}

fn second_end(id: &str) -> Value {
    let mut m = part_replies(REC, "end")
        .into_iter()
        .find(|m| m["subtype"] == "task_notification")
        .unwrap();
    m["task_id"] = json!(id);
    m["tool_use_id"] = json!(format!("toolu_{id}"));
    m["summary"] = json!(format!("{id} is done"));
    m
}

// ---------------------------------------------------------------------------
// The registry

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

fn pool() -> Pool {
    Pool {
        prewarm: false,
        spare: 0,
        max_processes: 4,
    }
}

impl Test {
    fn new(script: Vec<Step>, timing: Timing) -> Test {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("work")).unwrap();
        let fake = Fake::new(script, false, &dir.path().join("claude"));
        let server = fake.serve(&dir.path().join("s"));
        let registry = Registry::with_pool(io_for(dir.path()), timing, pool());
        Test {
            dir,
            fake,
            registry,
            _server: server,
        }
    }

    fn request(&self, session: &str, messages: Vec<Message>, adopt: bool) -> registry::Request {
        let mut options = serde_json::Map::new();
        options.insert(
            agent::DIRECTORY_OPTION.into(),
            json!(self.dir.path().join("work")),
        );
        options.insert(agent::TOOLS_OPTION.into(), json!(agent::OWN_TOOLS));
        let hosting = self.dir.path().join("hosting.json").display().to_string();
        options.insert(agent::PROTECTED_OPTION.into(), json!([hosting]));
        if adopt {
            options.insert(agent::ADOPT_OPTION.into(), json!(true));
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

    async fn reply(&self, session: &str, messages: Vec<Message>) -> Parts {
        let s = agent::stream_with(&self.registry, self.request(session, messages, false));
        within("the reply finished", collect(s)).await
    }

    async fn adopt(&self, session: &str, messages: Vec<Message>) -> Parts {
        let s = agent::stream_with(&self.registry, self.request(session, messages, true));
        within("the shown turn finished", collect(s)).await
    }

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

fn assistant(t: &str) -> Message {
    Message {
        role: Role::Assistant,
        parts: vec![Part::text(t)],
    }
}

fn launched() -> Vec<Message> {
    vec![Message::user(FIRST), assistant(LAUNCHED)]
}

/// What the request Telchar sent last asked of Claude Code, as text.
fn last_sent(run: &Run) -> String {
    run.users().last().unwrap()["message"]["content"].to_string()
}

// The registry shows Claude Code's own turn: nothing is sent, its reply is
// read from the first message, its report comes with Claude Code's own copy
// and transcript id, and the record maps both, so the next request
// continues Claude's session with only the new message.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_adopted_turn_is_read_and_recorded_so_the_next_request_continues() {
    let _serial = serial();
    let t = Test::new(
        vec![
            guarded_startup(),
            turn_part(REC, "launch"),
            turn_part(REC, "next"),
            expect_interrupt(),
        ],
        Timing::default(),
    );
    let run = t.launch("ad-1").await;
    agent_ends_and_claude_answers(&run).await;
    until("Claude Code's turn waits", || {
        t.registry.turn_waiting("ad-1")
    })
    .await;
    let reports = t.registry.adoptable("ad-1").await.unwrap();
    assert_eq!(reports.len(), 1);
    assert_eq!(reports[0].task_id, AGENT);
    assert_eq!(reports[0].heading(), HEADING);
    assert_eq!(reports[0].text(), transcript_text());
    assert_eq!(reports[0].claude_uuid.as_deref(), Some(REPORT_UUID));
    let mut history = launched();
    history.push(report::message(&reports));
    let parts = t.adopt("ad-1", history.clone()).await;
    assert_eq!(error(&parts), None);
    assert_eq!(text(&parts), OWN);
    assert_eq!(run.users().len(), 1, "nothing was sent");
    assert!(!t.registry.turn_waiting("ad-1"));
    let rec = t.registry.records().get("ad-1").unwrap();
    let h = rec.history.unwrap();
    assert_eq!(h.len(), 4, "{h:?}");
    assert_eq!(h[2].claude_message_id.as_deref(), Some(REPORT_UUID));
    assert_eq!(h[3].claude_message_id.as_deref(), Some(OWN_REPLY_UUID));
    // The next request continues: only the new message goes out, on the
    // same process.
    history.push(assistant(OWN));
    history.push(Message::user(FOLLOWUP));
    let parts = t.reply("ad-1", history).await;
    assert_eq!(text(&parts), "COPPER-OTTER");
    let sent = last_sent(&run);
    assert!(sent.contains(FOLLOWUP), "{sent}");
    assert!(
        !sent.contains("conversation-checkpoint"),
        "branched: {sent}"
    );
    assert!(!sent.contains("OWN-TURN"), "{sent}");
    assert_eq!(t.fake.runs().len(), 1);
    t.close().await;
    check(&t.fake);
}

// With nothing to show, a request to show fails and sends nothing; nor is
// another session's turn ever shown here.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn nothing_to_show_fails_and_another_sessions_turn_is_never_shown() {
    let _serial = serial();
    let t = Test::new(
        vec![
            guarded_startup(),
            turn_part(REC, "launch"),
            expect_interrupt(),
        ],
        Timing::default(),
    );
    let run = t.launch("ad-2").await;
    let parts = t.adopt("ad-2", launched()).await;
    assert!(
        error(&parts).is_some_and(|e| e.contains(registry::NOTHING_TO_SHOW)),
        "{parts:?}"
    );
    agent_ends_and_claude_answers(&run).await;
    until("Claude Code's turn waits", || {
        t.registry.turn_waiting("ad-2")
    })
    .await;
    assert!(!t.registry.turn_waiting("ad-other"));
    assert_eq!(t.registry.adoptable("ad-other").await, None);
    let parts = t.adopt("ad-other", vec![]).await;
    assert!(error(&parts).is_some_and(|e| e.contains(registry::NOTHING_TO_SHOW)));
    assert!(t.registry.turn_waiting("ad-2"), "still this session's");
    assert_eq!(run.users().len(), 1);
    assert_eq!(t.fake.runs().len(), 1, "no process for the other session");
    t.close().await;
    check(&t.fake);
}

// Esc during the shown turn interrupts it (Claude Code's interrupt, with
// the per-task stop declared) and spares another background agent; nothing
// is stopped with `stop_task`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn esc_during_the_shown_turn_spares_another_agent() {
    let _serial = serial();
    let t = Test::new(
        vec![
            guarded_startup(),
            turn_part(REC, "launch"),
            expect_interrupt(), // Esc
            expect_interrupt(), // close
        ],
        Timing::default(),
    );
    let run = t.launch("ad-3").await;
    run.push(&second_agent("b2")).await;
    run.push_all(&part_replies(REC, "end")).await;
    let own = part_replies(REC, "own-turn");
    let at = own.iter().position(|m| m["type"] == "result").unwrap();
    run.push_all(&own[..at]).await;
    until("Claude Code's turn waits", || {
        t.registry.turn_waiting("ad-3")
    })
    .await;
    let mut s = agent::stream_with(&t.registry, t.request("ad-3", launched(), true));
    // Its reply so far is shown at once.
    within("the reply so far", async {
        while let Some(e) = s.next().await {
            if matches!(e, Ok(Event::TextDelta(_))) {
                break;
            }
        }
    })
    .await;
    drop(s);
    until("the interrupt was sent", || {
        !run.requests("interrupt").is_empty()
    })
    .await;
    run.push_all(&own[at..]).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    let agents = t.registry.agents("ad-3");
    assert_eq!(agents.len(), 1, "{agents:?}");
    assert_eq!(agents[0].id, "b2");
    assert!(run.requests("stop_task").is_empty());
    assert!(!run.closed.is_open());
    // Interrupted: the record says Claude owns the partial reply.
    let rec = t.registry.records().get("ad-3").unwrap();
    assert_eq!(rec.interrupted, Some(true));
    t.close().await;
    check(&t.fake);
}

// A turn nobody showed before its process stopped (its session closed) is
// kept and shown by the next front end, without a new process.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_turn_nobody_showed_outlives_its_process() {
    let _serial = serial();
    let t = Test::new(
        vec![
            guarded_startup(),
            turn_part(REC, "launch"),
            expect_interrupt(),
        ],
        Timing::default(),
    );
    let run = t.launch("ad-4").await;
    agent_ends_and_claude_answers(&run).await;
    within("the session closed", t.registry.session_closed("ad-4")).await;
    within("its process stopped", run.closed.wait()).await;
    until("the turn waits", || t.registry.turn_waiting("ad-4")).await;
    let reports = t.registry.adoptable("ad-4").await.unwrap();
    assert_eq!(reports[0].claude_uuid.as_deref(), Some(REPORT_UUID));
    let mut history = launched();
    history.push(report::message(&reports));
    let parts = t.adopt("ad-4", history).await;
    assert_eq!(error(&parts), None);
    assert_eq!(text(&parts), OWN);
    assert_eq!(t.fake.runs().len(), 1, "no process started to show it");
    assert!(!t.registry.turn_waiting("ad-4"));
    let h = t.registry.records().get("ad-4").unwrap().history.unwrap();
    assert_eq!(
        h.last().unwrap().claude_message_id.as_deref(),
        Some(OWN_REPLY_UUID)
    );
    t.close().await;
    check(&t.fake);
}

// Two agents ending together are one turn of Claude Code's, which carries
// both reports: two headings, one recorded message with a part each.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn two_agents_ending_together_share_one_turn() {
    let _serial = serial();
    let t = Test::new(
        vec![
            guarded_startup(),
            turn_part(REC, "launch"),
            expect_interrupt(),
        ],
        Timing::default(),
    );
    let run = t.launch("ad-5").await;
    run.push(&second_agent("b2")).await;
    run.push_all(&part_replies(REC, "end")).await;
    run.push(&second_end("b2")).await;
    run.note(&transcript_report());
    run.push_all(&part_replies(REC, "own-turn")).await;
    until("the turn waits", || t.registry.turn_waiting("ad-5")).await;
    let reports = t.registry.adoptable("ad-5").await.unwrap();
    let headings: Vec<String> = reports.iter().map(|r| r.heading()).collect();
    assert_eq!(
        headings,
        [
            HEADING.to_string(),
            "background agent \"Agent b2\" finished".to_string()
        ]
    );
    // b2's copy isn't in the transcript: one is made like Claude Code's.
    assert_eq!(reports[0].text(), transcript_text());
    assert!(reports[1].text.is_none());
    assert!(report::is_report(&reports[1].text()));
    assert!(reports[1].text().contains("b2 is done"));
    let m = report::message(&reports);
    assert_eq!(m.parts.len(), 2);
    let mut history = launched();
    history.push(m);
    let parts = t.adopt("ad-5", history).await;
    assert_eq!(text(&parts), OWN);
    t.close().await;
    check(&t.fake);
}

/// The order of `texts` in the conversation of the transcript the process
/// `run` resumed (a branch's), each found by a part of its text; panics if
/// one is missing.
fn order_in(fake: &Fake, run: &Run, texts: &[&str]) -> Vec<usize> {
    let id = run.arg("--resume=").expect("a branch is resumed");
    let path = fake.transcript(&id).expect("the branch's transcript");
    let lines: Vec<String> = std::fs::read_to_string(path)
        .unwrap()
        .lines()
        .map(str::to_string)
        .collect();
    texts
        .iter()
        .map(|t| {
            lines
                .iter()
                .position(|l| l.contains(t))
                .unwrap_or_else(|| panic!("{t:?} missing from the branch: {lines:#?}"))
        })
        .collect()
}

// A report Claude Code folded into Telchar's own turn (the agent ended
// before the prompt and no turn of its own came) is recorded right after
// that turn's reply, mapped to that reply: in Claude's transcript the
// notification came before the prompt. The request after it continues;
// undoing that request and sending another branches from the reply, so
// the branch keeps the prompt, the notification and the reply.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_report_folded_into_telchars_turn_is_recorded_after_its_reply() {
    let _serial = serial();
    let t = Test::new(
        vec![
            guarded_startup(),
            turn_part(REC, "launch"),
            turn_part(REC, "next"),
            turn_part(REC, "next"),
            expect_interrupt(),
            guarded_startup(),
            claude_fake::expect_turn(),
            expect_interrupt(),
        ],
        Timing::default(),
    );
    let run = t.launch("ad-6").await;
    run.push_all(&part_replies(REC, "end")).await;
    run.note(&transcript_report());
    until("the agent ended", || t.registry.agents("ad-6").is_empty()).await;
    let mut history = launched();
    history.push(Message::user(FOLLOWUP));
    let parts = t.reply("ad-6", history.clone()).await;
    assert_eq!(text(&parts), "COPPER-OTTER");
    assert!(!t.registry.turn_waiting("ad-6"));
    let carried = t.registry.take_carried("ad-6");
    assert_eq!(carried.len(), 1);
    assert_eq!(carried[0].text(), transcript_text());
    assert!(t.registry.take_carried("ad-6").is_empty(), "once");
    let h = t.registry.records().get("ad-6").unwrap().history.unwrap();
    let n = h.len();
    assert_eq!(
        h[n - 1].claude_message_id,
        h[n - 2].claude_message_id,
        "the report maps to the reply: {h:?}"
    );
    assert_ne!(h[n - 1].claude_message_id.as_deref(), Some(REPORT_UUID));
    history.push(assistant("COPPER-OTTER"));
    history.push(report::message(&carried));
    let mut next = history.clone();
    next.push(Message::user("And the other marker?"));
    let parts = t.reply("ad-6", next).await;
    assert_eq!(error(&parts), None);
    let sent = last_sent(&run);
    assert!(sent.contains("And the other marker?"), "{sent}");
    assert!(
        !sent.contains("conversation-checkpoint"),
        "branched: {sent}"
    );
    assert!(!sent.contains("task-notification"), "{sent}");
    assert_eq!(t.fake.runs().len(), 1);
    // Undo that request, send another: a branch from the reply.
    history.push(Message::user("A replacement question"));
    let parts = t.reply("ad-6", history).await;
    assert_eq!(error(&parts), None);
    let branch = t.fake.run(1);
    let at = order_in(
        &t.fake,
        &branch,
        &[FOLLOWUP, "a7f3c2e9b1d4e6f8</task-id>", "COPPER-OTTER"],
    );
    assert_eq!(at.len(), 3);
    let sent = last_sent(&branch);
    assert!(sent.contains("A replacement question"), "{sent}");
    assert!(!sent.contains("task-notification"), "sent again: {sent}");
    assert!(!sent.contains(FOLLOWUP), "sent again: {sent}");
    t.close().await;
    check(&t.fake);
}

// The race: Telchar's prompt waits while Claude Code's own turn (with an
// agent's report) runs, so in Claude's transcript that turn comes first,
// but Telchar shows it after its own reply. Its report and reply map to
// Telchar's reply, the last of them in Claude's transcript: the next
// request continues, and undoing it and sending another branches from
// there, keeping all four.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_turn_shown_after_telchars_reply_keeps_branches_whole() {
    let _serial = serial();
    let t = Test::new(
        vec![
            guarded_startup(),
            turn_part(REC, "launch"),
            turn_part(REC, "next"),
            turn_part(REC, "next"),
            expect_interrupt(),
            guarded_startup(),
            claude_fake::expect_turn(),
            expect_interrupt(),
        ],
        Timing::default(),
    );
    let t = Arc::new(t);
    let run = t.launch("ad-8").await;
    run.push_all(&part_replies(REC, "end")).await;
    run.note(&transcript_report());
    let own = part_replies(REC, "own-turn");
    let at = own.iter().position(|m| m["type"] == "result").unwrap();
    run.push_all(&own[..at]).await;
    until("Claude Code's turn runs", || {
        t.registry.own_turn_running("ad-8")
    })
    .await;
    // Telchar's prompt waits for it.
    let mut history = launched();
    history.push(Message::user(FOLLOWUP));
    let (t2, h2) = (t.clone(), history.clone());
    let telchars = tokio::spawn(async move { t2.reply("ad-8", h2).await });
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(!telchars.is_finished());
    run.push_all(&own[at..]).await;
    let parts = within("Telchar's reply", telchars).await.unwrap();
    assert_eq!(text(&parts), "COPPER-OTTER");
    // Then the front end shows Claude Code's turn.
    let reports = t.registry.adoptable("ad-8").await.unwrap();
    history.push(assistant("COPPER-OTTER"));
    history.push(report::message(&reports));
    let parts = t.adopt("ad-8", history.clone()).await;
    assert_eq!(text(&parts), OWN);
    let h = t.registry.records().get("ad-8").unwrap().history.unwrap();
    let n = h.len();
    assert_eq!(
        h[n - 1].claude_message_id,
        h[n - 3].claude_message_id,
        "{h:?}"
    );
    assert_eq!(
        h[n - 2].claude_message_id,
        h[n - 3].claude_message_id,
        "{h:?}"
    );
    history.push(assistant(OWN));
    let mut next = history.clone();
    next.push(Message::user("And the other marker?"));
    let parts = t.reply("ad-8", next).await;
    assert_eq!(error(&parts), None);
    let sent = last_sent(&run);
    assert!(
        !sent.contains("conversation-checkpoint"),
        "branched: {sent}"
    );
    assert_eq!(t.fake.runs().len(), 1);
    history.push(Message::user("A replacement question"));
    let parts = t.reply("ad-8", history).await;
    assert_eq!(error(&parts), None);
    let branch = t.fake.run(1);
    let at = order_in(
        &t.fake,
        &branch,
        &[
            "a7f3c2e9b1d4e6f8</task-id>",
            "OWN-TURN-REPORT",
            FOLLOWUP,
            "COPPER-OTTER",
        ],
    );
    assert!(at.windows(2).all(|w| w[0] < w[1]), "Claude's order: {at:?}");
    let sent = last_sent(&branch);
    assert!(sent.contains("A replacement question"), "{sent}");
    assert!(!sent.contains("OWN-TURN"), "sent again: {sent}");
    assert!(!sent.contains(FOLLOWUP), "sent again: {sent}");
    t.close().await;
    check(&t.fake);
}

// Stress (bounded): twenty agents ending, each followed by a turn of
// Claude Code's, faster than anyone shows them. The queue stays bounded
// (the oldest go), each kept turn is shown once, and nothing hangs.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn many_turns_in_a_row_stay_bounded() {
    let _serial = serial();
    let t = Test::new(
        vec![
            guarded_startup(),
            turn_part(REC, "launch"),
            expect_interrupt(),
        ],
        Timing::default(),
    );
    let run = t.launch("ad-7").await;
    run.push_all(&part_replies(REC, "end")).await;
    for i in 0..20 {
        let id = format!("s{i}");
        run.push(&second_agent(&id)).await;
        run.push(&second_end(&id)).await;
        run.push_all(&part_replies(REC, "own-turn")).await;
    }
    until("every turn was read", || t.registry.own_turns("ad-7") == 20).await;
    let mut shown = Vec::new();
    while let Some(reports) = t.registry.adoptable("ad-7").await {
        assert!(shown.len() < 20, "shown more than came");
        let mut history = launched();
        history.push(report::message(&reports));
        let parts = t.adopt("ad-7", history).await;
        assert_eq!(text(&parts), OWN);
        shown.push(reports);
    }
    assert!(!shown.is_empty());
    assert!(shown.len() <= 16, "{}", shown.len());
    // The newest are kept, each with its own agent's report.
    let last = shown.last().unwrap();
    assert_eq!(last.len(), 1);
    assert_eq!(last[0].task_id, "s19");
    assert_eq!(run.users().len(), 1);
    t.close().await;
    check(&t.fake);
}

// ---------------------------------------------------------------------------
// Telchar's session

fn data() -> &'static std::path::Path {
    static DATA: OnceLock<tempfile::TempDir> = OnceLock::new();
    DATA.get_or_init(|| tempfile::tempdir().unwrap()).path()
}

struct Env {
    dir: tempfile::TempDir,
    fake: Fake,
    _server: tokio::task::JoinHandle<()>,
}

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

/// What a front end showed: text and notices, in order.
#[derive(Default, Clone)]
struct Shown(Arc<Mutex<Vec<String>>>);

impl Shown {
    fn all(&self) -> Vec<String> {
        self.0.lock().unwrap().clone()
    }
    fn text(&self) -> String {
        self.all()
            .iter()
            .filter_map(|l| l.strip_prefix("text:"))
            .collect()
    }
    fn notices(&self) -> Vec<String> {
        self.all()
            .iter()
            .filter_map(|l| l.strip_prefix("notice:").map(str::to_string))
            .collect()
    }
}

impl Sink for Shown {
    fn text(&mut self, d: &str) {
        let mut v = self.0.lock().unwrap();
        match v.last_mut().filter(|l| l.starts_with("text:")) {
            Some(l) => l.push_str(d),
            None => v.push(format!("text:{d}")),
        }
    }
    fn notice(&mut self, m: &str) {
        self.0.lock().unwrap().push(format!("notice:{m}"));
    }
    fn compaction_end(&mut self, outcome: Result<&str, &str>) {
        self.0
            .lock()
            .unwrap()
            .push(format!("compaction:{outcome:?}"));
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
    let mut shown = Shown::default();
    within("the turn finished", s.prompt(FIRST, &mut shown))
        .await
        .unwrap();
    assert_eq!(shown.text(), LAUNCHED);
    let run = fake.run(0);
    let id = s.id.clone();
    until("the agent is listed", || {
        agent::global().agents(&id).len() == 1
    })
    .await;
    run
}

/// The roles and texts of the history, with recorded reports marked.
fn layout(s: &Session) -> Vec<String> {
    s.messages
        .iter()
        .map(|m| {
            let t: String = m
                .parts
                .iter()
                .filter_map(|p| match p {
                    Part::Text(t) => Some(t.text.clone()),
                    _ => None,
                })
                .collect();
            match m.role {
                Role::User if telchar_core::runner::report_heading(m).is_some() => {
                    "report".to_string()
                }
                Role::User => format!("user:{t}"),
                Role::Assistant => format!("assistant:{t}"),
                Role::System => "system".to_string(),
            }
        })
        .collect()
}

// The front end's idle check resumes the session for Claude Code's own
// turn (held after an interrupt or not: Claude Code doesn't hold it), and
// the resume shows it headed with the agent, records the report (Claude
// Code's copy, an engine note to views) before its reply, and the next
// prompt continues Claude's session.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_session_shows_claudes_own_turn_as_a_resumed_turn() {
    let _serial = serial();
    let e = start(vec![
        guarded_startup(),
        turn_part(REC, "launch"),
        turn_part(REC, "next"),
        expect_interrupt(),
    ]);
    let mut s = session(&e, Asked::new(Reply::Once(None)));
    s.answer_claude_between_turns();
    let run = launch_in(&mut s, &e.fake).await;
    assert_eq!(s.idle_wake(&mut None), IdleWake::Finish(0), "it waits");
    agent_ends_and_claude_answers(&run).await;
    until("the turn waits", || s.claude_turn_waiting()).await;
    assert_eq!(s.idle_wake(&mut Some(0)), IdleWake::Resume);
    assert_eq!(s.idle_wake(&mut None), IdleWake::Resume);
    let mut shown = Shown::default();
    within("the resume", s.resume_background(&mut shown))
        .await
        .unwrap();
    assert_eq!(shown.notices(), [HEADING]);
    assert_eq!(shown.text(), OWN);
    assert_eq!(
        layout(&s),
        [
            format!("user:{FIRST}"),
            format!("assistant:{LAUNCHED}"),
            "report".to_string(),
            format!("assistant:{OWN}"),
        ]
    );
    let report = &s.messages[2];
    assert!(telchar_core::runner::is_engine(report), "not the user's");
    match &report.parts[0] {
        Part::Text(t) => assert_eq!(t.text, transcript_text()),
        p => panic!("{p:?}"),
    }
    assert_eq!(s.idle_wake(&mut None), IdleWake::Idle);
    let mut shown = Shown::default();
    within("the prompt", s.prompt(FOLLOWUP, &mut shown))
        .await
        .unwrap();
    assert_eq!(shown.text(), "COPPER-OTTER");
    let sent = last_sent(&run);
    assert!(
        !sent.contains("conversation-checkpoint"),
        "branched: {sent}"
    );
    // One chat process ran the whole session. The global registry may also
    // start its one model check (a login check, no prompt) after the chat's
    // start reports models without a context window, at its own pace: it's
    // not a chat, so it isn't counted (#214).
    let runs = e.fake.runs();
    let chats: Vec<_> = runs.iter().filter(|r| !r.is_probe()).collect();
    assert_eq!(
        chats.len(),
        1,
        "{:?}",
        chats.iter().map(|r| &r.args).collect::<Vec<_>>()
    );
    assert!(runs.iter().all(|r| !r.is_probe() || r.users().is_empty()));
    drop(s);
    close_global().await;
    check(&e.fake);
}

// A prompt sent while Claude Code's own turn waits unshown shows that turn
// first, in the order things happened, then answers the prompt.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_prompt_shows_a_waiting_turn_first() {
    let _serial = serial();
    let e = start(vec![
        guarded_startup(),
        turn_part(REC, "launch"),
        turn_part(REC, "next"),
        expect_interrupt(),
    ]);
    let mut s = session(&e, Asked::new(Reply::Once(None)));
    let run = launch_in(&mut s, &e.fake).await;
    agent_ends_and_claude_answers(&run).await;
    until("the turn waits", || s.claude_turn_waiting()).await;
    let mut shown = Shown::default();
    within("the prompt", s.prompt(FOLLOWUP, &mut shown))
        .await
        .unwrap();
    assert_eq!(
        shown.all(),
        [
            format!("notice:{HEADING}"),
            format!("text:{OWN}COPPER-OTTER"),
        ]
    );
    assert_eq!(
        layout(&s),
        [
            format!("user:{FIRST}"),
            format!("assistant:{LAUNCHED}"),
            "report".to_string(),
            format!("assistant:{OWN}"),
            format!("user:{FOLLOWUP}"),
            "assistant:COPPER-OTTER".to_string(),
        ]
    );
    let sent = last_sent(&run);
    assert!(
        !sent.contains("conversation-checkpoint"),
        "branched: {sent}"
    );
    drop(s);
    close_global().await;
    check(&e.fake);
}

// A turn of Claude Code's still running is shown live: what came, then the
// rest as it comes. The front end's wait wakes for it while the agent runs
// with no command running.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_running_turn_is_shown_live_and_wakes_the_front_ends_wait() {
    let _serial = serial();
    let e = start(vec![
        guarded_startup(),
        turn_part(REC, "launch"),
        expect_interrupt(),
    ]);
    let mut s = session(&e, Asked::new(Reply::Once(None)));
    let run = launch_in(&mut s, &e.fake).await;
    let reaper = s.reaper();
    let waiting = tokio::spawn(async move { reaper.wait_more(0).await });
    tokio::time::sleep(Duration::from_millis(200)).await;
    run.push_all(&part_replies(REC, "progress")).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(!waiting.is_finished(), "progress doesn't wake it");
    run.push_all(&part_replies(REC, "end")).await;
    run.note(&transcript_report());
    let own = part_replies(REC, "own-turn");
    let at = own.iter().position(|m| m["type"] == "result").unwrap();
    run.push_all(&own[..at]).await;
    within("the wait woke", waiting).await.unwrap();
    assert_eq!(s.idle_wake(&mut None), IdleWake::Resume);
    let jobs = s.jobs();
    let shown = Shown::default();
    let mut sink = shown.clone();
    let resume = tokio::spawn(async move {
        let r = s.resume_background(&mut sink).await;
        (s, r)
    });
    until("its reply so far is shown", || shown.text() == OWN).await;
    assert!(!resume.is_finished(), "it reads until the result");
    run.push_all(&own[at..]).await;
    let (s, r) = within("the resume", resume).await.unwrap();
    r.unwrap();
    assert_eq!(layout(&s).len(), 4);
    drop(s);
    drop(jobs);
    close_global().await;
    check(&e.fake);
}

// A Telchar tool called from the shown turn is refused at once (the hook)
// and never run; its other prompt is asked as Claude Code's own turn's,
// whose refusal never interrupts.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_shown_turns_telchar_tool_call_is_refused_and_nothing_runs() {
    let _serial = serial();
    let e = start(vec![
        guarded_startup(),
        turn_part(REC, "launch"),
        expect_interrupt(),
    ]);
    let asker = Asked::new(Reply::Reject(None));
    let mut s = session(&e, asker.clone());
    let run = launch_in(&mut s, &e.fake).await;
    run.push_all(&part_replies(REC, "end")).await;
    let part = part_replies(REC, "own-telchar-tool");
    let first_request = part
        .iter()
        .position(|m| m["type"] == "control_request")
        .unwrap();
    run.push_all(&part[..first_request]).await;
    until("the turn waits", || s.claude_turn_waiting()).await;
    let id = s.id.clone();
    let jobs = s.jobs();
    let shown = Shown::default();
    let mut sink = shown.clone();
    let resume = tokio::spawn(async move {
        let r = s.resume_background(&mut sink).await;
        (s, r)
    });
    until("it is shown", || !agent::global().turn_waiting(&id)).await;
    let mut hook = part[first_request].clone();
    hook["request_id"] = json!("ad-hook");
    run.push(&hook).await;
    let a = run.answer("ad-hook", DEADLINE).await.unwrap();
    let out = &a["response"]["hookSpecificOutput"];
    assert_eq!(out["permissionDecision"], "deny", "{a}");
    assert_eq!(out["permissionDecisionReason"], registry::MAIN_ONLY);
    let mut perm = part
        .iter()
        .find(|m| m["request_id"] == "perm-own")
        .cloned()
        .unwrap();
    perm["request_id"] = json!("ad-perm");
    run.push(&perm).await;
    let a = run.answer("ad-perm", DEADLINE).await.unwrap();
    assert_eq!(a["response"]["behavior"], "deny");
    assert_eq!(a["response"]["interrupt"], false, "{a}");
    assert_eq!(
        asker.titles(),
        [format!("{}Bash: git status", relay::OWN_TURN_HEADING)]
    );
    let rest: Vec<Value> = part[first_request..]
        .iter()
        .filter(|m| m["type"] != "control_request")
        .cloned()
        .collect();
    run.push_all(&rest).await;
    let (s, r) = within("the resume", resume).await.unwrap();
    r.unwrap();
    let calls = s
        .messages
        .iter()
        .flat_map(|m| &m.parts)
        .filter(|p| matches!(p, Part::ToolCall { .. }))
        .count();
    assert_eq!(calls, 0, "Telchar ran no tool for it");
    assert!(run.mcp_results().is_empty());
    drop(s);
    drop(jobs);
    close_global().await;
    check(&e.fake);
}

// `telchar run` and a headless agent's request wait for the agents with
// the request open (Q2): told how many run, a background agent's prompt is
// asked as the turn's (even where nobody answers between turns), and the
// turn their reports start is shown and is the answer.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn settling_waits_for_the_agents_with_the_request_open() {
    let _serial = serial();
    let e = start(vec![
        guarded_startup(),
        turn_part(REC, "launch"),
        expect_interrupt(),
    ]);
    let asker = Asked::new(Reply::Once(None));
    let mut s = session(&e, asker.clone());
    let run = launch_in(&mut s, &e.fake).await;
    let counts = Arc::new(Mutex::new(Vec::new()));
    let shown = Shown::default();
    let (mut sink, c) = (shown.clone(), counts.clone());
    let jobs = s.jobs();
    let settle = tokio::spawn(async move {
        let mut waiting = move |n: usize| c.lock().unwrap().push(n);
        let r = s.settle_claude(&mut sink, &mut waiting).await;
        (s, r)
    });
    until("told it waits", || !shown.notices().is_empty()).await;
    assert_eq!(
        shown.notices(),
        ["waiting for 1 background agent: \"Review the parser\""]
    );
    assert_eq!(*counts.lock().unwrap(), [1]);
    let mut ask = part_replies(REC, "ask")
        .into_iter()
        .find(|m| m["type"] == "control_request")
        .unwrap();
    ask["request_id"] = json!("ad-settle-ask");
    run.push(&ask).await;
    let a = run.answer("ad-settle-ask", DEADLINE).await.unwrap();
    assert_eq!(a["response"]["behavior"], "allow", "{a}");
    assert_eq!(asker.titles().len(), 1, "the sender was asked");
    assert!(asker.titles()[0].starts_with("Background agent \"Review the parser\" asks: "));
    assert!(!settle.is_finished());
    agent_ends_and_claude_answers(&run).await;
    let (s, r) = within("settled", settle).await.unwrap();
    r.unwrap();
    assert_eq!(layout(&s).last().unwrap(), &format!("assistant:{OWN}"));
    assert_eq!(shown.notices().last().map(String::as_str), Some(HEADING));
    assert_eq!(*counts.lock().unwrap(), [1]);
    assert_eq!(
        telchar_core::bus::waiting_note(2),
        "waiting for 2 background agents"
    );
    assert_eq!(
        telchar_core::bus::waiting_note(1),
        "waiting for 1 background agent"
    );
    drop(s);
    drop(jobs);
    close_global().await;
    check(&e.fake);
}

// The last agent's end is not the end of the wait: the turn its report
// starts is expected (for REPORT_GRACE) and shown; after it, with nothing
// running, settling returns at once and shows nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn settling_waits_for_the_turn_after_the_last_agent_then_returns_at_once() {
    let _serial = serial();
    let e = start(vec![
        guarded_startup(),
        turn_part(REC, "launch"),
        expect_interrupt(),
    ]);
    let mut s = session(&e, Asked::new(Reply::Once(None)));
    let run = launch_in(&mut s, &e.fake).await;
    run.push_all(&part_replies(REC, "end")).await;
    let id = s.id.clone();
    until("the agent ended", || agent::global().agents(&id).is_empty()).await;
    assert!(agent::global().wakeful(&id), "its turn is expected");
    assert_eq!(
        s.idle_wake(&mut None),
        IdleWake::Finish(0),
        "a front end waits"
    );
    let jobs = s.jobs();
    let shown = Shown::default();
    let mut sink = shown.clone();
    let settle = tokio::spawn(async move {
        let r = s.settle_claude(&mut sink, &mut |_| {}).await;
        (s, r)
    });
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(!settle.is_finished(), "waits for the turn");
    run.note(&transcript_report());
    run.push_all(&part_replies(REC, "own-turn")).await;
    let (mut s, r) = within("settled", settle).await.unwrap();
    r.unwrap();
    assert_eq!(shown.text(), OWN);
    assert!(!agent::global().wakeful(&id));
    let mut again = Shown::default();
    let started = std::time::Instant::now();
    within("settled again", s.settle_claude(&mut again, &mut |_| {}))
        .await
        .unwrap();
    assert!(started.elapsed() < Duration::from_secs(2));
    assert!(again.all().is_empty(), "{:?}", again.all());
    assert_eq!(run.users().len(), 1);
    drop(s);
    drop(jobs);
    close_global().await;
    check(&e.fake);
}

// ---------------------------------------------------------------------------
// Review fixes (PR #210)

// A turn of Claude Code's still running when its process stops, before
// anyone showed it, is kept as far as it got, with its report, and shown
// by the next front end: its reply so far, then an error saying it was
// cut short; the record says interrupted, with the report's copy, so the
// next request lets Claude's transcript own the partial reply.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_turn_cut_short_by_its_process_stopping_is_kept_with_its_report() {
    let _serial = serial();
    let t = Test::new(
        vec![guarded_startup(), turn_part(REC, "launch")],
        Timing::default(),
    );
    let run = t.launch("ad-9").await;
    run.push_all(&part_replies(REC, "end")).await;
    run.note(&transcript_report());
    let own = part_replies(REC, "own-turn");
    let at = own.iter().position(|m| m["type"] == "result").unwrap();
    run.push_all(&own[..at]).await;
    until("Claude Code's turn runs", || {
        t.registry.own_turn_running("ad-9")
    })
    .await;
    run.exit(1).await;
    // The turn waits to be shown while it runs too, so wait for Telchar to
    // have read the exit: until then the turn would be shown live, which a
    // turn shown in the moment its process exits covers (#474).
    until("Telchar read the exit", || {
        !t.registry.own_turn_running("ad-9")
    })
    .await;
    assert!(t.registry.turn_waiting("ad-9"), "the cut turn waits");
    let reports = t.registry.adoptable("ad-9").await.unwrap();
    assert_eq!(reports.len(), 1);
    assert_eq!(reports[0].claude_uuid.as_deref(), Some(REPORT_UUID));
    let mut history = launched();
    history.push(report::message(&reports));
    let parts = t.adopt("ad-9", history).await;
    assert_eq!(text(&parts), OWN, "as far as it got");
    assert!(
        error(&parts).is_some_and(|e| e.contains(registry::CUT_SHORT)),
        "{parts:?}"
    );
    assert!(!t.registry.turn_waiting("ad-9"), "shown once");
    let rec = t.registry.records().get("ad-9").unwrap();
    assert_eq!(rec.interrupted, Some(true));
    let h = rec.history.unwrap();
    assert_eq!(
        h.last().unwrap().claude_message_id.as_deref(),
        Some(REPORT_UUID)
    );
    assert_eq!(t.fake.runs().len(), 1, "no process started to show it");
    t.close().await;
    check(&t.fake);
}

// The other order of the test above (#474): a front end shows the turn in
// the moment its process exits, before Telchar read the exit, so the turn
// is shown live and its step fails with the exit's own error, as any live
// turn's does. What is recorded doesn't depend on the order: interrupted,
// with the report's copy, and nothing is left to show.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_turn_shown_in_the_moment_its_process_exits_is_recorded_the_same() {
    let _serial = serial();
    let t = Test::new(
        vec![guarded_startup(), turn_part(REC, "launch")],
        Timing::default(),
    );
    let run = t.launch("ad-9b").await;
    run.push_all(&part_replies(REC, "end")).await;
    run.note(&transcript_report());
    let own = part_replies(REC, "own-turn");
    let at = own.iter().position(|m| m["type"] == "result").unwrap();
    run.push_all(&own[..at]).await;
    until("Claude Code's turn runs", || {
        t.registry.own_turn_running("ad-9b")
    })
    .await;
    assert!(t.registry.turn_waiting("ad-9b"), "a running turn waits too");
    let reports = t.registry.adoptable("ad-9b").await.unwrap();
    let mut history = launched();
    history.push(report::message(&reports));
    // Shown first, the exit read after: the turn is taken while its
    // process still runs, then the process exits.
    let (parts, ()) = tokio::join!(t.adopt("ad-9b", history), async {
        until("the turn is taken", || !t.registry.turn_waiting("ad-9b")).await;
        assert!(t.registry.own_turn_running("ad-9b"), "taken live");
        run.exit(1).await;
    });
    assert_eq!(text(&parts), OWN, "as far as it got");
    let e = error(&parts).unwrap();
    assert!(e.contains("exited with code 1"), "{parts:?}");
    assert!(!e.contains(registry::CUT_SHORT), "{parts:?}");
    assert!(!t.registry.turn_waiting("ad-9b"), "shown once");
    let rec = t.registry.records().get("ad-9b").unwrap();
    assert_eq!(rec.interrupted, Some(true));
    let h = rec.history.unwrap();
    assert_eq!(
        h.last().unwrap().claude_message_id.as_deref(),
        Some(REPORT_UUID)
    );
    assert_eq!(t.fake.runs().len(), 1, "no process started to show it");
    t.close().await;
    check(&t.fake);
}

// A shown turn whose process exits part way: the step fails and is never
// retried; the report is in the history once, the turn is recorded as
// interrupted with it, nothing waits to be shown again, and the next
// prompt (on a new process) doesn't send the report again.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_shown_turn_records_its_report_once() {
    let _serial = serial();
    let e = start(vec![
        guarded_startup(),
        turn_part(REC, "launch"),
        guarded_startup(),
        turn_part(REC, "next"),
        expect_interrupt(),
    ]);
    let mut s = session(&e, Asked::new(Reply::Once(None)));
    let run = launch_in(&mut s, &e.fake).await;
    run.push_all(&part_replies(REC, "end")).await;
    run.note(&transcript_report());
    let own = part_replies(REC, "own-turn");
    let at = own.iter().position(|m| m["type"] == "result").unwrap();
    run.push_all(&own[..at]).await;
    until("the turn waits", || s.claude_turn_waiting()).await;
    let jobs = s.jobs();
    let shown = Shown::default();
    let mut sink = shown.clone();
    let resume = tokio::spawn(async move {
        let r = s.resume_background(&mut sink).await;
        (s, r)
    });
    until("its reply so far is shown", || shown.text() == OWN).await;
    run.exit(1).await;
    let (mut s, r) = within("the resume", resume).await.unwrap();
    assert!(r.is_err(), "the step failed");
    let reports = layout(&s).iter().filter(|l| *l == "report").count();
    assert_eq!(reports, 1, "{:?}", layout(&s));
    assert!(!s.claude_turn_waiting(), "nothing left to show");
    let rec = agent::global().records().get(&s.id).unwrap();
    assert_eq!(rec.interrupted, Some(true));
    // Again: nothing to resume, nothing pushed.
    let before = s.messages.len();
    within("again", s.resume_background(&mut Shown::default()))
        .await
        .unwrap();
    assert_eq!(s.messages.len(), before);
    let mut shown = Shown::default();
    within("the prompt", s.prompt(FOLLOWUP, &mut shown))
        .await
        .unwrap();
    assert_eq!(shown.text(), "COPPER-OTTER");
    let next = e
        .fake
        .runs()
        .into_iter()
        .rfind(|r| r.arg("--resume=").is_some())
        .expect("a new process resumed Claude's session");
    let sent = last_sent(&next);
    assert!(!sent.contains("task-notification"), "sent again: {sent}");
    assert_eq!(
        layout(&s).iter().filter(|l| *l == "report").count(),
        1,
        "{:?}",
        layout(&s)
    );
    drop(s);
    drop(jobs);
    close_global().await;
    check(&e.fake);
}

// `telchar run` and a headless request don't wait for a background shell
// or monitor (a dev server may never end): with only one running,
// settling returns at once.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn settling_never_waits_for_a_background_shell() {
    let _serial = serial();
    let e = start(vec![
        guarded_startup(),
        turn_part(REC, "launch"),
        expect_interrupt(),
    ]);
    let mut s = session(&e, Asked::new(Reply::Once(None)));
    let run = launch_in(&mut s, &e.fake).await;
    // The agent ends and its turn is shown; a dev server keeps running.
    let mut shell = second_agent("dev1");
    shell["task_type"] = json!("local_bash");
    shell["description"] = json!("npm run dev");
    run.push(&shell).await;
    let mut monitor = second_agent("mon1");
    monitor["task_type"] = json!("monitor");
    run.push(&monitor).await;
    agent_ends_and_claude_answers(&run).await;
    let id = s.id.clone();
    until("the turn waits", || agent::global().turn_waiting(&id)).await;
    within("shown", s.resume_background(&mut Shown::default()))
        .await
        .unwrap();
    assert!(agent::global().wakeful(&id), "a front end still watches");
    assert!(!agent::global().settling(&id));
    let mut shown = Shown::default();
    let started = std::time::Instant::now();
    within("settled", s.settle_claude(&mut shown, &mut |_| {}))
        .await
        .unwrap();
    assert!(started.elapsed() < Duration::from_secs(2));
    assert!(shown.notices().is_empty(), "{:?}", shown.all());
    drop(s);
    close_global().await;
    check(&e.fake);
}

// Text the user typed that is shaped like Claude Code's notification is
// theirs: shown and counted as a prompt, never taken for a report.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn typed_notification_shaped_text_is_never_a_report() {
    let _serial = serial();
    let typed = transcript_text();
    let m = Message::user(typed.clone());
    assert!(!telchar_core::runner::is_engine(&m));
    assert_eq!(telchar_core::runner::report_heading(&m), None);
    let recorded = report::message(&[report::Report {
        task_id: AGENT.into(),
        description: "Review the parser".into(),
        kind: "local_agent".into(),
        status: "completed".into(),
        text: Some(typed),
        ..Default::default()
    }]);
    assert!(telchar_core::runner::is_engine(&recorded));
    assert_eq!(
        telchar_core::runner::report_heading(&recorded).as_deref(),
        Some(HEADING)
    );
}

// Only the end of Claude Code's transcript is read for a report's copy,
// up to a hard cap: one further back than that isn't read (the copy made
// from the event is used instead), however large the transcript.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_copy_beyond_the_transcript_tail_is_never_read() {
    let _serial = serial();
    let t = Test::new(
        vec![
            guarded_startup(),
            turn_part(REC, "launch"),
            expect_interrupt(),
        ],
        Timing::default(),
    );
    let run = t.launch("ad-10").await;
    run.push_all(&part_replies(REC, "end")).await;
    run.note(&transcript_report());
    // Then more than the cap of other entries.
    let path = t.fake.transcript(&run.session().unwrap()).unwrap();
    let line =
        json!({"type": "system", "uuid": "pad", "content": "p".repeat(4000)}).to_string() + "\n";
    let pad = line.repeat((registry::TRANSCRIPT_TAIL_MAX as usize) / line.len() + 2);
    let mut text = std::fs::read_to_string(&path).unwrap();
    text.push_str(&pad);
    std::fs::write(&path, text).unwrap();
    run.push_all(&part_replies(REC, "own-turn")).await;
    until("the turn waits", || t.registry.turn_waiting("ad-10")).await;
    let reports = t.registry.adoptable("ad-10").await.unwrap();
    assert_eq!(reports[0].claude_uuid, None, "not read");
    assert!(reports[0].text.is_none());
    assert!(report::is_report(&reports[0].text()));
    t.close().await;
    check(&t.fake);
}

// ---------------------------------------------------------------------------
// A history change while background agents run (#212, D109 Q6)

/// What a compaction leaves: a summary where the history Claude saw was.
fn compacted(s: &mut Session) {
    s.messages = vec![Message::user(
        "<summary>Started a background review of the parser.</summary>",
    )];
}

/// The chat processes the fake ran (not the registry's model check).
fn chats(fake: &Fake) -> usize {
    fake.runs().iter().filter(|r| !r.is_probe()).count()
}

// Elsewhere than the terminal (#212): a prompt after a history change
// (here a compaction's) waits for the background agent, saying so once,
// with nothing sent and nothing stopped; once the agent and the turn its
// report started end, it goes on with a new process. The report's turn
// nobody showed is kept for the front end.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_history_change_waits_for_the_agents_elsewhere() {
    let _serial = serial();
    let e = start(vec![
        guarded_startup(),
        turn_part(REC, "launch"),
        expect_interrupt(),
        guarded_startup(),
        turn_part(REC, "next"),
        expect_interrupt(),
    ]);
    let mut s = session(&e, Asked::new(Reply::Once(None)));
    let run = launch_in(&mut s, &e.fake).await;
    let id = s.id.clone();
    compacted(&mut s);
    let shown = Shown::default();
    let mut sink = shown.clone();
    let turn = tokio::spawn(async move {
        let r = s.prompt(FOLLOWUP, &mut sink).await;
        (s, r)
    });
    until("told it waits", || !shown.notices().is_empty()).await;
    let notice = shown.notices()[0].clone();
    assert!(
        notice.starts_with(
            "waiting for 1 background agent: \"Review the parser\". The history changed"
        ),
        "{notice}"
    );
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!turn.is_finished(), "it waits");
    assert!(!run.closed.is_open(), "Claude Code goes on");
    assert_eq!(chats(&e.fake), 1);
    assert_eq!(run.users().len(), 1, "nothing was sent");
    assert_eq!(agent::global().agents(&id).len(), 1);
    agent_ends_and_claude_answers(&run).await;
    let (s, r) = within("the turn went on", turn).await.unwrap();
    r.unwrap();
    assert_eq!(shown.text(), "COPPER-OTTER");
    assert_eq!(shown.notices(), [notice], "said once");
    within("the old process stopped", run.closed.wait()).await;
    assert_eq!(chats(&e.fake), 2, "a new process for the new history");
    assert!(run.requests("stop_task").is_empty(), "nothing was stopped");
    assert!(
        agent::global().turn_waiting(&id),
        "the report's turn is kept"
    );
    drop(s);
    close_global().await;
    check(&e.fake);
}

// Whatever stops the turn (Esc drops it) calls the wait off: the agent and
// its process go on, and nothing was sent.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stopping_the_turn_calls_the_wait_off() {
    let _serial = serial();
    let e = start(vec![
        guarded_startup(),
        turn_part(REC, "launch"),
        expect_interrupt(),
    ]);
    let mut s = session(&e, Asked::new(Reply::Once(None)));
    let run = launch_in(&mut s, &e.fake).await;
    let id = s.id.clone();
    let jobs = s.jobs();
    compacted(&mut s);
    let shown = Shown::default();
    let mut sink = shown.clone();
    let turn = tokio::spawn(async move {
        let _ = s.prompt(FOLLOWUP, &mut sink).await;
    });
    until("told it waits", || !shown.notices().is_empty()).await;
    turn.abort();
    let _ = turn.await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(!run.closed.is_open());
    assert_eq!(agent::global().agents(&id).len(), 1, "the agent goes on");
    assert_eq!(run.users().len(), 1);
    assert!(run.requests("stop_task").is_empty());
    assert_eq!(chats(&e.fake), 1);
    close_global().await;
    drop(jobs);
    check(&e.fake);
}

/// Claude Code's turn that fails as too long for the context window.
fn too_long() -> Step {
    let mut s = turn_part(REC, "next");
    let state = |state: &str| {
        let mut m = s
            .replies
            .iter()
            .find(|m| m["subtype"] == "session_state_changed")
            .cloned()
            .unwrap();
        m["state"] = json!(state);
        m
    };
    let (running, idle) = (state("running"), state("idle"));
    // The recorded result, stamped with Telchar's message, failed.
    let mut result = s
        .replies
        .iter()
        .find(|m| m["type"] == "result")
        .cloned()
        .unwrap();
    result["is_error"] = json!(true);
    result["result"] = json!("Prompt is too long");
    s.replies = vec![running, result, idle];
    s
}

// D119 (amending #212's rule): on Claude Code's own tools, a prompt
// Claude Code rejects as too long is its error to report. Telchar doesn't
// compact, so nothing needs a new process: the background agent isn't
// stopped, the process goes on, and the turn fails with Claude Code's
// error.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_prompt_too_long_stops_no_agents_and_reports_the_error() {
    let _serial = serial();
    let e = start(vec![
        guarded_startup(),
        turn_part(REC, "launch"),
        too_long(),
        expect_interrupt(),
    ]);
    let mut s = session(&e, Asked::new(Reply::Once(None)));
    let run = launch_in(&mut s, &e.fake).await;
    let id = s.id.clone();
    let mut shown = Shown::default();
    let r = within("the turn", s.prompt(FOLLOWUP, &mut shown)).await;
    let err = format!("{:#}", r.unwrap_err());
    assert!(err.contains("Prompt is too long"), "{err}");
    assert!(
        !shown.all().iter().any(|l| l.starts_with("compaction")),
        "Telchar compacted: {:?}",
        shown.all()
    );
    assert!(run.requests("stop_task").is_empty(), "an agent was stopped");
    assert!(!run.closed.is_open(), "Claude Code was stopped");
    assert_eq!(agent::global().agents(&id).len(), 1, "the agent goes on");
    assert_eq!(chats(&e.fake), 1);
    close_global().await;
    drop(s);
    check(&e.fake);
}

// #212: the terminal's agreement covers the agents that ran when its user
// agreed. Once their stop's report turn is shown, an agent the model
// started again in it isn't stopped by the next history change: that is
// held (asked about again in the terminal).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_agreement_never_covers_an_agent_started_after_it() {
    let _serial = serial();
    let t = Test::new(
        vec![
            guarded_startup(),
            turn_part(REC, "launch"),
            exchange_part(REC, "stop"),
            expect_interrupt(),
        ],
        Timing::default(),
    );
    let run = t.launch("ad-212p").await;
    assert_eq!(
        within("agreed", t.registry.allow_restart("ad-212p")).await,
        1
    );
    // The stop's report turn, shown; in it the model starts another agent.
    run.note(&transcript_report());
    run.push_all(&part_replies(REC, "own-turn")).await;
    until("the turn waits", || t.registry.turn_waiting("ad-212p")).await;
    let parts = t.adopt("ad-212p", launched()).await;
    assert_eq!(error(&parts), None);
    run.push(&second_agent("b2")).await;
    until("the new agent runs", || {
        t.registry.agents("ad-212p").iter().any(|a| a.id == "b2")
    })
    .await;
    let parts = t
        .reply(
            "ad-212p",
            vec![
                Message::user("<summary>s</summary>"),
                Message::user(FOLLOWUP),
            ],
        )
        .await;
    assert!(
        error(&parts).is_some_and(|e| e.contains(registry::HISTORY_HELD)),
        "{parts:?}"
    );
    assert!(!run.closed.is_open(), "not killed");
    assert_eq!(t.registry.agents("ad-212p").len(), 1);
    assert_eq!(run.requests("stop_task").len(), 1, "only the agreed stop");
    assert_eq!(t.fake.runs().len(), 1);
    t.close().await;
    check(&t.fake);
}

/// A session whose every prompt after the first passes the compaction
/// ceiling (a window of 100 000 tokens, all but one kept free), with no
/// background summaries.
fn tight_session(e: &Env) -> Session {
    let config: Config = serde_json::from_value(json!({
        "model": "claude-agent/haiku", "snapshots": false,
        "compaction": {"background": false, "buffer": 99_999}
    }))
    .unwrap();
    let loaded = Loaded {
        config,
        files: vec![],
        root: e.dir.path().to_path_buf(),
        ..Default::default()
    };
    let mut s = Session::new(
        &loaded,
        e.dir.path().to_path_buf(),
        options(),
        Asked::new(Reply::Once(None)),
        None,
    )
    .unwrap();
    s.model.context = Some(100_000);
    s
}

// D119 (amending the maintainer's rule of 2026-12-07): on Claude Code's
// own tools a prompt past Telchar's ceiling doesn't compact (Claude Code
// compacts itself), so the terminal has nothing to ask, and the prompt
// goes at once to the same process, waiting for no agent and stopping
// none.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_prompt_past_the_ceiling_neither_compacts_nor_waits_for_the_agents() {
    let _serial = serial();
    let e = start(vec![
        guarded_startup(),
        turn_part(REC, "launch"),
        turn_part(REC, "next"),
        expect_interrupt(),
    ]);
    let mut s = tight_session(&e);
    let run = launch_in(&mut s, &e.fake).await;
    let id = s.id.clone();
    assert!(!s.compacts_before(FOLLOWUP), "the terminal would ask");
    let mut shown = Shown::default();
    within("the turn", s.prompt(FOLLOWUP, &mut shown))
        .await
        .unwrap();
    assert_eq!(shown.text(), "COPPER-OTTER");
    assert!(shown.notices().is_empty(), "{:?}", shown.all());
    assert!(
        !shown.all().iter().any(|l| l.starts_with("compaction")),
        "Telchar compacted: {:?}",
        shown.all()
    );
    assert!(!run.closed.is_open());
    assert!(run.requests("stop_task").is_empty());
    assert_eq!(agent::global().agents(&id).len(), 1);
    assert_eq!(chats(&e.fake), 1);
    close_global().await;
    drop(s);
    check(&e.fake);
}

// The wait for a report's turn that never comes ends with its grace period
// (REPORT_GRACE), said first so it isn't a silent stall.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_wait_for_a_report_that_never_comes_ends_after_its_grace() {
    let _serial = serial();
    let e = start(vec![
        guarded_startup(),
        turn_part(REC, "launch"),
        expect_interrupt(),
        guarded_startup(),
        turn_part(REC, "next"),
        expect_interrupt(),
    ]);
    let mut s = session(&e, Asked::new(Reply::Once(None)));
    let run = launch_in(&mut s, &e.fake).await;
    let id = s.id.clone();
    run.push_all(&part_replies(REC, "end")).await;
    until("the agent ended", || agent::global().agents(&id).is_empty()).await;
    compacted(&mut s);
    let mut shown = Shown::default();
    let started = std::time::Instant::now();
    let grace = agent::REPORT_GRACE;
    tokio::time::timeout(grace + DEADLINE, s.prompt(FOLLOWUP, &mut shown))
        .await
        .expect("the wait ended")
        .unwrap();
    assert_eq!(shown.notices(), [registry::HISTORY_REPORT_NOTICE]);
    assert_eq!(shown.text(), "COPPER-OTTER");
    assert!(started.elapsed() < grace + Duration::from_secs(5));
    drop(s);
    close_global().await;
    check(&e.fake);
}

/// A fake `tailbus mcp` for one test: the fixture, logging every call to
/// `log`.
async fn fake_tailbus(
    dir: &std::path::Path,
) -> Option<(Arc<telchar_core::mcp::Mcp>, std::path::PathBuf)> {
    let py = ["python3", "python"].into_iter().find(|p| {
        std::process::Command::new(p)
            .arg("--version")
            .output()
            .is_ok_and(|o| o.status.success())
    })?;
    use telchar_core::tailbus_peer as peer;
    let fixture = format!(
        "{}/tests/fixtures/tailbus_mcp.py",
        env!("CARGO_MANIFEST_DIR")
    );
    let bin = dir.join("tailbus");
    telchar_test_support::write_executable(
        &bin,
        format!("#!/bin/sh\nexec {py} {fixture} \"$@\"\n"),
    );
    let log = dir.join("tailbus.jsonl");
    let mut server = peer::server_config(bin.to_str().unwrap(), "worker", "none", "m");
    if let telchar_core::mcp::ServerConfig::Local { environment, .. } = &mut server {
        environment.insert("FAKE_TAILBUS_LOG".into(), log.display().to_string());
    }
    let mcp = telchar_core::mcp::Mcp::connect(&telchar_core::mcp::McpConfig::default(), dir).await;
    let st = mcp.add(peer::SERVER, server).await;
    assert!(
        !matches!(st, telchar_core::mcp::Status::Failed(_)),
        "{st:?}"
    );
    Some((mcp, log))
}

fn tailbus_sends(log: &std::path::Path) -> Vec<Value> {
    std::fs::read_to_string(log)
        .unwrap_or_default()
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .filter(|e| e["call"] == "msg_send")
        .map(|e| e["args"].clone())
        .collect()
}

// D126 with D109: a tailbus request whose turn started a background agent
// stays open until the agent ends: the sender gets a progress note saying
// it waits, the background agent's ask is the request's own, and the
// answer is the turn its report starts, sent only then.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_tailbus_requests_answer_waits_for_its_background_agents() {
    let _serial = serial();
    let e = start(vec![
        guarded_startup(),
        turn_part(REC, "launch"),
        expect_interrupt(),
    ]);
    let Some((mcp, log)) = fake_tailbus(e.dir.path()).await else {
        eprintln!("skipped: python3 is not installed");
        return;
    };
    let asker = Asked::new(Reply::Once(None));
    let mut o = options();
    o.mcp = Some(mcp);
    let mut s = Session::new(
        &loaded(e.dir.path()),
        e.dir.path().to_path_buf(),
        o,
        asker.clone(),
        None,
    )
    .unwrap();
    s.set_tailbus_server(Some(telchar_core::tailbus_peer::SERVER.into()));
    let m = telchar_core::tailbus_peer::Incoming {
        id: "01REQ".into(),
        kind: telchar_core::tailbus_peer::Kind::Request,
        from: "coord@far-mac".into(),
        to: "worker@this-mac".into(),
        owner: None,
        body: FIRST.into(),
        reply_to: None,
        expects_reply: true,
        attachments: vec![],
        ask: None,
        answer: None,
    };
    let jobs = s.jobs();
    let shown = Shown::default();
    let mut sink = shown.clone();
    let served = tokio::spawn(async move {
        let r = s.prompt_from_tailbus(&m, &mut sink).await;
        (s, r)
    });
    let notes = |l: &std::path::Path| -> Vec<Value> {
        tailbus_sends(l)
            .into_iter()
            .filter(|a| a["progress"] == json!(true))
            .collect()
    };
    until("the sender is told it waits", || !notes(&log).is_empty()).await;
    assert_eq!(notes(&log)[0]["body"], "waiting for 1 background agent");
    assert_eq!(notes(&log)[0]["reply_to"], "01REQ");
    assert!(
        tailbus_sends(&log)
            .iter()
            .all(|a| a["progress"] == json!(true)),
        "not answered while its agent runs: {:?}",
        tailbus_sends(&log)
    );
    assert!(!served.is_finished());
    let run = e.fake.run(0);
    agent_ends_and_claude_answers(&run).await;
    let (s, r) = within("settled", served).await.unwrap();
    r.unwrap();
    let answers: Vec<Value> = tailbus_sends(&log)
        .into_iter()
        .filter(|a| a["progress"] != json!(true))
        .collect();
    assert_eq!(answers.len(), 1, "{answers:?}");
    assert_eq!(answers[0]["reply_to"], "01REQ");
    assert_eq!(answers[0]["body"], OWN);
    drop(s);
    drop(jobs);
    close_global().await;
    check(&e.fake);
}
