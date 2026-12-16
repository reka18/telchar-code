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

/// D126: the asking side's permission ask offers once, session and
/// reject, naming a command as one.
#[test]
fn a_permission_ask_offers_once_session_and_reject() {
    let req = crate::permission::Request {
        action: "shell".into(),
        resources: vec!["make deploy".into()],
        save: vec![],
        title: "make deploy".into(),
        access: None,
    };
    let a = permission_ask(&req, 42);
    assert_eq!(
        a,
        json!({"expires_at": 42, "permission": {"action": "shell", "command": "make deploy", "offer": ["once", "session", "reject"]}})
    );
    assert_eq!(
        ask_id("Sent to x: stored. Ask id: 01ASK7. The answer…"),
        Some("01ASK7".into())
    );
    assert_eq!(ask_id("no id"), None);
}

/// D126: only an answer allows; a reject, a dismissal or anything else
/// refuses, and the model is told why.
#[test]
fn only_an_answer_allows_and_the_rest_refuse_saying_why() {
    assert_eq!(
        reply_of(&json!({"reply": "once"}), "c@m"),
        Reply::Once(None)
    );
    assert_eq!(
        reply_of(&json!({"reply": "session"}), "c@m"),
        Reply::Session(None)
    );
    for (a, said) in [
        (json!({"reply": "reject"}), "declined"),
        (json!({"dismissed": true}), "dismissed"),
        (json!({"reply": "yes please"}), "couldn't read"),
        (json!(null), "couldn't read"),
    ] {
        match reply_of(&a, "c@m") {
            Reply::Reject(Some(why)) => assert!(why.contains(said) && why.contains("c@m"), "{why}"),
            r => panic!("{a}: {r:?}"),
        }
    }
    assert_eq!(
        answers_of(&json!({"answers": [["a"], ["b", "c"]]}), 2),
        Some(vec![
            vec!["a".to_string()],
            vec!["b".to_string(), "c".to_string()]
        ])
    );
    assert_eq!(answers_of(&json!({"answers": [["a"]]}), 2), None);
    assert_eq!(answers_of(&json!({"dismissed": true}), 1), None);
}

async fn asks() -> (Arc<Asks>, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let mcp = crate::mcp::Mcp::connect(&crate::mcp::McpConfig::default(), dir.path()).await;
    let a = Asks::new(
        mcp,
        "tailbus",
        None,
        "nobody",
        Arc::default(),
        crate::relayed::Answered::default(),
    );
    (a, dir)
}

fn answer_msg(id: &str, from: &str, reply_to: &str) -> Incoming {
    Incoming {
        id: id.into(),
        kind: Kind::Answer,
        from: from.into(),
        to: "worker@m".into(),
        owner: None,
        body: String::new(),
        reply_to: Some(reply_to.into()),
        expects_reply: false,
        attachments: vec![],
        ask: None,
        answer: Some(json!({"reply": "once"})),
    }
}

/// D126: only the sender asked can answer an ask: another's answer is
/// ignored, and the ask waits on for the right one.
#[tokio::test]
async fn an_answer_from_anyone_but_the_sender_asked_is_ignored() {
    let (a, _dir) = asks().await;
    let (tx, mut rx) = tokio::sync::oneshot::channel();
    a.waiting
        .lock()
        .unwrap()
        .insert("01ASK1".into(), Slot::Waiting(tx, "coord@far".into()));
    assert!(matches!(
        a.deliver(&answer_msg("01A", "evil@near", "01ASK1")),
        Delivered::Ignored(why) if why.contains("asked of coord@far")
    ));
    assert!(rx.try_recv().is_err(), "still waiting");
    assert_eq!(
        a.deliver(&answer_msg("01B", "coord@far", "01ASK1")),
        Delivered::Taken
    );
    assert_eq!(rx.try_recv().unwrap(), json!({"reply": "once"}));
    assert_eq!(a.deliver(&ask_msg(json!({}))), Delivered::NotAnswer);
}

/// D126: an answer that comes before its ask is registered is kept with
/// its sender, at most EARLY_MAX, the oldest dropped first.
#[tokio::test]
async fn early_answers_keep_their_sender_and_the_newest() {
    let (a, _dir) = asks().await;
    for i in 0..EARLY_MAX + 3 {
        a.deliver(&answer_msg(
            &format!("01A{i}"),
            "coord@far",
            &format!("01ASK{i}"),
        ));
    }
    let w = a.waiting.lock().unwrap();
    assert_eq!(w.len(), EARLY_MAX);
    assert!(!w.contains_key("01ASK0"), "the oldest went");
    assert!(w.contains_key(&format!("01ASK{}", EARLY_MAX + 2)));
    match w.get("01ASK5") {
        Some(Slot::Early(_, from, _)) => assert_eq!(from, "coord@far"),
        _ => panic!("kept"),
    }
}
