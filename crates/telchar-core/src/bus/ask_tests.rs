//! Asks' bodies and how answers read (D101); the exchange itself, over a
//! real broker, is in `bus_tests`.

use super::*;
use crate::question::Choice;

fn msg(kind: Kind, body: &str, from_kind: Option<SessionKind>) -> Message {
    Message {
        id: "01ASK".into(),
        kind,
        from: "ses_agent".into(),
        from_name: "worker".into(),
        to: "ses_ui".into(),
        to_name: "ui".into(),
        reply_to: Some("01REQ".into()),
        body: body.into(),
        sent: 1,
        hop: 0,
        project: String::new(),
        via: None,
        from_kind,
        repo: None,
        task: None,
    }
}

fn req(action: &str, resources: &[&str], title: &str, access: Option<Access>) -> Request {
    Request {
        action: action.into(),
        resources: resources.iter().map(|s| s.to_string()).collect(),
        save: vec!["rm *".into()],
        title: title.into(),
        access,
    }
}

/// An ask carries what allowing it allows, for the sender to show (D108);
/// the sender's answer still saves nothing.
#[test]
fn a_permission_ask_carries_what_it_would_allow() {
    let r = req("shell", &["rm -rf x"], "rm -rf x", Some(Access::Write));
    let text = serde_json::to_string(&AskBody::permission(&r)).unwrap();
    let v: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(v["type"], "permission");
    assert_eq!(v["access"], "write");
    assert_eq!(v["save"], serde_json::json!(["rm *"]));
    let back: AskBody = serde_json::from_str(&text).unwrap();
    assert_eq!(back, AskBody::permission(&r));
    // An older Telchar's ask, without it, still reads.
    let old = r#"{"type":"permission","action":"shell","resources":[],"title":"t"}"#;
    let Some(AskBody::Permission { save, .. }) = serde_json::from_str(old).ok() else {
        panic!()
    };
    assert!(save.is_empty());
    // Nothing "always" saves, and not marked as granted as written:
    // nothing sent, so no "for this session" (#450).
    let mut none = r.clone();
    none.save.clear();
    let text = serde_json::to_string(&AskBody::permission(&none)).unwrap();
    assert!(!text.contains("save"), "{text}");
    // Marked by its asking site (a fully literal command): the request
    // itself, which the agent's grant covers as written.
    let _exact = crate::permission::exact_session_grant(true);
    let text = serde_json::to_string(&AskBody::permission(&none)).unwrap();
    let v: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(v["save"], serde_json::json!(["rm -rf x"]));
    // Never for one never granted as itself, marked or not.
    let limit = crate::permission::step_limit_request(50);
    let text = serde_json::to_string(&AskBody::permission(&limit)).unwrap();
    assert!(!text.contains("save"), "{text}");
}

/// #453: a folder pattern "always" refused to save is never offered "for
/// this session" as written over the local bus, marked or not.
#[test]
fn a_folder_is_never_offered_as_written() {
    let _exact = crate::permission::exact_session_grant(true);
    for dir in ["/*", "/tmp/*", "/tmp"] {
        let r = Request {
            action: "external_directory".into(),
            resources: vec![dir.into()],
            save: vec![],
            title: "t".into(),
            access: Some(Access::Write),
        };
        let text = serde_json::to_string(&AskBody::permission(&r)).unwrap();
        assert!(!text.contains("save"), "{dir}: {text}");
    }
}

/// #450: what an ask carries for "for this session" is kept to what a
/// shown ask keeps, so a long literal command (or many rules) can't push
/// it over the bus's limit.
#[test]
fn what_an_ask_offers_for_the_session_is_bounded() {
    let long = format!("HOME=/w {}", "x".repeat(40_000));
    let r = Request {
        action: "external_directory".into(),
        resources: vec![long.clone()],
        save: vec![],
        title: "t".into(),
        access: Some(Access::Write),
    };
    let _exact = crate::permission::exact_session_grant(true);
    let AskBody::Permission { save, .. } = AskBody::permission(&r) else {
        panic!()
    };
    assert_eq!(save.len(), 1);
    assert_eq!(save[0].chars().count(), SHOWN_SAVE_CHARS + 1);
    assert!(save[0].ends_with('…'));
    let many = Request {
        action: "shell".into(),
        resources: vec!["x".into()],
        save: (0..100).map(|i| format!("cmd{i} *")).collect(),
        title: "t".into(),
        access: None,
    };
    let AskBody::Permission { save, .. } = AskBody::permission(&many) else {
        panic!()
    };
    assert_eq!(save.len(), SHOWN_SAVES);
    // The cap makes room: a body whose save alone would be over the limit
    // fits.
    let huge = Request {
        save: (0..100).map(|_| "y".repeat(5000)).collect(),
        ..many
    };
    let text = serde_json::to_string(&AskBody::permission(&huge)).unwrap();
    assert!(
        text.len() <= crate::bus::protocol::MAX_BODY - 1024,
        "{}",
        text.len()
    );
}

/// #450: a command whose folder is only known when it runs, which
/// "always" saves nothing for, is shown to the sender with "for this
/// session" offered for the command itself, as its prompt words it.
#[test]
fn a_request_that_saves_nothing_offers_the_session_for_itself() {
    let cmd = r#"HOME=/w PATH=/usr/bin go tool mage docs impact 2>&1; echo "exit: $?""#;
    let r = Request {
        action: "external_directory".into(),
        resources: vec![cmd.into()],
        save: vec![],
        title: format!("$ {cmd}"),
        access: Some(Access::Write),
    };
    let text = {
        // Marked by the shell, the command being fully literal.
        let _exact = crate::permission::exact_session_grant(true);
        serde_json::to_string(&AskBody::permission(&r)).unwrap()
    };
    let Some(AskBody::Permission {
        action,
        resources,
        save,
        access,
        ..
    }) = shown(&msg(Kind::Ask, &text, None))
    else {
        panic!("{text}")
    };
    assert_eq!(save, vec![cmd.to_string()]);
    let back = Request {
        action,
        resources,
        save,
        title: String::new(),
        access: access.as_deref().map(|_| Access::Write),
    };
    // Shown as the asked session shows it ([`Asked::show`]): the lines as
    // sent, not narrowed again, though `$?` holds a pattern character.
    let _sent = crate::permission::showing_sent_saves();
    let (label, _) = crate::permission::remember_option(&back, false, true).unwrap();
    assert_eq!(
        label,
        format!("Yes, for this session: external_directory: {cmd}")
    );
}

/// A Claude Code prompt asked over the bus shows the sender the rule, so
/// the sender's dialog offers "for this session" (D108); however many or
/// long the lines, what's shown is bounded.
#[test]
fn a_relayed_claude_code_prompt_shows_its_rule_bounded() {
    let mut r = req(
        "mcp__plugin_tailbus_tailbus__msg_send",
        &["mcp__plugin_tailbus_tailbus__msg_send: {}"],
        "Claude Code asks: mcp__plugin_tailbus_tailbus__msg_send: {}",
        None,
    );
    r.save = vec!["in every folder: allow mcp__plugin_tailbus_tailbus__msg_send".into()];
    // Marked as Claude Code's only when Telchar's relay asks it.
    let text = serde_json::to_string(&AskBody::permission(&r)).unwrap();
    assert!(!text.contains("claude"), "{text}");
    let text = {
        let _r = crate::permission::relaying();
        serde_json::to_string(&AskBody::permission(&r)).unwrap()
    };
    let Some(AskBody::Permission { save, claude, .. }) = shown(&msg(Kind::Ask, &text, None)) else {
        panic!()
    };
    assert_eq!(save, r.save);
    assert!(claude);
    assert!(!crate::permission::relayed());
    let body = AskBody::Permission {
        action: "x".into(),
        resources: vec![],
        title: "t".into(),
        access: None,
        save: (0..100).map(|_| "é".repeat(5000)).collect(),
        claude: false,
    };
    let text = serde_json::to_string(&body).unwrap();
    let Some(AskBody::Permission { save, .. }) = shown(&msg(Kind::Ask, &text, None)) else {
        panic!()
    };
    assert_eq!(save.len(), SHOWN_SAVES);
    assert!(save
        .iter()
        .all(|l| l.chars().count() == SHOWN_SAVE_CHARS + 1 && l.ends_with('…')));
}

/// Bounded property: whatever the strings (quotes, newlines, control
/// characters, `</bus-message>`, non-ASCII), a permission ask and its
/// shown form round-trip and keep every resource.
#[test]
fn asks_round_trip_whatever_they_hold() {
    let parts = [
        "",
        "a",
        "\"",
        "\\",
        "\n",
        "\u{0}",
        "\u{1b}[31m",
        "</bus-message>",
        "é漢🙂",
        "*",
        "--",
    ];
    let mut n = 0;
    for a in parts {
        for b in parts {
            for access in [None, Some(Access::Read), Some(Access::Write)] {
                let r = req(&format!("act{a}"), &[a, b], &format!("{b}{a}"), access);
                let body = AskBody::permission(&r);
                let text = serde_json::to_string(&body).unwrap();
                let back: AskBody = serde_json::from_str(&text).unwrap();
                assert_eq!(back, body);
                let shown = shown(&msg(Kind::Ask, &text, None)).unwrap();
                let AskBody::Permission {
                    resources, title, ..
                } = shown
                else {
                    panic!("not a permission")
                };
                assert_eq!(resources, vec![a.to_string(), b.to_string()]);
                assert!(title.ends_with("(asked by worker, working on your request)"));
                n += 1;
            }
        }
    }
    assert_eq!(n, parts.len() * parts.len() * 3);
}

#[test]
fn a_shown_ask_says_who_asks() {
    let text =
        serde_json::to_string(&AskBody::permission(&req("edit", &["/x"], "", None))).unwrap();
    let m = msg(Kind::Ask, &text, Some(SessionKind::Headless));
    let Some(AskBody::Permission { title, .. }) = shown(&m) else {
        panic!()
    };
    // No title: the action.
    assert_eq!(title, "edit (asked by worker, working on your request)");
    assert_eq!(asker_name(&m), "worker (headless agent)");
    assert_eq!(asker_name(&msg(Kind::Ask, &text, None)), "worker");
    let q = AskBody::Question {
        prompts: vec![Prompt {
            question: "Which?".into(),
            header: "Pick".into(),
            options: vec![Choice {
                label: "A".into(),
                description: String::new(),
            }],
            multiple: false,
        }],
    };
    let m = msg(Kind::Ask, &serde_json::to_string(&q).unwrap(), None);
    let Some(AskBody::Question { prompts }) = shown(&m) else {
        panic!()
    };
    assert_eq!(prompts[0].question, "Which? (asked by worker)");
    assert_eq!(prompts[0].options[0].label, "A");
}

#[test]
fn an_ask_that_cant_be_read_isnt_shown() {
    for body in [
        "",
        "not json",
        "{}",
        r#"{"type":"nuke"}"#,
        r#"{"type":"question","prompts":[]}"#,
        r#"{"type":"permission"}"#,
    ] {
        assert!(shown(&msg(Kind::Ask, body, None)).is_none(), "{body}");
    }
}

/// D112: a comment on an approval goes across with it and comes back on
/// the same answer, worded as the other user's and capped; a blank one is
/// none; "always" stays "session".
#[test]
fn an_approvals_comment_goes_across() {
    let theirs = |c: &str| Some(crate::permission::peer_comment("ui", c));
    for (r, want) in [
        (
            Reply::Once(Some("use -v".into())),
            Reply::Once(theirs("use -v")),
        ),
        (
            Reply::Session(Some("ok".into())),
            Reply::Session(theirs("ok")),
        ),
        (
            Reply::Always(Some(" ok ".into())),
            Reply::Session(theirs("ok")),
        ),
        (Reply::Once(Some("  ".into())), Reply::Once(None)),
    ] {
        let a = AnswerBody::of_reply(&r);
        let wire = serde_json::to_string(&a).unwrap();
        let back: AnswerBody = serde_json::from_str(&wire).unwrap();
        assert_eq!(back.to_reply("ui"), want, "{wire}");
    }
    // The model reads it as the other user's words, never "the user".
    let Reply::Once(Some(c)) =
        AnswerBody::of_reply(&Reply::Once(Some("use -v".into()))).to_reply("worker")
    else {
        panic!()
    };
    let note = crate::permission::approved_note(&c);
    assert_eq!(note, "worker's user approved this and said: use -v");
    assert!(!note.contains("The user"));
    assert_eq!(
        telchar_ai::claude_agent::relay::approved_message("Bash", &c),
        "worker's user approved this and said: use -v (about the Bash call)"
    );
    // However long it is, what reaches the model is capped.
    let long = AnswerBody {
        reply: Some("once".into()),
        message: Some("é".repeat(100_000)),
        ..Default::default()
    };
    let Reply::Once(Some(c)) = long.to_reply("worker") else {
        panic!()
    };
    assert!(
        c.len() <= crate::permission::MAX_COMMENT + 64,
        "{}",
        c.len()
    );
    let refused = AnswerBody {
        reply: Some("reject".into()),
        message: Some("x".repeat(100_000)),
        ..Default::default()
    };
    let Reply::Reject(Some(why)) = refused.to_reply("worker") else {
        panic!()
    };
    assert!(
        why.len() <= crate::permission::MAX_COMMENT + 64,
        "{}",
        why.len()
    );
    // An old peer's answer, with no message, reads as before.
    let old: AnswerBody = serde_json::from_str(r#"{"reply": "once"}"#).unwrap();
    assert_eq!(old.to_reply("ui"), Reply::Once(None));
}

#[test]
fn answers_read_as_the_gate_needs() {
    // "Always" from another session is for the session.
    for (r, want) in [
        (Reply::Once(None), "once"),
        (Reply::Session(None), "session"),
        (Reply::Always(None), "session"),
    ] {
        let a = AnswerBody::of_reply(&r);
        assert_eq!(a.reply.as_deref(), Some(want));
        assert_eq!(
            a.to_reply("ui"),
            if want == "once" {
                Reply::Once(None)
            } else {
                Reply::Session(None)
            }
        );
    }
    let a = AnswerBody::of_reply(&Reply::Reject(Some("not now".into())));
    let Reply::Reject(Some(why)) = a.to_reply("ui") else {
        panic!()
    };
    assert!(why.contains("ui's user declined this: not now"), "{why}");
    // Blank feedback is none.
    let a = AnswerBody::of_reply(&Reply::Reject(Some("  ".into())));
    assert_eq!(a.message, None);
    let Reply::Reject(Some(why)) = a.to_reply("ui") else {
        panic!()
    };
    assert!(
        why.contains("declined") && why.contains("Carry on"),
        "{why}"
    );
    let Reply::Reject(Some(why)) = AnswerBody::cancelled("dismissed").to_reply("ui") else {
        panic!()
    };
    assert!(
        why.contains("ui cancelled") && why.contains("dismissed"),
        "{why}"
    );
    // Anything else refuses: never an approval by accident.
    for body in [
        r#"{}"#,
        r#"{"reply":"yes"}"#,
        r#"{"reply":"ONCE"}"#,
        r#"{"withdrawn":"x"}"#,
        r#"{"answers":[["a"]]}"#,
    ] {
        let a: AnswerBody = serde_json::from_str(body).unwrap();
        assert!(matches!(a.to_reply("ui"), Reply::Reject(Some(_))), "{body}");
    }
}

#[test]
fn only_a_foreground_requests_turn_has_someone_to_ask() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let _g = rt.enter();
    let asks = Asks::new(Some(Duration::from_secs(1)), "nobody to ask");
    for (kind, from_kind, someone) in [
        (Kind::Request, Some(SessionKind::Interactive), true),
        (Kind::Request, Some(SessionKind::Background), true),
        (Kind::Request, Some(SessionKind::Headless), false),
        (Kind::Request, Some(SessionKind::Run), false),
        (Kind::Request, None, false),
        (Kind::Response, Some(SessionKind::Interactive), false),
    ] {
        asks.begin(&msg(kind, "", from_kind));
        assert_eq!(
            asks.turn.lock().unwrap().is_some(),
            someone,
            "{kind:?} {from_kind:?}"
        );
        asks.end();
        assert!(asks.turn.lock().unwrap().is_none());
    }
    // No turn, no bus: refused at once with the reason.
    let r = Asker::ask(&*asks, &req("shell", &["ls"], "ls", None));
    assert_eq!(r, Reply::Reject(Some("nobody to ask".into())));
    assert!(Questioner::ask(&*asks, &[]).is_none());
}

/// #203: the sender's prompt for a withdrawn ask closes as a timeout when
/// nobody answered in time, and as withdrawn by the agent for anything
/// else (it stopped, the sender left, Claude Code withdrew the prompt),
/// the reason handed back for the notice.
#[test]
fn a_withdrawn_asks_prompt_says_why_it_closed() {
    for (why, kind) in [
        ("nobody answered within 30 minutes", "timeout"),
        ("the agent is shutting down", "withdrawn"),
        (
            "the session that sent the request left the bus",
            "withdrawn",
        ),
        ("Claude Code withdrew it", "withdrawn"),
    ] {
        let asked = Asked::new();
        let race: Race<Reply> = Race::new(false);
        asked
            .open
            .lock()
            .unwrap()
            .insert("01REQ".into(), Open::Permission(race.clone()));
        let body = serde_json::to_string(&AnswerBody {
            withdrawn: Some(why.into()),
            ..Default::default()
        })
        .unwrap();
        assert_eq!(
            asked.withdraw(&msg(Kind::Answer, &body, None)).as_deref(),
            Some(why)
        );
        let (_, by) = race.won().expect("closed");
        assert_eq!(by.kind, kind, "{why}");
        if kind == "withdrawn" {
            assert_eq!(by.name, "worker", "{why}");
        }
    }
    // An answer that withdraws nothing closes nothing.
    let asked = Asked::new();
    let race: Race<Answers> = Race::new(false);
    asked
        .open
        .lock()
        .unwrap()
        .insert("01REQ".into(), Open::Question(race.clone()));
    let body = serde_json::to_string(&AnswerBody::of_reply(&Reply::Once(None))).unwrap();
    assert_eq!(asked.withdraw(&msg(Kind::Answer, &body, None)), None);
    assert!(!race.is_won());
}

/// D112: a headless agent's plan to approve, over 30 KB, goes over the
/// bus once and within its limit: cut to fit, saying so, still a plan.
#[test]
fn a_long_plan_is_cut_to_fit_the_bus() {
    let plan = format!("# Plan\n\n{}", "- step \"quoted\"\n".repeat(4000));
    assert!(plan.len() > 60_000);
    let title =
        crate::permission::plan_title(crate::permission::CLAUDE_CODE_ASKS, Some("why"), &plan);
    let r = Request {
        action: "ExitPlanMode".into(),
        resources: vec!["ExitPlanMode".into()],
        save: vec![],
        title,
        access: None,
    };
    let _relay = crate::permission::relaying();
    let body = AskBody::permission(&r);
    let text = serde_json::to_string(&body).unwrap();
    assert!(
        text.len() <= crate::bus::protocol::MAX_BODY - 1024,
        "{}",
        text.len()
    );
    let AskBody::Permission {
        title, resources, ..
    } = body
    else {
        panic!()
    };
    assert_eq!(resources, ["ExitPlanMode"], "the plan is sent once");
    assert!(title.ends_with(TITLE_CUT));
    assert!(title.len() > 30_000, "as much as fits: {}", title.len());
    let cut = Request { title, ..r.clone() };
    let p = crate::permission::plan_of(&cut, true).unwrap();
    assert_eq!(p.reason, Some("why"));
    assert!(p.text.starts_with("# Plan"));
    // A plan that fits is sent whole.
    let short = Request {
        title: crate::permission::plan_title(crate::permission::CLAUDE_CODE_ASKS, None, "# x"),
        ..r
    };
    let AskBody::Permission { title, .. } = AskBody::permission(&short) else {
        panic!()
    };
    assert_eq!(title, short.title);
}
