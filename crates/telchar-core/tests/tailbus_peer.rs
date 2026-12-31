//! Telchar as a tailbus peer (D91), against a fake `tailbus mcp`
//! (`fixtures/tailbus_mcp.py`) and a scripted model: the server Telchar
//! starts and what it's told, the tools only the runtime calls kept from
//! the model, waiting for messages, and a request always answered, once.

use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use telchar_core::config::{Config, Loaded};
use telchar_core::mcp::{Mcp, McpConfig};
use telchar_core::permission::{Fixed, Reply};
use telchar_core::session::{Options, Session, Sink};
use telchar_core::tailbus_peer::{self as peer, Incoming, Kind};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

struct Collect(String);
impl Sink for Collect {
    fn text(&mut self, d: &str) {
        self.0.push_str(d);
    }
}

fn python() -> Option<&'static str> {
    ["python3", "python"].into_iter().find(|p| {
        std::process::Command::new(p)
            .arg("--version")
            .output()
            .is_ok_and(|o| o.status.success())
    })
}

/// A model that calls the tool named on a `call NAME ARGS` line of the
/// user's message, then says "done"; with no such line it answers
/// "plain answer". It records every request.
async fn model(log: Arc<Mutex<Vec<Value>>>) -> String {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let (mut s, _) = l.accept().await.unwrap();
            let log = log.clone();
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut tmp = [0u8; 8192];
                let body = loop {
                    let n = s.read(&mut tmp).await.unwrap();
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
                            break serde_json::from_slice::<Value>(&buf[i + 4..i + 4 + len])
                                .unwrap();
                        }
                    }
                };
                log.lock().unwrap().push(body.clone());
                let last = body["messages"].as_array().unwrap().last().unwrap().clone();
                let content = last["content"].as_str().unwrap_or("").to_string();
                let call = content
                    .lines()
                    .find_map(|l| l.strip_prefix("call "))
                    .filter(|_| last["role"] == "user" && body.get("tools").is_some());
                let chunk = if let Some(rest) = call {
                    let (name, args) = rest.split_once(' ').unwrap_or((rest, "{}"));
                    json!({"choices": [{"delta": {"tool_calls": [{"index": 0, "id": "c1", "type": "function", "function": {"name": name, "arguments": args}}]}, "finish_reason": "tool_calls"}]})
                } else if last["role"] == "tool" {
                    json!({"choices": [{"delta": {"content": "done"}, "finish_reason": "stop"}]})
                } else {
                    json!({"choices": [{"delta": {"content": "plain answer"}, "finish_reason": "stop"}]})
                };
                let sse = format!("data: {chunk}\n\ndata: [DONE]\n\n");
                let _ = s.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{sse}", sse.len()).as_bytes()).await;
            });
        }
    });
    format!("http://{addr}/v1")
}

struct Rig {
    _dir: tempfile::TempDir,
    root: PathBuf,
    log: PathBuf,
    inbox: PathBuf,
    mcp: Arc<Mcp>,
    requests: Arc<Mutex<Vec<Value>>>,
    config: Value,
}

/// A fake `tailbus` binary (a script running the fixture) started the way
/// Telchar starts the real one ([`peer::server_config`]).
async fn rig(py: &str, text_only: bool) -> Rig {
    rig_with(py, text_only, &[]).await
}

/// [`rig`], with more variables for the fake.
async fn rig_with(py: &str, text_only: bool, extra: &[(&str, &str)]) -> Rig {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let fixture = format!(
        "{}/tests/fixtures/tailbus_mcp.py",
        env!("CARGO_MANIFEST_DIR")
    );
    let bin = root.join("tailbus");
    telchar_test_support::write_executable(
        &bin,
        format!("#!/bin/sh\nexec {py} {fixture} \"$@\"\n"),
    );
    let (log, inbox) = (root.join("log.jsonl"), root.join("inbox.json"));
    let mut server = peer::server_config(
        bin.to_str().unwrap(),
        "api",
        &peer::billing("fake", false, None),
        "fake/m",
    );
    if let telchar_core::mcp::ServerConfig::Local { environment, .. } = &mut server {
        environment.insert("FAKE_TAILBUS_LOG".into(), log.display().to_string());
        environment.insert("FAKE_TAILBUS_INBOX".into(), inbox.display().to_string());
        if text_only {
            environment.insert("FAKE_TAILBUS_TEXT_ONLY".into(), "1".into());
        }
        for (k, v) in extra {
            environment.insert(k.to_string(), v.to_string());
        }
    }
    let requests = Arc::new(Mutex::new(Vec::new()));
    let base = model(requests.clone()).await;
    let config_json = json!({
        "model": "fake/m", "snapshots": false,
        "providers": {"fake": {"protocol": "openai-chat", "settings": {"baseURL": base, "apiKey": "x"}}}
    });
    let config: Config = serde_json::from_value(config_json.clone()).unwrap();
    let _: Config = config;
    let mcp: Arc<Mcp> = Mcp::connect(&McpConfig::default(), &root).await;
    let st = mcp.add(peer::SERVER, server).await;
    assert!(
        !matches!(st, telchar_core::mcp::Status::Failed(_)),
        "{st:?}"
    );
    Rig {
        _dir: dir,
        root,
        log,
        inbox,
        mcp,
        requests,
        config: config_json,
    }
}

impl Rig {
    fn session(&self, reply: Reply) -> Session {
        self.session_with(reply, json!([]))
    }

    fn session_with(&self, reply: Reply, permissions: Value) -> Session {
        let mut c = self.config.clone();
        c["permissions"] = permissions;
        let loaded = Loaded {
            config: serde_json::from_value(c).unwrap(),
            files: vec![],
            root: self.root.clone(),
            ..Default::default()
        };
        Session::new(
            &loaded,
            self.root.clone(),
            Options {
                agent: None,
                model: None,
                resume: None,
                title: Some("t".into()),
                parent: None,
                id: None,
                questioner: None,
                mcp: Some(self.mcp.clone()),
            },
            Arc::new(Fixed(reply)),
            None,
        )
        .map(|mut s| {
            s.set_tailbus_server(Some(peer::SERVER.into()));
            s
        })
        .unwrap()
    }

    fn logged(&self) -> Vec<Value> {
        std::fs::read_to_string(&self.log)
            .unwrap_or_default()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }

    /// How many times the fake started.
    fn starts(&self) -> usize {
        self.logged()
            .into_iter()
            .filter(|e| e.get("started").is_some())
            .count()
    }

    fn calls(&self, tool: &str) -> Vec<Value> {
        self.logged()
            .into_iter()
            .filter(|e| e["call"] == tool)
            .map(|e| e["args"].clone())
            .collect()
    }
}

fn request(id: &str, body: &str) -> Incoming {
    Incoming {
        id: id.into(),
        kind: Kind::Request,
        from: "helper@m".into(),
        to: "api@m".into(),
        owner: None,
        body: body.into(),
        reply_to: None,
        expects_reply: true,
        attachments: vec![],
        ask: None,
        answer: None,
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn telchar_starts_tailbus_mcp_with_its_name_billing_and_model() {
    let Some(py) = python() else { return };
    let r = rig(py, false).await;
    let log = r.logged();
    let started = &log.iter().find(|e| e.get("started").is_some()).unwrap();
    assert_eq!(started["argv"], json!(["mcp"]));
    assert_eq!(
        started["started"],
        json!({"TAILBUS_AGENT": "api", "TAILBUS_BILLING": "api_key:fake", "TAILBUS_MODEL": "fake/m"})
    );
    let client = log.iter().find_map(|e| e.get("client")).unwrap();
    assert_eq!(
        client["name"], "telchar",
        "tailbus tells Telchar apart by clientInfo"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn the_model_never_sees_the_runtimes_tools() {
    let Some(py) = python() else { return };
    let r = rig(py, false).await;
    let mut s = r.session(Reply::Once(None));
    let mut out = Collect(String::new());
    s.prompt("hello", &mut out).await.unwrap();
    let req = r.requests.lock().unwrap()[0].clone();
    let tools: Vec<String> = req["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|t| t["function"]["name"].as_str().map(str::to_string))
        .collect();
    for t in [
        "tailbus_msg_send",
        "tailbus_peer_list",
        "tailbus_msg_inbox",
        "tailbus_msg_cancel",
        // Where a sent message is now (#408).
        "tailbus_msg_thread",
    ] {
        assert!(tools.contains(&t.to_string()), "{t} offered: {tools:?}");
    }
    for t in peer::RUNTIME_TOOLS {
        let name = format!("tailbus_{t}");
        assert!(!tools.contains(&name), "{name} hidden: {tools:?}");
    }
    // Not even inside Code Mode: the server is direct.
    assert!(
        !req.to_string().contains("tools[\\\"tailbus\\\"]"),
        "not in Code Mode"
    );
    // A model calling one anyway is refused, and tailbus never gets it.
    let mut out = Collect(String::new());
    s.prompt("call tailbus_msg_wait {\"timeout\": 1}", &mut out)
        .await
        .unwrap();
    assert!(r.calls("msg_wait").is_empty(), "{:?}", r.logged());
}

#[tokio::test(flavor = "multi_thread")]
async fn the_runtime_waits_and_reads_structured_messages() {
    let Some(py) = python() else { return };
    let r = rig(py, false).await;
    std::fs::write(
        &r.inbox,
        json!([{"id": "01A", "kind": "request", "from": "helper@m", "to": "api@m",
                "body": "review it", "expects_reply": true, "created_at": 1, "owner": null}])
        .to_string(),
    )
    .unwrap();
    let c = r.mcp.client(peer::SERVER).unwrap();
    let b = peer::wait(&c).await.unwrap().unwrap();
    assert_eq!(b.messages.len(), 1);
    assert_eq!(
        (b.messages[0].id.as_str(), &b.messages[0].kind),
        ("01A", &Kind::Request)
    );
    // Taken once: the next wait is empty.
    assert!(peer::wait(&c).await.unwrap().unwrap().messages.is_empty());
    assert_eq!(r.calls("msg_wait")[0], json!({"timeout": peer::WAIT_SECS}));
}

/// #505: while tailbus says delivery is paused, each wait passes the
/// pause on and the loop waits before asking again; the first wait after
/// it that has no pause passes on that it ended, once, before the
/// messages that waited.
#[tokio::test(flavor = "multi_thread")]
async fn the_wait_loop_says_when_a_pause_ends() {
    let Some(py) = python() else { return };
    let dir = tempfile::tempdir().unwrap();
    let pause = dir.path().join("paused");
    std::fs::write(&pause, "").unwrap();
    let r = rig_with(
        py,
        false,
        &[("FAKE_TAILBUS_PAUSE_FILE", pause.to_str().unwrap())],
    )
    .await;
    std::fs::write(
        &r.inbox,
        json!([{"id": "01A", "kind": "request", "from": "helper@m", "to": "api@m",
                "body": "review it", "expects_reply": true, "owner": null}])
        .to_string(),
    )
    .unwrap();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let task = tokio::spawn(peer::wait_loop_pausing(
        r.mcp.clone(),
        peer::SERVER.into(),
        tx,
        std::time::Duration::from_millis(50),
    ));
    async fn next(rx: &mut tokio::sync::mpsc::UnboundedReceiver<peer::Event>) -> peer::Event {
        tokio::time::timeout(std::time::Duration::from_secs(30), rx.recv())
            .await
            .expect("an event")
            .expect("the loop runs")
    }
    for _ in 0..3 {
        let e = next(&mut rx).await;
        assert!(
            matches!(&e, peer::Event::Paused(why) if why.contains("paused your messages")),
            "{e:?}"
        );
    }
    std::fs::remove_file(&pause).unwrap();
    // Pauses already on their way may come first; then the end, once,
    // and the request after it.
    let mut e = next(&mut rx).await;
    while matches!(e, peer::Event::Paused(_)) {
        e = next(&mut rx).await;
    }
    assert_eq!(e, peer::Event::Resumed);
    let m = next(&mut rx).await;
    assert!(
        matches!(&m, peer::Event::Message(m) if m.id == "01A"),
        "{m:?}"
    );
    // Waits without a pause say nothing more.
    tokio::time::sleep(std::time::Duration::from_millis(600)).await;
    assert!(rx.try_recv().is_err());
    task.abort();
    // The first wait is a full one; each after a paused answer is short,
    // up to and including the one that saw the pause end, so the end is
    // seen within seconds; then full ones again.
    let secs: Vec<u64> = r
        .calls("msg_wait")
        .iter()
        .map(|a| a["timeout"].as_u64().unwrap())
        .collect();
    let resumed = secs
        .iter()
        .rposition(|&s| s == peer::PAUSED_WAIT_SECS)
        .expect("short waits while paused");
    assert_eq!(secs[0], peer::WAIT_SECS, "{secs:?}");
    assert!(
        secs[1..=resumed]
            .iter()
            .all(|&s| s == peer::PAUSED_WAIT_SECS),
        "{secs:?}"
    );
    assert!(resumed + 1 < secs.len(), "{secs:?}");
    assert!(
        secs[resumed + 1..].iter().all(|&s| s == peer::WAIT_SECS),
        "{secs:?}"
    );
    const { assert!(peer::PAUSED_WAIT_SECS <= 5) };
}

#[tokio::test(flavor = "multi_thread")]
async fn an_older_tailbus_without_structured_messages_is_told_apart() {
    let Some(py) = python() else { return };
    let r = rig(py, true).await;
    std::fs::write(
        &r.inbox,
        json!([{"id": "01A", "kind": "request"}]).to_string(),
    )
    .unwrap();
    let c = r.mcp.client(peer::SERVER).unwrap();
    assert_eq!(peer::wait(&c).await.unwrap(), None);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_request_the_model_doesnt_answer_gets_its_final_reply() {
    let Some(py) = python() else { return };
    let r = rig(py, false).await;
    let mut s = r.session(Reply::Once(None));
    let m = request("01A", "What's the status?");
    let mut out = Collect(String::new());
    s.prompt_from_tailbus(&m, &mut out).await.unwrap();
    let sent = r.calls("msg_send");
    assert_eq!(
        sent,
        vec![json!({"to": "helper@m", "body": "plain answer", "reply_to": "01A"})]
    );
    // The model got the framed message as data.
    let req = r.requests.lock().unwrap().last().unwrap().clone();
    let user = req["messages"].as_array().unwrap().last().unwrap()["content"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(
        user.starts_with("<tailbus-message id=\"01A\" kind=\"request\" from=\"helper@m\">"),
        "{user}"
    );
    assert!(user.contains("not from your user"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_request_the_model_answers_isnt_answered_twice() {
    let Some(py) = python() else { return };
    let r = rig(py, false).await;
    let mut s = r.session(Reply::Once(None));
    // A progress note first doesn't count as the answer…
    let m = request(
        "01A",
        "call tailbus_msg_send {\"to\": \"helper@m\", \"body\": \"working\", \"reply_to\": \"01A\", \"progress\": true}",
    );
    s.prompt_from_tailbus(&m, &mut Collect(String::new()))
        .await
        .unwrap();
    let sent = r.calls("msg_send");
    assert_eq!(sent.len(), 2, "progress, then the final reply: {sent:?}");
    assert_eq!(sent[1]["body"], "done");
    // …a real reply does.
    let m = request(
        "01B",
        "call tailbus_msg_send {\"to\": \"helper@m\", \"body\": \"here it is\", \"reply_to\": \"01B\"}",
    );
    s.prompt_from_tailbus(&m, &mut Collect(String::new()))
        .await
        .unwrap();
    let sent = r.calls("msg_send");
    assert_eq!(sent.len(), 3, "{sent:?}");
    assert_eq!(sent[2]["body"], "here it is");
    // Answering the same request again sends nothing.
    s.answer_tailbus(&m, "again").await;
    assert_eq!(r.calls("msg_send").len(), 3);
}

/// A reply the model sends to a tailbus request in another turn (the
/// user's own, or another request's), before the request's own turn runs,
/// answers it too (#346 keeps this): that turn sends nothing more.
#[tokio::test(flavor = "multi_thread")]
async fn a_reply_sent_in_another_turn_answers_the_request() {
    let Some(py) = python() else { return };
    let r = rig(py, false).await;
    let mut s = r.session(Reply::Once(None));
    s.prompt(
        "call tailbus_msg_send {\"to\": \"helper@m\", \"body\": \"early\", \"reply_to\": \"01C\"}",
        &mut Collect(String::new()),
    )
    .await
    .unwrap();
    let m = request(
        "01D",
        "call tailbus_msg_send {\"to\": \"helper@m\", \"body\": \"for 01E\", \"reply_to\": \"01E\"}",
    );
    s.prompt_from_tailbus(&m, &mut Collect(String::new()))
        .await
        .unwrap();
    let bodies = || -> Vec<Value> {
        r.calls("msg_send")
            .into_iter()
            .map(|a| a["body"].clone())
            .collect()
    };
    assert_eq!(
        bodies(),
        vec![json!("early"), json!("for 01E"), json!("done")]
    );
    for id in ["01C", "01E"] {
        s.prompt_from_tailbus(&request(id, "status?"), &mut Collect(String::new()))
            .await
            .unwrap();
    }
    assert_eq!(bodies().len(), 3, "{:?}", bodies());
}

#[tokio::test(flavor = "multi_thread")]
async fn notices_and_responses_get_no_reply() {
    let Some(py) = python() else { return };
    let r = rig(py, false).await;
    let mut s = r.session(Reply::Once(None));
    for kind in [Kind::Notice, Kind::Response] {
        let mut m = request("01N", "fyi");
        m.kind = kind;
        m.expects_reply = false;
        s.prompt_from_tailbus(&m, &mut Collect(String::new()))
            .await
            .unwrap();
    }
    assert!(r.calls("msg_send").is_empty(), "{:?}", r.logged());
}

#[tokio::test(flavor = "multi_thread")]
async fn tailbus_receive_rules_say_who_may_send_requests() {
    let Some(py) = python() else { return };
    let r = rig(py, false).await;
    let s = r.session(Reply::Once(None));
    assert!(s.tailbus_allows(&request("01A", "x")).is_ok());
    // Allowed by default, as `bus_receive` is: no question.
    let s = r.session(Reply::Reject(None));
    assert!(s.tailbus_allows(&request("01A", "x")).is_ok());
    // An `ask` rule asks; a refusal refuses.
    let s = r.session_with(
        Reply::Reject(None),
        json!([{"action": "tailbus_receive", "resource": "*", "effect": "ask"}]),
    );
    assert!(s.tailbus_allows(&request("01A", "x")).is_err());
    // Rules by sender address, without asking (the questioner says yes).
    let s = r.session_with(
        Reply::Once(None),
        json!([{"action": "tailbus_receive", "resource": "helper@*", "effect": "deny"}]),
    );
    assert!(s.tailbus_allows(&request("01A", "x")).is_err());
    let mut other = request("01A", "x");
    other.from = "design@m".into();
    assert!(s.tailbus_allows(&other).is_ok());
    let s = r.session_with(
        Reply::Reject(None),
        json!([
            {"action": "tailbus_receive", "resource": "*", "effect": "ask"},
            {"action": "tailbus_receive", "resource": "design@m", "effect": "allow"}
        ]),
    );
    assert!(s.tailbus_allows(&other).is_ok());
    assert!(s.tailbus_allows(&request("01A", "x")).is_err());
}

#[tokio::test(flavor = "multi_thread")]
async fn off_tailbus_a_tailbus_server_the_user_configured_keeps_its_tools() {
    let Some(py) = python() else { return };
    let r = rig(py, false).await;
    let mut s = r.session(Reply::Once(None));
    s.set_tailbus_server(None);
    s.prompt("hello", &mut Collect(String::new()))
        .await
        .unwrap();
    let req = r.requests.lock().unwrap()[0].clone();
    let tools = req["tools"].to_string();
    assert!(
        tools.contains("tailbus_msg_wait") && tools.contains("tailbus_msg_recv"),
        "{tools}"
    );
    // And no answer goes out for it.
    s.prompt_from_tailbus(&request("01A", "x"), &mut Collect(String::new()))
        .await
        .unwrap();
    assert!(r.calls("msg_send").is_empty());
}

/// A local bus request, `hop` along its chain, from `worker`.
fn bus_request(id: &str, body: &str, hop: u32) -> telchar_core::bus::Message {
    telchar_core::bus::Message {
        id: id.into(),
        kind: telchar_core::bus::Kind::Request,
        from: "ses_worker".into(),
        from_name: "worker".into(),
        to: "ses_me".into(),
        to_name: "me".into(),
        reply_to: None,
        body: body.into(),
        sent: 0,
        hop,
        project: String::new(),
        via: None,
        from_kind: None,
        repo: None,
        task: None,
    }
}

/// Regression (#408): a model took `msg_send`'s "stored" as final. Every
/// send's result says the status is a snapshot and names `msg_thread` to
/// look it up; with `msg_thread` denied, nothing points at it.
#[tokio::test(flavor = "multi_thread")]
async fn a_sends_result_says_its_status_is_a_snapshot_and_where_to_look() {
    let Some(py) = python() else { return };
    let r = rig(py, false).await;
    let last_result = |r: &Rig| -> String {
        let reqs = r.requests.lock().unwrap();
        let body = reqs.last().unwrap();
        body["messages"]
            .as_array()
            .unwrap()
            .iter()
            .rev()
            .find(|m| m["role"] == "tool")
            .map(|m| m["content"].to_string())
            .unwrap_or_default()
    };
    let note = telchar_core::relayed::sent_note("tailbus_msg_thread with its id");
    let sends = [
        "call tailbus_msg_send {\"to\": \"other@m\", \"body\": \"ask\"}",
        "call tailbus_msg_send {\"to\": \"other@m\", \"body\": \"re\", \"reply_to\": \"01Z\"}",
    ];
    let mut s = r.session(Reply::Once(None));
    for line in sends {
        tokio::time::timeout(
            std::time::Duration::from_secs(30),
            s.prompt(line, &mut Collect(String::new())),
        )
        .await
        .expect("in time")
        .unwrap();
        let got = last_result(&r);
        assert!(got.contains(&note), "{line}: {got}");
    }
    // Another tool's result has none.
    tokio::time::timeout(
        std::time::Duration::from_secs(30),
        s.prompt("call tailbus_peer_list {}", &mut Collect(String::new())),
    )
    .await
    .expect("in time")
    .unwrap();
    assert!(!last_result(&r).contains("snapshot"), "{}", last_result(&r));
    // msg_thread denied: no lookup to point at.
    let mut s = r.session_with(
        Reply::Once(None),
        json!([{"action": "tailbus_msg_thread", "resource": "*", "effect": "deny"}]),
    );
    tokio::time::timeout(
        std::time::Duration::from_secs(30),
        s.prompt(sends[0], &mut Collect(String::new())),
    )
    .await
    .expect("in time")
    .unwrap();
    assert!(!last_result(&r).contains("snapshot"), "{}", last_result(&r));
}

/// #408: a send tailbus refused (`isError`) sent nothing, so its result
/// gets no note about a status.
#[tokio::test(flavor = "multi_thread")]
async fn a_failed_sends_result_gets_no_note() {
    let Some(py) = python() else { return };
    let r = rig_with(py, false, &[("FAKE_TAILBUS_FAIL", "msg_send")]).await;
    let mut s = r.session(Reply::Once(None));
    tokio::time::timeout(
        std::time::Duration::from_secs(30),
        s.prompt(
            "call tailbus_msg_send {\"to\": \"other@m\", \"body\": \"ask\"}",
            &mut Collect(String::new()),
        ),
    )
    .await
    .expect("in time")
    .unwrap();
    let reqs = r.requests.lock().unwrap();
    let got = reqs.last().unwrap()["messages"]
        .as_array()
        .unwrap()
        .iter()
        .rev()
        .find(|m| m["role"] == "tool")
        .map(|m| m["content"].to_string())
        .unwrap_or_default();
    assert!(got.contains("failed msg_send"), "{got}");
    assert!(!got.contains("snapshot"), "{got}");
}

/// D125: tailbus carries no hop count today, so a tailbus turn is at
/// `UNCOUNTED_HOP`, and a request it sends on with `msg_send` goes as the
/// model made it, with no count added.
#[tokio::test(flavor = "multi_thread")]
async fn a_tailbus_request_goes_without_a_count_when_tailbus_takes_none() {
    let Some(py) = python() else { return };
    let r = rig(py, false).await;
    let mut s = r.session(Reply::Once(None));
    let m = request(
        "01A",
        "call tailbus_msg_send {\"to\": \"other@m\", \"body\": \"ask on\"}",
    );
    s.prompt_from_tailbus(&m, &mut Collect(String::new()))
        .await
        .unwrap();
    let sent = r.calls("msg_send");
    assert_eq!(sent[0]["body"], "ask on");
    assert!(sent[0].get("hop").is_none(), "{sent:?}");
}

/// D125: a tailbus whose `msg_send` takes a `hop` gets the request's count:
/// one past the running turn's, whatever transport carried the turn.
#[tokio::test(flavor = "multi_thread")]
async fn a_tailbus_that_takes_a_hop_gets_the_chains_count() {
    let Some(py) = python() else { return };
    let r = rig_with(py, false, &[("FAKE_TAILBUS_HOP", "1")]).await;
    let mut s = r.session(Reply::Once(None));
    // From an uncounted tailbus turn: UNCOUNTED_HOP + 1.
    let m = request(
        "01A",
        "call tailbus_msg_send {\"to\": \"other@m\", \"body\": \"ask on\"}",
    );
    s.prompt_from_tailbus(&m, &mut Collect(String::new()))
        .await
        .unwrap();
    // From a bus turn at hop 1: 2.
    let b = bus_request(
        "01B",
        "call tailbus_msg_send {\"to\": \"other@m\", \"body\": \"from the bus\"}",
        1,
    );
    s.prompt_from_bus(&b, &mut Collect(String::new()))
        .await
        .unwrap();
    // From the person's own turn: 0. A reply carries none.
    s.prompt(
        "call tailbus_msg_send {\"to\": \"other@m\", \"body\": \"mine\"}",
        &mut Collect(String::new()),
    )
    .await
    .unwrap();
    let sent: Vec<(Value, Value)> = r
        .calls("msg_send")
        .into_iter()
        .map(|a| {
            (
                a["body"].clone(),
                a.get("hop").cloned().unwrap_or(Value::Null),
            )
        })
        .collect();
    assert_eq!(
        sent,
        vec![
            (
                json!("ask on"),
                json!(telchar_core::relayed::UNCOUNTED_HOP + 1)
            ),
            // The tailbus turn's own answer: a reply, no count.
            (json!("done"), Value::Null),
            (json!("from the bus"), json!(2)),
            (json!("mine"), json!(0)),
        ]
    );
}

/// D125: a request through tailbus from a turn already `MAX_HOPS - 1`
/// along its chain is refused in the session, before the call is made, and
/// the model is told why; a reply from the same turn still goes.
#[tokio::test(flavor = "multi_thread")]
async fn a_tailbus_request_too_far_along_its_chain_is_refused_before_it_goes() {
    let Some(py) = python() else { return };
    let r = rig(py, false).await;
    let mut s = r.session(Reply::Once(None));
    let b = bus_request(
        "01B",
        "call tailbus_msg_send {\"to\": \"other@m\", \"body\": \"one more\"}",
        telchar_core::relayed::MAX_HOPS - 1,
    );
    s.prompt_from_bus(&b, &mut Collect(String::new()))
        .await
        .unwrap();
    assert!(r.calls("msg_send").is_empty(), "{:?}", r.calls("msg_send"));
    // The model was told, as the call's result.
    let reqs = r.requests.lock().unwrap().clone();
    let told = reqs.last().unwrap()["messages"].to_string();
    assert!(
        told.contains("refused: this request would be the 5th in a chain of requests between agents (the most is 4), which looks like a loop. Answer the request you were given instead."),
        "{told}"
    );
    // A reply from a turn that far along isn't a request: it goes.
    let b = bus_request(
        "01C",
        "call tailbus_msg_send {\"to\": \"helper@m\", \"body\": \"answer\", \"reply_to\": \"01T\"}",
        telchar_core::relayed::MAX_HOPS - 1,
    );
    s.prompt_from_bus(&b, &mut Collect(String::new()))
        .await
        .unwrap();
    assert_eq!(r.calls("msg_send").len(), 1);
}

/// D125: when tailbus's `msg_send` takes a `hop`, the model's copy of its
/// schema doesn't show it: Telchar fills it in, as it keeps the runtime's
/// own tools from the model.
#[tokio::test(flavor = "multi_thread")]
async fn the_model_never_sees_the_hop_argument() {
    let Some(py) = python() else { return };
    let r = rig_with(py, false, &[("FAKE_TAILBUS_HOP", "1")]).await;
    // The server lists it…
    let listed = r
        .mcp
        .tools()
        .into_iter()
        .find(|t| t.remote == "msg_send")
        .unwrap();
    assert!(peer::takes_hop(&listed.schema), "{}", listed.schema);
    // …the model isn't shown it.
    let mut s = r.session(Reply::Once(None));
    s.prompt("hello", &mut Collect(String::new()))
        .await
        .unwrap();
    let req = r.requests.lock().unwrap()[0].clone();
    let send = req["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["function"]["name"] == "tailbus_msg_send")
        .cloned()
        .expect("msg_send is offered");
    assert!(
        send["function"]["parameters"]["properties"]
            .get("hop")
            .is_none(),
        "{send}"
    );
    // Off tailbus, a tailbus server the user configured shows it as it is.
    assert!(peer::takes_hop(&peer::model_schema(
        None,
        peer::SERVER,
        "msg_send",
        &listed.schema
    )));
}

/// The rig's session in auto mode, its classifier the rig's model, which
/// never answers a check with a verdict: anything sent to it is blocked.
fn auto_session(r: &Rig) -> Session {
    let mut c = r.config.clone();
    c["autoMode"] = json!({"model": "fake/m"});
    let loaded = Loaded {
        config: serde_json::from_value(c).unwrap(),
        files: vec![],
        root: r.root.clone(),
        ..Default::default()
    };
    let mut s = Session::new(
        &loaded,
        r.root.clone(),
        Options {
            agent: None,
            model: None,
            resume: None,
            title: Some("t".into()),
            parent: None,
            id: None,
            questioner: None,
            mcp: Some(r.mcp.clone()),
        },
        Arc::new(Fixed(Reply::Reject(None))),
        None,
    )
    .unwrap();
    s.set_tailbus_server(Some(peer::SERVER.into()));
    assert_eq!(s.auto_unavailable(), None);
    s.set_permission_mode(Some(telchar_core::permission_mode::Mode::Auto))
        .unwrap();
    s
}

fn checks(r: &Rig) -> usize {
    r.requests
        .lock()
        .unwrap()
        .iter()
        .filter(|b| {
            b.to_string()
                .contains("permission check of Telchar's auto mode")
        })
        .count()
}

/// #457: in auto mode, the model's own answer to the tailbus request its
/// turn serves, to that request's sender, goes without auto mode's
/// classifier, and Telchar doesn't answer again.
#[tokio::test(flavor = "multi_thread")]
async fn in_auto_mode_the_turns_own_tailbus_answer_skips_the_classifier() {
    let Some(py) = python() else { return };
    let r = rig(py, false).await;
    let mut s = auto_session(&r);
    let m = request(
        "01A",
        "call tailbus_msg_send {\"to\": \"helper@m\", \"body\": \"here it is\", \"reply_to\": \"01A\"}",
    );
    s.prompt_from_tailbus(&m, &mut Collect(String::new()))
        .await
        .unwrap();
    assert_eq!(checks(&r), 0);
    let sent = r.calls("msg_send");
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert_eq!(sent[0]["body"], "here it is");
}

/// #457: what isn't the turn's own plain reply still goes to the
/// classifier (blocked here), and Telchar answers with the final text: a
/// reply with files attached, one to someone else (a progress note too),
/// one that asks back, one naming another request, one with an argument
/// an own reply doesn't have.
#[tokio::test(flavor = "multi_thread")]
async fn in_auto_mode_other_tailbus_sends_go_to_the_classifier() {
    let Some(py) = python() else { return };
    let r = rig(py, false).await;
    let cases = [
        (
            "01B",
            r#"{"to": "helper@m", "body": "x", "reply_to": "01B", "attachments": ["/etc/hosts"]}"#,
        ),
        (
            "01C",
            r#"{"to": "other@m", "body": "x", "reply_to": "01C"}"#,
        ),
        (
            "01D",
            r#"{"to": "helper@m", "body": "x", "reply_to": "01D", "expects_reply": true}"#,
        ),
        (
            "01E",
            r#"{"to": "helper@m", "body": "x", "reply_to": "01Z"}"#,
        ),
        (
            "01F",
            r#"{"to": "other@m", "body": "x", "reply_to": "01F", "progress": true}"#,
        ),
        (
            "01G",
            r#"{"to": "helper@m", "body": "x", "reply_to": "01G", "cc": "other@m"}"#,
        ),
    ];
    for (i, (id, args)) in cases.iter().enumerate() {
        // A session each: three blocks in a row would pause auto mode.
        let mut s = auto_session(&r);
        let m = request(id, &format!("call tailbus_msg_send {args}"));
        s.prompt_from_tailbus(&m, &mut Collect(String::new()))
            .await
            .unwrap();
        assert_eq!(checks(&r), i + 1, "{id}");
        let sent = r.calls("msg_send");
        assert_eq!(sent.len(), i + 1, "{id}: only Telchar's answer: {sent:?}");
        assert_eq!(sent[i]["reply_to"], *id, "{sent:?}");
        assert_eq!(sent[i]["body"], "done", "{sent:?}");
        assert!(sent[i].get("attachments").is_none(), "{sent:?}");
    }
}

/// The next event from a wait loop, within 30 seconds.
async fn next_event(rx: &mut tokio::sync::mpsc::UnboundedReceiver<peer::Event>) -> peer::Event {
    tokio::time::timeout(std::time::Duration::from_secs(30), rx.recv())
        .await
        .expect("an event")
        .expect("the loop runs")
}

/// A request for the wait loop tests.
fn waiting_request() -> String {
    json!([{"id": "01A", "kind": "request", "from": "helper@m", "to": "api@m",
            "body": "review it", "expects_reply": true, "owner": null}])
    .to_string()
}

/// #511: while tailbus's daemon is away, `tailbus mcp` answers a wait
/// with an error and no message data. That's a failed wait, not a tailbus
/// too old to send messages: the loop says so once and keeps trying, and
/// when waits go well again it says so and passes on what waited.
#[tokio::test(flavor = "multi_thread")]
async fn an_error_while_waiting_is_retried_and_messages_come_again() {
    let Some(py) = python() else { return };
    let dir = tempfile::tempdir().unwrap();
    let down = dir.path().join("down");
    std::fs::write(&down, "").unwrap();
    let r = rig_with(
        py,
        false,
        &[("FAKE_TAILBUS_DOWN_FILE", down.to_str().unwrap())],
    )
    .await;
    std::fs::write(&r.inbox, waiting_request()).unwrap();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let task = tokio::spawn(peer::wait_loop_with(
        r.mcp.clone(),
        peer::SERVER.into(),
        tx,
        waits(100, 3_600_000),
    ));
    let e = next_event(&mut rx).await;
    assert!(
        matches!(&e, peer::Event::Failing(why) if why.contains("daemon isn't running")),
        "{e:?}"
    );
    std::fs::remove_file(&down).unwrap();
    assert_eq!(next_event(&mut rx).await, peer::Event::Back);
    let m = next_event(&mut rx).await;
    assert!(
        matches!(&m, peer::Event::Message(m) if m.id == "01A"),
        "{m:?}"
    );
    task.abort();
    assert!(r.calls("msg_wait").len() >= 3);
}

/// #511: a tailbus that really sends no message data is told apart by its
/// tool list, so nothing is taken from it, and said to be too old once,
/// however often it's asked again. Each time, its server is started
/// again: an update only shows in a new `tailbus mcp`. Once updated, the
/// loop says it's back and passes on what waited.
#[tokio::test(flavor = "multi_thread")]
async fn an_old_tailbus_is_said_once_and_taken_from_once_updated() {
    let Some(py) = python() else { return };
    let dir = tempfile::tempdir().unwrap();
    let old = dir.path().join("old");
    std::fs::write(&old, "").unwrap();
    let r = rig_with(
        py,
        false,
        &[("FAKE_TAILBUS_OLD_FILE", old.to_str().unwrap())],
    )
    .await;
    std::fs::write(&r.inbox, waiting_request()).unwrap();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let task = tokio::spawn(peer::wait_loop_with(
        r.mcp.clone(),
        peer::SERVER.into(),
        tx,
        waits(100, 3_600_000),
    ));
    assert_eq!(next_event(&mut rx).await, peer::Event::TooOld);
    // Asked again, each time in a new server, saying nothing more and
    // taking nothing: its tool list tells it's too old.
    let start = std::time::Instant::now();
    while r.starts() < 4 {
        assert!(
            start.elapsed() < std::time::Duration::from_secs(30),
            "not asked again: {} starts",
            r.starts()
        );
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(rx.try_recv().is_err(), "said once");
    assert!(
        r.calls("msg_wait").is_empty(),
        "nothing taken while too old"
    );
    std::fs::remove_file(&old).unwrap();
    assert_eq!(next_event(&mut rx).await, peer::Event::Back);
    let m = next_event(&mut rx).await;
    assert!(
        matches!(&m, peer::Event::Message(m) if m.id == "01A"),
        "{m:?}"
    );
    task.abort();
}

/// #511: a tailbus too old to send messages is asked again at once when
/// something else starts its MCP server again, not only after the long
/// wait between checks.
#[tokio::test(flavor = "multi_thread")]
async fn an_old_tailbus_is_asked_again_when_its_server_restarts() {
    let Some(py) = python() else { return };
    let dir = tempfile::tempdir().unwrap();
    let old = dir.path().join("old");
    std::fs::write(&old, "").unwrap();
    let r = rig_with(
        py,
        false,
        &[("FAKE_TAILBUS_OLD_FILE", old.to_str().unwrap())],
    )
    .await;
    std::fs::write(&r.inbox, waiting_request()).unwrap();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let task = tokio::spawn(peer::wait_loop_with(
        r.mcp.clone(),
        peer::SERVER.into(),
        tx,
        waits(3_600_000, 3_600_000),
    ));
    assert_eq!(next_event(&mut rx).await, peer::Event::TooOld);
    std::fs::remove_file(&old).unwrap();
    let _ = r.mcp.restart(peer::SERVER).await;
    assert_eq!(next_event(&mut rx).await, peer::Event::Back);
    let m = next_event(&mut rx).await;
    assert!(
        matches!(&m, peer::Event::Message(m) if m.id == "01A"),
        "{m:?}"
    );
    task.abort();
}

/// The waits for the wait loop tests: `recheck` and `restart` in ms.
fn waits(recheck: u64, restart: u64) -> peer::Waits {
    peer::Waits {
        pause: std::time::Duration::from_millis(50),
        recheck: std::time::Duration::from_millis(recheck),
        restart: std::time::Duration::from_millis(restart),
    }
}

/// #511: when the daemon refused its hold on the name (another live
/// session held it), that `tailbus mcp` fails every wait for the rest of
/// its life. Once waits have failed long enough, the loop starts the
/// server again, and the new one takes messages once the name is free.
#[tokio::test(flavor = "multi_thread")]
async fn a_refused_hold_is_retried_in_a_new_server() {
    let Some(py) = python() else { return };
    let dir = tempfile::tempdir().unwrap();
    let refuse = dir.path().join("refuse");
    let r = rig_with(
        py,
        false,
        &[("FAKE_TAILBUS_REFUSE_FILE", refuse.to_str().unwrap())],
    )
    .await;
    std::fs::write(&refuse, "").unwrap();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let task = tokio::spawn(peer::wait_loop_with(
        r.mcp.clone(),
        peer::SERVER.into(),
        tx,
        waits(3_600_000, 200),
    ));
    let e = next_event(&mut rx).await;
    assert!(
        matches!(&e, peer::Event::Failing(why) if why.contains("already holds")),
        "{e:?}"
    );
    // The other session is gone; the refused server stays refused.
    std::fs::remove_file(&refuse).unwrap();
    std::fs::write(&r.inbox, waiting_request()).unwrap();
    assert_eq!(next_event(&mut rx).await, peer::Event::Back);
    let m = next_event(&mut rx).await;
    assert!(
        matches!(&m, peer::Event::Message(m) if m.id == "01A"),
        "{m:?}"
    );
    task.abort();
    assert!(r.starts() >= 2, "started again");
}

/// #511: a server that can't be started counts as failing, and is said;
/// once it starts again, the loop says it's back.
#[tokio::test(flavor = "multi_thread")]
async fn a_server_that_wont_start_is_said_to_be_failing() {
    let Some(py) = python() else { return };
    let dir = tempfile::tempdir().unwrap();
    let exit = dir.path().join("exit");
    let r = rig_with(
        py,
        false,
        &[("FAKE_TAILBUS_EXIT_FILE", exit.to_str().unwrap())],
    )
    .await;
    std::fs::write(&exit, "").unwrap();
    // It goes, and can't start again.
    let _ = r.mcp.restart(peer::SERVER).await;
    assert!(r.mcp.client(peer::SERVER).is_none());
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let task = tokio::spawn(peer::wait_loop_with(
        r.mcp.clone(),
        peer::SERVER.into(),
        tx,
        waits(3_600_000, 3_600_000),
    ));
    let e = next_event(&mut rx).await;
    assert!(
        matches!(&e, peer::Event::Failing(why) if why.contains("MCP server isn't running")),
        "{e:?}"
    );
    std::fs::remove_file(&exit).unwrap();
    assert_eq!(next_event(&mut rx).await, peer::Event::Back);
    task.abort();
}

/// #511: too old, then failing, then too old again: each is said, so
/// what's shown never keeps a reason that no longer holds.
#[tokio::test(flavor = "multi_thread")]
async fn too_old_is_said_again_after_failures() {
    let Some(py) = python() else { return };
    let dir = tempfile::tempdir().unwrap();
    let (old, exit) = (dir.path().join("old"), dir.path().join("exit"));
    std::fs::write(&old, "").unwrap();
    let r = rig_with(
        py,
        false,
        &[
            ("FAKE_TAILBUS_OLD_FILE", old.to_str().unwrap()),
            ("FAKE_TAILBUS_EXIT_FILE", exit.to_str().unwrap()),
        ],
    )
    .await;
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let task = tokio::spawn(peer::wait_loop_with(
        r.mcp.clone(),
        peer::SERVER.into(),
        tx,
        waits(100, 3_600_000),
    ));
    assert_eq!(next_event(&mut rx).await, peer::Event::TooOld);
    // The next check's server can't start.
    std::fs::write(&exit, "").unwrap();
    let e = next_event(&mut rx).await;
    assert!(matches!(&e, peer::Event::Failing(_)), "{e:?}");
    std::fs::remove_file(&exit).unwrap();
    assert_eq!(next_event(&mut rx).await, peer::Event::TooOld);
    task.abort();
}
