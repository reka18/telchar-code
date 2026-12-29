//! #464: a device answers a permission prompt only with a reply one of
//! its event's `options` offered, for every kind of prompt: Telchar's own
//! (with and without a rule the terminal could save), one fully decided
//! by its text, a headless agent's ask relayed to the session, Claude
//! Code's own (in the session's turn, with and without a suggestion, and
//! in a turn another session started), a plan, and the step limit ask.
//! Any other reply is 400 `bad_request`, grants nothing, and leaves the
//! prompt open for a reply it offered. The gateway runs on loopback iroh
//! with relays off; waits are on responses and events with deadlines.

use super::control_tests::{asker, code, edit, post, until};
use super::tap::Origin;
use super::watch_tests::{instant, subscribe, W};
use crate::permission::{Reply, Request};
use serde_json::{json, Value};

/// A kind of prompt, how it is asked, and the replies its options offer.
struct Case {
    name: &'static str,
    req: Request,
    /// Relayed by Telchar's Claude Code relay (D96).
    relayed: bool,
    /// Asked for another session or a headless agent (D24).
    by: Option<&'static str>,
    /// The step limit ask (D120).
    step_limit: bool,
    /// Marked as fully decided by its text (#453).
    exact: bool,
    offered: &'static [&'static str],
}

fn claude(tool: &str, save: &[&str]) -> Request {
    Request {
        action: tool.into(),
        resources: vec![format!("{tool}: {{}}")],
        save: save.iter().map(|s| s.to_string()).collect(),
        title: if tool == "ExitPlanMode" {
            crate::permission::plan_title(crate::permission::CLAUDE_CODE_ASKS, None, "# Plan")
        } else {
            format!("{}{tool}: {{}}", crate::permission::CLAUDE_CODE_ASKS)
        },
        access: None,
    }
}

fn cases() -> Vec<Case> {
    let rule = "in every folder: allow mcp__a__b";
    let shell = Request {
        action: "shell".into(),
        resources: vec!["make docs".into()],
        save: vec!["make docs".into()],
        title: "$ make docs".into(),
        access: None,
    };
    let literal = Request {
        action: "external_directory".into(),
        resources: vec!["cd /w/sub && make docs".into()],
        save: vec![],
        title: "$ cd /w/sub && make docs".into(),
        access: Some(crate::permission::Access::Write),
    };
    let case = |name, req, relayed, by, offered| Case {
        name,
        req,
        relayed,
        by,
        step_limit: false,
        exact: false,
        offered,
    };
    vec![
        case(
            "own, nothing to save",
            edit("a.rs"),
            false,
            None,
            &["once", "reject"],
        ),
        // The terminal's "don't ask again" saves a rule: never a phone's.
        case(
            "own, a rule to save",
            shell.clone(),
            false,
            None,
            &["once", "reject"],
        ),
        Case {
            exact: true,
            ..case(
                "own, fully decided by its text",
                literal,
                false,
                None,
                &["once", "session", "reject"],
            )
        },
        case(
            "a headless agent's ask",
            shell,
            false,
            Some("api (headless agent)"),
            &["once", "session", "reject"],
        ),
        case(
            "Claude Code's, own turn",
            claude("mcp__a__b", &[rule]),
            true,
            None,
            &["once", "always", "reject"],
        ),
        case(
            "Claude Code's, no suggestion",
            claude("mcp__a__b", &[]),
            true,
            None,
            &["once", "reject"],
        ),
        case(
            "Claude Code's, another session's turn",
            claude("mcp__a__b", &[rule]),
            true,
            Some("worker"),
            &["once", "session", "reject"],
        ),
        case(
            "a plan",
            claude("ExitPlanMode", &[rule]),
            true,
            None,
            &["once", "reject"],
        ),
        Case {
            step_limit: true,
            ..case(
                "the step limit ask",
                crate::permission::step_limit_request(50),
                false,
                None,
                &["once", "reject"],
            )
        },
    ]
}

/// Ask `c`'s prompt on a blocking thread, marked as its kind is.
fn ask(
    a: &std::sync::Arc<dyn crate::permission::Asker>,
    c: &Case,
) -> std::thread::JoinHandle<Reply> {
    let (a, req, relayed, by, step_limit, exact) = (
        a.clone(),
        c.req.clone(),
        c.relayed,
        c.by,
        c.step_limit,
        c.exact,
    );
    std::thread::spawn(move || {
        let _r = relayed.then(crate::permission::relaying);
        let _s = step_limit.then(crate::permission::asking_step_limit);
        let _e = crate::permission::exact_session_grant(exact);
        match by {
            Some(b) => a.ask_for(&req, b),
            None => a.ask(&req),
        }
    })
}

fn replies(p: &Value) -> Vec<String> {
    p["options"]
        .as_array()
        .unwrap()
        .iter()
        .map(|o| o["reply"].as_str().unwrap().to_string())
        .collect()
}

/// An unoffered `session` or `always` is 400 for every kind of prompt,
/// grants nothing, and the prompt is still answered by a reply it
/// offered, from the same phone.
#[tokio::test(flavor = "multi_thread")]
async fn a_phone_is_refused_a_reply_its_prompt_did_not_offer() {
    let w = W::start(instant()).await;
    w.stored("ses_a");
    let tap = w.tap("ses_a").await;
    let (_p, c) = w.phone(&["ses_a"]).await;
    let mut e = subscribe(&c, "ses_a").await;
    let (a, mut terminal) = asker(&tap);
    tap.turn_start(&Origin::terminal(), Some("x"));
    let mut refusals = 0;
    for case in cases() {
        let asking = ask(&a, &case);
        let _shown = terminal.recv().await.unwrap();
        let p = until(&mut e, "permission").await;
        assert_eq!(replies(&p), case.offered, "{}: {p}", case.name);
        assert_eq!(
            p.get("always").is_some(),
            case.offered.contains(&"always"),
            "{}: \"always\": true only where it is offered",
            case.name
        );
        let path = format!(
            "/v1/sessions/ses_a/permissions/{}",
            p["id"].as_str().unwrap()
        );
        for reply in ["session", "always"] {
            if case.offered.contains(&reply) {
                continue;
            }
            for body in [
                json!({"reply": reply}),
                json!({"reply": reply, "comment": "ok"}),
            ] {
                let r = post(&c, &path, body.clone()).await;
                assert_eq!(
                    code(&r),
                    (400, Some("bad_request")),
                    "{}: {body}",
                    case.name
                );
                // Shown after "Answer not sent: " in the apps.
                assert_eq!(
                    r.body["error"]["message"],
                    "this prompt doesn't offer that answer; choose one of the answers it shows",
                    "{}: {body}",
                    case.name
                );
                refusals += 1;
            }
            assert!(!asking.is_finished(), "{}: {reply} answered it", case.name);
        }
        // Still open: a reply it offered answers it, and only that is
        // granted.
        let r = post(&c, &path, json!({"reply": "once"})).await;
        assert_eq!(
            (r.status, r.body),
            (200, json!({"ok": true})),
            "{}",
            case.name
        );
        assert_eq!(asking.join().unwrap(), Reply::Once(None), "{}", case.name);
        let done = until(&mut e, "prompt_resolved").await;
        assert_eq!(done["reply"], "once", "{}", case.name);
        assert_eq!(done["by"]["kind"], "device", "{}", case.name);
    }
    assert!(refusals >= 20, "{refusals}");
    w.stop().await;
}

/// Every option each kind of prompt offers still answers it, and so do
/// the documented shapes no option lists on its own: a `reject` with a
/// `message` or a `comment` as its reason, and an approval with a
/// `comment` (not for the step limit ask, which takes neither, D120).
#[tokio::test(flavor = "multi_thread")]
async fn a_phone_answers_with_every_option_its_prompt_offered() {
    let w = W::start(instant()).await;
    w.stored("ses_a");
    let tap = w.tap("ses_a").await;
    let (_p, c) = w.phone(&["ses_a"]).await;
    let mut e = subscribe(&c, "ses_a").await;
    let (a, mut terminal) = asker(&tap);
    tap.turn_start(&Origin::terminal(), Some("x"));
    for case in cases() {
        let mut bodies: Vec<Value> = case.offered.iter().map(|r| json!({"reply": r})).collect();
        if !case.step_limit {
            bodies.push(json!({"reply": "reject", "message": "not that"}));
            bodies.push(json!({"reply": "reject", "comment": "not that"}));
            for r in case.offered.iter().filter(|r| **r != "reject") {
                bodies.push(json!({"reply": r, "comment": "go on"}));
            }
        }
        for body in bodies {
            let asking = ask(&a, &case);
            let _shown = terminal.recv().await.unwrap();
            let p = until(&mut e, "permission").await;
            let path = format!(
                "/v1/sessions/ses_a/permissions/{}",
                p["id"].as_str().unwrap()
            );
            let r = post(&c, &path, body.clone()).await;
            assert_eq!(
                (r.status, r.body),
                (200, json!({"ok": true})),
                "{}: {body}",
                case.name
            );
            let got = asking.join().unwrap();
            let commented = |c: &Option<String>| match body.get("comment") {
                Some(_) => c.as_deref().is_some_and(|c| c.contains("said: go on")),
                None => c.is_none(),
            };
            let ok = match (body["reply"].as_str().unwrap(), &got) {
                ("once", Reply::Once(c)) => commented(c),
                ("session", Reply::Session(c)) => commented(c),
                ("always", Reply::Always(c)) => commented(c),
                ("reject", Reply::Reject(m)) => match body.get("message").or(body.get("comment")) {
                    Some(_) => m.as_deref() == Some("not that"),
                    None => m.is_none(),
                },
                _ => false,
            };
            assert!(ok, "{}: {body} gave {got:?}", case.name);
            let done = until(&mut e, "prompt_resolved").await;
            assert_eq!(done["reply"], body["reply"], "{}", case.name);
        }
    }
    w.stop().await;
}
