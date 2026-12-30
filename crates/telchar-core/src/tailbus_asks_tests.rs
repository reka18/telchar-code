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
        Some(Slot::Early(kept, _)) => assert_eq!(kept[0].0, "coord@far"),
        _ => panic!("kept"),
    }
}

/// The lines a test's [`Log`] noted.
fn noted() -> (Log, Arc<Mutex<Vec<String>>>) {
    let lines: Arc<Mutex<Vec<String>>> = Arc::default();
    let l = lines.clone();
    (Arc::new(move |s| l.lock().unwrap().push(s)), lines)
}

/// D126: another's answer that comes before the ask is registered is
/// ignored, and the agent's log says so; the ask waits on (#424).
#[tokio::test]
async fn an_early_answer_from_anyone_else_is_ignored_and_logged() {
    let (a, _dir) = asks().await;
    assert_eq!(
        a.deliver(&answer_msg("01A", "evil@near", "01ASK1")),
        Delivered::Taken
    );
    let (log, lines) = noted();
    let (tx, mut rx) = tokio::sync::oneshot::channel();
    assert_eq!(
        register(&a.waiting, "01ASK1", "coord@far", tx, Some(&log)),
        None
    );
    assert_eq!(
        *lines.lock().unwrap(),
        ["ignored an answer to ask 01ASK1 from evil@near: it was asked of coord@far"]
    );
    assert!(rx.try_recv().is_err(), "still waiting");
    assert_eq!(
        a.deliver(&answer_msg("01B", "coord@far", "01ASK1")),
        Delivered::Taken
    );
    assert_eq!(rx.try_recv().unwrap(), json!({"reply": "once"}));
}

/// D126: another's early answer doesn't shadow the early answer of the
/// sender asked, in either order; the other is logged.
#[tokio::test]
async fn an_early_answer_from_the_sender_asked_wins_over_anothers() {
    for evil_first in [true, false] {
        let (a, _dir) = asks().await;
        let evil = answer_msg("01A", "evil@near", "01ASK1");
        let mut right = answer_msg("01B", "coord@far", "01ASK1");
        right.answer = Some(json!({"reply": "reject"}));
        let (first, second) = if evil_first {
            (&evil, &right)
        } else {
            (&right, &evil)
        };
        assert_eq!(a.deliver(first), Delivered::Taken);
        assert_eq!(a.deliver(second), Delivered::Taken);
        let (log, lines) = noted();
        let (tx, _rx) = tokio::sync::oneshot::channel();
        assert_eq!(
            register(&a.waiting, "01ASK1", "coord@far", tx, Some(&log)),
            Some(json!({"reply": "reject"})),
            "evil first: {evil_first}"
        );
        assert_eq!(
            *lines.lock().unwrap(),
            ["ignored an answer to ask 01ASK1 from evil@near: it was asked of coord@far"]
        );
        assert!(a.waiting.lock().unwrap().is_empty(), "done with the ask");
    }
}

/// An early answer per sender: a second from the same sender, and any
/// past EARLY_SENDERS senders, are ignored with a reason.
#[tokio::test]
async fn early_answers_keep_one_per_sender_and_a_few_senders() {
    let (a, _dir) = asks().await;
    for i in 0..EARLY_SENDERS {
        assert_eq!(
            a.deliver(&answer_msg(
                &format!("01A{i}"),
                &format!("p{i}@m"),
                "01ASK1"
            )),
            Delivered::Taken
        );
    }
    assert!(matches!(
        a.deliver(&answer_msg("01X", "p0@m", "01ASK1")),
        Delivered::Ignored(why) if why.contains("second answer")
    ));
    assert!(matches!(
        a.deliver(&answer_msg("01Y", "late@m", "01ASK1")),
        Delivered::Ignored(why) if why.contains("too many")
    ));
    let (log, lines) = noted();
    let (tx, _rx) = tokio::sync::oneshot::channel();
    assert_eq!(
        register(&a.waiting, "01ASK1", "p3@m", tx, Some(&log)),
        Some(json!({"reply": "once"}))
    );
    assert_eq!(lines.lock().unwrap().len(), EARLY_SENDERS - 1);
}

/// Past EARLY_SENDERS early senders, even the asked sender's answer is
/// ignored: the ask then waits for an answer that already came.
#[tokio::test]
async fn the_asked_sender_past_the_early_cap_is_ignored() {
    let (a, _dir) = asks().await;
    for i in 0..EARLY_SENDERS {
        a.deliver(&answer_msg(
            &format!("01A{i}"),
            &format!("p{i}@m"),
            "01ASK1",
        ));
    }
    assert!(matches!(
        a.deliver(&answer_msg("01B", "coord@far", "01ASK1")),
        Delivered::Ignored(why) if why.contains("from coord@far: too many")
    ));
    let (log, lines) = noted();
    let (tx, mut rx) = tokio::sync::oneshot::channel();
    assert_eq!(
        register(&a.waiting, "01ASK1", "coord@far", tx, Some(&log)),
        None
    );
    assert_eq!(lines.lock().unwrap().len(), EARLY_SENDERS);
    assert!(rx.try_recv().is_err(), "still waiting");
}

/// With no log hook set, register still ignores another's early answer
/// and takes the asked sender's.
#[tokio::test]
async fn register_without_a_log_hook() {
    let (a, _dir) = asks().await;
    a.deliver(&answer_msg("01A", "evil@near", "01ASK1"));
    let (tx, mut rx) = tokio::sync::oneshot::channel();
    assert_eq!(register(&a.waiting, "01ASK1", "coord@far", tx, None), None);
    assert!(rx.try_recv().is_err(), "still waiting");
    a.deliver(&answer_msg("01B", "evil@near", "01ASK2"));
    a.deliver(&answer_msg("01C", "coord@far", "01ASK2"));
    let (tx, _rx) = tokio::sync::oneshot::channel();
    assert_eq!(
        register(&a.waiting, "01ASK2", "coord@far", tx, None),
        Some(json!({"reply": "once"}))
    );
}

fn read(path: &str) -> Request {
    Request {
        action: "read".into(),
        resources: vec![path.into()],
        save: vec!["*".into()],
        title: format!("Read {path}"),
        access: None,
    }
}

/// #454: a sender's grant "for this session" never covers a request a
/// secret's guard covers, however wide the rule it kept (`read *`), and
/// a guarded request keeps no grant.
#[tokio::test]
async fn a_session_grant_never_covers_a_guarded_request() {
    let (a, _dir) = asks().await;
    a.set_guarded(Box::new(|_, r| r.iter().any(|r| r.ends_with(".env"))));
    a.grant("coord@far-mac", &read("/w/notes.txt"), None);
    assert!(a.granted("coord@far-mac", &read("/w/other.txt")));
    assert!(!a.granted("coord@far-mac", &read("/w/.env")));
    assert!(!a.granted("other@far-mac", &read("/w/other.txt")));
    let (a, _dir) = asks().await;
    a.set_guarded(Box::new(|_, r| r.iter().any(|r| r.ends_with(".env"))));
    a.grant("coord@far-mac", &read("/w/.env"), None);
    a.set_guarded(Box::new(|_, _| false));
    assert!(!a.granted("coord@far-mac", &read("/w/other.txt")));
}

/// #454: a request's asks whose guard isn't set yet fail closed: nothing
/// is kept from an answer there, and a grant the sender gave covers
/// nothing there, until the guard is set.
#[tokio::test]
async fn asks_with_no_guard_set_cover_and_keep_nothing() {
    let (a, _dir) = asks().await;
    a.grant("coord@far-mac", &read("/w/notes.txt"), None);
    a.set_guarded(Box::new(|_, _| false));
    assert!(!a.granted("coord@far-mac", &read("/w/notes.txt")));
    a.grant("coord@far-mac", &read("/w/notes.txt"), None);
    assert!(a.granted("coord@far-mac", &read("/w/notes.txt")));
    let child = a.child();
    assert!(!child.granted("coord@far-mac", &read("/w/notes.txt")));
    child.set_guarded(Box::new(|_, _| false));
    assert!(child.granted("coord@far-mac", &read("/w/notes.txt")));
}

fn shell(cmd: &str) -> Request {
    Request {
        action: "shell".into(),
        resources: vec![cmd.into()],
        save: vec![cmd.into()],
        title: format!("$ {cmd}"),
        access: None,
    }
}

/// A sender's answer "for this session" to `req`, as `exchange` gives it.
fn session_answer() -> Result<Option<(Reply, String)>, String> {
    Ok(Some((Reply::Session(None), "coord@far-mac".into())))
}

/// #481: a sender's "for this session" answer settles the prompt's race
/// before it keeps anything, as the local bus's does. One that came after
/// the prompt was settled elsewhere (withdrawn, or timed out) isn't used
/// and keeps nothing; one that won keeps its grant, which goes when the
/// answer is taken back. Without a race it keeps it, as before.
#[tokio::test]
async fn a_late_session_answer_keeps_nothing() {
    use crate::race::{Answerer, Race};
    let (a, _dir) = asks().await;
    a.set_guarded(Box::new(|_, _| false));
    let req = shell("make test");
    for beaten_by in [Answerer::withdrawn("claude"), Answerer::timeout()] {
        let race: Race<Reply> = Race::new(false);
        race.settle(Reply::Reject(None), beaten_by);
        assert_eq!(a.conclude(&req, session_answer(), Some(&race)), None);
        assert!(
            !a.granted("coord@far-mac", &req),
            "an answer that lost keeps no grant"
        );
    }
    let race: Race<Reply> = Race::new(false);
    assert_eq!(
        a.conclude(&req, session_answer(), Some(&race)),
        Some(Reply::Once(None))
    );
    assert!(
        a.granted("coord@far-mac", &req),
        "the answer that won keeps it"
    );
    race.revoke(Answerer::withdrawn("claude"));
    assert!(
        !a.granted("coord@far-mac", &req),
        "taken back with the answer"
    );
    assert_eq!(
        a.conclude(&req, session_answer(), None),
        Some(Reply::Once(None))
    );
    assert!(a.granted("coord@far-mac", &req));
}

/// A Python to run the fake `tailbus mcp` with, if there is one.
fn python() -> Option<&'static str> {
    ["python3", "python"].into_iter().find(|p| {
        std::process::Command::new(p)
            .arg("--version")
            .output()
            .is_ok_and(|o| o.status.success())
    })
}

/// Asks through the fake `tailbus mcp` (`tests/fixtures/tailbus_mcp.py`),
/// which answers each `ask_send` with an ask id and sends nothing back,
/// with a stop signal, serving request `01REQ` from `coord@far-mac`.
async fn asks_on_fake(
    py: &str,
) -> (
    Arc<Asks>,
    tokio::sync::watch::Sender<bool>,
    tempfile::TempDir,
) {
    let dir = tempfile::tempdir().unwrap();
    let fixture = format!(
        "{}/tests/fixtures/tailbus_mcp.py",
        env!("CARGO_MANIFEST_DIR")
    );
    let bin = dir.path().join("tailbus");
    telchar_test_support::write_executable(
        &bin,
        format!("#!/bin/sh\nexec {py} {fixture} \"$@\"\n"),
    );
    let mut servers = std::collections::BTreeMap::new();
    servers.insert(
        "tailbus".to_string(),
        crate::tailbus_peer::server_config(bin.to_str().unwrap(), "worker", "api", ""),
    );
    let cfg = crate::mcp::McpConfig {
        servers,
        ..Default::default()
    };
    let mcp = crate::mcp::Mcp::connect(&cfg, dir.path()).await;
    let a = Asks::new(
        mcp,
        "tailbus",
        None,
        "nobody",
        Arc::default(),
        crate::relayed::Answered::default(),
    );
    let (tx, rx) = tokio::sync::watch::channel(false);
    a.set_stop(rx, "stopped");
    a.set_guarded(Box::new(|_, _| false));
    let mut m = answer_msg("01REQ", "coord@far-mac", "x");
    m.kind = Kind::Request;
    m.reply_to = None;
    a.begin(&m);
    (a, tx, dir)
}

/// #481: a "for this session" answer that comes as its request is called
/// off, or as the agent starts to stop, is refused as the cancel or the
/// stop has it, and keeps nothing. The sender's answer is there before
/// the ask is registered, and the cancel or stop comes while the ask goes
/// out (the `gone` check runs just before), so both are there when the
/// answer is taken.
#[tokio::test(flavor = "multi_thread")]
async fn an_answer_as_the_request_ends_keeps_nothing() {
    let Some(py) = python() else { return };
    let req = shell("make test");
    for ending in ["cancel", "stop"] {
        let (a, stop, _dir) = asks_on_fake(py).await;
        // The fake numbers its asks from 1: this answers the first.
        let mut early = answer_msg("01ANS", "coord@far-mac", "01ASK1");
        early.answer = Some(json!({"reply": "session"}));
        assert_eq!(a.deliver(&early), Delivered::Taken);
        let (cancels, stopping) = (a.cancels.clone(), std::sync::Mutex::new(Some(stop)));
        let gone: Gone = Box::new(move || {
            match ending {
                "cancel" => {
                    cancels.cancel(&crate::tailbus_peer::Transport, "01REQ");
                }
                _ => {
                    if let Some(s) = stopping.lock().unwrap().as_ref() {
                        let _ = s.send(true);
                    }
                }
            }
            false
        });
        let a2 = a.clone();
        let r = tokio::task::spawn_blocking(move || {
            a2.permission(&shell("make test"), Some(gone), None)
        })
        .await
        .unwrap();
        let Some(Reply::Reject(Some(why))) = r else {
            panic!("{ending}: refused, got {r:?}")
        };
        let said = if ending == "cancel" {
            "called off"
        } else {
            "shutting down"
        };
        assert!(why.contains(said), "{ending}: {why}");
        assert!(
            !a.granted("coord@far-mac", &req),
            "{ending}: the answer keeps no grant"
        );
    }
}
