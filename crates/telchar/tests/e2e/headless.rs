//! `telchar --headless --name NAME` (D91, D101): one long-lived session on
//! the local bus, run the way a `telchar headless` agent's service runs it,
//! against a scripted model. Other sessions reach it by its name; it never
//! joins tailbus, even with `TAILBUS_AGENT` set (a fake `tailbus mcp`
//! records any start); SIGTERM stops it; a restart continues the same
//! session. Requests come from an interactive member of the world's bus,
//! as the UI joins; a `telchar run`'s are refused (D101). `fake_tailbus` also serves the interactive tests in
//! `tailbus_ui`.

use crate::harness::{finish, python, Env, Out};
use crate::model::{Model, Reply, Script, M};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::time::{Duration, Instant};
use telchar::core::bus::{self as lbus, client, SessionKind};

/// A session on the world's local bus that says it's of `kind` (the UI
/// says interactive), once the broker answers.
pub(crate) async fn member(e: &Env, id: &str, kind: Option<SessionKind>) -> lbus::Bus {
    let mut m = client::session_member(id, Some(id), "/elsewhere", "build", "fake/m", true);
    m.kind = kind;
    let b = lbus::Bus::join(
        m,
        client::Options {
            start: false,
            dir: Some(e.root.join("bus")),
            ..Default::default()
        },
    );
    let start = Instant::now();
    while !matches!(
        b.ready(Duration::from_millis(500)).await,
        lbus::Joined::On(_)
    ) {
        assert!(
            start.elapsed() < Duration::from_secs(30),
            "couldn't join the bus"
        );
    }
    b
}

/// The id of a request `b` sends `to` with `body`.
pub(crate) async fn send(b: &lbus::Bus, to: &str, body: &str) -> String {
    let sent = b
        .send(to, lbus::Kind::Request, body, None, 0)
        .await
        .unwrap();
    sent[0]["id"].as_str().unwrap().to_string()
}

/// The response to request `id`.
pub(crate) async fn response(b: &lbus::Bus, id: &str) -> String {
    let start = Instant::now();
    loop {
        if let Some(m) = b.wait(Duration::from_secs(2), Some(id)).await {
            if m.kind == lbus::Kind::Response {
                return m.body;
            }
        }
        assert!(
            start.elapsed() < Duration::from_secs(60),
            "no answer to {id}"
        );
    }
}

/// Send `body` to `to` from `b`, and the answer.
pub(crate) async fn request(b: &lbus::Bus, to: &str, body: &str) -> String {
    let id = send(b, to, body).await;
    response(b, &id).await
}

/// `body` to `to` from a new interactive session, and the answer.
async fn ask(e: &Env, to: &str, body: &str) -> String {
    let id = format!("ses_ui{}", lbus::protocol::new_id().to_lowercase());
    let b = member(e, &id, Some(SessionKind::Interactive)).await;
    request(&b, to, body).await
}

pub(crate) struct Bus {
    pub log: PathBuf,
    pub inbox: PathBuf,
    pub bin: PathBuf,
}

/// A fake tailbus binary in the world's root: the fixture, logging to
/// `tailbus.log`, with messages from `inbox.json`.
pub(crate) fn fake_tailbus(e: &Env, py: &str) -> Bus {
    let fixture = format!(
        "{}/../telchar-core/tests/fixtures/tailbus_mcp.py",
        env!("CARGO_MANIFEST_DIR")
    );
    let (log, inbox, bin) = (
        e.root.join("tailbus.log"),
        e.root.join("inbox.json"),
        e.root.join("tailbus"),
    );
    telchar_test_support::write_executable(
        &bin,
        format!(
            "#!/bin/sh\nFAKE_TAILBUS_LOG='{}' FAKE_TAILBUS_INBOX='{}' FAKE_TAILBUS_LATER='{}' exec {py} {fixture} \"$@\"\n",
            log.display(),
            inbox.display(),
            e.root.join("later.json").display()
        ),
    );
    Bus { log, inbox, bin }
}

impl Bus {
    pub(crate) fn calls(&self, tool: &str) -> Vec<Value> {
        std::fs::read_to_string(&self.log)
            .unwrap_or_default()
            .lines()
            .filter_map(|l| serde_json::from_str::<Value>(l).ok())
            .filter(|e| e["call"] == tool)
            .map(|e| e["args"].clone())
            .collect()
    }
}

/// A headless agent named `name`, its log in a file read as it's written.
pub(crate) struct Agent {
    child: tokio::process::Child,
    log: PathBuf,
}

pub(crate) fn start(e: &Env, name: &str, vars: &[(&str, &str)]) -> Agent {
    start_with(e, name, &[], vars)
}

/// A headless agent run by `c` (`telchar __agent NAME`, say), its log in
/// a file read as it's written.
pub(crate) fn start_command(e: &Env, name: &str, mut c: tokio::process::Command) -> Agent {
    let log = e.root.join(format!("headless-{name}.log"));
    c.stderr(std::fs::File::create(&log).unwrap());
    Agent {
        child: c.spawn().unwrap(),
        log,
    }
}

/// [`start`], with more flags.
pub(crate) fn start_with(e: &Env, name: &str, flags: &[&str], vars: &[(&str, &str)]) -> Agent {
    // Truncated by a restart under the same name: only this run's lines.
    let log = e.root.join(format!("headless-{name}.log"));
    let mut args = vec!["--headless", "--name", name];
    args.extend_from_slice(flags);
    let mut c = e.command(&args);
    c.envs(vars.iter().copied())
        .stderr(std::fs::File::create(&log).unwrap());
    Agent {
        child: c.spawn().unwrap(),
        log,
    }
}

impl Agent {
    pub(crate) fn said(&self) -> String {
        std::fs::read_to_string(&self.log).unwrap_or_default()
    }

    pub(crate) async fn wait_for(&self, text: &str) {
        let start = Instant::now();
        while !self.said().contains(text) {
            assert!(
                start.elapsed() < Duration::from_secs(60),
                "never said {text:?}:\n{}",
                self.said()
            );
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    /// [`Agent::wait_for`], and when it never says `text`: whether the
    /// agent still runs, and what `more` gives (what the test saw
    /// meanwhile) after the agent's log, so a failure explains itself.
    pub(crate) async fn wait_for_or(&mut self, text: &str, more: impl FnOnce() -> String) {
        let start = Instant::now();
        while !self.said().contains(text) {
            if start.elapsed() >= Duration::from_secs(60) {
                let state = match self.child.try_wait() {
                    Ok(None) => "still running".to_string(),
                    Ok(Some(s)) => format!("gone ({s})"),
                    Err(e) => format!("unknown ({e})"),
                };
                panic!(
                    "never said {text:?}; the agent is {state}. It said:\n{}\n{}",
                    self.said(),
                    more()
                );
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    /// SIGTERM, as a service manager stops it; its exit and its log.
    pub(crate) async fn stop(self) -> (Out, String) {
        let pid = self.child.id().unwrap() as i32;
        unsafe { kill(pid, 15) };
        let out = finish(self.child).await;
        let said = std::fs::read_to_string(&self.log).unwrap_or_default();
        (out, said)
    }
}

extern "C" {
    fn kill(pid: i32, sig: i32) -> i32;
}

/// Script lines for a `telchar run` that, given `prompt`, sends `body` to
/// `to` on the local bus, waits for the answer, and says `done`.
fn sender(script: Script, label: &str, prompt: &str, to: &str, body: &str, done: &str) -> Script {
    script
        .then(
            &format!("{label}-send"),
            M::tools().and(M::prompt(prompt)).and(M::step(0)),
            Reply::call("bus_send", json!({"to": to, "body": body})),
        )
        .then(
            &format!("{label}-wait"),
            M::tools().and(M::prompt(prompt)).and(M::step(1)),
            Reply::call("bus_wait", json!({"timeout": 60})),
        )
        .always(
            label,
            M::tools().and(M::prompt(prompt)).and(M::step(2)),
            Reply::text(done),
        )
}

/// What the agent answered the run that `label` scripted (its `bus_wait`
/// result).
fn answer(m: &Model, label: &str) -> String {
    let asked = m.by(label);
    assert!(!asked.is_empty(), "no {label}: {:?}", m.unmatched());
    crate::model::results(asked.last().unwrap()).join("\n")
}

/// A `telchar run` asking with `prompt`.
async fn run_ask(e: &Env, prompt: &str) -> Out {
    e.run(&["run", "--format", "json", prompt]).await
}

#[tokio::test(flavor = "multi_thread")]
async fn headless_answers_local_requests_stops_on_sigterm_and_continues_after_a_restart() {
    let e = Env::new();
    let script = Script::new()
        .titled("Headless")
        .always(
            "first",
            M::prompt("What's the status?"),
            Reply::text("All green."),
        )
        .always("second", M::prompt("And now?"), Reply::text("Still green."));
    let m = Model::start(script).await;
    e.config(&m.url, json!({}));

    let agent = start(&e, "api", &[]);
    agent.wait_for("started as api").await;
    let a = ask(&e, "api", "What's the status?").await;
    assert!(a.contains("All green."), "{a}");
    let (out, said) = agent.stop().await;
    assert_eq!(out.code, Some(0), "{}\n{said}", out.both());
    assert!(said.contains("local request"), "{said}");
    assert!(said.contains("stopped"), "{said}");
    assert!(
        out.stdout.is_empty(),
        "prints nothing on stdout: {}",
        out.stdout
    );
    let first = said
        .split("(session ")
        .nth(1)
        .and_then(|r| r.split(',').next())
        .unwrap()
        .to_string();

    // A restart continues the same session: its history carries over.
    let agent = start(&e, "api", &[]);
    agent
        .wait_for(&format!("continuing as api in {}", e.project.display()))
        .await;
    assert!(
        agent.said().contains(&format!("(session {first},")),
        "{}",
        agent.said()
    );
    let a = ask(&e, "api", "And now?").await;
    assert!(a.contains("Still green."), "{a}");
    let (out, said) = agent.stop().await;
    assert_eq!(out.code, Some(0), "{}\n{said}", out.both());
    let users = crate::harness::user_texts(&e.history(&first));
    assert!(
        users.iter().any(|u| u.contains("What's the status?")),
        "{users:?}"
    );
    assert!(users.iter().any(|u| u.contains("And now?")), "{users:?}");

    // Another name is another session.
    let agent = start(&e, "other", &[]);
    agent.wait_for("started as other").await;
    let a = ask(&e, "other", "What's the status?").await;
    assert!(a.contains("All green."), "{a}");
    let (_, said) = agent.stop().await;
    assert!(!said.contains(&first), "{said}");
}

/// A script that waits, at most 30 s, until `ready` exists: a hold no
/// model step can pass before the test says so (#407).
fn hold_script(ready: &std::path::Path) -> String {
    format!(
        "for i in $(seq 300); do [ -f '{}' ] && exit 0; sleep 0.1; done\n",
        ready.display()
    )
}

/// Script lines: given `prompt`, a session sends each of `asks` to
/// `helper`, holds (`sh hold.sh`) until the answers are in, collects
/// them with as many `bus_wait`s, and says `done`. A turn on an answer is
/// `again`.
fn collector(script: Script, label: &str, prompt: &str, asks: &[&str], done: &str) -> Script {
    let mut s = script;
    for (i, q) in asks.iter().enumerate() {
        s = s.then(
            &format!("{label}-send-{i}"),
            M::tools().and(M::prompt(prompt)).and(M::step(i)),
            Reply::call("bus_send", json!({"to": "helper", "body": q})),
        );
    }
    s = s.then(
        &format!("{label}-hold"),
        M::tools().and(M::prompt(prompt)).and(M::step(asks.len())),
        Reply::call(
            "shell",
            json!({"command": "sh hold.sh", "description": "hold"}),
        ),
    );
    for i in 0..asks.len() {
        s = s.then(
            &format!("{label}-wait-{i}"),
            M::tools()
                .and(M::prompt(prompt))
                .and(M::step(asks.len() + 1 + i)),
            Reply::call("bus_wait", json!({"timeout": 30})),
        );
    }
    s.always(
        label,
        M::tools()
            .and(M::prompt(prompt))
            .and(M::step(2 * asks.len() + 1)),
        Reply::text(done),
    )
}

/// A member named `helper` that answers `n` requests with "answer to
/// BODY", in the reverse of the order they came, then writes `ready`.
async fn helper(e: &Env, n: usize, ready: PathBuf) -> tokio::task::JoinHandle<()> {
    let helper = member(e, "ses_helper", Some(SessionKind::Interactive)).await;
    helper
        .update(client::Change {
            name: Some("helper".into()),
            ..Default::default()
        })
        .await
        .unwrap();
    let mut rx = helper.incoming().unwrap();
    tokio::spawn(async move {
        let mut got = Vec::new();
        while got.len() < n {
            let r = tokio::time::timeout(Duration::from_secs(60), rx.recv())
                .await
                .expect("the requests in time")
                .expect("open");
            if r.kind == lbus::Kind::Request {
                got.push(r);
            }
        }
        for r in got.iter().rev() {
            helper
                .send(
                    "",
                    lbus::Kind::Response,
                    &format!("answer to {}", r.body),
                    Some(&r.id),
                    0,
                )
                .await
                .unwrap();
            helper.ack(&r.id).await.unwrap();
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
        std::fs::write(&ready, "").unwrap();
    })
}

/// The tool results `label`'s step got, joined.
fn got(m: &Model, label: &str) -> String {
    m.by(label)
        .last()
        .map(|b| crate::model::results(b).join("\n"))
        .unwrap_or_default()
}

/// Regression (#407), on a headless agent with no repositories: answers
/// already waiting when its `bus_wait` ran were returned by it, then
/// waited for turns of their own. Each reaches its model once, and none
/// starts a turn.
#[tokio::test(flavor = "multi_thread")]
async fn a_headless_agents_bus_wait_answers_start_no_turn_of_their_own() {
    let e = Env::new();
    let ready = e.root.join("answers-sent");
    std::fs::write(e.project.join("hold.sh"), hold_script(&ready)).unwrap();
    let asks = ["q-one", "q-two", "q-three"];
    let m = Model::start(
        collector(
            Script::new().titled("Headless"),
            "collected",
            "fan out",
            &asks,
            "Collected all three.",
        )
        .always(
            "again",
            M::tools().and(M::prompt("answer to q-")),
            Reply::text("A second copy."),
        ),
    )
    .await;
    e.config(
        &m.url,
        json!({"permissions": [{"action": "shell", "resource": "*", "effect": "allow"}]}),
    );
    let agent = start(&e, "api", &[]);
    agent.wait_for("started as api").await;
    let answering = helper(&e, 3, ready).await;
    let ui = member(&e, "ses_ui", Some(SessionKind::Interactive)).await;
    assert_eq!(request(&ui, "api", "fan out").await, "Collected all three.");
    tokio::time::timeout(Duration::from_secs(60), answering)
        .await
        .expect("answered in time")
        .unwrap();
    let results = got(&m, "collected");
    for q in asks {
        let a = format!("answer to {q}");
        assert_eq!(results.matches(&a).count(), 1, "{a}: {results}");
    }
    // None starts a turn afterwards; the log says why.
    let start = Instant::now();
    while agent.said().matches("no turn of its own").count() < 3 {
        assert!(
            start.elapsed() < Duration::from_secs(30),
            "{}",
            agent.said()
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert!(m.by("again").is_empty(), "{}", agent.said());
    let (out, said) = agent.stop().await;
    assert_eq!(out.code, Some(0), "{}\n{said}", out.both());
}

/// #407 and #410, on an agent with a repository, whose requests run at
/// once in sessions of their own on one bus member: two requests each
/// send one of their own, both answers are in before either waits (the
/// second's first), and each `bus_wait` takes its own session's answer
/// alone. Neither answer starts a turn in the agent's own session.
#[tokio::test(flavor = "multi_thread")]
async fn parallel_requests_each_take_only_their_own_answer() {
    use telchar::core::agents::{self, Answers, Mode, UserSetup};
    let e = Env::new();
    let ready = e.root.join("answers-sent");
    let alpha = e.home.join("code/alpha");
    std::fs::create_dir_all(&alpha).unwrap();
    std::fs::write(alpha.join("hold.sh"), hold_script(&ready)).unwrap();
    e.git_in(&alpha, &["init", "-q", "-b", "main"]);
    e.git_in(&alpha, &["add", "-A"]);
    e.git_in(&alpha, &["commit", "-q", "--no-gpg-sign", "-m", "first"]);
    let alpha = alpha.canonicalize().unwrap();
    let script = Script::new().titled("Worker");
    let script = collector(script, "done-a", "fan out A", &["q-A"], "Done A.");
    let script = collector(script, "done-b", "fan out B", &["q-B"], "Done B.");
    let m = Model::start(script.always(
        "again",
        M::tools().and(M::prompt("answer to q-")),
        Reply::text("A second copy."),
    ))
    .await;
    e.config(&m.url, json!({}));
    let root = e.data.join("telchar/agents");
    let text = std::fs::read_to_string(e.config_dir.join("telchar.json")).unwrap();
    let user = UserSetup::from_config_text(&text, &e.config_dir, vec![e.home.clone()]);
    let mut a = Answers::new("worker");
    a.provider = Some("fake".into());
    a.model = Some("m".into());
    a.path = Some(std::env::var("PATH").unwrap_or_default());
    a.asks = agents::Asks::Auto;
    a.add_repository(agents::Repository::named_from(alpha));
    agents::save(&root, &a, Mode::New, &user).unwrap();
    let mut c = e.command(&["__agent", "worker"]);
    c.stderr(std::process::Stdio::piped());
    let child = c.spawn().unwrap();
    let pid = child.id().unwrap() as i32;
    let fg = member(&e, "ses_fg", Some(SessionKind::Interactive)).await;
    let start = Instant::now();
    while !fg
        .peers()
        .await
        .unwrap_or_default()
        .iter()
        .any(|p| p.name == "worker")
    {
        assert!(
            start.elapsed() < Duration::from_secs(30),
            "the agent never joined"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let answering = helper(&e, 2, ready).await;
    let (ra, rb) = tokio::join!(
        request(&fg, "worker", "fan out A"),
        request(&fg, "worker", "fan out B")
    );
    assert_eq!((ra.as_str(), rb.as_str()), ("Done A.", "Done B."));
    tokio::time::timeout(Duration::from_secs(60), answering)
        .await
        .expect("answered in time")
        .unwrap();
    for (label, own, other) in [("done-a", "q-A", "q-B"), ("done-b", "q-B", "q-A")] {
        let r = got(&m, label);
        assert_eq!(
            r.matches(&format!("answer to {own}")).count(),
            1,
            "{label}: {r}"
        );
        assert!(!r.contains(&format!("answer to {other}")), "{label}: {r}");
    }
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert!(m.by("again").is_empty(), "an answer started a turn");
    unsafe { kill(pid, 15) };
    let out = finish(child).await;
    assert_eq!(
        out.stderr.matches("no turn of its own").count(),
        2,
        "{}",
        out.both()
    );
}

/// Regression (D101): with `TAILBUS_AGENT` set, as tailbus's launcher
/// set it, `--headless` still never starts or contacts tailbus. It stays
/// on the local bus under `--name`.
#[tokio::test(flavor = "multi_thread")]
async fn headless_never_joins_tailbus_even_with_tailbus_agent_set() {
    let Some(py) = python() else { return };
    let e = Env::new();
    let script = Script::new().titled("Headless").always(
        "local",
        M::prompt("Local question"),
        Reply::text("Local answer."),
    );
    let m = Model::start(script).await;
    e.config(&m.url, json!({}));
    let b = fake_tailbus(&e, py);
    // A request waiting on tailbus that it must never take.
    std::fs::write(
        &b.inbox,
        json!([{"id": "01A", "kind": "request", "from": "helper@m", "to": "tb@m",
                "body": "Tailbus question", "expects_reply": true, "created_at": 1, "owner": null}])
        .to_string(),
    )
    .unwrap();
    let bin = b.bin.display().to_string();
    let agent = start(&e, "api", &[("TAILBUS_AGENT", "tb"), ("TAILBUS_BIN", &bin)]);
    agent.wait_for("started as api").await;
    let a = ask(&e, "api", "Local question").await;
    assert!(a.contains("Local answer."), "{a}");
    let (out, said) = agent.stop().await;
    assert_eq!(out.code, Some(0), "{}\n{said}", out.both());
    assert!(
        !b.log.exists(),
        "tailbus was started: {}",
        std::fs::read_to_string(&b.log).unwrap_or_default()
    );
    assert!(!said.contains("tailbus"), "{said}");
    assert!(m
        .seen()
        .iter()
        .all(|s| !crate::model::prompt(&s.body).contains("Tailbus question")));
}

#[tokio::test(flavor = "multi_thread")]
async fn headless_needs_a_name_the_local_bus_takes() {
    let e = Env::new();
    let m = Model::start(Script::new()).await;
    e.config(&m.url, json!({}));
    // No `--name`: a usage error, whatever `TAILBUS_AGENT` says.
    let out = e.run(&["--headless"]).await;
    assert_eq!(out.code, Some(2), "{}", out.both());
    assert!(out.stderr.contains("--name"), "{}", out.both());
    let mut c = e.command(&["--headless"]);
    c.env("TAILBUS_AGENT", "api");
    let out = finish(c.spawn().unwrap()).await;
    assert_eq!(out.code, Some(2), "{}", out.both());
    // A name the bus wouldn't take.
    for bad in ["Not A Name", "-x", "a--b", "1abc", "api-", ""] {
        let flag = format!("--name={bad}");
        let out = e.run(&["--headless", &flag]).await;
        assert_eq!(out.code, Some(2), "{bad:?}: {}", out.both());
        assert!(
            out.stderr.contains("not a local bus name"),
            "{bad:?}: {}",
            out.both()
        );
    }
    // `--name` is only for `--headless`.
    let out = e.run(&["--name", "api"]).await;
    assert_eq!(out.code, Some(2), "{}", out.both());
    // Nor an interactive-only flag's partner.
    let out = e
        .run(&["--headless", "--name", "api", "--prompt", "hi"])
        .await;
    assert_eq!(out.code, Some(2), "{}", out.both());
}

/// D101: a permission that would ask asks the sender (its asks are
/// covered in `agent_asks`); declined there, it's refused and the model
/// is told so.
#[tokio::test(flavor = "multi_thread")]
async fn a_permission_that_would_ask_asks_the_sender_and_a_decline_refuses_it() {
    let e = Env::new();
    let outside = e.root.join("outside.txt");
    std::fs::write(&outside, "secret").unwrap();
    let script = Script::new()
        .titled("Headless")
        .then(
            "read",
            M::prompt("Read it").and(M::step(0)),
            Reply::call("read", json!({"path": outside.display().to_string()})),
        )
        .always(
            "after",
            M::prompt("Read it").and(M::step(1)),
            Reply::text("Couldn't read it."),
        );
    let m = Model::start(script).await;
    e.config(&m.url, json!({}));
    let agent = start(&e, "api", &[]);
    agent.wait_for("started as api").await;
    let ui = member(&e, "ses_ui", Some(SessionKind::Interactive)).await;
    let mut rx = ui.incoming().unwrap();
    let id = send(&ui, "api", "Read it").await;
    let ask = tokio::time::timeout(Duration::from_secs(60), rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(ask.kind, lbus::Kind::Ask);
    let no = telchar::core::bus::ask::AnswerBody::of_reply(
        &telchar::core::permission::Reply::Reject(None),
    );
    ui.send(
        "",
        lbus::Kind::Answer,
        &serde_json::to_string(&no).unwrap(),
        Some(&ask.id),
        0,
    )
    .await
    .unwrap();
    let a = response(&ui, &id).await;
    assert!(a.contains("Couldn't read it."), "{a}");
    agent.stop().await;
    let results: Vec<String> = m
        .by("after")
        .iter()
        .flat_map(crate::model::results)
        .collect();
    assert!(
        results.iter().any(|r| r.contains("declined this")),
        "{results:?}"
    );
    assert!(!results.iter().any(|r| r.contains("secret")), "{results:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn sigterm_while_serving_tells_the_sender_it_was_shut_down() {
    let e = Env::new();
    let script = Script::new().titled("Headless").always(
        "slow",
        M::prompt("Take your time"),
        Reply::text("Thinking").then_stall(),
    );
    let m = Model::start(script).await;
    e.config(&m.url, json!({}));
    let agent = start(&e, "api", &[]);
    agent.wait_for("started as api").await;
    let ui = member(&e, "ses_ui", Some(SessionKind::Interactive)).await;
    let id = send(&ui, "api", "Take your time").await;
    agent.wait_for("local request").await;
    let start_wait = Instant::now();
    while m.by("slow").is_empty() {
        assert!(
            start_wait.elapsed() < Duration::from_secs(30),
            "never asked"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let (out, said) = agent.stop().await;
    assert_eq!(out.code, Some(0), "{}\n{said}", out.both());
    let a = response(&ui, &id).await;
    assert!(a.contains("shut down"), "{a}");
}

/// D101: a name a running session holds isn't taken from it, and the
/// agent doesn't run under another: it exits 1, its log naming the holder.
/// The holder keeps answering.
#[tokio::test(flavor = "multi_thread")]
async fn a_name_a_running_session_holds_stops_the_agent() {
    let e = Env::new();
    let script = Script::new().titled("Headless").always(
        "q",
        M::prompt("Still there?"),
        Reply::text("Yes."),
    );
    let m = Model::start(script).await;
    e.config(&m.url, json!({}));
    let session_of = |a: &Agent| {
        a.said()
            .split("(session ")
            .nth(1)
            .and_then(|r| r.split(',').next())
            .unwrap()
            .to_string()
    };
    let first = start(&e, "api", &[]);
    first.wait_for("started as api").await;
    let held_by = session_of(&first);
    // Continuing the holder's own session (the newest under the name).
    {
        let args = ["--headless", "--name", "api"];
        let mut c = e.command(&args);
        let out = tokio::time::timeout(Duration::from_secs(60), finish(c.spawn().unwrap()))
            .await
            .expect("the second agent kept running");
        assert_eq!(out.code, Some(1), "{args:?}: {}", out.both());
        assert!(
            out.stderr.contains(&format!(
                "the name api on the local bus is taken by a running headless agent (session {held_by}"
            )),
            "{args:?}: {}",
            out.both()
        );
        assert!(out.stderr.contains("another --name"), "{}", out.both());
        assert!(!out.stderr.contains("started as"), "{}", out.both());
    }
    let a = ask(&e, "api", "Still there?").await;
    assert!(a.contains("Yes."), "{a}");
    let (out, said) = first.stop().await;
    assert_eq!(out.code, Some(0), "{}\n{said}", out.both());

    // An interactive session named on the bus holds it the same way.
    let Some(mut ui) = crate::tui::Ui::start(&e, "") else {
        return;
    };
    ui.wait_for("/help for commands").await;
    ui.send(b"/bus name web\r").await;
    ui.wait_for("now web on the bus").await;
    let mut c = e.command(&["--headless", "--name", "web"]);
    let out = tokio::time::timeout(Duration::from_secs(60), finish(c.spawn().unwrap()))
        .await
        .expect("the agent kept running");
    assert_eq!(out.code, Some(1), "{}", out.both());
    assert!(
        out.stderr
            .contains("the name web on the local bus is taken by a running session (session "),
        "{}",
        out.both()
    );
}

/// D101: the bus switches don't apply to a headless agent, whose only way
/// in is the local bus: with `"bus": false` or `TELCHAR_BUS=0` it's still
/// on it, and answers.
#[tokio::test(flavor = "multi_thread")]
async fn headless_is_on_the_bus_whatever_the_bus_switches_say() {
    let e = Env::new();
    let script = Script::new().titled("Headless").always(
        "q",
        M::prompt("Are you on?"),
        Reply::text("On the bus."),
    );
    let m = Model::start(script).await;
    e.config(&m.url, json!({}));
    for (name, vars) in [
        ("cfg", [("TELCHAR_CONFIG_CONTENT", r#"{"bus": false}"#)]),
        ("env", [("TELCHAR_BUS", "0")]),
    ] {
        let agent = start(&e, name, &vars);
        agent.wait_for(&format!("started as {name}")).await;
        let a = ask(&e, name, "Are you on?").await;
        assert!(a.contains("On the bus."), "{name}: {a}\n{}", agent.said());
        let (out, said) = agent.stop().await;
        assert_eq!(out.code, Some(0), "{}\n{said}", out.both());
    }
}

/// D101: `--headless` takes `TAILBUS_AGENT` out of its environment, so a
/// shell command it runs (and any MCP server or child) doesn't see it.
#[tokio::test(flavor = "multi_thread")]
async fn a_headless_agents_commands_dont_see_tailbus_agent() {
    let e = Env::new();
    let script = Script::new()
        .titled("Headless")
        .then(
            "shell",
            M::prompt("Check the env").and(M::step(0)),
            Reply::call(
                "shell",
                json!({"command": "echo \"TB=${TAILBUS_AGENT:-unset}\"", "description": "env"}),
            ),
        )
        .always(
            "after",
            M::prompt("Check the env").and(M::step(1)),
            Reply::text("Checked."),
        );
    let m = Model::start(script).await;
    e.config(
        &m.url,
        json!({"permissions": [{"action": "shell", "resource": "*", "effect": "allow"}]}),
    );
    let agent = start(&e, "api", &[("TAILBUS_AGENT", "tb")]);
    agent.wait_for("started as api").await;
    let a = ask(&e, "api", "Check the env").await;
    assert!(a.contains("Checked."), "{a}");
    agent.stop().await;
    let results: Vec<String> = m
        .by("after")
        .iter()
        .flat_map(crate::model::results)
        .collect();
    assert!(
        results.iter().any(|r| r.contains("TB=unset")),
        "{results:?}"
    );
    assert!(!results.iter().any(|r| r.contains("TB=tb")), "{results:?}");
}

/// D101: every `--headless` serves only the user's foreground sessions. A
/// `telchar run`'s request is refused with the reason, and starts no
/// turn; so is one from another headless agent or a session that doesn't
/// say what it is. A background session the phone started is served.
#[tokio::test(flavor = "multi_thread")]
async fn headless_serves_only_foreground_sessions() {
    let e = Env::new();
    let script = Script::new().titled("Headless").always(
        "q",
        M::prompt("Who's there?"),
        Reply::text("Served."),
    );
    let script = sender(script, "run", "ask-it", "api", "Who's there?", "Asked.");
    let m = Model::start(script).await;
    e.config(&m.url, json!({}));
    let agent = start(&e, "api", &[]);
    agent.wait_for("started as api").await;
    run_ask(&e, "ask-it").await.ok();
    let a = answer(&m, "run");
    assert!(a.contains("Refused:"), "{a}");
    assert!(a.contains("is a run session"), "{a}");
    for (id, kind, what) in [
        ("ses_hl", Some(SessionKind::Headless), "a headless session"),
        (
            "ses_old",
            None,
            "not a session that says it's a foreground one",
        ),
    ] {
        let b = member(&e, id, kind).await;
        let a = request(&b, "api", "Who's there?").await;
        assert!(a.starts_with("Refused:") && a.contains(what), "{id}: {a}");
    }
    assert!(m.by("q").is_empty(), "a refused request started a turn");
    let bg = member(&e, "ses_bg", Some(SessionKind::Background)).await;
    assert_eq!(request(&bg, "api", "Who's there?").await, "Served.");
    let (out, said) = agent.stop().await;
    assert_eq!(out.code, Some(0), "{}\n{said}", out.both());
    assert!(said.contains("refused a request from"), "{said}");
    assert_eq!(m.by("q").len(), 1);
}

/// What a headless agent's turn says when it stops at its step limit
/// (D117), for an agent with no repositories.
fn stopped(n: &str) -> String {
    format!("Stopped at the step limit ({n}). Send a follow-up to carry on.")
}

/// The final step's request: the limit's instruction is its last message.
fn last_step() -> M {
    M::last("MAXIMUM STEPS REACHED")
}

/// D117: a turn that reaches its step limit ends as before, with the
/// forced last step's summary, and the sender's answer says first that it
/// stopped there and how to carry on. One answered under the limit (the
/// step before the last) says nothing of it. A follow-up carries on in the
/// same session, with its history and a fresh budget.
#[tokio::test(flavor = "multi_thread")]
async fn a_turn_at_the_step_limit_says_so_and_a_follow_up_carries_on() {
    let e = Env::new();
    let script = Script::new()
        .titled("Headless")
        .always(
            "summary",
            M::tools().and(M::prompt("Dig")).and(last_step()),
            Reply::text("Dug one hole; the second is left."),
        )
        .always(
            "dig",
            M::tools().and(M::prompt("Dig")),
            Reply::call(
                "shell",
                json!({"command": "echo dug >> dug.txt", "description": "dig"}),
            ),
        )
        .always(
            "carry-on",
            M::tools().and(M::prompt("Carry on")).and(last_step().not()),
            Reply::text("Dug the second."),
        )
        .always(
            "quick",
            M::tools().and(M::prompt("Quick")).and(last_step().not()),
            Reply::text("Quick answer."),
        );
    let m = Model::start(script).await;
    e.config(
        &m.url,
        json!({
            "agents": {"build": {"steps": 2}},
            "permissions": [{"action": "shell", "resource": "*", "effect": "allow"}]
        }),
    );
    let agent = start(&e, "api", &[]);
    agent.wait_for("started as api").await;
    let b = member(&e, "ses_ui1", Some(SessionKind::Interactive)).await;

    let a = request(&b, "api", "Dig two holes").await;
    assert_eq!(
        a,
        format!(
            "{}\n\nDug one hole; the second is left.",
            stopped("2 steps")
        )
    );
    assert_eq!(m.by("dig").len(), 1, "one step ran its tool");
    assert_eq!(m.by("summary").len(), 1);

    // Answered on the first of two steps: under the limit.
    assert_eq!(request(&b, "api", "Quick question").await, "Quick answer.");

    // The follow-up: the same session, its history, a fresh budget.
    assert_eq!(
        request(&b, "api", "Carry on digging").await,
        "Dug the second."
    );
    let follow = m.by("carry-on");
    assert_eq!(follow.len(), 1);
    let history = crate::model::messages(&follow[0]);
    assert!(
        history
            .iter()
            .any(|h| crate::model::content(h).contains("Dug one hole")),
        "{history:?}"
    );
    agent.stop().await;
    let dug = std::fs::read_to_string(e.project.join("dug.txt")).unwrap();
    assert_eq!(dug.lines().count(), 1, "{dug}");
}

/// D117's edges: a limit of 1 stops every turn at its first step (its
/// only one, with no tools), and says "1 step"; a limit of 0 is read as 1.
#[tokio::test(flavor = "multi_thread")]
async fn a_limit_of_one_or_zero_stops_at_the_first_step() {
    let e = Env::new();
    let script = Script::new().titled("Headless").always(
        "only",
        M::tools().and(M::prompt("Look")).and(last_step()),
        Reply::text("Looked once."),
    );
    let m = Model::start(script).await;
    for steps in [1, 0] {
        e.config(&m.url, json!({"agents": {"build": {"steps": steps}}}));
        let agent = start(&e, "api", &[]);
        agent.wait_for(" as api").await;
        let b = member(
            &e,
            &format!("ses_ui{steps}"),
            Some(SessionKind::Interactive),
        )
        .await;
        let a = request(&b, "api", "Look around").await;
        assert_eq!(
            a,
            format!("{}\n\nLooked once.", stopped("1 step")),
            "steps {steps}"
        );
        agent.stop().await;
    }
    assert_eq!(m.by("only").len(), 2, "{:?}", m.unmatched());
}

/// D117, hit mid-tool: tools the model calls on the forced last step
/// anyway don't run; the turn ends there, and with no words from the
/// model the answer is the stop line alone. The follow-up's history
/// shows the call refused.
#[tokio::test(flavor = "multi_thread")]
async fn a_tool_called_on_the_last_step_doesnt_run_and_the_turn_stops() {
    let e = Env::new();
    let script = Script::new()
        .titled("Headless")
        .always(
            "again",
            M::tools().and(M::prompt("Build")).and(last_step()),
            Reply::call(
                "shell",
                json!({"command": "echo late > late.txt", "description": "late"}),
            ),
        )
        .always(
            "first",
            M::tools().and(M::prompt("Build")),
            Reply::call(
                "shell",
                json!({"command": "echo early > early.txt", "description": "early"}),
            ),
        )
        .always(
            "next",
            M::tools().and(M::prompt("Go on")),
            Reply::text("Went on."),
        );
    let m = Model::start(script).await;
    e.config(
        &m.url,
        json!({
            "agents": {"build": {"steps": 2}},
            "permissions": [{"action": "shell", "resource": "*", "effect": "allow"}]
        }),
    );
    let agent = start(&e, "api", &[]);
    agent.wait_for("started as api").await;
    let b = member(&e, "ses_ui1", Some(SessionKind::Interactive)).await;
    assert_eq!(request(&b, "api", "Build it").await, stopped("2 steps"));
    assert!(e.project.join("early.txt").exists());
    assert!(!e.project.join("late.txt").exists(), "a disabled tool ran");
    assert_eq!(request(&b, "api", "Go on").await, "Went on.");
    let results = crate::model::results(&m.by("next")[0]).join("\n");
    let all: Vec<String> = crate::model::messages(&m.by("next")[0])
        .iter()
        .map(crate::model::content)
        .collect();
    assert!(results.is_empty(), "{results}");
    assert!(
        all.iter()
            .any(|c| c.contains(telchar::core::runner::TOOLS_DISABLED)),
        "{all:?}"
    );
    agent.stop().await;
}
