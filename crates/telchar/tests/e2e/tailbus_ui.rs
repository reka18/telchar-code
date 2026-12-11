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
