//! Tests for questions over tailbus (D91): showing a received ask to this
//! session's user, and the answer sent back.

use super::*;
use crate::permission::Reply;
use crate::tailbus_peer::{Incoming, Kind};
use serde_json::json;

fn ask_msg(ask: serde_json::Value) -> Incoming {
    Incoming {
        id: "01ASK".into(),
        kind: Kind::Ask,
        from: "coordinator@m".into(),
        to: "me@m".into(),
        owner: None,
        body: String::new(),
        reply_to: Some("01REQ".into()),
        expects_reply: true,
        attachments: vec![],
        ask: Some(ask),
        answer: None,
    }
}

#[test]
fn a_received_permission_is_shown_saying_who_asks_and_saves_nothing() {
    let m = ask_msg(
        json!({"expires_at": 1, "permission": {"action": "shell", "command": "make deploy", "offer": ["once", "reject"]}}),
    );
    let Some(Received::Permission { request, offer }) = received(&m) else {
        panic!()
    };
    assert_eq!(request.action, "shell");
    assert_eq!(request.resources, vec!["make deploy"]);
    assert!(request.save.is_empty(), "never saved as a rule here");
    assert!(request.title.contains("coordinator@m") && request.title.contains("make deploy"));
    assert_eq!(offer, vec!["once", "reject"]);
}

#[test]
fn received_questions_become_a_carousel() {
    let m = ask_msg(json!({"expires_at": 1, "questions": [
        {"question": "Which DB?", "header": "DB", "options": [{"label": "pg", "description": "Postgres"}, {"label": "lite"}], "multiSelect": true},
        {"question": "Anything else?"},
        {"header": "no question"}
    ]}));
    let Some(Received::Questions(p)) = received(&m) else {
        panic!()
    };
    assert_eq!(p.len(), 2, "one without a question is skipped");
    assert_eq!(p[0].options[0].description, "Postgres");
    assert!(p[0].multiple && p[1].options.is_empty());
    assert_eq!(received(&ask_msg(json!({"expires_at": 1}))), None);
    let mut none = ask_msg(json!({}));
    none.ask = None;
    assert_eq!(received(&none), None);
}

#[test]
fn answers_stay_within_what_the_ask_offers() {
    let all: Vec<String> = ["once", "session", "reject"].map(String::from).to_vec();
    let no_session: Vec<String> = ["once", "reject"].map(String::from).to_vec();
    let only_reject: Vec<String> = vec!["reject".into()];
    assert_eq!(
        permission_answer("a", &Reply::Once(None), &all)["reply"],
        "once"
    );
    assert_eq!(
        permission_answer("a", &Reply::Session(None), &all)["reply"],
        "session"
    );
    assert_eq!(
        permission_answer("a", &Reply::Always(None), &all)["reply"],
        "session",
        "always is for the session"
    );
    assert_eq!(
        permission_answer("a", &Reply::Always(None), &no_session)["reply"],
        "once"
    );
    assert_eq!(
        permission_answer("a", &Reply::Once(None), &only_reject)["reply"],
        "reject"
    );
    assert_eq!(
        permission_answer("a", &Reply::Reject(None), &all),
        json!({"reply_to": "a", "reply": "reject"})
    );
    assert_eq!(
        questions_answer("q", Some(vec![vec!["pg".into()]])),
        json!({"reply_to": "q", "answers": [["pg"]]})
    );
    assert_eq!(
        questions_answer("q", None),
        json!({"reply_to": "q", "dismissed": true})
    );
}
