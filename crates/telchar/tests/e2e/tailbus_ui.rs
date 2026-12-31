//! The interactive UI on tailbus (D91), against a fake `tailbus mcp`: an
//! agent working on this session's request asks its user something, shown
//! with the UI's own permission prompt or question carousel and answered
//! with `ask_answer`; and a request cancelled by its sender stops its turn.

use crate::harness::{python, Env};
use crate::headless::fake_tailbus;
use crate::model::{Model, Reply, Script, M};
use crate::tui::Ui;
use serde_json::{json, Value};
use std::time::{Duration, Instant};

fn ask(id: &str, ask: Value) -> Value {
    json!({"id": id, "kind": "ask", "from": "helper@m", "to": "me@m", "body": "a question",
           "reply_to": "01REQ", "expects_reply": true, "created_at": 1, "owner": null,
           "ext": {"ask": ask}})
}

async fn until(b: &crate::headless::Bus, tool: &str) -> Vec<Value> {
    let start = Instant::now();
    loop {
        let c = b.calls(tool);
        if !c.is_empty() {
            return c;
        }
        assert!(
            start.elapsed() < Duration::from_secs(30),
            "no {tool}: {}",
            std::fs::read_to_string(&b.log).unwrap_or_default()
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

fn start(e: &Env, b: &crate::headless::Bus) -> Option<Ui> {
    Ui::start_with(
        e,
        "",
        &[
            ("TAILBUS_AGENT", "me"),
            ("TAILBUS_BIN", b.bin.to_str().unwrap()),
        ],
    )
}

#[tokio::test(flavor = "multi_thread")]
async fn an_ask_from_an_agent_serving_our_request_is_a_permission_prompt() {
    let Some(py) = python() else { return };
    let e = Env::new();
    let m = Model::start(Script::new().titled("T")).await;
    e.config(&m.url, json!({}));
    let b = fake_tailbus(&e, py);
    std::fs::write(
        &b.inbox,
        json!([ask("01ASK", json!({"expires_at": 1, "permission": {"action": "shell", "command": "make deploy", "offer": ["once", "session", "reject"]}}))]).to_string(),
    )
    .unwrap();
    let Some(mut ui) = start(&e, &b) else { return };
    ui.wait_for("Do you want to proceed?").await;
    ui.wait_for("make deploy").await;
    ui.send(b"\r").await;
    let answered = until(&b, "ask_answer").await;
    assert_eq!(answered[0], json!({"reply_to": "01ASK", "reply": "once"}));
    ui.quit().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn asked_questions_are_a_carousel_and_go_back_as_answers() {
    let Some(py) = python() else { return };
    let e = Env::new();
    let m = Model::start(Script::new().titled("T")).await;
    e.config(&m.url, json!({}));
    let b = fake_tailbus(&e, py);
    std::fs::write(
        &b.inbox,
        json!([ask(
            "01ASK",
            json!({"expires_at": 1, "questions": [{"question": "Which database?", "header": "DB",
            "options": [{"label": "Postgres", "description": "Server"}, {"label": "SQLite"}]}]})
        )])
        .to_string(),
    )
    .unwrap();
    let Some(mut ui) = start(&e, &b) else { return };
    ui.wait_for("Which database?").await;
    ui.send(b"\r").await;
    let answered = until(&b, "ask_answer").await;
    assert_eq!(answered[0]["reply_to"], "01ASK");
    assert_eq!(
        answered[0]["answers"],
        json!([["Postgres"]]),
        "{answered:?}"
    );
    ui.quit().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_request_cancelled_by_its_sender_stops_its_turn_unanswered() {
    let Some(py) = python() else { return };
    let e = Env::new();
    let m = Model::start(Script::new().titled("T").always(
        "delete",
        M::tools().and(M::prompt("Delete it")),
        Reply::call(
            "shell",
            json!({"command": "rm victim.txt", "description": "Delete"}),
        ),
    ))
    .await;
    e.write("victim.txt", "keep me\n");
    e.config(
        &m.url,
        json!({"permissions": [{"action": "shell", "resource": "*", "effect": "ask"}]}),
    );
    let b = fake_tailbus(&e, py);
    std::fs::write(
        &b.inbox,
        json!([{"id": "01REQ", "kind": "request", "from": "helper@m", "to": "me@m", "body": "Delete it",
                "expects_reply": true, "created_at": 1, "owner": null}])
        .to_string(),
    )
    .unwrap();
    let Some(mut ui) = start(&e, &b) else { return };
    // The request's turn waits on the permission prompt when the cancel comes.
    ui.wait_for("Do you want to proceed?").await;
    // Only now is the cancel there to hand out: the fake hands it out on the
    // first wait two seconds after the request, and on a loaded machine the
    // turn could take longer than that to ask (#200). Written whole, then
    // renamed, so the fake never reads half of it.
    let later = e.root.join("later.json");
    let part = e.root.join("later.json.part");
    std::fs::write(
        &part,
        json!([{"id": "01CAN", "kind": "cancel", "from": "helper@m", "to": "me@m", "body": "",
                "reply_to": "01REQ", "expects_reply": false, "created_at": 2, "owner": null,
                "ext": {"cancel": "01REQ"}}])
        .to_string(),
    )
    .unwrap();
    std::fs::rename(&part, &later).unwrap();
    // Then the turn stops (its notice goes with the reload that follows).
    ui.wait_for("stopped").await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    ui.quit().await;
    assert!(
        b.calls("msg_send").is_empty(),
        "no answer: {:?}",
        b.calls("msg_send")
    );
    assert_eq!(e.read("victim.txt"), "keep me\n");
}

/// #512: a turn its request's sender cancelled stops without holding what
/// waits behind it: the next message starts at once, with no `/bus
/// resume`, as only a stop of your own holds them.
#[tokio::test(flavor = "multi_thread")]
async fn a_cancel_holds_nothing_back() {
    let Some(py) = python() else { return };
    let e = Env::new();
    let m = Model::start(
        Script::new()
            .titled("T")
            .always(
                "work",
                M::tools().and(M::prompt("Work on it")),
                Reply::text("Working").then_stall(),
            )
            .always(
                "next",
                M::tools().and(M::prompt("Next note")),
                Reply::text("Next seen."),
            ),
    )
    .await;
    e.config(&m.url, json!({}));
    let b = fake_tailbus(&e, py);
    std::fs::write(
        &b.inbox,
        json!([
            tb("01REQ", "request", "helper@m", "Work on it", None),
            tb("01N1", "notice", "helper@m", "Next note", None),
        ])
        .to_string(),
    )
    .unwrap();
    let Some(mut ui) = start(&e, &b) else { return };
    ui.wait_for("Working").await;
    let mut cancel = tb("01CAN", "cancel", "helper@m", "", Some("01REQ"));
    cancel["ext"] = json!({"cancel": "01REQ"});
    later(&e, json!([cancel]));
    ui.wait_for("Next seen.").await;
    until_acked(&b, "01N1").await;
    ui.wait_idle().await;
    ui.quit_reading().await;
    assert!(!ui.screen.contains("/bus resume"), "it held what waited");
}

/// tailbus 1.0 removed `msg_send`'s `options` and a run's `result` status
/// (D101). A request from an older tailbus that still carries them is
/// served like any other: the session's own model answers it, with no
/// other tools or folder, and the answer carries none of them back.
#[tokio::test(flavor = "multi_thread")]
async fn a_request_carrying_the_removed_options_is_served_and_they_are_ignored() {
    let Some(py) = python() else { return };
    let e = Env::new();
    let m = Model::start(Script::new().titled("T").always(
        "answer",
        M::prompt("What's the status?"),
        Reply::text("All green."),
    ))
    .await;
    e.config(&m.url, json!({}));
    let b = fake_tailbus(&e, py);
    let options = json!({"model": "fake/other", "effort": "max", "tools": ["shell"],
        "session": "ses_elsewhere", "timeout": 1, "workdir": "/", "continue": true});
    std::fs::write(
        &b.inbox,
        json!([{"id": "01REQ", "kind": "request", "from": "helper@m", "to": "me@m",
                "body": "What's the status?", "expects_reply": true, "created_at": 1,
                "owner": null, "options": options, "status": "result",
                "ext": {"options": options, "status": "result"}}])
        .to_string(),
    )
    .unwrap();
    let Some(ui) = start(&e, &b) else { return };
    let sent = until(&b, "msg_send").await;
    ui.quit().await;
    assert_eq!(
        sent[0],
        json!({"to": "helper@m", "body": "All green.", "reply_to": "01REQ"}),
        "{sent:?}"
    );
    // The session's model answered, not the one the options named.
    let asked = m.by("answer");
    assert_eq!(asked.len(), 1, "{:?}", m.unmatched());
    assert_eq!(asked[0]["model"], "m", "{}", asked[0]);
}

/// Regression (#144): a turn a tailbus request started shows `⇄ Request
/// from …` and the body live, and the same once the session is opened
/// again, not the frame and the instructions the model was given.
#[tokio::test(flavor = "multi_thread")]
async fn a_request_turn_opened_again_shows_as_it_did_live() {
    let Some(py) = python() else { return };
    let e = Env::new();
    let m = Model::start(Script::new().titled("T").always(
        "answer",
        M::prompt("What's the status?"),
        Reply::text("All green."),
    ))
    .await;
    e.config(&m.url, json!({}));
    let b = fake_tailbus(&e, py);
    std::fs::write(
        &b.inbox,
        json!([{"id": "01REQ", "kind": "request", "from": "helper@m", "to": "me@m",
                "body": "What's the status?", "expects_reply": true, "created_at": 1,
                "owner": null}])
        .to_string(),
    )
    .unwrap();
    let Some(mut ui) = start(&e, &b) else { return };
    ui.wait_for("⇄ Request from helper@m").await;
    until(&b, "msg_send").await;
    ui.wait_for("All green.").await;
    ui.quit().await;
    // Opened again, off tailbus: the transcript is rebuilt from the store.
    let Some(mut ui) = Ui::start(&e, "-c") else {
        return;
    };
    ui.wait_on_screen("All green.").await;
    let shown = ui.term.screen().contents();
    assert!(shown.contains("⇄ Request from helper@m"), "{shown}");
    assert!(shown.contains("What's the status?"), "{shown}");
    assert!(!shown.contains("tailbus-message"), "{shown}");
    assert!(!shown.contains("not from your user"), "{shown}");
    ui.quit().await;
}

/// A tailbus message for these tests, from `from`.
fn tb(id: &str, kind: &str, from: &str, body: &str, reply_to: Option<&str>) -> Value {
    json!({"id": id, "kind": kind, "from": from, "to": "me@m", "body": body,
           "reply_to": reply_to, "expects_reply": kind == "request", "created_at": 1,
           "owner": null})
}

/// Hand the fake `msgs` on its next wait (two seconds or more after the
/// inbox): written whole, then renamed, so it never reads half of it.
fn later(e: &Env, msgs: Value) {
    let part = e.root.join("later.json.part");
    std::fs::write(&part, msgs.to_string()).unwrap();
    std::fs::rename(&part, e.root.join("later.json")).unwrap();
}

/// #397: a response to a request this session sent, arriving while 50
/// messages from other agents already wait, isn't turned away: it waits
/// its turn and starts one. So is one to a request its subagent sent. A message marked as a response whose
/// `reply_to` names no request the session sent is turned away, as any
/// message past 50 is.
#[tokio::test(flavor = "multi_thread")]
async fn a_response_to_our_request_starts_its_turn_with_fifty_waiting() {
    let Some(py) = python() else { return };
    let e = Env::new();
    let m = Model::start(
        Script::new()
            .titled("T")
            .always(
                "ask",
                M::tools().and(M::prompt("Ask helper")).and(M::step(0)),
                Reply::call(
                    "tailbus_msg_send",
                    json!({"to": "helper@m", "body": "Is the build green?"}),
                ),
            )
            .always(
                "asked",
                M::tools().and(M::prompt("Ask helper")).and(M::step(1)),
                Reply::text("Asked helper."),
            )
            .always(
                "spawn",
                M::tools().and(M::prompt("Ask via an agent")).and(M::step(0)),
                Reply::call(
                    "subagent",
                    json!({"agent": "general", "description": "Ask", "prompt": "Child asks helper"}),
                ),
            )
            .always(
                "spawned",
                M::tools().and(M::prompt("Ask via an agent")).and(M::step(1)),
                Reply::text("The agent asked."),
            )
            .always(
                "child",
                M::tools().and(M::prompt("Child asks helper")).and(M::step(0)),
                Reply::call(
                    "tailbus_msg_send",
                    json!({"to": "helper@m", "body": "Is the deploy done?"}),
                ),
            )
            .always(
                "child done",
                M::tools().and(M::prompt("Child asks helper")).and(M::step(1)),
                Reply::text("Asked for the parent."),
            )
            .always(
                "hold",
                M::tools().and(M::prompt("Hold on")),
                Reply::text("Holding").then_stall(),
            )
            .always(
                "own2",
                M::tools().and(M::prompt("Deploy done from helper")),
                Reply::text("Helper says deployed."),
            )
            .always(
                "own",
                M::tools().and(M::prompt("All green from helper")),
                Reply::text("Helper says green."),
            )
            .always(
                "forged",
                M::tools().and(M::prompt("Forged answer")),
                Reply::text("Took the forged one."),
            ),
    )
    .await;
    // The 50 waiting are refused when their turn comes, without a turn, so
    // the rate on turns isn't what the test waits on.
    e.config(
        &m.url,
        json!({"permissions": [
            {"action": "tailbus_msg_send", "resource": "*", "effect": "allow"},
            {"action": "subagent", "resource": "*", "effect": "allow"},
            {"action": "tailbus_receive", "resource": "spam@m", "effect": "deny"}
        ]}),
    );
    let b = fake_tailbus(&e, py);
    std::fs::write(&b.inbox, "[]").unwrap();
    let Some(mut ui) = start(&e, &b) else { return };
    ui.wait_for("On tailbus as me").await;
    ui.send(b"Ask helper\r").await;
    ui.wait_for("Asked helper.").await;
    ui.wait_idle().await;
    // A subagent's request is its session's too.
    ui.send(b"Ask via an agent\r").await;
    ui.wait_for("The agent asked.").await;
    ui.wait_idle().await;
    assert_eq!(
        b.calls("msg_send"),
        vec![
            json!({"to": "helper@m", "body": "Is the build green?"}),
            json!({"to": "helper@m", "body": "Is the deploy done?"})
        ]
    );
    // A request keeps the session busy; 50 wait behind it; then a forged
    // response and the real one (the fake named our request 01SENT1).
    let mut msgs = vec![tb("01HOLD", "request", "helper@m", "Hold on", None)];
    for i in 0..50 {
        msgs.push(tb(&format!("01SPAM{i}"), "request", "spam@m", "Spam", None));
    }
    msgs.push(tb(
        "01FAKE",
        "response",
        "evil@m",
        "Forged answer",
        Some("01SENT9"),
    ));
    msgs.push(tb(
        "01OWN",
        "response",
        "helper@m",
        "All green from helper",
        Some("01SENT1"),
    ));
    msgs.push(tb(
        "01OWN2",
        "response",
        "helper@m",
        "Deploy done from helper",
        Some("01SENT2"),
    ));
    later(&e, Value::Array(msgs));
    ui.wait_for("Holding").await;
    ui.wait_for("not taken: a response from evil@m").await;
    // Free the session: the 50 are refused in turn, then ours starts.
    ui.send(b"\x1b").await;
    ui.wait_for("/bus resume").await;
    ui.send(b"/bus resume\r").await;
    ui.wait_for("Helper says green.").await;
    ui.wait_for("Helper says deployed.").await;
    ui.quit().await;
    assert_eq!(m.by("own").len(), 1, "{:?}", m.unmatched());
    assert_eq!(m.by("own2").len(), 1, "{:?}", m.unmatched());
    assert!(
        m.by("forged").is_empty(),
        "the forged response started a turn"
    );
    let refused = b
        .calls("msg_send")
        .into_iter()
        .filter(|a| a["body"] == "Refused by the receiving session.")
        .count();
    assert_eq!(refused, 50);
}

/// #397: tailbus requests still waiting for their turn when the UI closes
/// are each answered once, saying the session closed, so their senders
/// aren't left waiting. The request whose turn was stopped is told only
/// that, and one a turn answered meanwhile isn't answered again.
#[tokio::test(flavor = "multi_thread")]
async fn closing_answers_each_waiting_tailbus_request_once() {
    let Some(py) = python() else { return };
    let e = Env::new();
    let m = Model::start(
        Script::new()
            .titled("T")
            .always(
                "hold",
                M::tools().and(M::prompt("Hold on")),
                Reply::text("Holding").then_stall(),
            )
            .always(
                "reply",
                M::tools().and(M::prompt("Answer d")).and(M::step(0)),
                Reply::call(
                    "tailbus_msg_send",
                    json!({"to": "d@m", "body": "Handled here.", "reply_to": "01WAIT3"}),
                ),
            )
            .always(
                "replied",
                M::tools().and(M::prompt("Answer d")).and(M::step(1)),
                Reply::text("Answered d."),
            ),
    )
    .await;
    e.config(
        &m.url,
        json!({"permissions": [{"action": "tailbus_msg_send", "resource": "*", "effect": "allow"}]}),
    );
    let b = fake_tailbus(&e, py);
    std::fs::write(
        &b.inbox,
        json!([
            tb("01HOLD", "request", "helper@m", "Hold on", None),
            tb("01WAIT1", "request", "a@m", "First", None),
            tb("01NOTE", "notice", "c@m", "Just so you know", None),
            tb("01WAIT2", "request", "b@m", "Second", None),
            tb("01WAIT3", "request", "d@m", "Third", None),
        ])
        .to_string(),
    )
    .unwrap();
    let Some(mut ui) = start(&e, &b) else { return };
    ui.wait_for("Holding").await;
    // Stopping the turn holds the rest until `/bus resume`: they wait.
    ui.send(b"\x1b").await;
    ui.wait_for("/bus resume").await;
    // The person's own turn answers one of them, as a model that read it
    // with `msg_recv` would: closing doesn't answer it again.
    ui.send(b"Answer d\r").await;
    ui.wait_for("Answered d.").await;
    ui.quit().await;
    let sent = b.calls("msg_send");
    let to = |id: &str| -> Vec<Value> {
        sent.iter()
            .filter(|a| a["reply_to"] == id)
            .map(|a| a["body"].clone())
            .collect()
    };
    let closed = json!(telchar::core::relayed::CLOSED);
    assert_eq!(to("01WAIT1"), vec![closed.clone()], "{sent:?}");
    assert_eq!(to("01WAIT2"), vec![closed.clone()], "{sent:?}");
    assert_eq!(
        to("01HOLD"),
        vec![json!(telchar::core::tailbus_peer::STOPPED)],
        "{sent:?}"
    );
    assert_eq!(to("01WAIT3"), vec![json!("Handled here.")], "{sent:?}");
    assert!(to("01NOTE").is_empty(), "a notice gets no answer: {sent:?}");
    assert_eq!(sent.len(), 4, "{sent:?}");
}

/// #397: opening a session in another folder starts the UI again in the
/// same process, which closes nothing: a tailbus request still waiting
/// isn't told the session closed; it goes on, and starts its turn there.
/// tailbus's server starts again and hands out the same messages: the one
/// already taken isn't taken twice.
#[tokio::test(flavor = "multi_thread")]
async fn starting_again_in_another_folder_keeps_what_waits() {
    let Some(py) = python() else { return };
    let e = Env::new();
    let m = Model::start(
        Script::new()
            .titled("Elsewhere Chat")
            .always(
                "hi",
                M::tools().and(M::prompt("say hi")),
                Reply::text("Hi from elsewhere."),
            )
            .always(
                "hold",
                M::tools().and(M::prompt("Hold on")),
                Reply::text("Holding").then_stall(),
            )
            .always(
                "first",
                M::tools().and(M::prompt("First")),
                Reply::text("First done."),
            ),
    )
    .await;
    e.config(&m.url, json!({"tui": {"tabs": {"mode": "off"}}}));
    let other = e.root.join("other");
    std::fs::create_dir_all(&other).unwrap();
    e.git_in(&other, &["init", "-q", "-b", "main"]);
    e.run_in(&other, &["run", "say hi"]).await.ok();
    let b = fake_tailbus(&e, py);
    std::fs::write(
        &b.inbox,
        json!([
            tb("01HOLD", "request", "helper@m", "Hold on", None),
            tb("01WAIT1", "request", "a@m", "First", None),
        ])
        .to_string(),
    )
    .unwrap();
    let Some(mut ui) = start(&e, &b) else { return };
    ui.wait_for("Holding").await;
    ui.send(b"\x1b").await;
    ui.wait_for("/bus resume").await;
    // Open the session in the other folder.
    ui.send(b"\x18o").await;
    ui.wait_for("Elsewhere Chat").await;
    ui.send(b"Elsewhere").await;
    ui.wait_for("Elsewhere").await;
    ui.send(b"\r").await;
    ui.wait_for("Hi from elsewhere.").await;
    ui.wait_for("First done.").await;
    ui.quit().await;
    let sent = b.calls("msg_send");
    let to = |id: &str| -> Vec<Value> {
        sent.iter()
            .filter(|a| a["reply_to"] == id)
            .map(|a| a["body"].clone())
            .collect()
    };
    assert_eq!(to("01WAIT1"), vec![json!("First done.")], "{sent:?}");
    assert_eq!(
        to("01HOLD"),
        vec![json!(telchar::core::tailbus_peer::STOPPED)],
        "taken once: {sent:?}"
    );
    assert_eq!(m.by("hold").len(), 1, "the request held wasn't run again");
}

/// #512: nothing starts once the UI is starting again in another folder.
/// `/bus resume` typed right after the choice of the folder, in the same
/// keystrokes, used to start a waiting request's turn in the UI closing:
/// cut off by the start, it was never answered, and never run again. Now
/// it waits, goes on there, and starts its turn there, answered once.
#[tokio::test(flavor = "multi_thread")]
async fn nothing_starts_as_the_ui_starts_again_elsewhere() {
    let Some(py) = python() else { return };
    let e = Env::new();
    let other = e.root.join("elsewhere-512");
    let there = other.display().to_string();
    let m = Model::start(
        Script::new()
            .titled("Elsewhere Chat")
            .always(
                "hi",
                M::tools().and(M::prompt("say hi")),
                Reply::text("Hi from elsewhere."),
            )
            .always(
                "hold",
                M::tools().and(M::prompt("Hold on")),
                Reply::text("Holding").then_stall(),
            )
            .always(
                "first-there",
                M::tools()
                    .and(M::prompt("First"))
                    .and(M::system("elsewhere-512")),
                Reply::text("First done."),
            )
            // Run here, the turn holds until it's cut off.
            .always(
                "first-here",
                M::tools().and(M::prompt("First")),
                Reply::text("First held").then_stall(),
            ),
    )
    .await;
    e.config(&m.url, json!({"tui": {"tabs": {"mode": "off"}}}));
    std::fs::create_dir_all(&other).unwrap();
    e.git_in(&other, &["init", "-q", "-b", "main"]);
    e.run_in(&other, &["run", "say hi"]).await.ok();
    let b = fake_tailbus(&e, py);
    std::fs::write(
        &b.inbox,
        json!([
            tb("01HOLD", "request", "helper@m", "Hold on", None),
            tb("01WAIT1", "request", "a@m", "First", None),
        ])
        .to_string(),
    )
    .unwrap();
    let Some(mut ui) = start(&e, &b) else { return };
    ui.wait_for("Holding").await;
    ui.send(b"\x1b").await;
    ui.wait_for("/bus resume").await;
    ui.wait_idle().await;
    // Open the session in the other folder, and resume the bus at once.
    ui.send(b"\x18o").await;
    ui.wait_for("Elsewhere Chat").await;
    ui.send(b"Elsewhere").await;
    ui.wait_for("Elsewhere").await;
    ui.send(b"\r/bus resume\r").await;
    ui.wait_for("First done.").await;
    let _ = until(&b, "msg_send").await;
    ui.wait_idle().await;
    ui.quit().await;
    let sent = b.calls("msg_send");
    let to = |id: &str| -> Vec<Value> {
        sent.iter()
            .filter(|a| a["reply_to"] == id)
            .map(|a| a["body"].clone())
            .collect()
    };
    assert_eq!(to("01WAIT1"), vec![json!("First done.")], "{sent:?}");
    assert!(m.by("first-here").is_empty(), "it started here: {there}");
}

/// The ids `msg_ack` marked handled so far, in order (#507).
fn acked(b: &crate::headless::Bus) -> Vec<String> {
    b.calls("msg_ack")
        .iter()
        .filter_map(|a| a["id"].as_str().map(str::to_string))
        .collect()
}

/// Wait until `id` has been marked handled with `msg_ack` (#507).
async fn until_acked(b: &crate::headless::Bus, id: &str) {
    let start = Instant::now();
    while !acked(b).iter().any(|a| a == id) {
        assert!(
            start.elapsed() < Duration::from_secs(30),
            "{id} never acked: {:?}\n{}",
            acked(b),
            std::fs::read_to_string(&b.log).unwrap_or_default()
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// #507: a foreground session marks a notice handled when the turn it
/// started ends, never as it comes or while its turn runs; one waiting
/// behind it is marked only after its own turn. A progress note, which
/// starts none, is marked as it's shown, and a request only ever by its
/// answer. Acks go out in order, so the progress note's coming first
/// proves the notice wasn't acked on arrival.
#[tokio::test(flavor = "multi_thread")]
async fn a_notice_is_marked_handled_when_its_turn_ends() {
    let Some(py) = python() else { return };
    let e = Env::new();
    let m = Model::start(
        Script::new()
            .titled("T")
            .always(
                "check",
                M::tools().and(M::prompt("Run the check")).and(M::step(0)),
                Reply::call(
                    "shell",
                    json!({"command": "cat gate.fifo", "description": "Check"}),
                ),
            )
            .always(
                "checked",
                M::tools().and(M::prompt("Run the check")).and(M::step(1)),
                Reply::text("Check ran."),
            )
            .always(
                "second",
                M::tools().and(M::prompt("Second note")),
                Reply::text("Second seen."),
            )
            .always(
                "request",
                M::tools().and(M::prompt("Answer me")),
                Reply::text("Answered."),
            ),
    )
    .await;
    e.config(
        &m.url,
        json!({"permissions": [{"action": "shell", "resource": "*", "effect": "allow"}]}),
    );
    // The notice's turn waits on its command reading this until the test
    // writes to it.
    let gate = e.project.join("gate.fifo");
    let made = std::process::Command::new("mkfifo")
        .arg(&gate)
        .status()
        .unwrap();
    assert!(made.success());
    let b = fake_tailbus(&e, py);
    std::fs::write(
        &b.inbox,
        json!([
            tb("01N1", "notice", "helper@m", "Run the check", None),
            tb("01N2", "notice", "helper@m", "Second note", None),
            tb("01R1", "request", "helper@m", "Answer me", None),
            tb("01P1", "progress", "helper@m", "Halfway", Some("01SENT1")),
        ])
        .to_string(),
    )
    .unwrap();
    let Some(mut ui) = start(&e, &b) else { return };
    // The notice's turn waits on its command.
    ui.wait_for("Running a command").await;
    until_acked(&b, "01P1").await;
    assert_eq!(acked(&b), vec!["01P1"], "only the progress note so far");
    // Opening the gate for writing waits for the command to read it.
    let opened = tokio::time::timeout(
        Duration::from_secs(30),
        tokio::task::spawn_blocking(move || std::fs::write(gate, "go\n")),
    )
    .await;
    assert!(
        matches!(opened, Ok(Ok(Ok(())))),
        "the command never read the gate"
    );
    ui.wait_for("Check ran.").await;
    until_acked(&b, "01N2").await;
    let _ = until(&b, "msg_send").await;
    ui.wait_idle().await;
    ui.quit().await;
    assert_eq!(acked(&b), vec!["01P1", "01N1", "01N2"], "once each");
    let sent = b.calls("msg_send");
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert_eq!(sent[0]["reply_to"], "01R1", "{sent:?}");
}

/// #507: a notice whose turn is still running when Telchar closes, and
/// one still waiting behind it, stay open on tailbus, so the next session
/// is handed them again. A progress note shown just before is marked
/// before Telchar goes.
#[tokio::test(flavor = "multi_thread")]
async fn closing_mid_turn_leaves_its_notice_open() {
    let Some(py) = python() else { return };
    let e = Env::new();
    let m = Model::start(Script::new().titled("T").always(
        "hold",
        M::tools().and(M::prompt("Hold on")),
        Reply::text("Holding").then_stall(),
    ))
    .await;
    e.config(&m.url, json!({}));
    let b = fake_tailbus(&e, py);
    std::fs::write(
        &b.inbox,
        json!([
            tb("01N1", "notice", "helper@m", "Hold on", None),
            tb("01N2", "notice", "helper@m", "Later note", None),
            tb("01P1", "progress", "helper@m", "Halfway", Some("01SENT1")),
        ])
        .to_string(),
    )
    .unwrap();
    let Some(mut ui) = start(&e, &b) else { return };
    ui.wait_for("Holding").await;
    ui.quit().await;
    assert_eq!(acked(&b), vec!["01P1"]);
}

/// #507: a notice whose turn the user stops with Esc is marked handled,
/// as a stopped request is answered: the user dealt with it. One waiting
/// behind it, held until `/bus resume`, stays open when Telchar closes.
#[tokio::test(flavor = "multi_thread")]
async fn a_notice_stopped_with_esc_is_marked_and_one_waiting_is_not() {
    let Some(py) = python() else { return };
    let e = Env::new();
    let m = Model::start(Script::new().titled("T").always(
        "hold",
        M::tools().and(M::prompt("Hold on")),
        Reply::text("Holding").then_stall(),
    ))
    .await;
    e.config(&m.url, json!({}));
    let b = fake_tailbus(&e, py);
    std::fs::write(
        &b.inbox,
        json!([
            tb("01N1", "notice", "helper@m", "Hold on", None),
            tb("01N2", "notice", "helper@m", "Later note", None),
        ])
        .to_string(),
    )
    .unwrap();
    let Some(mut ui) = start(&e, &b) else { return };
    ui.wait_for("Holding").await;
    ui.send(b"\x1b").await;
    ui.wait_for("/bus resume").await;
    until_acked(&b, "01N1").await;
    ui.quit().await;
    assert_eq!(acked(&b), vec!["01N1"]);
}

/// #507: with tabs, a turn in another tab ending doesn't end the tailbus
/// notice's turn: the notice stays open while its own turn runs.
#[tokio::test(flavor = "multi_thread")]
async fn another_tabs_turn_ending_leaves_the_notice_open() {
    let Some(py) = python() else { return };
    let e = Env::new();
    let m = Model::start(
        Script::new()
            .titled("T")
            .always(
                "hold",
                M::tools().and(M::prompt("Hold on")),
                Reply::text("Holding").then_stall(),
            )
            .always(
                "hi",
                M::tools().and(M::prompt("say hi")),
                Reply::text("Hi there."),
            ),
    )
    .await;
    e.config(&m.url, json!({}));
    let b = fake_tailbus(&e, py);
    std::fs::write(
        &b.inbox,
        json!([tb("01N1", "notice", "helper@m", "Hold on", None)]).to_string(),
    )
    .unwrap();
    let Some(mut ui) = start(&e, &b) else { return };
    ui.wait_for("Holding").await;
    ui.send(b"/new\r").await;
    ui.wait_for("new session").await;
    ui.send(b"say hi\r").await;
    ui.wait_for("Hi there.").await;
    ui.wait_idle().await;
    // Acks go in order: one marked after this tab's turn ended shows
    // whether that turn's end marked the notice.
    later(
        &e,
        json!([tb(
            "01P1",
            "progress",
            "helper@m",
            "Halfway",
            Some("01SENT1")
        )]),
    );
    until_acked(&b, "01P1").await;
    ui.quit().await;
    assert_eq!(acked(&b), vec!["01P1"]);
}

/// #507: a message set aside unread, because a field holds a control
/// character, is never marked handled: nobody read it, and tailbus would
/// tell its sender it was. It stays open on tailbus until it lapses.
#[tokio::test(flavor = "multi_thread")]
async fn a_message_set_aside_unread_is_never_marked_handled() {
    let Some(py) = python() else { return };
    let e = Env::new();
    let m = Model::start(Script::new().titled("T")).await;
    e.config(&m.url, json!({}));
    let b = fake_tailbus(&e, py);
    let mut bad = tb("01BAD", "notice", "helper@m", "Hello", None);
    bad["owner"] = json!("someone\nelse");
    std::fs::write(
        &b.inbox,
        json!([
            bad,
            tb("01P1", "progress", "helper@m", "Halfway", Some("01SENT1"))
        ])
        .to_string(),
    )
    .unwrap();
    let Some(mut ui) = start(&e, &b) else { return };
    ui.wait_for("set aside message 01BAD").await;
    until_acked(&b, "01P1").await;
    ui.quit().await;
    assert_eq!(acked(&b), vec!["01P1"]);
}

/// #507: an ack tailbus refuses is said in the session, and nothing
/// waits on it.
#[tokio::test(flavor = "multi_thread")]
async fn a_refused_ack_is_said() {
    let Some(py) = python() else { return };
    let e = Env::new();
    let m = Model::start(Script::new().titled("T")).await;
    e.config(&m.url, json!({}));
    let b = fake_tailbus(&e, py);
    std::fs::write(
        &b.inbox,
        json!([tb(
            "01P1",
            "progress",
            "helper@m",
            "Halfway",
            Some("01SENT1")
        )])
        .to_string(),
    )
    .unwrap();
    let Some(mut ui) = Ui::start_with(
        &e,
        "",
        &[
            ("TAILBUS_AGENT", "me"),
            ("TAILBUS_BIN", b.bin.to_str().unwrap()),
            ("FAKE_TAILBUS_FAIL", "msg_ack"),
        ],
    ) else {
        return;
    };
    ui.wait_for("tailbus didn't mark progress 01P1 from helper@m handled: failed msg_ack")
        .await;
    ui.quit().await;
}

/// #507: a tailbus that doesn't answer `msg_ack` never holds the terminal
/// up: the person's own turn runs while three acks wait, and closing waits
/// for them 10 seconds in all, not 10 each (the fake answers a stalled call
/// after 30 seconds, one call at a time).
#[tokio::test(flavor = "multi_thread")]
async fn a_stalled_ack_never_holds_up_the_terminal() {
    let Some(py) = python() else { return };
    let e = Env::new();
    let m = Model::start(Script::new().titled("T").always(
        "hi",
        M::tools().and(M::prompt("say hi")),
        Reply::text("Hi there."),
    ))
    .await;
    e.config(&m.url, json!({}));
    let b = fake_tailbus(&e, py);
    std::fs::write(
        &b.inbox,
        json!([
            tb("01P1", "progress", "helper@m", "First", Some("01SENT1")),
            tb("01P2", "progress", "helper@m", "Second", Some("01SENT1")),
            tb("01P3", "progress", "helper@m", "Third", Some("01SENT1")),
        ])
        .to_string(),
    )
    .unwrap();
    let Some(mut ui) = Ui::start_with(
        &e,
        "",
        &[
            ("TAILBUS_AGENT", "me"),
            ("TAILBUS_BIN", b.bin.to_str().unwrap()),
            ("FAKE_TAILBUS_STALL", "msg_ack"),
        ],
    ) else {
        return;
    };
    ui.wait_for("(progress): Third").await;
    let _ = until(&b, "msg_ack").await;
    // Waiting on the acks one after another would take 20 seconds or more.
    let began = Instant::now();
    ui.send(b"say hi\r").await;
    ui.wait_for("Hi there.").await;
    ui.wait_idle().await;
    assert!(
        began.elapsed() < Duration::from_secs(15),
        "the turn took {:?}",
        began.elapsed()
    );
    let began = Instant::now();
    ui.quit().await;
    assert!(
        began.elapsed() < Duration::from_secs(18),
        "closing took {:?}",
        began.elapsed()
    );
}

/// Ctrl+X 1 and Ctrl+X 2: the first and the second tab. (Alt+Up starts
/// with Esc, which a running turn may take as a stop.)
const FIRST_TAB: &[u8] = b"\x181";
const SECOND_TAB: &[u8] = b"\x182";

/// Two tabs where a tailbus message's turn runs in the second: the first
/// tab's own turn (`Hold mine`) holds, the second tab's turn (`say hi`)
/// ends, and then `msgs` come: the first of them starts in the second
/// tab, the one shown, while the first tab is busy (D125). `msgs` end with
/// progress note 01PX, whose ack shows they were taken. The second tab is
/// shown at the end.
async fn turn_in_second_tab(e: &Env, b: &crate::headless::Bus, msgs: Vec<Value>) -> Option<Ui> {
    let mut ui = start(e, b)?;
    // The inbox's progress note shows the UI is up and on tailbus.
    ui.wait_for("(progress): Started").await;
    ui.send(b"Hold mine\r").await;
    ui.wait_for("Mine holding").await;
    ui.send(b"/new\r").await;
    ui.wait_for("new session").await;
    ui.send(b"say hi\r").await;
    ui.wait_for("Hi there.").await;
    ui.wait_idle().await;
    let mut msgs = msgs;
    msgs.push(tb("01PX", "progress", "helper@m", "Noted", Some("01SENT1")));
    later(e, Value::Array(msgs));
    until_acked(b, "01PX").await;
    Some(ui)
}

/// The script for [`turn_in_second_tab`], with `more`.
fn second_tab_script(more: Script) -> Script {
    more.titled("T")
        .always(
            "mine",
            M::tools().and(M::prompt("Hold mine")),
            Reply::text("Mine holding").then_stall(),
        )
        .always(
            "hi",
            M::tools().and(M::prompt("say hi")),
            Reply::text("Hi there."),
        )
}

/// The open tabs Telchar keeps for the next start.
fn kept_tabs(e: &Env) -> usize {
    let kept = std::fs::read_to_string(e.data.join("telchar/tui-tabs.json")).unwrap_or_default();
    kept.matches("\"sessionID\"").count()
}

/// #507: closing the tab whose turn serves a tailbus notice ends that
/// turn: the notice stays open (handed out again later, never acked), and
/// the next message waiting starts in the tab shown, instead of both
/// queues waiting for good on a turn whose end never comes.
#[tokio::test(flavor = "multi_thread")]
async fn closing_the_tab_of_a_tailbus_turn_lets_the_next_start() {
    let Some(py) = python() else { return };
    let e = Env::new();
    let m = Model::start(second_tab_script(
        Script::new()
            .always(
                "hold",
                M::tools().and(M::prompt("Hold on")),
                Reply::text("Holding").then_stall(),
            )
            .always(
                "next",
                M::tools().and(M::prompt("Next note")),
                Reply::text("Next seen."),
            ),
    ))
    .await;
    e.config(&m.url, json!({}));
    let b = fake_tailbus(&e, py);
    std::fs::write(
        &b.inbox,
        json!([tb(
            "01P0",
            "progress",
            "helper@m",
            "Started",
            Some("01SENT1")
        )])
        .to_string(),
    )
    .unwrap();
    let Some(mut ui) = turn_in_second_tab(
        &e,
        &b,
        vec![
            tb("01N1", "notice", "helper@m", "Hold on", None),
            tb("01N2", "notice", "helper@m", "Next note", None),
        ],
    )
    .await
    else {
        return;
    };
    ui.wait_for("Holding").await;
    // The first tab's own turn stops, and its queue is taken again.
    ui.send(FIRST_TAB).await;
    ui.wait_on_screen("Mine holding").await;
    ui.send(b"\x1b").await;
    ui.wait_for("/bus resume").await;
    ui.wait_idle().await;
    ui.send(b"/bus resume\r").await;
    // Back to the second tab, and close it: Ctrl+X w.
    ui.send(SECOND_TAB).await;
    ui.wait_on_screen("Hi there.").await;
    assert_eq!(acked(&b), vec!["01P0", "01PX"], "its turn still runs");
    ui.send(b"\x18w").await;
    ui.wait_for("Next seen.").await;
    until_acked(&b, "01N2").await;
    ui.wait_idle().await;
    ui.quit().await;
    assert_eq!(kept_tabs(&e), 1, "the second tab was closed");
    assert_eq!(
        acked(&b),
        vec!["01P0", "01PX", "01N2"],
        "the notice whose tab closed stays open"
    );
}

/// Wait until Telchar keeps `n` open tabs for the next start: a tab
/// closed is written there before the next frame.
async fn until_tabs(e: &Env, n: usize) {
    let start = Instant::now();
    while kept_tabs(e) != n {
        assert!(
            start.elapsed() < Duration::from_secs(30),
            "{} tabs kept, not {n}",
            kept_tabs(e)
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// Two tabs, each with a turn done: `say hi` in the first, the tab
/// Telchar started in, and `say yo` in the second, which is shown.
async fn two_tabs(e: &Env, b: &crate::headless::Bus) -> Option<Ui> {
    let mut ui = start(e, b)?;
    // The inbox's progress note shows the UI is up and on tailbus.
    ui.wait_for("(progress): Started").await;
    ui.send(b"say hi\r").await;
    ui.wait_for("Hi there.").await;
    ui.wait_idle().await;
    ui.send(b"/new\r").await;
    ui.wait_for("new session").await;
    ui.send(b"say yo\r").await;
    ui.wait_for("Yo there.").await;
    ui.wait_idle().await;
    Some(ui)
}

/// The script for [`two_tabs`], with `more`.
fn two_tabs_script(more: Script) -> Script {
    more.titled("T")
        .always(
            "hi",
            M::tools().and(M::prompt("say hi")),
            Reply::text("Hi there."),
        )
        .always(
            "yo",
            M::tools().and(M::prompt("say yo")),
            Reply::text("Yo there."),
        )
        .always(
            "next",
            M::tools().and(M::prompt("Next note")),
            Reply::text("Next seen."),
        )
}

/// The fake tailbus with only progress note 01P0 in its inbox, which
/// shows the UI got on tailbus.
fn started_bus(e: &Env, py: &str) -> crate::headless::Bus {
    let b = fake_tailbus(e, py);
    std::fs::write(
        &b.inbox,
        json!([tb(
            "01P0",
            "progress",
            "helper@m",
            "Started",
            Some("01SENT1")
        )])
        .to_string(),
    )
    .unwrap();
    b
}

/// #512: closing the tab Telchar started in leaves it taking tailbus
/// messages: a notice that comes later starts its turn in the tab shown
/// and is marked handled, and an agent serving a request this UI sent
/// still asks, and its answer goes back.
#[tokio::test(flavor = "multi_thread")]
async fn messages_keep_coming_after_the_first_tab_closes() {
    let Some(py) = python() else { return };
    let e = Env::new();
    let m = Model::start(two_tabs_script(Script::new())).await;
    e.config(&m.url, json!({}));
    let b = started_bus(&e, py);
    let Some(mut ui) = two_tabs(&e, &b).await else {
        return;
    };
    // Close the first tab: Ctrl+X 1, then Ctrl+X w.
    ui.send(FIRST_TAB).await;
    ui.wait_on_screen("Hi there.").await;
    ui.send(b"\x18w").await;
    until_tabs(&e, 1).await;
    ui.wait_on_screen("Yo there.").await;
    later(
        &e,
        json!([
            tb("01N1", "notice", "helper@m", "Next note", None),
            ask(
                "01ASK",
                json!({"expires_at": 1, "permission": {"action": "shell", "command": "make deploy", "offer": ["once", "session", "reject"]}})
            ),
        ]),
    );
    ui.wait_for("Next seen.").await;
    until_acked(&b, "01N1").await;
    ui.wait_for("make deploy").await;
    ui.send(b"\r").await;
    let answered = until(&b, "ask_answer").await;
    assert_eq!(answered[0], json!({"reply_to": "01ASK", "reply": "once"}));
    ui.quit().await;
}

/// D125, #512: a message starts its turn in the tab shown when it's idle,
/// not in the tab Telchar started in.
#[tokio::test(flavor = "multi_thread")]
async fn a_message_starts_in_the_tab_shown() {
    let Some(py) = python() else { return };
    let e = Env::new();
    let m = Model::start(two_tabs_script(Script::new())).await;
    e.config(&m.url, json!({}));
    let b = started_bus(&e, py);
    let Some(mut ui) = two_tabs(&e, &b).await else {
        return;
    };
    later(
        &e,
        json!([tb("01N1", "notice", "helper@m", "Next note", None)]),
    );
    ui.wait_on_screen("Next seen.").await;
    until_acked(&b, "01N1").await;
    // Not in the first tab.
    ui.send(FIRST_TAB).await;
    ui.wait_on_screen("Hi there.").await;
    ui.wait_gone("Yo there.").await;
    let first = ui.term.screen().contents();
    assert!(!first.contains("Next seen."), "{first}");
    ui.quit().await;
}

/// D125, #512: when a message's turn ends in a tab no longer shown, the
/// next message waiting starts in the tab shown, not there.
#[tokio::test(flavor = "multi_thread")]
async fn the_next_message_starts_in_the_tab_shown() {
    let Some(py) = python() else { return };
    let e = Env::new();
    let m = Model::start(two_tabs_script(
        Script::new()
            .always(
                "check",
                M::tools().and(M::prompt("Run the check")).and(M::step(0)),
                Reply::call(
                    "shell",
                    json!({"command": "cat gate.fifo", "description": "Check"}),
                ),
            )
            .always(
                "checked",
                M::tools().and(M::prompt("Run the check")).and(M::step(1)),
                Reply::text("Check ran."),
            ),
    ))
    .await;
    e.config(
        &m.url,
        json!({"permissions": [{"action": "shell", "resource": "*", "effect": "allow"}]}),
    );
    // The notice's turn waits on its command reading this until the test
    // writes to it.
    let gate = e.project.join("gate.fifo");
    let made = std::process::Command::new("mkfifo")
        .arg(&gate)
        .status()
        .unwrap();
    assert!(made.success());
    let b = started_bus(&e, py);
    let Some(mut ui) = two_tabs(&e, &b).await else {
        return;
    };
    // The first notice's turn starts in the second tab, shown; the next
    // waits for it.
    later(
        &e,
        json!([
            tb("01N1", "notice", "helper@m", "Run the check", None),
            tb("01N2", "notice", "helper@m", "Next note", None),
        ]),
    );
    ui.wait_for("Running a command").await;
    ui.send(FIRST_TAB).await;
    ui.wait_on_screen("Hi there.").await;
    ui.wait_gone("Yo there.").await;
    let opened = tokio::time::timeout(
        Duration::from_secs(30),
        tokio::task::spawn_blocking(move || std::fs::write(gate, "go\n")),
    )
    .await;
    assert!(
        matches!(opened, Ok(Ok(Ok(())))),
        "the command never read the gate"
    );
    ui.wait_on_screen("Next seen.").await;
    until_acked(&b, "01N2").await;
    assert_eq!(acked(&b), vec!["01P0", "01N1", "01N2"]);
    ui.quit().await;
}

/// #510: a cancel of a tailbus request stops that request's turn in the
/// tab running it, not the tab its messages are handed to: the first
/// tab's own turn goes on, the second tab is free again, and the request
/// gets no answer.
#[tokio::test(flavor = "multi_thread")]
async fn a_cancel_stops_the_tab_running_the_request() {
    let Some(py) = python() else { return };
    let e = Env::new();
    let m = Model::start(second_tab_script(
        Script::new()
            .always(
                "work",
                M::tools().and(M::prompt("Work on it")),
                Reply::text("Working").then_stall(),
            )
            .always(
                "again",
                M::tools().and(M::prompt("once more")),
                Reply::text("Once more done."),
            ),
    ))
    .await;
    e.config(&m.url, json!({}));
    let b = fake_tailbus(&e, py);
    std::fs::write(
        &b.inbox,
        json!([tb(
            "01P0",
            "progress",
            "helper@m",
            "Started",
            Some("01SENT1")
        )])
        .to_string(),
    )
    .unwrap();
    let Some(mut ui) = turn_in_second_tab(
        &e,
        &b,
        vec![tb("01REQ", "request", "helper@m", "Work on it", None)],
    )
    .await
    else {
        return;
    };
    ui.wait_for("Working").await;
    // The cancel comes while the first tab is shown, so the tab it's
    // handled in isn't the one running the request.
    ui.send(FIRST_TAB).await;
    ui.wait_on_screen("Mine holding").await;
    let mut cancel = tb("01CAN", "cancel", "helper@m", "", Some("01REQ"));
    cancel["ext"] = json!({"cancel": "01REQ"});
    later(&e, json!([cancel]));
    until_acked(&b, "01CAN").await;
    // The first tab's own turn still runs.
    ui.wait_on_screen("to interrupt").await;
    // The second tab is free: a prompt there runs.
    ui.send(SECOND_TAB).await;
    ui.wait_on_screen("Hi there.").await;
    ui.wait_idle().await;
    ui.send(b"once more\r").await;
    ui.wait_for("Once more done.").await;
    ui.quit().await;
    let sent = b.calls("msg_send");
    assert!(
        sent.iter().all(|a| a["reply_to"] != "01REQ"),
        "a cancelled request gets no answer: {sent:?}"
    );
}

/// #507: a failed ack is said in the tab shown, not only in the tab the
/// session started in.
#[tokio::test(flavor = "multi_thread")]
async fn a_refused_ack_is_said_in_the_tab_shown() {
    let Some(py) = python() else { return };
    let e = Env::new();
    let m = Model::start(Script::new().titled("T").always(
        "hi",
        M::tools().and(M::prompt("say hi")),
        Reply::text("Hi there."),
    ))
    .await;
    e.config(&m.url, json!({}));
    let b = fake_tailbus(&e, py);
    std::fs::write(
        &b.inbox,
        json!([tb(
            "01P0",
            "progress",
            "helper@m",
            "Started",
            Some("01SENT1")
        )])
        .to_string(),
    )
    .unwrap();
    let Some(mut ui) = Ui::start_with(
        &e,
        "",
        &[
            ("TAILBUS_AGENT", "me"),
            ("TAILBUS_BIN", b.bin.to_str().unwrap()),
            ("FAKE_TAILBUS_FAIL", "msg_ack"),
        ],
    ) else {
        return;
    };
    ui.wait_for("01P0 from helper@m handled: failed msg_ack")
        .await;
    // Something done in the first tab, so /new opens a second.
    ui.send(b"say hi\r").await;
    ui.wait_for("Hi there.").await;
    ui.wait_idle().await;
    ui.send(b"/new\r").await;
    ui.wait_for("new session").await;
    later(
        &e,
        json!([tb(
            "01P1",
            "progress",
            "helper@m",
            "Halfway",
            Some("01SENT1")
        )]),
    );
    ui.wait_on_screen("01P1 from helper@m handled").await;
    ui.quit().await;
}

/// #507: a notice that waited behind the person's own turn starts when
/// that turn ends, and isn't taken for the turn that ended: it's not
/// marked handled while its own turn runs.
#[tokio::test(flavor = "multi_thread")]
async fn a_notice_waiting_behind_your_turn_is_not_marked_as_it_starts() {
    let Some(py) = python() else { return };
    let e = Env::new();
    let m = Model::start(
        Script::new()
            .titled("T")
            .always(
                "mine",
                M::tools().and(M::prompt("Check mine")).and(M::step(0)),
                Reply::call(
                    "shell",
                    json!({"command": "cat gate.fifo", "description": "Check"}),
                ),
            )
            .always(
                "mine done",
                M::tools().and(M::prompt("Check mine")).and(M::step(1)),
                Reply::text("Mine checked."),
            )
            .always(
                "hold",
                M::tools().and(M::prompt("Hold on")),
                Reply::text("Holding").then_stall(),
            ),
    )
    .await;
    e.config(
        &m.url,
        json!({"permissions": [{"action": "shell", "resource": "*", "effect": "allow"}]}),
    );
    let gate = e.project.join("gate.fifo");
    let made = std::process::Command::new("mkfifo")
        .arg(&gate)
        .status()
        .unwrap();
    assert!(made.success());
    let b = fake_tailbus(&e, py);
    std::fs::write(
        &b.inbox,
        json!([tb(
            "01P0",
            "progress",
            "helper@m",
            "Started",
            Some("01SENT1")
        )])
        .to_string(),
    )
    .unwrap();
    let Some(mut ui) = start(&e, &b) else { return };
    ui.wait_for("(progress): Started").await;
    ui.send(b"Check mine\r").await;
    ui.wait_for("Running a command").await;
    later(
        &e,
        json!([
            tb("01N1", "notice", "helper@m", "Hold on", None),
            tb("01PX", "progress", "helper@m", "Noted", Some("01SENT1"))
        ]),
    );
    until_acked(&b, "01PX").await;
    let opened = tokio::time::timeout(
        Duration::from_secs(30),
        tokio::task::spawn_blocking(move || std::fs::write(gate, "go\n")),
    )
    .await;
    assert!(
        matches!(opened, Ok(Ok(Ok(())))),
        "the command never read the gate"
    );
    ui.wait_for("Mine checked.").await;
    ui.wait_for("Holding").await;
    // Acks go in order: one marked now shows whether the notice was.
    later(
        &e,
        json!([tb("01PY", "progress", "helper@m", "Later", Some("01SENT1"))]),
    );
    until_acked(&b, "01PY").await;
    ui.quit().await;
    assert_eq!(acked(&b), vec!["01P0", "01PX", "01PY"]);
}

/// #507: closing answers the tailbus requests still waiting and finishes
/// marking messages handled at the same time, saying so, so a stalled
/// tailbus holds it up for the longer of the two (10 seconds), not both
/// (15: the second of two acks is still waiting when the answers give
/// up). The waiting request's answer still goes out. Here tailbus
/// answers neither `msg_send` nor `msg_ack` for 30 seconds, but answers
/// other calls, as its server does.
#[tokio::test(flavor = "multi_thread")]
async fn closing_answers_and_marks_at_the_same_time() {
    let Some(py) = python() else { return };
    let e = Env::new();
    let m = Model::start(Script::new().titled("T").always(
        "hold",
        M::tools().and(M::prompt("Hold on")),
        Reply::text("Holding").then_stall(),
    ))
    .await;
    e.config(&m.url, json!({}));
    let b = fake_tailbus(&e, py);
    std::fs::write(
        &b.inbox,
        json!([
            tb("01HOLD", "request", "helper@m", "Hold on", None),
            tb("01WAIT", "request", "a@m", "Wait here", None),
            tb("01P1", "progress", "helper@m", "Halfway", Some("01SENT1")),
            tb("01P2", "progress", "helper@m", "Nearly", Some("01SENT1")),
        ])
        .to_string(),
    )
    .unwrap();
    let Some(mut ui) = Ui::start_with(
        &e,
        "",
        &[
            ("TAILBUS_AGENT", "me"),
            ("TAILBUS_BIN", b.bin.to_str().unwrap()),
            ("FAKE_TAILBUS_STALL", "msg_ack,msg_send"),
            ("FAKE_TAILBUS_STALL_ALONE", "1"),
        ],
    ) else {
        return;
    };
    ui.wait_for("Holding").await;
    let _ = until(&b, "msg_ack").await;
    let began = Instant::now();
    ui.quit_reading().await;
    let took = began.elapsed();
    assert!(
        ui.screen
            .contains("Answering 1 waiting tailbus request(s) and marking 2 message(s) handled"),
        "{}",
        ui.screen
    );
    assert!(took < Duration::from_secs(13), "closing took {took:?}");
    let sent = b.calls("msg_send");
    assert!(
        sent.iter().any(
            |a| a["reply_to"] == "01WAIT" && a["body"] == json!(telchar::core::relayed::CLOSED)
        ),
        "{sent:?}"
    );
}

/// #511: while tailbus's daemon is away, waits fail: the session says so
/// once and keeps trying, and when tailbus answers again it says so and
/// takes the request that waited, without a restart. Never "too old".
#[tokio::test(flavor = "multi_thread")]
async fn a_session_takes_messages_again_after_waits_fail() {
    let Some(py) = python() else { return };
    let e = Env::new();
    let m = Model::start(Script::new().titled("T").always(
        "look",
        M::tools().and(M::prompt("Look around")),
        Reply::text("Looked."),
    ))
    .await;
    e.config(&m.url, json!({}));
    let b = fake_tailbus(&e, py);
    std::fs::write(
        &b.inbox,
        json!([{"id": "01REQ", "kind": "request", "from": "helper@m", "to": "me@m",
                "body": "Look around", "expects_reply": true, "created_at": 1, "owner": null}])
        .to_string(),
    )
    .unwrap();
    let down = e.root.join("down");
    std::fs::write(&down, "").unwrap();
    let Some(mut ui) = Ui::start_with(
        &e,
        "",
        &[
            ("TAILBUS_AGENT", "me"),
            ("TAILBUS_BIN", b.bin.to_str().unwrap()),
            ("FAKE_TAILBUS_DOWN_FILE", down.to_str().unwrap()),
        ],
    ) else {
        return;
    };
    ui.wait_for("waiting for messages failed").await;
    std::fs::remove_file(&down).unwrap();
    ui.wait_for("tailbus: taking messages again.").await;
    ui.wait_for("Looked.").await;
    let sent = until(&b, "msg_send").await;
    assert_eq!(sent[0]["reply_to"], "01REQ", "{sent:?}");
    ui.wait_idle().await;
    ui.quit_reading().await;
    assert!(
        !ui.screen.contains("update tailbus"),
        "never said to be too old"
    );
}
