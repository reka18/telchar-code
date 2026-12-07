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
/// Wait until the just-written fake `tailbus` can run. On Linux, a child
/// another test thread was forking while the script was open for writing
/// holds that write descriptor until it execs, and running the script
/// meanwhile fails with ETXTBSY ("Text file busy"). Once that child execs
/// nothing writes the script again, so one successful run means every later
/// one works. The probe exits before the fixture starts.
fn runnable(program: &std::path::Path) {
    let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        match std::process::Command::new(program)
            .env("FAKE_TAILBUS_PROBE", "1")
            .status()
        {
            Ok(s) => {
                assert!(s.success(), "the fake tailbus's probe failed: {s}");
                return;
            }
            Err(e) if e.kind() == std::io::ErrorKind::ExecutableFileBusy => {
                assert!(
                    std::time::Instant::now() < until,
                    "the fake tailbus stayed busy: {e}"
                );
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            Err(e) => panic!("can't run the fake tailbus: {e}"),
        }
    }
}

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
    std::fs::write(
        &bin,
        format!(
            "#!/bin/sh\n[ -n \"$FAKE_TAILBUS_PROBE\" ] && exit 0\nexec {py} {fixture} \"$@\"\n"
        ),
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    runnable(&bin);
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
    let mut s = r.session(Reply::Once);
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
    let mut s = r.session(Reply::Once);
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
    let mut s = r.session(Reply::Once);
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

#[tokio::test(flavor = "multi_thread")]
async fn notices_and_responses_get_no_reply() {
    let Some(py) = python() else { return };
    let r = rig(py, false).await;
    let mut s = r.session(Reply::Once);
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
    let s = r.session(Reply::Once);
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
        Reply::Once,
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
    let mut s = r.session(Reply::Once);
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
