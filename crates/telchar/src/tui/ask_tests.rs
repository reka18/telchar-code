//! What an inline ask (D112) offers and answers.

use super::*;

fn req(action: &str, save: &[&str], title: &str) -> Request {
    Request {
        action: action.into(),
        resources: vec![title.into()],
        save: save.iter().map(|s| s.to_string()).collect(),
        title: title.into(),
        access: None,
    }
}

fn labels(opts: &[Opt]) -> Vec<&str> {
    opts.iter().map(|o| o.label.as_str()).collect()
}

/// Telchar's own ask: Yes, "don't ask again" saying the rule and where
/// it applies, No; only Yes and No with nothing to remember.
#[test]
fn telchars_own_ask_offers_the_rule_for_this_project() {
    let r = req("shell", &["cargo test *"], "$ cargo test -p parser");
    let s = Shape {
        req: &r,
        relayed: false,
        peer: false,
        as_written: false,
    };
    assert_eq!(
        labels(&s.options(true)),
        [
            "Yes",
            "Yes, and don't ask again for: shell: cargo test * (this project)",
            "No"
        ]
    );
    let none = req("shell", &[], "$ telchar headless sign x");
    let s = Shape {
        req: &none,
        relayed: false,
        peer: false,
        as_written: false,
    };
    assert_eq!(labels(&s.options(true)), ["Yes", "No"]);
}

/// D24: in another session's turn option 2 is "for this session", never
/// saved, and answers Session.
#[test]
fn a_peer_ask_offers_for_this_session() {
    let r = req("shell", &["make test"], "$ make test");
    let s = Shape {
        req: &r,
        relayed: false,
        peer: true,
        as_written: false,
    };
    let opts = s.options(true);
    assert_eq!(
        labels(&opts),
        ["Yes", "Yes, for this session: shell: make test", "No"]
    );
    assert_eq!(reply(opts[1].pick, true, None), Reply::Session(None));
    assert_eq!(reply(opts[1].pick, false, None), Reply::Always(None));
}

/// D112 amends D108: a Claude Code prompt with no shown suggestion has no
/// option 2; with suggestions, each is a row under it, for this session
/// in a peer's turn.
#[test]
fn a_claude_code_prompt_offers_only_its_own_suggestions() {
    let r = req("mcp__s__t", &[], "Claude Code asks: mcp__s__t: {}");
    for peer in [false, true] {
        let s = Shape {
            req: &r,
            relayed: true,
            peer,
            as_written: false,
        };
        assert_eq!(labels(&s.options(true)), ["Yes", "No"], "peer {peer}");
        assert!(s.remember().is_none());
    }
    let r = req(
        "Bash",
        &["in this project: allow Bash(npm test:*)"],
        "Claude Code asks: Bash: npm test",
    );
    let own = Shape {
        req: &r,
        relayed: true,
        peer: false,
        as_written: false,
    };
    let opts = own.options(true);
    assert_eq!(
        labels(&opts),
        ["Yes", "Yes, and don't ask again for:", "No"]
    );
    assert_eq!(opts[1].rows, ["in this project: allow Bash(npm test:*)"]);
    let peer = Shape {
        req: &r,
        relayed: true,
        peer: true,
        as_written: false,
    };
    assert_eq!(
        peer.options(true)[1].rows,
        ["for this session: allow Bash(npm test:*)"]
    );
    // When its rules don't fit, option 2 goes.
    assert_eq!(labels(&own.options(false)), ["Yes", "No"]);
    // A folder-only suggestion is still offered (decided 2026-12-09).
    let r = req(
        "Bash",
        &["in this project: add folder /x"],
        "Claude Code asks: Bash: ls /x",
    );
    let s = Shape {
        req: &r,
        relayed: true,
        peer: false,
        as_written: false,
    };
    assert_eq!(s.options(true)[1].rows, ["in this project: add folder /x"]);
}

#[test]
fn titles_name_the_kind_of_call() {
    for (action, relayed, want) in [
        ("shell", false, "Shell command"),
        ("edit", false, "Edit file"),
        ("read", false, "Read file"),
        ("webfetch", false, "Fetch"),
        ("external_directory", false, "Outside the project"),
        ("Bash", true, "Bash command"),
        ("mcp__github__get_issue", true, "mcp__github__get_issue"),
        ("lsp", false, "lsp"),
    ] {
        let r = req(action, &[], "x");
        let s = Shape {
            req: &r,
            relayed,
            peer: false,
            as_written: false,
        };
        assert_eq!(s.kind(), want, "{action}");
    }
    let sign = Request {
        resources: vec!["telchar headless sign x".into()],
        ..req("shell", &[], "$ telchar headless sign x")
    };
    let s = Shape {
        req: &sign,
        relayed: false,
        peer: false,
        as_written: false,
    };
    assert_eq!(s.kind(), "Sign agent work");
}

/// A relayed ask's body drops only the "Claude Code asks: " every one of
/// them starts with; a background agent's heading stays, and Telchar's
/// own ask keeps its text whole even when it starts the same way.
#[test]
fn what_the_body_shows() {
    let r = req("Bash", &[], "Claude Code asks: Bash: ls");
    let s = Shape {
        req: &r,
        relayed: true,
        peer: false,
        as_written: false,
    };
    assert_eq!(s.what(), "Bash: ls");
    let r = req("Bash", &[], "Background agent \"x\" asks: Bash: ls");
    let s = Shape {
        req: &r,
        relayed: true,
        peer: false,
        as_written: false,
    };
    assert_eq!(s.what(), "Background agent \"x\" asks: Bash: ls");
    let r = req("shell", &[], "Claude Code asks: x");
    let s = Shape {
        req: &r,
        relayed: false,
        peer: false,
        as_written: false,
    };
    assert_eq!(s.what(), "Claude Code asks: x");
}

/// Comments ride on the answer they were typed under; a blank one is
/// none.
#[test]
fn replies_carry_comments() {
    assert_eq!(
        reply(Pick::Once, false, Some(" use the alias ")),
        Reply::Once(Some("use the alias".into()))
    );
    assert_eq!(reply(Pick::No, false, Some("   ")), Reply::Reject(None));
    assert_eq!(
        reply(Pick::No, false, Some("not that file")),
        Reply::Reject(Some("not that file".into()))
    );
    assert_eq!(reply(Pick::No, false, None), Reply::Reject(None));
}

#[test]
fn records_say_what_was_answered() {
    let r = req("shell", &["cargo test *"], "$ cargo test -p parser");
    let s = Shape {
        req: &r,
        relayed: false,
        peer: false,
        as_written: false,
    };
    let w = "$ cargo test -p parser";
    assert_eq!(
        record(&Reply::Once(None), &s, w),
        "✓ Allowed once · $ cargo test -p parser"
    );
    assert_eq!(
        record(&Reply::Always(None), &s, w),
        "✓ Allowed, and saved shell: cargo test * for this project"
    );
    assert_eq!(
        record(&Reply::Reject(Some("use the alias".into())), &s, w),
        "✗ Declined · $ cargo test -p parser · \"use the alias\""
    );
    assert_eq!(
        record(&Reply::Once(Some("ok".into())), &s, w),
        "✓ Allowed once · $ cargo test -p parser · \"ok\""
    );
    // One line, bounded, however long the call.
    let long = format!("$ {}", "x ".repeat(500));
    let line = record(&Reply::Once(None), &s, &long);
    assert!(!line.contains('\n'));
    assert!(line.chars().count() < 120, "{line}");
    assert!(line.ends_with('…'));
}

/// A small xorshift, so the bounded properties below are the same on
/// every run.
fn rng(mut seed: u64) -> impl FnMut() -> u64 {
    move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    }
}

fn text(next: &mut impl FnMut() -> u64, max: u64) -> String {
    const POOL: &[char] = &[
        'a', ' ', '*', '\n', '\t', '\u{1b}', '\u{202e}', '\u{200b}', 'é', '"', ':', '/',
    ];
    (0..next() % (max + 1))
        .map(|_| POOL[(next() % POOL.len() as u64) as usize])
        .collect()
}

/// Bounded property: whatever is asked, Yes comes first and No last, at
/// most three options, option 2 only when something would be remembered
/// and it fits, and a Claude Code prompt's option 2 shows exactly the
/// lines it was given (or their "for this session" forms).
#[test]
fn options_are_well_formed() {
    let mut next = rng(0x2545_F491_4F6C_DD1D);
    for _ in 0..500 {
        let save: Vec<String> = (0..next() % 6).map(|_| text(&mut next, 30)).collect();
        let r = Request {
            action: ["shell", "edit", "Bash", "mcp__s__t", "webfetch"][(next() % 5) as usize]
                .into(),
            resources: vec!["x".into()],
            save: save.clone(),
            title: text(&mut next, 40),
            access: None,
        };
        let (relayed, peer, fits) = (
            next().is_multiple_of(2),
            next().is_multiple_of(2),
            next().is_multiple_of(2),
        );
        let s = Shape {
            req: &r,
            relayed,
            peer,
            as_written: false,
        };
        let opts = s.options(fits);
        assert!(opts.len() == 2 || opts.len() == 3, "{opts:?}");
        assert_eq!(opts[0].pick, Pick::Once);
        assert_eq!(opts.last().unwrap().pick, Pick::No);
        if opts.len() == 3 {
            assert!(fits && !save.is_empty());
            assert_eq!(opts[1].pick, Pick::Remember);
            if relayed && !peer {
                assert_eq!(opts[1].rows, always_saves(&r));
            }
        }
        if save.is_empty() || !fits {
            assert_eq!(opts.len(), 2);
        }
        // Each option answers as its kind says, a comment kept only when
        // it says something.
        for o in &opts {
            let c = text(&mut next, 10);
            let r = reply(o.pick, peer, Some(&c));
            assert_eq!(r.allows(), o.pick != Pick::No);
            let kept = match &r {
                Reply::Once(c) | Reply::Session(c) | Reply::Always(c) | Reply::Reject(c) => c,
            };
            assert_eq!(kept.is_some(), !c.trim().is_empty());
        }
    }
}

/// Bounded property: a record is one line of bounded length, whatever
/// the call or the comment held.
#[test]
fn records_are_one_bounded_line() {
    let mut next = rng(0x9E37_79B9_7F4A_7C15);
    let r = req("shell", &["x"], "t");
    let s = Shape {
        req: &r,
        relayed: false,
        peer: false,
        as_written: false,
    };
    for _ in 0..500 {
        let what = text(&mut next, 400);
        let c = Some(text(&mut next, 400));
        for reply in [
            Reply::Once(c.clone()),
            Reply::Reject(c.clone()),
            Reply::Session(c.clone()),
            Reply::Always(c.clone()),
        ] {
            let line = record(&reply, &s, &what);
            assert!(!line.contains('\n'), "{line:?}");
            assert!(line.chars().count() <= 200, "{line:?}");
        }
    }
}

/// #453: a request "always" saves nothing for, marked as allowed as
/// written, offers "Yes, for this session" for the request itself, which
/// answers "for this session" (never "always"), in your own turn and in
/// another session's; unmarked, or a Claude Code prompt, only Yes and No.
#[test]
fn a_request_allowed_as_written_offers_for_this_session() {
    let r = req("external_directory", &[], "CDPATH=/w cd sub && make");
    for peer in [false, true] {
        let s = Shape {
            req: &r,
            relayed: false,
            peer,
            as_written: true,
        };
        let opts = s.options(true);
        assert_eq!(
            labels(&opts),
            [
                "Yes",
                "Yes, for this session: external_directory: CDPATH=/w cd sub && make",
                "No"
            ],
            "peer {peer}"
        );
        assert_eq!(opts[1].pick, Pick::Remember);
        assert!(s.session_only());
        assert_eq!(
            reply(Pick::Remember, s.session_only(), None),
            Reply::Session(None)
        );
        let unmarked = Shape {
            as_written: false,
            ..s
        };
        assert_eq!(labels(&unmarked.options(true)), ["Yes", "No"]);
    }
    let relayed = Shape {
        req: &r,
        relayed: true,
        peer: false,
        as_written: true,
    };
    assert_eq!(labels(&relayed.options(true)), ["Yes", "No"]);
    // A rule to save: option 2 is "always", as before.
    let rule = req("shell", &["cargo test *"], "$ cargo test");
    let s = Shape {
        req: &rule,
        relayed: false,
        peer: false,
        as_written: true,
    };
    assert!(!s.session_only());
    assert!(s.options(true)[1].label.ends_with("(this project)"));
}

/// #502, #453: a headless agent's ask for a command it grants as written
/// reaches this terminal with the command as its save line. The prompt,
/// drawn on the terminal's own thread, offers "Yes, for this session"
/// for it, though `$?` holds a `?` and `\n` a `\`: what the agent sent
/// isn't narrowed again here.
#[test]
fn a_sent_command_granted_as_written_offers_this_session_here() {
    use telchar_core::bus::ask::AskBody;
    for (action, cmd) in [
        (
            "external_directory",
            r#"HOME=/w go tool mage docs 2>&1; echo "exit: $?""#,
        ),
        ("shell", r"printf 'a\n'; echo $?"),
    ] {
        // The agent's side: marked by its shell as fully literal.
        let asked = Request {
            action: action.into(),
            resources: vec![cmd.into()],
            save: vec![],
            title: format!("$ {cmd}"),
            access: (action == "external_directory")
                .then_some(telchar_core::permission::Access::Write),
        };
        let sent = {
            let _exact = telchar_core::permission::exact_session_grant(true);
            serde_json::to_string(&AskBody::permission(&asked)).unwrap()
        };
        // This side, as `Asked::show` builds it; drawn on another thread.
        let Ok(AskBody::Permission {
            action,
            resources,
            title,
            save,
            ..
        }) = serde_json::from_str::<AskBody>(&sent)
        else {
            panic!("{sent}")
        };
        let shown = Request {
            action,
            resources,
            save,
            title,
            access: None,
        };
        let label = std::thread::spawn(move || {
            let s = Shape {
                req: &shown,
                relayed: false,
                peer: true,
                as_written: false,
            };
            s.remember().map(|(l, _)| l)
        })
        .join()
        .unwrap();
        assert_eq!(
            label.as_deref(),
            Some(format!("Yes, for this session: {}: {cmd}", asked.action).as_str()),
            "{sent}"
        );
    }
}
