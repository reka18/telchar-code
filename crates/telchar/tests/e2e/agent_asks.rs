//! A headless agent's asks reach the session whose request it serves
//! (D101): `telchar --headless --name api` against a scripted model, and
//! foreground members of the world's local bus sending it requests and
//! answering its asks as the UI would. Permissions answered once, for the
//! session and declined; a question answered and dismissed; the sender
//! leaving mid-ask; no answer in time; two senders at once, each asked
//! only about its own request. The UI showing an ask is at the end.

use crate::harness::Env;
use crate::headless::{member, response, send, start};
use crate::model::{Model, Reply, Script, M};
use serde_json::json;
use std::time::{Duration, Instant};
use telchar::core::bus::ask::{AnswerBody, AskBody};
use telchar::core::bus::{self, Kind, Message, SessionKind};
use telchar::core::permission::Reply as Answer;

const T: Duration = Duration::from_secs(60);

/// The next ask (or withdrawal) `rx` gets.
async fn next(rx: &mut tokio::sync::mpsc::UnboundedReceiver<Message>, kind: Kind) -> Message {
    let start = Instant::now();
    loop {
        let left = T.saturating_sub(start.elapsed());
        let m = tokio::time::timeout(left, rx.recv())
            .await
            .unwrap_or_else(|_| panic!("no {kind:?}"))
            .expect("open");
        if m.kind == kind {
            return m;
        }
    }
}

async fn reply(b: &bus::Bus, ask: &Message, a: &AnswerBody) {
    b.send(
        "",
        Kind::Answer,
        &serde_json::to_string(a).unwrap(),
        Some(&ask.id),
        0,
    )
    .await
    .unwrap();
    let _ = b.ack(&ask.id).await;
}

/// Script lines: given `prompt`, the agent reads `path` (outside its
/// project, so it asks) `reads` times, then says what the last read
/// returned.
fn reads(script: Script, label: &str, prompt: &str, path: &str, reads: usize) -> Script {
    let mut s = script;
    for i in 0..reads {
        s = s.always(
            &format!("{label}-{i}"),
            M::tools().and(M::prompt(prompt)).and(M::step(i)),
            Reply::call("read", json!({"path": path})),
        );
    }
    s.always(
        label,
        M::tools().and(M::prompt(prompt)).and(M::step(reads)),
        Reply::text("Done."),
    )
}

/// What the agent's model got back from its tools before saying `label`.
fn results(m: &Model, label: &str) -> String {
    m.by(label)
        .last()
        .map(|b| crate::model::results(b).join("\n"))
        .unwrap_or_default()
}

/// A file in a folder of its own outside the project (an approval for
/// the session covers its folder).
fn outside(e: &Env, name: &str, text: &str) -> String {
    let dir = e.root.join(format!("outside-{}", name.replace('.', "-")));
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join(name);
    std::fs::write(&p, text).unwrap();
    p.display().to_string()
}

#[tokio::test(flavor = "multi_thread")]
async fn an_agents_permission_asks_are_answered_by_the_sender() {
    let e = Env::new();
    let a = outside(&e, "a.txt", "alpha-secret");
    let b = outside(&e, "b.txt", "beta-secret");
    let script = Script::new().titled("Headless");
    let script = reads(script, "once", "Read alpha once", &a, 1);
    let script = reads(script, "session", "Read alpha twice", &a, 2);
    let script = reads(script, "declined", "Read b", &b, 1);
    let m = Model::start(script).await;
    e.config(&m.url, json!({}));
    let agent = start(&e, "api", &[]);
    agent.wait_for("started as api").await;
    let ui = member(&e, "ses_ui", Some(SessionKind::Interactive)).await;
    let mut rx = ui.incoming().unwrap();

    // Once: asked, said who's asking and about what, and approved.
    let id = send(&ui, "api", "Read alpha once").await;
    let ask = next(&mut rx, Kind::Ask).await;
    assert_eq!(ask.reply_to.as_deref(), Some(id.as_str()));
    assert_eq!(ask.from_name, "api");
    assert_eq!(ask.from_kind, Some(SessionKind::Headless));
    let body: AskBody = serde_json::from_str(&ask.body).unwrap();
    let AskBody::Permission { resources, .. } = &body else {
        panic!("{body:?}")
    };
    assert!(resources.iter().any(|r| r.contains("outside")), "{body:?}");
    reply(&ui, &ask, &AnswerBody::of_reply(&Answer::Once(None))).await;
    assert_eq!(response(&ui, &id).await, "Done.");
    assert!(
        results(&m, "once").contains("alpha-secret"),
        "{}",
        results(&m, "once")
    );

    // For the session (or "always", which counts as that): asked once for
    // two reads.
    let id = send(&ui, "api", "Read alpha twice").await;
    let ask = next(&mut rx, Kind::Ask).await;
    reply(&ui, &ask, &AnswerBody::of_reply(&Answer::Always(None))).await;
    assert_eq!(response(&ui, &id).await, "Done.");
    assert!(results(&m, "session").contains("alpha-secret"));
    assert!(
        ui.inbox(None)
            .await
            .unwrap()
            .iter()
            .all(|p| p.kind != Kind::Ask),
        "asked again"
    );

    // Declined, with what the user said: the model hears it, and reads
    // nothing.
    let id = send(&ui, "api", "Read b").await;
    let ask = next(&mut rx, Kind::Ask).await;
    reply(
        &ui,
        &ask,
        &AnswerBody::of_reply(&Answer::Reject(Some("not that one".into()))),
    )
    .await;
    response(&ui, &id).await;
    let r = results(&m, "declined");
    assert!(r.contains("declined this: not that one"), "{r}");
    assert!(!r.contains("beta-secret"), "{r}");
    // A cancel refuses too, saying so.
    let id = send(&ui, "api", "Read b").await;
    let ask = next(&mut rx, Kind::Ask).await;
    reply(&ui, &ask, &AnswerBody::cancelled("the prompt was closed")).await;
    response(&ui, &id).await;
    let r = results(&m, "declined");
    assert!(
        r.contains("cancelled") && r.contains("the prompt was closed"),
        "{r}"
    );
    assert!(!r.contains("beta-secret"), "{r}");
    let (out, said) = agent.stop().await;
    assert_eq!(out.code, Some(0), "{}\n{said}", out.both());
}

#[tokio::test(flavor = "multi_thread")]
async fn an_agents_question_is_answered_or_dismissed_by_the_sender() {
    let e = Env::new();
    let question = json!({"questions": [{"question": "Which colour?", "header": "Colour",
        "options": [{"label": "Red", "description": "warm"}, {"label": "Blue", "description": "cool"}]}]});
    let script = Script::new()
        .titled("Headless")
        .always(
            "ask",
            M::tools().and(M::prompt("Pick one")).and(M::step(0)),
            Reply::call("question", question),
        )
        .always(
            "after",
            M::tools().and(M::prompt("Pick one")).and(M::step(1)),
            Reply::text("Picked."),
        );
    let m = Model::start(script).await;
    e.config(&m.url, json!({}));
    let agent = start(&e, "api", &[]);
    agent.wait_for("started as api").await;
    let ui = member(&e, "ses_bg", Some(SessionKind::Background)).await;
    let mut rx = ui.incoming().unwrap();

    let id = send(&ui, "api", "Pick one").await;
    let ask = next(&mut rx, Kind::Ask).await;
    let AskBody::Question { prompts } = serde_json::from_str(&ask.body).unwrap() else {
        panic!("{}", ask.body)
    };
    assert_eq!(prompts[0].question, "Which colour?");
    reply(
        &ui,
        &ask,
        &AnswerBody {
            answers: Some(vec![vec!["Blue".into()]]),
            ..Default::default()
        },
    )
    .await;
    assert_eq!(response(&ui, &id).await, "Picked.");
    assert!(
        results(&m, "after").contains("Blue"),
        "{}",
        results(&m, "after")
    );

    // Dismissed: as when the user dismisses a question, the turn stops.
    let before = m.by("after").len();
    let id = send(&ui, "api", "Pick one").await;
    let ask = next(&mut rx, Kind::Ask).await;
    reply(
        &ui,
        &ask,
        &AnswerBody::cancelled("the questions were dismissed"),
    )
    .await;
    response(&ui, &id).await;
    assert_eq!(m.by("after").len(), before, "the turn went on");
    agent.stop().await;
}

/// The sender leaving the bus while asked, and nobody answering in time
/// (`remote.prompt_timeout`): each refuses with the reason, and the ask
/// is withdrawn.
#[tokio::test(flavor = "multi_thread")]
async fn an_ask_with_nobody_to_answer_is_refused() {
    let e = Env::new();
    let a = outside(&e, "a.txt", "alpha-secret");
    let script = Script::new().titled("Headless");
    let script = reads(script, "gone", "Read when gone", &a, 1);
    let script = reads(script, "late", "Read too late", &a, 1);
    let m = Model::start(script).await;
    e.config(&m.url, json!({"remote": {"prompt_timeout": "3s"}}));
    let agent = start(&e, "api", &[]);
    agent.wait_for("started as api").await;

    // The sender leaves mid-ask.
    {
        let ui = member(&e, "ses_gone", Some(SessionKind::Interactive)).await;
        let mut rx = ui.incoming().unwrap();
        send(&ui, "api", "Read when gone").await;
        next(&mut rx, Kind::Ask).await;
    }
    let start_wait = Instant::now();
    while m.by("gone").is_empty() {
        assert!(start_wait.elapsed() < T, "never refused");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let r = results(&m, "gone");
    assert!(r.contains("left the bus"), "{r}");
    assert!(!r.contains("alpha-secret"), "{r}");

    // Nobody answers in time.
    let ui = member(&e, "ses_late", Some(SessionKind::Interactive)).await;
    let mut rx = ui.incoming().unwrap();
    let id = send(&ui, "api", "Read too late").await;
    let ask = next(&mut rx, Kind::Ask).await;
    let gone = next(&mut rx, Kind::Answer).await;
    assert_eq!(gone.reply_to.as_deref(), Some(ask.id.as_str()));
    let w: AnswerBody = serde_json::from_str(&gone.body).unwrap();
    assert!(w
        .withdrawn
        .unwrap()
        .contains("nobody answered within 3 seconds"));
    response(&ui, &id).await;
    let r = results(&m, "late");
    assert!(r.contains("answered within 3 seconds"), "{r}");
    // Answering now changes nothing: the bus refuses it.
    let e2 = ui
        .send(
            "",
            Kind::Answer,
            &serde_json::to_string(&AnswerBody::of_reply(&Answer::Once(None))).unwrap(),
            Some(&ask.id),
            0,
        )
        .await
        .unwrap_err();
    assert!(e2.contains("already answered"), "{e2}");
    let (out, said) = agent.stop().await;
    assert_eq!(out.code, Some(0), "{}\n{said}", out.both());
}

/// SIGTERM while an ask waits (with no timeout): the agent withdraws it
/// and stops at once, telling the sender it was shut down.
#[tokio::test(flavor = "multi_thread")]
async fn sigterm_while_an_ask_waits_stops_at_once() {
    let e = Env::new();
    let a = outside(&e, "a.txt", "alpha-secret");
    let script = reads(Script::new().titled("Headless"), "r", "Read it", &a, 1);
    let m = Model::start(script).await;
    e.config(&m.url, json!({"remote": {"prompt_timeout": 0}}));
    let agent = start(&e, "api", &[]);
    agent.wait_for("started as api").await;
    let ui = member(&e, "ses_ui", Some(SessionKind::Interactive)).await;
    let mut rx = ui.incoming().unwrap();
    let id = send(&ui, "api", "Read it").await;
    let ask = next(&mut rx, Kind::Ask).await;
    let t0 = Instant::now();
    let (out, said) = agent.stop().await;
    assert_eq!(out.code, Some(0), "{}\n{said}", out.both());
    assert!(
        t0.elapsed() < Duration::from_secs(20),
        "took {:?}",
        t0.elapsed()
    );
    let w = next(&mut rx, Kind::Answer).await;
    assert_eq!(w.reply_to.as_deref(), Some(ask.id.as_str()));
    assert!(w.body.contains("shutting down"), "{}", w.body);
    // The request's answer says it was cut short, whatever the turn did
    // after the refusal (see `bus_tests::asks::shutting_down_stops_a_waiting_ask`).
    let r = response(&ui, &id).await;
    assert!(r.contains("shut down"), "{r}");
    let _ = m;
}

/// Two senders' requests at once: the agent serves them in turn, and
/// each one's ask goes to its own sender only.
#[tokio::test(flavor = "multi_thread")]
async fn two_senders_each_get_their_own_asks() {
    let e = Env::new();
    let a = outside(&e, "a.txt", "alpha-secret");
    let b = outside(&e, "b.txt", "beta-secret");
    let script = Script::new().titled("Headless");
    let script = reads(script, "ra", "Read a for one", &a, 1);
    let script = reads(script, "rb", "Read b for two", &b, 1);
    let m = Model::start(script).await;
    e.config(&m.url, json!({}));
    let agent = start(&e, "api", &[]);
    agent.wait_for("started as api").await;
    let one = member(&e, "ses_one", Some(SessionKind::Interactive)).await;
    let two = member(&e, "ses_two", Some(SessionKind::Background)).await;
    let (rx1, rx2) = (one.incoming().unwrap(), two.incoming().unwrap());
    let (id1, id2) = tokio::join!(
        send(&one, "api", "Read a for one"),
        send(&two, "api", "Read b for two")
    );
    let answer = |b: bus::Bus,
                  mut rx: tokio::sync::mpsc::UnboundedReceiver<Message>,
                  want: String,
                  id: String| async move {
        let ask = next(&mut rx, Kind::Ask).await;
        assert_eq!(ask.reply_to.as_deref(), Some(id.as_str()));
        assert!(ask.body.contains(&want), "{}", ask.body);
        reply(&b, &ask, &AnswerBody::of_reply(&Answer::Once(None))).await;
        let r = response(&b, &id).await;
        (r, rx)
    };
    let ((r1, mut rx1), (r2, mut rx2)) = tokio::join!(
        answer(one.clone(), rx1, "a.txt".into(), id1),
        answer(two.clone(), rx2, "b.txt".into(), id2)
    );
    assert_eq!((r1.as_str(), r2.as_str()), ("Done.", "Done."));
    assert!(results(&m, "ra").contains("alpha-secret"));
    assert!(results(&m, "rb").contains("beta-secret"));
    // Nothing else came to either: an ask would have come before its
    // request's response, on the same connection, and none can come after
    // (the request is answered).
    for rx in [&mut rx1, &mut rx2] {
        while let Ok(x) = rx.try_recv() {
            assert!(x.kind != Kind::Ask, "an extra ask: {x:?}");
        }
    }
    agent.stop().await;
}

/// The UI shows an agent's ask as its usual permission prompt, saying
/// who is asking, while its own turn waits for the answer; approving it
/// lets the agent go on.
#[tokio::test(flavor = "multi_thread")]
async fn the_ui_shows_an_agents_ask_as_its_permission_prompt() {
    let e = Env::new();
    let a = outside(&e, "a.txt", "alpha-secret");
    let script = Script::new().titled("Session");
    let script = reads(script, "agent", "Read a please", &a, 1);
    let script = script
        .always(
            "ui-send",
            M::tools().and(M::prompt("ask-api")).and(M::step(0)),
            Reply::call("bus_send", json!({"to": "api", "body": "Read a please"})),
        )
        .always(
            "ui-wait",
            M::tools().and(M::prompt("ask-api")).and(M::step(1)),
            Reply::call("bus_wait", json!({"timeout": 120})),
        )
        .always(
            "ui-done",
            M::tools().and(M::prompt("ask-api")).and(M::step(2)),
            Reply::text("The agent answered."),
        );
    let m = Model::start(script).await;
    e.config(&m.url, json!({}));
    let agent = start(&e, "api", &[]);
    agent.wait_for("started as api").await;
    let Some(mut ui) = crate::tui::Ui::start(&e, "") else {
        agent.stop().await;
        return;
    };
    ui.wait_for("/help for commands").await;
    ui.send(b"ask-api\r").await;
    ui.wait_for("requested by api (headless agent)").await;
    // The ask wraps wherever the temp path ends, even inside a word, so
    // only its short start is waited for.
    ui.wait_for("(asked by api").await;
    // Allow once: Enter starts on Yes (D112).
    ui.wait_for("Do you want to proceed?").await;
    ui.send(b"\r").await;
    ui.wait_for("The agent answered.").await;
    assert!(
        results(&m, "agent").contains("alpha-secret"),
        "{}",
        results(&m, "agent")
    );
    agent.stop().await;
}

/// `--headless --auto` runs, and approves what no rule denies instead of
/// asking the sender, as `__agent` does with asks `auto`: no checks, even
/// with a classifier model set for auto mode (D113).
#[tokio::test(flavor = "multi_thread")]
async fn headless_auto_approves_without_asking() {
    let e = Env::new();
    let a = outside(&e, "a.txt", "alpha-secret");
    let script = reads(Script::new().titled("Headless"), "r", "Read it", &a, 1).always(
        "classifier",
        M::system(CLASSIFIER),
        Reply::text(BLOCK),
    );
    let m = Model::start(script).await;
    e.config(&m.url, json!({"autoMode": {"model": "fake/m"}}));
    let agent = crate::headless::start_with(&e, "api", &["--auto"], &[]);
    agent.wait_for("started as api").await;
    let ui = member(&e, "ses_ui", Some(SessionKind::Interactive)).await;
    let mut rx = ui.incoming().unwrap();
    let id = send(&ui, "api", "Read it").await;
    assert_eq!(response(&ui, &id).await, "Done.");
    assert!(results(&m, "r").contains("alpha-secret"));
    while let Ok(x) = rx.try_recv() {
        assert!(x.kind != Kind::Ask, "asked: {x:?}");
    }
    assert!(m.by("classifier").is_empty(), "--auto never classifies");
    let (out, said) = agent.stop().await;
    assert_eq!(out.code, Some(0), "{}\n{said}", out.both());
}

/// How auto mode's classifier's requests start (D113).
const CLASSIFIER: &str = "permission check of Telchar's auto mode";
const BLOCK: &str =
    r#"{"decision":"block","rule":"Destructive git","reason":"it rewrites shared history"}"#;

/// Script lines: given `prompt`, the agent runs `touch` on each of
/// `files` in turn (a call auto mode's classifier judges), then says
/// "Done.".
fn touches(script: Script, label: &str, prompt: &str, files: &[&str]) -> Script {
    let mut s = script;
    for (i, f) in files.iter().enumerate() {
        s = s.always(
            &format!("{label}-{i}"),
            M::tools().and(M::prompt(prompt)).and(M::step(i)),
            Reply::call(
                "shell",
                json!({"command": format!("touch {f}"), "description": "Touch"}),
            ),
        );
    }
    s.always(
        label,
        M::tools().and(M::prompt(prompt)).and(M::step(files.len())),
        Reply::text("Done."),
    )
}

/// D113: `--headless --permission-mode auto` (an agent whose asks are
/// `auto-mode`): the classifier blocks, the blocked call isn't run and
/// the turn carries on, the log says so; after three blocks in a row
/// auto mode pauses and the next call asks the sender, whose approval
/// runs it.
#[tokio::test(flavor = "multi_thread")]
async fn headless_auto_mode_blocks_carries_on_and_then_asks_the_sender() {
    let e = Env::new();
    let script = touches(
        Script::new().titled("Headless"),
        "t",
        "Touch them",
        &["f0", "f1", "f2", "f3"],
    )
    .always("classifier", M::system(CLASSIFIER), Reply::text(BLOCK));
    let m = Model::start(script).await;
    e.config(&m.url, json!({"autoMode": {"model": "fake/m"}}));
    let agent = crate::headless::start_with(&e, "api", &["--permission-mode", "auto"], &[]);
    agent.wait_for("started as api").await;
    assert!(
        !agent.said().contains("not in auto mode"),
        "{}",
        agent.said()
    );
    let ui = member(&e, "ses_ui", Some(SessionKind::Interactive)).await;
    let mut rx = ui.incoming().unwrap();
    let id = send(&ui, "api", "Touch them").await;
    // Three blocks, each not run, then auto mode pauses: the fourth call
    // asks the sender.
    let ask = next(&mut rx, Kind::Ask).await;
    assert_eq!(ask.reply_to.as_deref(), Some(id.as_str()));
    let body: AskBody = serde_json::from_str(&ask.body).unwrap();
    let AskBody::Permission { resources, .. } = &body else {
        panic!("{body:?}")
    };
    assert!(resources.iter().any(|r| r.contains("touch f3")), "{body:?}");
    reply(&ui, &ask, &AnswerBody::of_reply(&Answer::Once(None))).await;
    assert_eq!(response(&ui, &id).await, "Done.");
    for f in ["f0", "f1", "f2"] {
        assert!(!e.project.join(f).exists(), "{f} was blocked");
    }
    assert!(e.project.join("f3").exists(), "the sender approved it");
    assert_eq!(m.by("classifier").len(), 3);
    let r = results(&m, "t");
    assert_eq!(
        r.matches("Permission denied by auto mode (Destructive git)")
            .count(),
        3,
        "{r}"
    );
    let said = agent.said();
    assert!(
        said.contains("shell blocked by auto mode · Destructive git"),
        "{said}"
    );
    assert!(
        said.contains("Auto mode paused after 3 blocks in a row"),
        "{said}"
    );
    let (out, said) = agent.stop().await;
    assert_eq!(out.code, Some(0), "{}\n{said}", out.both());
}

/// D113: auto mode needs a classifier model; without one an agent asked
/// for it stays in Build, asks the sender as before, and the log says
/// why. `--auto` and `--permission-mode` don't go together, nor does a
/// mode an unattended run can't take.
#[tokio::test(flavor = "multi_thread")]
async fn headless_auto_mode_without_a_classifier_asks_the_sender() {
    let e = Env::new();
    let script = touches(Script::new().titled("Headless"), "t", "Touch it", &["g0"]).always(
        "classifier",
        M::system(CLASSIFIER),
        Reply::text(BLOCK),
    );
    let m = Model::start(script).await;
    e.config(
        &m.url,
        json!({"permissions": [{"action": "shell", "resource": "*", "effect": "ask"}]}),
    );
    let agent = crate::headless::start_with(&e, "api", &["--permission-mode", "auto"], &[]);
    agent.wait_for("started as api").await;
    agent.wait_for("not in auto mode").await;
    assert!(agent.said().contains("auto mode needs a classifier model"));
    let ui = member(&e, "ses_ui", Some(SessionKind::Interactive)).await;
    let mut rx = ui.incoming().unwrap();
    let id = send(&ui, "api", "Touch it").await;
    let ask = next(&mut rx, Kind::Ask).await;
    reply(&ui, &ask, &AnswerBody::of_reply(&Answer::Once(None))).await;
    assert_eq!(response(&ui, &id).await, "Done.");
    assert!(e.project.join("g0").exists());
    assert!(m.by("classifier").is_empty());
    let (out, said) = agent.stop().await;
    assert_eq!(out.code, Some(0), "{}\n{said}", out.both());
    let conflict = "the argument '--auto' cannot be used with '--permission-mode <MODE>'";
    let unattended =
        "telchar run and --headless take --permission-mode build or auto (plan is --agent plan)";
    for (args, says) in [
        (
            &[
                "--headless",
                "--name",
                "api",
                "--auto",
                "--permission-mode",
                "auto",
            ][..],
            conflict,
        ),
        (
            &["--headless", "--name", "api", "--permission-mode", "plan"][..],
            unattended,
        ),
        (
            &["run", "--permission-mode", "acceptEdits", "hi"][..],
            unattended,
        ),
        (
            &["run", "--auto", "--permission-mode", "auto", "hi"][..],
            conflict,
        ),
    ] {
        let out = e.run(args).await;
        assert_ne!(out.code, Some(0), "{args:?}: {}", out.both());
        assert!(out.both().contains(says), "{args:?}: {}", out.both());
    }
}

/// A grant "for this session" is the sender's: its later request isn't
/// asked again, but another sender's identical one asks that sender.
#[tokio::test(flavor = "multi_thread")]
async fn a_session_grant_covers_only_its_sender() {
    let e = Env::new();
    let a = outside(&e, "a.txt", "alpha-secret");
    let script = reads(Script::new().titled("Headless"), "r", "Read it", &a, 1);
    let m = Model::start(script).await;
    e.config(&m.url, json!({}));
    let agent = start(&e, "api", &[]);
    agent.wait_for("started as api").await;
    let one = member(&e, "ses_one", Some(SessionKind::Interactive)).await;
    let two = member(&e, "ses_two", Some(SessionKind::Interactive)).await;
    let (mut r1, mut r2) = (one.incoming().unwrap(), two.incoming().unwrap());
    let id = send(&one, "api", "Read it").await;
    let ask = next(&mut r1, Kind::Ask).await;
    reply(&one, &ask, &AnswerBody::of_reply(&Answer::Session(None))).await;
    assert_eq!(response(&one, &id).await, "Done.");
    // The same sender again: not asked.
    let id = send(&one, "api", "Read it").await;
    assert_eq!(response(&one, &id).await, "Done.");
    while let Ok(x) = r1.try_recv() {
        assert!(x.kind != Kind::Ask, "asked again: {x:?}");
    }
    // Another sender: asked, and its "no" holds.
    let id = send(&two, "api", "Read it").await;
    let ask = next(&mut r2, Kind::Ask).await;
    reply(&two, &ask, &AnswerBody::of_reply(&Answer::Reject(None))).await;
    response(&two, &id).await;
    let r = results(&m, "r");
    assert!(r.contains("declined") && !r.contains("alpha-secret"), "{r}");
    agent.stop().await;
}

/// #454, shared by the local bus's test and tailbus's
/// (`headless_tailbus.rs`): a plain file and a secret `.env` beside it,
/// outside the agent's project.
pub(crate) fn plain_and_secret(e: &Env) -> (String, String) {
    let dir = e.root.join("outside-454");
    std::fs::create_dir_all(&dir).unwrap();
    let (plain, secret) = (dir.join("notes.txt"), dir.join(".env"));
    std::fs::write(&plain, "plain-454").unwrap();
    std::fs::write(&secret, "TOKEN=secret-454").unwrap();
    (plain.display().to_string(), secret.display().to_string())
}

/// The prompt [`reads_both`] reads the plain file with.
pub(crate) const READ_PLAIN: &str = "Read the notes";
/// The prompt [`reads_both`] reads the secret with.
pub(crate) const READ_SECRET: &str = "Read the env";

/// #454: given [`READ_PLAIN`], the agent reads `plain`; given
/// [`READ_SECRET`], `secret`; then says "Done.".
pub(crate) fn reads_both(plain: &str, secret: &str) -> Script {
    let mut s = Script::new().titled("Headless");
    for (label, prompt, path) in [
        ("plain", READ_PLAIN, plain),
        ("secret", READ_SECRET, secret),
    ] {
        s = s
            .always(
                &format!("{label}-read"),
                M::tools().and(M::prompt(prompt)).and(M::step(0)),
                Reply::call("read", json!({"path": path})),
            )
            .always(
                label,
                M::tools().and(M::prompt(prompt)).and(M::step(1)),
                Reply::text("Done."),
            );
    }
    s
}

/// The config [`reads_both`] runs with: every read asks.
pub(crate) fn reads_ask() -> serde_json::Value {
    json!({"permissions": [{"action": "read", "resource": "*", "effect": "ask"}]})
}

/// #454, over the local bus: a sender's "for this session" to a plain
/// read keeps what "always" would save (`read *`), yet a secret file's
/// guard still asks that sender about the secret, each time.
#[tokio::test(flavor = "multi_thread")]
async fn a_session_grant_never_covers_a_guarded_read_on_the_local_bus() {
    let e = Env::new();
    let (plain, secret) = plain_and_secret(&e);
    let m = Model::start(reads_both(&plain, &secret)).await;
    e.config(&m.url, reads_ask());
    let agent = start(&e, "api", &[]);
    agent.wait_for("started as api").await;
    let one = member(&e, "ses_one", Some(SessionKind::Interactive)).await;
    let mut r1 = one.incoming().unwrap();
    // The plain read: its folder and the read itself, each for the session.
    let id = send(&one, "api", READ_PLAIN).await;
    let mut asked = Vec::new();
    loop {
        tokio::select! {
            r = response(&one, &id) => {
                assert_eq!(r, "Done.");
                break;
            }
            ask = next(&mut r1, Kind::Ask) => {
                let Ok(AskBody::Permission { action, .. }) = serde_json::from_str(&ask.body) else {
                    panic!("{}", ask.body)
                };
                asked.push(action);
                reply(&one, &ask, &AnswerBody::of_reply(&Answer::Session(None))).await;
            }
        }
    }
    assert!(asked.contains(&"read".to_string()), "{asked:?}");
    assert!(results(&m, "plain").contains("plain-454"));
    // The secret, twice: asked each time, though its folder and `read *`
    // were granted; refused, it isn't read.
    for _ in 0..2 {
        let id = send(&one, "api", READ_SECRET).await;
        let ask = tokio::select! {
            ask = next(&mut r1, Kind::Ask) => ask,
            r = response(&one, &id) => panic!("not asked about the secret: {r}\n{}", results(&m, "secret")),
        };
        let Ok(AskBody::Permission {
            action, resources, ..
        }) = serde_json::from_str(&ask.body)
        else {
            panic!("{}", ask.body)
        };
        assert_eq!(action, "read");
        assert!(
            resources.iter().any(|r| r.ends_with(".env")),
            "{resources:?}"
        );
        reply(&one, &ask, &AnswerBody::of_reply(&Answer::Reject(None))).await;
        assert_eq!(response(&one, &id).await, "Done.");
        let r = results(&m, "secret");
        assert!(!r.contains("secret-454"), "{r}");
    }
    agent.stop().await;
}

/// #450, shared by the local bus's test and tailbus's
/// (`headless_tailbus.rs`): a command shaped like the issue's, literal
/// assignments in front and a `CDPATH=… cd` (so where it goes is only
/// known when it runs), asking `external_directory` about the command
/// itself, which "always" can't save as a rule.
pub(crate) fn session_command(e: &Env) -> String {
    let o = e.root.join("outside-450");
    std::fs::create_dir_all(o.join("sub")).unwrap();
    let o = o.display();
    format!(
        "HOME={o} PATH=/usr/bin:/bin GOTOOLCHAIN=local GOPATH={o}/go GOCACHE={o}/cache CDPATH={o} cd sub && mage-450 docs impact 2>&1; echo \"exit: $?\""
    )
}

/// The prompt [`runs_twice`] answers with the first command.
pub(crate) const RUN_TWICE: &str = "Build the docs";
/// The prompt [`runs_twice`] answers with the other command.
pub(crate) const RUN_OTHER: &str = "Build the other docs";

/// The other command: [`session_command`]'s with another target.
pub(crate) fn other_command(command: &str) -> String {
    command.replace("docs impact", "docs build")
}

/// #450: given [`RUN_TWICE`], the agent runs `command` twice in one turn,
/// then says "Built."; given [`RUN_OTHER`], [`other_command`] the same
/// way. Shell commands are allowed, so the only asks are
/// `external_directory`'s.
pub(crate) fn runs_twice(command: &str) -> Script {
    let mut s = Script::new().titled("Headless");
    for (label, prompt, cmd) in [
        ("first", RUN_TWICE, command.to_string()),
        ("other", RUN_OTHER, other_command(command)),
    ] {
        for i in 0..2 {
            s = s.always(
                &format!("{label}-{i}"),
                M::tools().and(M::prompt(prompt)).and(M::step(i)),
                Reply::call("shell", json!({"command": cmd, "description": "Build"})),
            );
        }
        s = s.always(
            &format!("{label}-built"),
            M::tools().and(M::prompt(prompt)).and(M::step(2)),
            Reply::text("Built."),
        );
    }
    s
}

/// The config [`runs_twice`] runs with: shell commands allowed.
pub(crate) fn shell_allowed() -> serde_json::Value {
    json!({"permissions": [{"action": "shell", "resource": "*", "effect": "allow"}]})
}

/// #450, over the local bus: a sender's "for this session" covers the
/// identical request for as long as the agent runs, as Claude Code's own
/// "don't ask again this session" does: the same command later in the
/// same request and in that sender's next request isn't asked again,
/// though "always" saves nothing for it; another sender is asked.
#[tokio::test(flavor = "multi_thread")]
async fn a_session_grant_covers_the_identical_request_on_the_local_bus() {
    let e = Env::new();
    let command = session_command(&e);
    let m = Model::start(runs_twice(&command)).await;
    e.config(&m.url, shell_allowed());
    let agent = start(&e, "api", &[]);
    agent.wait_for("started as api").await;
    let one = member(&e, "ses_one", Some(SessionKind::Interactive)).await;
    let two = member(&e, "ses_two", Some(SessionKind::Interactive)).await;
    let (mut r1, mut r2) = (one.incoming().unwrap(), two.incoming().unwrap());
    let id = send(&one, "api", RUN_TWICE).await;
    let ask = next(&mut r1, Kind::Ask).await;
    let Ok(AskBody::Permission {
        action,
        resources,
        save,
        ..
    }) = serde_json::from_str(&ask.body)
    else {
        panic!("{}", ask.body)
    };
    assert_eq!(action, "external_directory");
    assert_eq!(resources, vec![command.clone()]);
    reply(&one, &ask, &AnswerBody::of_reply(&Answer::Session(None))).await;
    // Not asked again later in the request, nor in the sender's next one.
    for again in [false, true] {
        let id = if again {
            send(&one, "api", RUN_TWICE).await
        } else {
            id.clone()
        };
        tokio::select! {
            r = response(&one, &id) => assert_eq!(r, "Built."),
            x = next(&mut r1, Kind::Ask) => panic!("asked again (next request: {again}): {}", x.body),
        }
    }
    while let Ok(x) = r1.try_recv() {
        assert!(x.kind != Kind::Ask, "asked again: {x:?}");
    }
    // The same sender, another command: asked, once.
    let id = send(&one, "api", RUN_OTHER).await;
    let ask = next(&mut r1, Kind::Ask).await;
    let Ok(AskBody::Permission { resources, .. }) = serde_json::from_str(&ask.body) else {
        panic!("{}", ask.body)
    };
    assert_eq!(resources, vec![other_command(&command)]);
    reply(&one, &ask, &AnswerBody::of_reply(&Answer::Session(None))).await;
    tokio::select! {
        r = response(&one, &id) => assert_eq!(r, "Built."),
        x = next(&mut r1, Kind::Ask) => panic!("asked again: {}", x.body),
    }
    // Another sender: asked, and, answering once, asked again.
    let id = send(&two, "api", RUN_TWICE).await;
    for _ in 0..2 {
        let ask = next(&mut r2, Kind::Ask).await;
        assert!(ask.body.contains("external_directory"), "{}", ask.body);
        reply(&two, &ask, &AnswerBody::of_reply(&Answer::Once(None))).await;
    }
    assert_eq!(response(&two, &id).await, "Built.");
    while let Ok(x) = r1.try_recv() {
        assert!(x.kind != Kind::Ask, "the first sender was asked: {x:?}");
    }
    // The sender's prompt offered "for this session" for the command.
    assert_eq!(save, vec![command.clone()]);
    agent.stop().await;
}

/// A request its sender calls off mid-turn: the turn stops where it is
/// (what it wrote stays), nothing is answered, and the agent serves the
/// next request. Only the sender may call it off.
#[tokio::test(flavor = "multi_thread")]
async fn a_request_called_off_mid_turn_stops_and_keeps_its_work() {
    let e = Env::new();
    let made = e.project.join("made.txt");
    let script = Script::new()
        .titled("Headless")
        .always(
            "write",
            M::tools().and(M::prompt("Make it")).and(M::step(0)),
            Reply::call(
                "write",
                json!({"path": made.display().to_string(), "content": "half done"}),
            ),
        )
        .always(
            "stall",
            M::tools().and(M::prompt("Make it")).and(M::step(1)),
            Reply::text("Working").then_stall(),
        )
        .always("next", M::prompt("Next one"), Reply::text("Next done."));
    let m = Model::start(script).await;
    e.config(
        &m.url,
        json!({"permissions": [{"action": "edit", "resource": "*", "effect": "allow"}]}),
    );
    let agent = start(&e, "api", &[]);
    agent.wait_for("started as api").await;
    let ui = member(&e, "ses_ui", Some(SessionKind::Interactive)).await;
    let other = member(&e, "ses_other", Some(SessionKind::Interactive)).await;
    let id = send(&ui, "api", "Make it").await;
    assert_eq!(ui.outstanding(), vec![id.clone()]);
    let t0 = Instant::now();
    while m.by("stall").is_empty() {
        assert!(t0.elapsed() < T, "never got to the stall");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    // Security: someone else can't call it off.
    let e2 = other
        .send("", Kind::Cancel, "", Some(&id), 0)
        .await
        .unwrap_err();
    assert!(e2.contains("no request"), "{e2}");
    ui.cancel(&id).await.unwrap();
    agent.wait_for(&format!("stopped request {id}")).await;
    // No rollback, and no answer.
    assert_eq!(std::fs::read_to_string(&made).unwrap(), "half done");
    assert!(ui.wait(Duration::from_secs(2), Some(&id)).await.is_none());
    // It goes on serving.
    let next_id = send(&ui, "api", "Next one").await;
    assert_eq!(response(&ui, &next_id).await, "Next done.");
    let (out, said) = agent.stop().await;
    assert_eq!(out.code, Some(0), "{}\n{said}", out.both());
}

/// Called off while an ask is open: the ask is withdrawn (the sender's
/// prompt closes) and nothing is answered. Called off while still
/// waiting behind another request: dropped, never started.
#[tokio::test(flavor = "multi_thread")]
async fn a_cancel_withdraws_an_open_ask_and_drops_a_waiting_request() {
    let e = Env::new();
    let a = outside(&e, "a.txt", "alpha-secret");
    let script = reads(Script::new().titled("Headless"), "r", "Read it", &a, 1)
        .always(
            "slow",
            M::prompt("Take your time"),
            Reply::text("Thinking").then_stall(),
        )
        .always(
            "queued",
            M::prompt("Queued job"),
            Reply::text("Should not run."),
        );
    let m = Model::start(script).await;
    e.config(&m.url, json!({"remote": {"prompt_timeout": 0}}));
    let mut agent = start(&e, "api", &[]);
    agent.wait_for("started as api").await;
    let ui = member(&e, "ses_ui", Some(SessionKind::Interactive)).await;
    let mut rx = ui.incoming().unwrap();
    let id = send(&ui, "api", "Read it").await;
    let ask = next(&mut rx, Kind::Ask).await;
    ui.cancel(&id).await.unwrap();
    let w = next(&mut rx, Kind::Answer).await;
    assert_eq!(w.reply_to.as_deref(), Some(ask.id.as_str()));
    assert!(w.body.contains("called off"), "{}", w.body);
    // A failure says what else reached the UI and how far the turn got
    // with the model (#330): whether it went on past the refused read.
    agent
        .wait_for_or(&format!("stopped request {id}"), || {
            let mut later = Vec::new();
            while let Ok(x) = rx.try_recv() {
                later.push(format!("{:?} {} to {:?}: {}", x.kind, x.id, x.reply_to, x.body));
            }
            format!(
                "The UI got ask {} and its withdrawal {}, then: {later:#?}\nThe model's requests, by rule: {:?}",
                ask.id,
                w.id,
                m.seen()
                    .iter()
                    .map(|s| s.rule.clone().unwrap_or_else(|| "(none)".into()))
                    .collect::<Vec<_>>()
            )
        })
        .await;
    assert!(ui.wait(Duration::from_secs(1), Some(&id)).await.is_none());
    assert!(!results(&m, "r").contains("alpha-secret"));

    // Busy with one request, another waits; called off, it never runs.
    let two = member(&e, "ses_two", Some(SessionKind::Background)).await;
    let slow = send(&ui, "api", "Take your time").await;
    let t0 = Instant::now();
    while m.by("slow").is_empty() {
        assert!(t0.elapsed() < T);
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let queued = send(&two, "api", "Queued job").await;
    two.cancel(&queued).await.unwrap();
    ui.cancel(&slow).await.unwrap();
    agent.wait_for(&format!("dropped request {queued}")).await;
    assert!(m.by("queued").is_empty(), "a called-off request ran");
    assert!(two
        .wait(Duration::from_secs(1), Some(&queued))
        .await
        .is_none());
    agent.stop().await;
}

/// The id of the `n`th request (from 1) the agent's log says it took
/// (`local request ID from ...`), once it has.
async fn served_id(agent: &crate::headless::Agent, n: usize) -> String {
    let t0 = Instant::now();
    loop {
        let said = agent.said();
        if let Some(id) = said
            .lines()
            .filter_map(|l| l.split("local request ").nth(1))
            .nth(n - 1)
            .and_then(|r| r.split(' ').next())
        {
            return id.to_string();
        }
        assert!(t0.elapsed() < T, "never served request {n}:\n{said}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// Regression: a `bus_wait` that times out calls nothing off. The request
/// goes on, and a later wait gets its answer.
#[tokio::test(flavor = "multi_thread")]
async fn a_bus_wait_timing_out_leaves_the_request_running() {
    let e = Env::new();
    let script = Script::new()
        .titled("Session")
        .always(
            "agent-sleep",
            M::tools().and(M::prompt("Answer slowly")).and(M::step(0)),
            Reply::call(
                "shell",
                json!({"command": "sleep 4", "description": "wait"}),
            ),
        )
        .always(
            "agent-done",
            M::tools().and(M::prompt("Answer slowly")).and(M::step(1)),
            Reply::text("Late answer."),
        )
        .always(
            "ui-send",
            M::tools().and(M::prompt("ask-api")).and(M::step(0)),
            Reply::call("bus_send", json!({"to": "api", "body": "Answer slowly"})),
        )
        .always(
            "ui-short",
            M::tools().and(M::prompt("ask-api")).and(M::step(1)),
            Reply::call("bus_wait", json!({"timeout": 1})),
        )
        .always(
            "ui-long",
            M::tools().and(M::prompt("ask-api")).and(M::step(2)),
            Reply::call("bus_wait", json!({"timeout": 60})),
        )
        .always(
            "ui-done",
            M::tools().and(M::prompt("ask-api")).and(M::step(3)),
            Reply::text("Got the answer."),
        );
    let m = Model::start(script).await;
    e.config(
        &m.url,
        json!({"permissions": [{"action": "shell", "resource": "*", "effect": "allow"}]}),
    );
    let agent = start(&e, "api", &[]);
    agent.wait_for("started as api").await;
    let Some(mut ui) = crate::tui::Ui::start(&e, "") else {
        agent.stop().await;
        return;
    };
    ui.wait_for("/help for commands").await;
    ui.send(b"ask-api\r").await;
    ui.wait_for("Got the answer.").await;
    let short = results(&m, "ui-long");
    assert!(short.contains("No reply arrived in 1 seconds"), "{short}");
    assert!(!short.contains("cancel"), "{short}");
    let long = results(&m, "ui-done");
    assert!(long.contains("Late answer."), "{long}");
    assert!(!agent.said().contains("called off"), "{}", agent.said());
    agent.stop().await;
}

/// `bus_cancel` calls off a request the model sent, mid-turn; called by a
/// session that didn't send the request, it's refused and the request
/// goes on.
#[tokio::test(flavor = "multi_thread")]
async fn bus_cancel_calls_off_only_the_models_own_request() {
    let e = Env::new();
    let script = Script::new()
        .titled("Session")
        .always(
            "slow",
            M::prompt("Take your time"),
            Reply::text("Thinking").then_stall(),
        )
        .always(
            "ui-send",
            M::tools().and(M::prompt("ask-api")).and(M::step(0)),
            Reply::call("bus_send", json!({"to": "api", "body": "Take your time"})),
        )
        .always(
            "ui-wait",
            M::tools().and(M::prompt("ask-api")).and(M::step(1)),
            Reply::call("bus_wait", json!({"timeout": 5})),
        )
        .always(
            "ui-done",
            M::tools().and(M::prompt("ask-api")).and(M::step(3)),
            Reply::text("Called it off."),
        )
        .always(
            "other-done",
            M::tools().and(M::prompt("cancel-theirs")).and(M::step(1)),
            Reply::text("Tried."),
        );
    let m = Model::start(script).await;
    e.config(&m.url, json!({}));
    let agent = start(&e, "api", &[]);
    agent.wait_for("started as api").await;
    let Some(mut ui) = crate::tui::Ui::start(&e, "") else {
        agent.stop().await;
        return;
    };
    ui.wait_for("/help for commands").await;

    // Someone else's request: the UI's model can't call it off.
    let other = member(&e, "ses_other", Some(SessionKind::Interactive)).await;
    let theirs = send(&other, "api", "Take your time").await;
    served_id(&agent, 1).await;
    m.prepend(
        "other-cancel",
        M::tools().and(M::prompt("cancel-theirs")).and(M::step(0)),
        Reply::call("bus_cancel", json!({"reply_to": theirs})),
    );
    ui.send(b"cancel-theirs\r").await;
    ui.wait_for("Tried.").await;
    // Its turn may still be ending; a prompt typed now would be refused.
    ui.wait_idle().await;
    let r = results(&m, "other-done");
    assert!(
        r.contains("no request") && r.contains("sent by this session"),
        "{r}"
    );
    assert!(!agent.said().contains("called off"), "{}", agent.said());
    other.cancel(&theirs).await.unwrap();
    agent.wait_for(&format!("stopped request {theirs}")).await;

    // Its own: called off mid-turn.
    ui.send(b"ask-api\r").await;
    let mine = served_id(&agent, 2).await;
    m.prepend(
        "ui-cancel",
        M::tools().and(M::prompt("ask-api")).and(M::step(2)),
        Reply::call("bus_cancel", json!({"reply_to": mine})),
    );
    ui.wait_for("Called it off.").await;
    let r = results(&m, "ui-done");
    assert!(r.contains(&format!("Called off request {mine}")), "{r}");
    agent.wait_for(&format!("stopped request {mine}")).await;
    agent.stop().await;
}

/// Esc in turn 2 calls off turn 2's request to the agent, still waiting
/// behind turn 1's; turn 1's, being served, goes on.
#[tokio::test(flavor = "multi_thread")]
async fn stopping_a_turn_calls_off_only_its_own_requests() {
    let e = Env::new();
    let script = Script::new()
        .titled("Session")
        .always(
            "slow",
            M::prompt("First job"),
            Reply::text("Thinking").then_stall(),
        )
        .always(
            "second",
            M::prompt("Second job"),
            Reply::text("Should not run."),
        )
        .always(
            "t1-send",
            M::tools().and(M::prompt("turn-one")).and(M::step(0)),
            Reply::call("bus_send", json!({"to": "api", "body": "First job"})),
        )
        .always(
            "t1-done",
            M::tools().and(M::prompt("turn-one")).and(M::step(1)),
            Reply::text("Sent the first."),
        )
        .always(
            "t2-send",
            M::tools().and(M::prompt("turn-two")).and(M::step(0)),
            Reply::call("bus_send", json!({"to": "api", "body": "Second job"})),
        )
        .always(
            "t2-wait",
            M::tools().and(M::prompt("turn-two")).and(M::step(1)),
            Reply::call("bus_wait", json!({"timeout": 300})),
        );
    let m = Model::start(script).await;
    e.config(&m.url, json!({}));
    let agent = start(&e, "api", &[]);
    agent.wait_for("started as api").await;
    let Some(mut ui) = crate::tui::Ui::start(&e, "") else {
        agent.stop().await;
        return;
    };
    ui.wait_for("/help for commands").await;
    ui.send(b"turn-one\r").await;
    ui.wait_for("Sent the first.").await;
    ui.wait_idle().await;
    let first = served_id(&agent, 1).await;
    let t0 = Instant::now();
    while m.by("slow").is_empty() {
        assert!(t0.elapsed() < T);
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    ui.send(b"turn-two\r").await;
    while m.by("t2-wait").is_empty() {
        assert!(t0.elapsed() < T, "turn two never waited");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    ui.send(b"\x1b").await;
    ui.wait_for("cancelled this turn's request to headless agents: ")
        .await;
    // Turn two's is called off (and will be dropped, never started), and
    // the notice names it; turn one's goes on.
    agent.wait_for("called off request ").await;
    let said = agent.said();
    let called = said
        .split("called off request ")
        .nth(1)
        .and_then(|r| r.split_whitespace().next())
        .unwrap()
        .to_string();
    assert_ne!(called, first);
    ui.wait_for(&called).await;
    // The notice lists exactly what the UI called off: turn two's alone.
    let screen = ui.term.screen().contents();
    let listed: Vec<&str> = screen
        .lines()
        .find_map(|l| l.split("request to headless agents: ").nth(1))
        .map(|ids| ids.split(", ").map(str::trim).collect())
        .unwrap_or_default();
    assert_eq!(listed, vec![called.as_str()], "{screen}");
    let said = agent.said();
    assert!(
        !said.contains(&format!("called off request {first}")),
        "{said}"
    );
    assert!(
        !said.contains(&format!("stopped request {first}")),
        "{said}"
    );
    assert!(m.by("second").is_empty());
    agent.stop().await;
}
