//! Claude Code's background agents on the phone (D109, stage 3) end to
//! end, in process: each session's `agents` count, the list and stop
//! routes (with their auth, another session's agents and ids that aren't
//! a running agent), the `agent_*` events, and no `agent_progress` in low
//! data mode. The agents come from a scripted [`AgentSource`] fed Claude
//! Code's own task events through the registry's task table; the fake
//! `claude` drives the same answers in `tests/claude_agent_background.rs`.

use super::control_tests::{code, post, until};
use super::tap::{agents_answer, AgentSource, Command, AGENT_PROGRESS_EVERY};
use super::watch_tests::{get, instant, next, stream, subscribe, W, WAIT};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use telchar_ai::claude_agent::registry::{AgentStop, STOPPED_REMOTE};
use telchar_ai::claude_agent::tasks::{Table, Task};
use tokio::sync::watch;

/// Sessions' task tables, fed task events as Claude Code sends them.
#[derive(Default)]
struct Scripted {
    tables: Mutex<HashMap<String, Table>>,
    signals: Mutex<HashMap<String, watch::Sender<u64>>>,
    stops: Mutex<Vec<(String, String)>>,
}

impl Scripted {
    fn signal(&self, session: &str) -> watch::Sender<u64> {
        self.signals
            .lock()
            .unwrap()
            .entry(session.to_string())
            .or_insert_with(|| watch::channel(0).0)
            .clone()
    }

    fn event(&self, session: &str, m: Value) {
        self.tables
            .lock()
            .unwrap()
            .entry(session.to_string())
            .or_default()
            .apply(&m);
        self.signal(session).send_modify(|g| *g += 1);
    }

    fn start(&self, session: &str, id: &str, kind: &str, description: &str) {
        self.event(
            session,
            json!({"type": "system", "subtype": "task_started", "task_id": id,
                   "description": description, "task_type": kind,
                   "subagent_type": "general-purpose", "is_backgrounded": true}),
        );
    }

    fn progress(&self, session: &str, id: &str, tokens: u64) {
        self.event(
            session,
            json!({"type": "system", "subtype": "task_progress", "task_id": id,
                   "usage": {"total_tokens": tokens, "tool_uses": tokens / 100},
                   "last_tool_name": "Bash"}),
        );
    }

    fn end(&self, session: &str, id: &str, status: &str) {
        self.event(
            session,
            json!({"type": "system", "subtype": "task_notification", "task_id": id,
                   "status": status, "summary": format!("{id} {status}")}),
        );
    }
}

impl AgentSource for Scripted {
    fn tasks(&self, session: &str) -> Vec<Task> {
        self.tables
            .lock()
            .unwrap()
            .get(session)
            .map(Table::all)
            .unwrap_or_default()
    }
    fn changes(&self, session: &str) -> watch::Receiver<u64> {
        self.signal(session).subscribe()
    }
    fn stop<'a>(
        &'a self,
        session: &'a str,
        id: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<AgentStop, String>> + Send + 'a>> {
        Box::pin(async move {
            let t = self.tasks(session).into_iter().find(|t| t.id == id);
            let Some(t) = t.filter(|t| t.background && t.kind == "local_agent") else {
                return Ok(AgentStop::Unknown);
            };
            if !t.running {
                return Ok(AgentStop::Ended);
            }
            self.stops
                .lock()
                .unwrap()
                .push((session.to_string(), id.to_string()));
            if let Some(tb) = self.tables.lock().unwrap().get_mut(session) {
                tb.set_why(id, STOPPED_REMOTE);
            }
            self.event(
                session,
                json!({"type": "system", "subtype": "task_updated", "task_id": id,
                       "patch": {"status": "killed"}}),
            );
            Ok(AgentStop::Stopped)
        })
    }
}

/// `v` has what schema definition `def` requires, each field of the type
/// it says.
fn matches(def: &str, v: &Value) {
    let schema: Value =
        serde_json::from_str(include_str!("../../../../docs/remote-protocol.schema.json")).unwrap();
    let defs = &schema["$defs"];
    let d = match def.strip_prefix("events.") {
        Some(t) => &defs["events"]["properties"][t],
        None => &defs[def],
    };
    assert!(d.is_object(), "{def} is in the schema");
    let d = if d["type"] == "array" { &d["items"] } else { d };
    let one = |v: &Value| {
        for k in d["required"].as_array().into_iter().flatten() {
            assert!(v.get(k.as_str().unwrap()).is_some(), "{def}: {k} in {v}");
        }
        for (k, p) in d["properties"].as_object().into_iter().flatten() {
            let Some(x) = v.get(k) else { continue };
            let types: Vec<&str> = match &p["type"] {
                Value::String(t) => vec![t.as_str()],
                Value::Array(a) => a.iter().filter_map(Value::as_str).collect(),
                _ => continue,
            };
            let is = match x {
                Value::Null => "null",
                Value::Bool(_) => "boolean",
                Value::Number(_) => "integer",
                Value::String(_) => "string",
                Value::Array(_) => "array",
                Value::Object(_) => "object",
            };
            assert!(types.contains(&is), "{def}: {k} is {is}, not {types:?}");
        }
    };
    match v.as_array() {
        Some(a) => a.iter().for_each(one),
        None => one(v),
    }
}

async fn eventually(what: &str, f: impl Fn() -> bool) {
    let deadline = tokio::time::Instant::now() + WAIT;
    while !f() {
        assert!(tokio::time::Instant::now() < deadline, "{what}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// The routes: listed from the session's process, stopped and audited;
/// an unknown id, a background shell's, a foreground subagent's and
/// another session's agent are 404 without a stop; a device without the
/// session's grant gets 404 for all of it; a session no process holds is
/// 409 `closed`.
#[tokio::test(flavor = "multi_thread")]
async fn the_agents_routes_list_and_stop_only_this_sessions_agents() {
    let w = W::start(instant()).await;
    w.stored("ses_a");
    w.stored("ses_b");
    w.stored("ses_closed");
    let src = Arc::new(Scripted::default());
    w.hub.set_agent_source(src.clone());
    let _a = w.tap("ses_a").await;
    let _b = w.tap("ses_b").await;
    src.start("ses_a", "a1", "local_agent", "Review the parser");
    src.progress("ses_a", "a1", 1200);
    src.start("ses_a", "sh1", "local_bash", "npm run dev");
    src.event(
        "ses_a",
        json!({"type": "system", "subtype": "task_started", "task_id": "fg1",
               "description": "Foreground", "task_type": "local_agent",
               "is_backgrounded": false}),
    );
    src.start("ses_b", "b1", "local_agent", "Secret work");
    let (_p, c) = w.phone(&["ses_a", "ses_closed"]).await;
    let r = get(&c, "/v1/sessions/ses_a/agents").await;
    assert_eq!(r.status, 200, "{}", r.body);
    matches("agents", &r.body);
    let list = r.body.as_array().unwrap();
    assert_eq!(list.len(), 1, "{}", r.body);
    assert_eq!(list[0]["id"], "a1");
    assert_eq!(list[0]["description"], "Review the parser");
    assert_eq!(list[0]["type"], "general-purpose");
    assert_eq!(list[0]["tokens"], 1200);
    assert_eq!(list[0]["tool_uses"], 12);
    assert_eq!(list[0]["last_tool"], "Bash");
    // Another session's: never listed, never stopped from here.
    assert_eq!(
        code(&get(&c, "/v1/sessions/ses_b/agents").await),
        (404, Some("not_found"))
    );
    for id in ["b1", "sh1", "fg1", "nope", "..%2f..", "a1%00"] {
        let r = post(
            &c,
            &format!("/v1/sessions/ses_a/agents/{id}/stop"),
            Value::Null,
        )
        .await;
        assert_eq!(code(&r), (404, Some("not_found")), "{id}");
    }
    assert_eq!(
        code(&post(&c, "/v1/sessions/ses_b/agents/b1/stop", Value::Null).await),
        (404, Some("not_found"))
    );
    assert!(src.stops.lock().unwrap().is_empty());
    // A closed session has none.
    assert_eq!(
        code(&get(&c, "/v1/sessions/ses_closed/agents").await),
        (409, Some("closed"))
    );
    // Only POST stops.
    assert_eq!(
        get(&c, "/v1/sessions/ses_a/agents/a1/stop").await.status,
        404
    );
    let r = post(&c, "/v1/sessions/ses_a/agents/a1/stop", Value::Null).await;
    assert_eq!(r.body, json!({"stopped": true}), "{}", r.body);
    matches("agentStopResponse", &r.body);
    assert_eq!(
        *src.stops.lock().unwrap(),
        [("ses_a".to_string(), "a1".to_string())]
    );
    let r = post(&c, "/v1/sessions/ses_a/agents/a1/stop", Value::Null).await;
    assert_eq!(r.body, json!({"stopped": false}));
    assert_eq!(get(&c, "/v1/sessions/ses_a/agents").await.body, json!([]));
    let log = w.store().log(None, 100).unwrap();
    assert_eq!(
        log.iter().filter(|x| x.action == "agent_stopped").count(),
        8,
        "each stop asked for on a granted session is audited, refused or not (6 + 2)"
    );
    assert!(
        log.iter()
            .any(|x| x.action == "agent_stopped" && x.detail.as_deref() == Some("a1")),
        "with the agent's id"
    );
    // A device with no grant on the session: 404 for the list and stop.
    let (_q, elsewhere) = w.phone(&["ses_other"]).await;
    assert_eq!(
        code(&get(&elsewhere, "/v1/sessions/ses_a/agents").await),
        (404, Some("not_found"))
    );
    assert_eq!(
        code(&post(&elsewhere, "/v1/sessions/ses_a/agents/a1/stop", Value::Null).await),
        (404, Some("not_found"))
    );
    w.stop().await;
}

/// Each session's `agents` count in `GET /v1/sessions` and the snapshot,
/// kept up to date as agents start and end; a closed session's is 0; the
/// machine lists the `agents` feature.
#[tokio::test(flavor = "multi_thread")]
async fn each_session_says_how_many_agents_run() {
    let w = W::start(instant()).await;
    w.stored("ses_a");
    w.stored("ses_closed");
    let src = Arc::new(Scripted::default());
    w.hub.set_agent_source(src.clone());
    let _a = w.tap("ses_a").await;
    w.hub.watch_agents("ses_a");
    let (_p, c) = w.phone(&["ses_a", "ses_closed"]).await;
    let m = get(&c, "/v1/machine").await.body;
    assert!(
        m["features"].as_array().unwrap().contains(&json!("agents")),
        "{m}"
    );
    let count = |body: &Value, id: &str| {
        body.as_array()
            .unwrap()
            .iter()
            .find(|s| s["id"] == id)
            .map(|s| s["agents"].clone())
    };
    let l = get(&c, "/v1/sessions").await.body;
    assert_eq!(count(&l, "ses_a"), Some(json!(0)));
    assert_eq!(count(&l, "ses_closed"), Some(json!(0)));
    src.start("ses_a", "a1", "local_agent", "One");
    src.start("ses_a", "a2", "local_agent", "Two");
    src.start("ses_a", "sh", "local_bash", "Not counted");
    let deadline = tokio::time::Instant::now() + WAIT;
    loop {
        let l = get(&c, "/v1/sessions").await.body;
        if count(&l, "ses_a") == Some(json!(2)) {
            break;
        }
        assert!(tokio::time::Instant::now() < deadline, "{l}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(get(&c, "/v1/sessions/ses_a").await.body["agents"], 2);
    for i in get(&c, "/v1/sessions").await.body.as_array().unwrap() {
        matches("sessionItem", i);
    }
    src.end("ses_a", "a1", "completed");
    src.end("ses_a", "a2", "failed");
    let deadline = tokio::time::Instant::now() + WAIT;
    loop {
        let l = get(&c, "/v1/sessions").await.body;
        if count(&l, "ses_a") == Some(json!(0)) {
            break;
        }
        assert!(tokio::time::Instant::now() < deadline, "{l}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    w.stop().await;
}

/// The events: `agent_started`, `agent_progress` (held to the interval:
/// several updates inside it send one) and `agent_ended` with how and why
/// it ended; a low data stream gets no `agent_progress`, and nothing
/// about a background shell.
#[tokio::test(flavor = "multi_thread")]
async fn agent_events_reach_the_phone_and_low_data_skips_progress() {
    let w = W::start(instant()).await;
    w.stored("ses_a");
    let src = Arc::new(Scripted::default());
    w.hub.set_agent_source(src.clone());
    w.hub.set_agent_progress_every(Duration::from_millis(300));
    let _a = w.tap("ses_a").await;
    w.hub.watch_agents("ses_a");
    let (_p, c) = w.phone(&["ses_a"]).await;
    let mut full = subscribe(&c, "ses_a").await;
    let mut low = stream(&c, "/v1/sessions/ses_a/events?detail=low", None).await;
    assert!(w.hub.sync().await);
    src.start("ses_a", "sh", "local_bash", "npm run dev");
    src.start("ses_a", "a1", "local_agent", "Review the parser");
    let s = until(&mut full, "agent_started").await;
    matches("envelope", &s);
    matches("events.agent_started", &s);
    assert_eq!(s["id"], "a1");
    assert_eq!(s["description"], "Review the parser");
    assert_eq!(s["agent_type"], "general-purpose");
    assert!(s["started"].as_u64().unwrap() > 0);
    for n in 1..=5 {
        src.progress("ses_a", "a1", n * 100);
    }
    let p = until(&mut full, "agent_progress").await;
    matches("events.agent_progress", &p);
    assert_eq!(p["id"], "a1");
    // Held to the interval, the latest progress goes once it allows.
    let deadline = tokio::time::Instant::now() + WAIT;
    let mut last = p;
    while last["tokens"] != 500 {
        assert!(tokio::time::Instant::now() < deadline, "{last}");
        last = until(&mut full, "agent_progress").await;
    }
    assert_eq!(last["last_tool"], "Bash");
    src.stop("ses_a", "a1").await.unwrap();
    let e = until(&mut full, "agent_ended").await;
    matches("events.agent_ended", &e);
    assert_eq!(e["id"], "a1");
    // Claude Code's `killed` patch, with no notification after it (its
    // process gone first), reaches the phone as `stopped`, as the
    // terminal shows it (#497).
    assert_eq!(e["status"], "stopped");
    assert_eq!(e["summary"], STOPPED_REMOTE);
    // The low stream: started and ended, never progress, never the shell.
    let mut types = Vec::new();
    loop {
        let (_, v) = next(&mut low).await;
        let t = v["type"].as_str().unwrap_or("").to_string();
        if t.starts_with("agent_") {
            assert_eq!(v["id"], "a1", "{v}");
            types.push(t.clone());
        }
        if t == "agent_ended" {
            break;
        }
    }
    assert_eq!(types, ["agent_started", "agent_ended"]);
    w.stop().await;
}

/// A stop the source can't carry out is 409, not a success.
#[tokio::test]
async fn a_failed_stop_is_unavailable() {
    struct Broken;
    impl AgentSource for Broken {
        fn tasks(&self, _: &str) -> Vec<Task> {
            Vec::new()
        }
        fn changes(&self, _: &str) -> watch::Receiver<u64> {
            watch::channel(0).1
        }
        fn stop<'a>(
            &'a self,
            _: &'a str,
            _: &'a str,
        ) -> Pin<Box<dyn Future<Output = Result<AgentStop, String>> + Send + 'a>> {
            Box::pin(async { Err("Claude Code went away".to_string()) })
        }
    }
    let e = agents_answer(&Broken, "ses_a", &Command::StopAgent("a1".into()))
        .await
        .unwrap_err();
    assert_eq!((e.status, e.code), (409, "unavailable"));
    let e = agents_answer(&Broken, "ses_a", &Command::Jobs)
        .await
        .unwrap_err();
    assert_eq!(e.status, 400);
    assert_eq!(
        agents_answer(&Broken, "ses_a", &Command::Agents)
            .await
            .unwrap(),
        json!([])
    );
}

/// Stress, bounded: 20 agents starting, progressing and ending in a
/// shuffled order, fast, while the watch sends their events. Every agent
/// is started once and ended once, never progresses after its end, and the
/// count settles at 0.
#[tokio::test(flavor = "multi_thread")]
async fn twenty_agents_in_random_order_settle() {
    let w = W::start(instant()).await;
    w.stored("ses_a");
    let src = Arc::new(Scripted::default());
    w.hub.set_agent_source(src.clone());
    w.hub.set_agent_progress_every(Duration::from_millis(5));
    let tap = w.tap("ses_a").await;
    w.hub.watch_agents("ses_a");
    // A fixed seed: the same order each run.
    let mut seed: u64 = 0x2545_f491_4f6c_dd1d;
    let mut rnd = |n: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % n as u64) as usize
    };
    let mut ops: Vec<(usize, u8)> = Vec::new();
    for a in 0..20 {
        ops.push((a, 0));
        for _ in 0..3 {
            ops.push((a, 1));
        }
        ops.push((a, 2));
    }
    // Shuffle, then put each agent's ops back in their order.
    for i in (1..ops.len()).rev() {
        let j = rnd(i + 1);
        ops.swap(i, j);
    }
    let mut next_op = [0u8; 20];
    let mut order = Vec::new();
    for (a, _) in ops {
        let op = next_op[a];
        next_op[a] += 1;
        order.push((
            a,
            if op == 0 {
                0
            } else if op < 4 {
                1
            } else {
                2
            },
        ));
    }
    for (i, (a, op)) in order.iter().enumerate() {
        let id = format!("a{a}");
        match op {
            0 => src.start("ses_a", &id, "local_agent", &format!("Agent {a}")),
            1 => src.progress("ses_a", &id, (i as u64 + 1) * 10),
            _ => src.end(
                "ses_a",
                &id,
                if a % 3 == 0 { "failed" } else { "completed" },
            ),
        }
        if i % 7 == 0 {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    }
    let mirror = tap.mirror().unwrap();
    eventually("the count settles", || mirror.agents() == 0).await;
    let ended = |m: &super::mirror::Mirror| {
        m.subscribe(Some((w.hub.epoch(), 0)))
            .events
            .iter()
            .filter(|e| e["type"] == "agent_ended")
            .count()
    };
    eventually("every end is sent", || ended(&mirror) == 20).await;
    let evs = mirror.subscribe(Some((w.hub.epoch(), 0))).events;
    let mut state: HashMap<String, u8> = HashMap::new();
    for e in evs.iter() {
        let id = e["id"].as_str().unwrap_or("").to_string();
        match e["type"].as_str() {
            Some("agent_started") => {
                assert_eq!(state.insert(id.clone(), 1), None, "started twice: {id}")
            }
            Some("agent_progress") => assert_eq!(state.get(&id), Some(&1), "{id}: {e}"),
            Some("agent_ended") => assert_eq!(state.insert(id.clone(), 2), Some(1), "{id}"),
            _ => {}
        }
    }
    assert_eq!(state.len(), 20);
    assert!(state.values().all(|s| *s == 2));
    assert!(AGENT_PROGRESS_EVERY >= Duration::from_secs(10));
    w.stop().await;
}
