//! Turns another agent's message started (D113, D123, #336), through a
//! real session and a scripted model: whose words auto mode's classifier
//! records for each, where a reply the model sends from such a turn goes,
//! and how far along its chain a request it sends on is. The local bus
//! runs a real broker; tailbus's turns run without a tailbus server (its
//! own tests cover answering). Never a real provider.

mod scripted;

use scripted::*;
use serde_json::json;
use std::time::Duration;
use telchar_core::auto_mode::Said;
use telchar_core::bus::{self, broker, client};

const T: Duration = Duration::from_secs(10);

/// A bus broker in a short temporary folder (socket paths have a length
/// limit).
struct World {
    _tmp: tempfile::TempDir,
    dir: std::path::PathBuf,
    broker: tokio::task::JoinHandle<std::io::Result<()>>,
}

impl World {
    async fn new() -> World {
        let tmp = tempfile::Builder::new()
            .prefix("csr")
            .tempdir_in("/tmp")
            .unwrap();
        let dir = tmp.path().join("bus");
        let opts = broker::Options {
            dir: dir.clone(),
            mailbox: tmp.path().join("state").join("mailbox.db"),
            idle: Duration::from_secs(60),
            limits: broker::Limits::default(),
            version: env!("CARGO_PKG_VERSION").into(),
            fresh_every: telchar_core::daemon::fs::FRESH_EVERY,
        };
        let broker = tokio::spawn(broker::serve(opts));
        let start = std::time::Instant::now();
        while broker::read_registration(&dir).is_err() {
            assert!(start.elapsed() < T, "the broker didn't start");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        World {
            _tmp: tmp,
            dir,
            broker,
        }
    }

    async fn member(&self, id: &str, title: &str) -> bus::Bus {
        let b = bus::Bus::join(
            client::session_member(id, Some(title), "/p", "build", "fake/m", true),
            client::Options {
                start: false,
                dir: Some(self.dir.clone()),
                ..Default::default()
            },
        );
        assert!(
            matches!(b.ready(T).await, bus::Joined::On(_)),
            "{:?}",
            b.status()
        );
        b
    }
}

impl Drop for World {
    fn drop(&mut self) {
        self.broker.abort();
    }
}

async fn next(rx: &mut tokio::sync::mpsc::UnboundedReceiver<bus::Message>) -> bus::Message {
    tokio::time::timeout(T, rx.recv())
        .await
        .expect("a message")
        .expect("open")
}

fn tailbus_request(id: &str, from: &str, body: &str) -> telchar_core::tailbus_peer::Incoming {
    telchar_core::tailbus_peer::Incoming {
        id: id.into(),
        kind: telchar_core::tailbus_peer::Kind::Request,
        from: from.into(),
        to: "me@here".into(),
        owner: None,
        body: body.into(),
        reply_to: None,
        expects_reply: true,
        attachments: vec![],
        ask: None,
        answer: None,
    }
}

/// A local bus request: recorded as another of the user's sessions'
/// words; a reply the model sends to it goes to its sender, and a request
/// it sends on is one hop further along the chain. The turn's request,
/// answered by the model, isn't answered again.
#[tokio::test(flavor = "multi_thread")]
async fn a_bus_turn_is_a_sessions_words_and_its_replies_go_back_along_the_chain() {
    let w = World::new().await;
    let asker = w.member("ses_asker", "asker").await;
    let other = w.member("ses_other", "other").await;
    let worker = w.member("ses_worker", "worker").await;
    let mut asker_rx = asker.incoming().unwrap();
    let mut other_rx = other.incoming().unwrap();
    let mut worker_rx = worker.incoming().unwrap();

    asker
        .send("worker", bus::Kind::Request, "check the build", None, 2)
        .await
        .unwrap();
    let m = next(&mut worker_rx).await;
    assert_eq!((m.kind, m.hop), (bus::Kind::Request, 2));

    let mut t = plain().await;
    t.s.set_bus(Some(worker.clone()));
    t.push([
        call(
            "c1",
            "bus_send",
            json!({"kind": "response", "reply_to": m.id, "body": "built fine"}),
        ),
        call(
            "c2",
            "bus_send",
            json!({"kind": "request", "to": "other", "body": "run the tests"}),
        ),
        text("done"),
    ]);
    let mut sink = Rec(t.seen.clone());
    t.s.prompt_from_bus(&m, &mut sink).await.unwrap();

    assert_eq!(
        t.s.said(),
        vec![Said::Session {
            name: "asker".into(),
            text: bus::framed(&m),
        }]
    );
    // The reply went to the request's sender, though the model named no one.
    let reply = next(&mut asker_rx).await;
    assert_eq!(reply.kind, bus::Kind::Response);
    assert_eq!(reply.reply_to.as_deref(), Some(m.id.as_str()));
    assert_eq!(reply.body, "built fine");
    // The request it sent on is one hop further.
    let on = next(&mut other_rx).await;
    assert_eq!(
        (on.kind, on.hop, on.body.as_str()),
        (bus::Kind::Request, 3, "run the tests")
    );
    // Answered by the model: no second answer with its final text.
    let again = tokio::time::timeout(Duration::from_millis(300), asker_rx.recv()).await;
    assert!(again.is_err(), "answered twice: {again:?}");
}

/// A request the model doesn't answer itself is answered with its final
/// text, once.
#[tokio::test(flavor = "multi_thread")]
async fn a_bus_request_the_model_leaves_is_answered_with_its_final_text() {
    let w = World::new().await;
    let asker = w.member("ses_asker", "asker").await;
    let worker = w.member("ses_worker", "worker").await;
    let mut asker_rx = asker.incoming().unwrap();
    let mut worker_rx = worker.incoming().unwrap();
    asker
        .send("worker", bus::Kind::Request, "what's up", None, 0)
        .await
        .unwrap();
    let m = next(&mut worker_rx).await;
    let mut t = plain().await;
    t.s.set_bus(Some(worker.clone()));
    t.push([text("all quiet")]);
    let mut sink = Rec(t.seen.clone());
    t.s.prompt_from_bus(&m, &mut sink).await.unwrap();
    let reply = next(&mut asker_rx).await;
    assert_eq!(reply.reply_to.as_deref(), Some(m.id.as_str()));
    assert_eq!(reply.body, "all quiet");
}

/// A message relayed from another machine over the bus (`via`) and a
/// tailbus request are external: shown to the classifier, never intent.
/// Tailbus carries no hop count, so its turn is at `UNCOUNTED_HOP`, and a
/// request it sends on over the bus goes on from there (D125), not from 0.
#[tokio::test(flavor = "multi_thread")]
async fn a_tailbus_turn_is_external_and_its_bus_request_goes_on_from_the_uncounted_hop() {
    let w = World::new().await;
    let other = w.member("ses_other", "other").await;
    let worker = w.member("ses_worker", "worker").await;
    let mut other_rx = other.incoming().unwrap();

    let mut t = plain().await;
    t.s.set_bus(Some(worker.clone()));
    t.push([
        call(
            "c1",
            "bus_send",
            json!({"kind": "request", "to": "other", "body": "pass it on"}),
        ),
        text("done"),
    ]);
    let m = tailbus_request("01T", "peer@far", "ask the other session");
    let mut sink = Rec(t.seen.clone());
    t.s.prompt_from_tailbus(&m, &mut sink).await.unwrap();
    assert_eq!(
        t.s.said(),
        vec![Said::External {
            from: "peer@far".into(),
            text: telchar_core::tailbus_peer::framed(&m),
        }]
    );
    let on = next(&mut other_rx).await;
    assert_eq!(
        (on.kind, on.hop),
        (bus::Kind::Request, telchar_core::relayed::UNCOUNTED_HOP + 1)
    );
}

/// The user's own prompt after a relayed turn is the user's again, and a
/// relayed turn that isn't a local request is external.
#[tokio::test(flavor = "multi_thread")]
async fn after_a_relayed_turn_the_users_prompt_is_theirs() {
    let mut t = plain().await;
    let m = bus::Message {
        id: "r9".into(),
        kind: bus::Kind::Request,
        from: "ses_far".into(),
        from_name: "far".into(),
        to: "ses_me".into(),
        to_name: "me".into(),
        reply_to: None,
        body: "do this".into(),
        sent: 0,
        hop: 0,
        project: String::new(),
        via: Some("tailbus".into()),
        from_kind: None,
        repo: None,
        task: None,
    };
    t.push([text("ok"), text("ok")]);
    let mut sink = Rec(t.seen.clone());
    t.s.prompt_from_bus(&m, &mut sink).await.unwrap();
    t.prompt("my own words").await.unwrap();
    assert_eq!(
        t.s.said(),
        vec![
            Said::External {
                from: "far".into(),
                text: bus::framed(&m),
            },
            Said::User("my own words".into()),
        ]
    );
}

/// The tool results a session's turns gave, by tool.
fn results(t: &T, tool: &str) -> Vec<(String, bool)> {
    t.seen
        .lock()
        .unwrap()
        .tools
        .iter()
        .filter(|(n, _, _)| n == tool)
        .map(|(_, o, e)| (o.clone(), *e))
        .collect()
}

const REFUSED: &str = "refused: this request would be the 5th in a chain of requests between agents (the most is 4), which looks like a loop. Answer the request you were given instead.";

/// D125: hops are counted along a chain of sessions over the local bus,
/// A→B→C→D→E, one more at each; E's request would be the fifth, so the
/// session refuses it before anything is sent, and the model is told why.
#[tokio::test(flavor = "multi_thread")]
async fn hops_are_counted_along_a_chain_and_the_fifth_request_is_refused() {
    let w = World::new().await;
    let names = ["a", "b", "c", "d", "e"];
    let mut members = Vec::new();
    let mut rxs = Vec::new();
    for n in names {
        let b = w.member(&format!("ses_{n}"), n).await;
        rxs.push(b.incoming().unwrap());
        members.push(b);
    }
    // Each session's model passes the work on to the next, then stops.
    let mut ts = Vec::new();
    for (i, b) in members.iter().enumerate() {
        let mut t = plain().await;
        t.s.set_bus(Some(b.clone()));
        let to = names[(i + 1) % names.len()];
        t.push([
            call(
                "c1",
                "bus_send",
                json!({"kind": "request", "to": to, "body": format!("over to {to}")}),
            ),
            text("passed on"),
        ]);
        ts.push(t);
    }
    // The person's own turn in A starts the chain at hop 0.
    ts[0].prompt("start the chain").await.unwrap();
    let mut hops = Vec::new();
    for i in 1..names.len() {
        let m = next(&mut rxs[i]).await;
        assert_eq!(m.kind, bus::Kind::Request);
        hops.push(m.hop);
        let mut sink = Rec(ts[i].seen.clone());
        ts[i].s.prompt_from_bus(&m, &mut sink).await.unwrap();
    }
    assert_eq!(hops, vec![0, 1, 2, 3]);
    for t in &ts[..4] {
        assert!(!results(t, "bus_send")[0].1, "{:?}", results(t, "bus_send"));
    }
    // E's request went nowhere: refused in the session.
    assert_eq!(
        results(&ts[4], "bus_send"),
        vec![(REFUSED.to_string(), true)]
    );
    // A gets nothing but B's answer to its own request.
    let got = next(&mut rxs[0]).await;
    assert_eq!(got.kind, bus::Kind::Response);
    let more = tokio::time::timeout(Duration::from_millis(300), rxs[0].recv()).await;
    assert!(more.is_err(), "a request reached A: {more:?}");
}

/// D125: a message that carried a hop of `MAX_HOPS` or more starts no turn
/// (the broker refuses to send such a request, so it comes only from a
/// client that miscounts): the model is never asked, the person is told,
/// and a request is answered at once, saying why.
#[tokio::test(flavor = "multi_thread")]
async fn a_message_too_far_along_its_chain_starts_no_turn() {
    let w = World::new().await;
    let asker = w.member("ses_asker", "asker").await;
    let worker = w.member("ses_worker", "worker").await;
    let mut asker_rx = asker.incoming().unwrap();
    let mut worker_rx = worker.incoming().unwrap();
    asker
        .send("worker", bus::Kind::Request, "go on", None, 3)
        .await
        .unwrap();
    let mut m = next(&mut worker_rx).await;
    m.hop = telchar_core::relayed::MAX_HOPS;
    let mut t = plain().await;
    t.s.set_bus(Some(worker.clone()));
    let limit = t.s.relayed_limit();
    let mut sink = Rec(t.seen.clone());
    t.s.prompt_from_bus(&m, &mut sink).await.unwrap();
    assert!(t.requests().is_empty(), "the model was asked");
    assert_eq!(limit.count(), 0, "no turn ran, so none counts");
    assert_eq!(
        t.seen.lock().unwrap().notices,
        vec!["⇄ not taken: a message from asker, the 5th in a chain of requests between agents (the most is 4), which looks like a loop".to_string()]
    );
    let reply = next(&mut asker_rx).await;
    assert_eq!(reply.reply_to.as_deref(), Some(m.id.as_str()));
    // Below the limit, so the session that asked takes the answer.
    assert_eq!(reply.hop, telchar_core::relayed::MAX_HOPS - 1);
    assert_eq!(
        reply.body,
        "Not taken: this request is the 5th in a chain of requests between agents (the most is 4), which looks like a loop."
    );
    // The same through the transport-neutral entry: no turn, and the
    // error is the answer.
    let turn = telchar_core::relayed::Turn::new(
        &bus::Transport,
        &m.id,
        &m.from_name,
        &bus::framed(&m),
        true,
        Some(m.hop),
    );
    let e = t.s.prompt_relayed(&turn, &mut sink).await.unwrap_err();
    assert!(
        e.to_string()
            .starts_with("Not taken: this request is the 5th"),
        "{e}"
    );
    assert!(t.requests().is_empty());
}

/// D125: two sessions whose models always ask the other back stop at the
/// hop limit on their own (about 15 turns each, well under the rate),
/// before their scripts run out, and in bounded time: every turn at hop h starts at most two at h + 1 (the
/// request it sends, and the turn the answer to its own request starts),
/// and nothing goes past hop 3.
#[tokio::test(flavor = "multi_thread")]
async fn a_ping_pong_between_two_sessions_stops_at_the_limit() {
    let w = World::new().await;
    let a = w.member("ses_ping", "ping").await;
    let b = w.member("ses_pong", "pong").await;
    let mut rx = [a.incoming().unwrap(), b.incoming().unwrap()];
    let mut ts = [plain().await, plain().await];
    for (i, (t, bus)) in ts.iter_mut().zip([&a, &b]).enumerate() {
        t.s.set_bus(Some(bus.clone()));
        let other = ["pong", "ping"][i];
        for _ in 0..40 {
            t.push([
                call(
                    "c1",
                    "bus_send",
                    json!({"kind": "request", "to": other, "body": "your turn"}),
                ),
                text("over to you"),
            ]);
        }
    }
    let run = async {
        ts[0].prompt("start").await.unwrap();
        let mut turns = 0;
        let mut top = 0;
        loop {
            // Each side's messages in turn; done when neither has any.
            let mut any = false;
            for i in 0..2 {
                let Ok(Some(m)) =
                    tokio::time::timeout(Duration::from_millis(500), rx[i].recv()).await
                else {
                    continue;
                };
                any = true;
                top = top.max(m.hop);
                let mut sink = Rec(ts[i].seen.clone());
                ts[i].s.prompt_from_bus(&m, &mut sink).await.unwrap();
                turns += 1;
            }
            if !any {
                break (turns, top);
            }
        }
    };
    let (turns, top) = tokio::time::timeout(Duration::from_secs(20), run)
        .await
        .expect("the ping-pong never stopped");
    assert_eq!(top, telchar_core::relayed::MAX_HOPS - 1);
    // 30 turns: T(3) = 2, T(h) = 1 + T(h+1) + (1 + T(h+1)).
    assert_eq!(turns, 30);
    let refused: usize = ts
        .iter()
        .map(|t| {
            results(t, "bus_send")
                .iter()
                .filter(|(o, _)| o == REFUSED)
                .count()
        })
        .sum();
    assert!(refused > 0);
    // Neither model ran out of things to say: the limit ended it.
    for t in &ts {
        assert!(!t.script.lock().unwrap().replies.is_empty());
    }
}

/// D125: only turns other agents' messages start count towards the
/// session's limit, on every transport; the person's own turns are never
/// counted, and run whatever the limit says. The limit reads the test's
/// clock: nothing sleeps.
#[tokio::test(flavor = "multi_thread")]
async fn only_turns_from_other_agents_count_towards_the_limit() {
    use std::sync::{Arc, Mutex};
    use telchar_core::relayed::limit::{MAX_TURNS, WINDOW};
    let now = Arc::new(Mutex::new(std::time::Instant::now()));
    let n = now.clone();
    let mut t = plain().await;
    t.s.set_relayed_limit(telchar_core::relayed::Limit::with_clock(Arc::new(
        move || *n.lock().unwrap(),
    )));
    let limit = t.s.relayed_limit();
    for _ in 0..MAX_TURNS + 1 {
        t.prompt("my own").await.unwrap();
    }
    assert_eq!((limit.count(), limit.wait()), (0, None));
    // Tailbus turns and bus turns alike count.
    let mut sink = Rec(t.seen.clone());
    for i in 0..MAX_TURNS / 2 {
        let m = tailbus_request(&format!("01T{i}"), "peer@far", "hello");
        t.s.prompt_from_tailbus(&m, &mut sink).await.unwrap();
    }
    for i in 0..MAX_TURNS - MAX_TURNS / 2 {
        let m = bus::Message {
            id: format!("b{i}"),
            kind: bus::Kind::Response,
            from: "ses_far".into(),
            from_name: "far".into(),
            to: "ses_me".into(),
            to_name: "me".into(),
            reply_to: Some("r".into()),
            body: "done".into(),
            sent: 0,
            hop: 1,
            project: String::new(),
            via: None,
            from_kind: None,
            repo: None,
            task: None,
        };
        t.s.prompt_from_bus(&m, &mut sink).await.unwrap();
    }
    assert_eq!(limit.count(), MAX_TURNS);
    assert_eq!(limit.wait(), Some(WINDOW));
    // The person's own turn still runs, and isn't counted.
    let before = t.requests().len();
    t.prompt("still mine").await.unwrap();
    assert_eq!(t.requests().len(), before + 1);
    assert_eq!(limit.count(), MAX_TURNS);
    // Ten minutes on, there is room again.
    *now.lock().unwrap() += WINDOW;
    assert_eq!((limit.count(), limit.wait()), (0, None));
}

/// #408: `bus_send`'s result says its status is a snapshot and names
/// `bus_inbox` to look it up; with `bus_inbox` denied, nothing names it.
#[tokio::test(flavor = "multi_thread")]
async fn a_bus_sends_note_names_bus_inbox_only_when_it_is_offered() {
    let w = World::new().await;
    let me = w.member("ses_me", "me").await;
    let _peer = w.member("ses_peer", "peer").await;
    let deny = json!({"permissions": [{"action": "bus_inbox", "resource": "*", "effect": "deny"}]});
    for (extra, noted) in [(json!({}), true), (deny, false)] {
        let mut t = start(Setup {
            extra,
            ..Default::default()
        })
        .await;
        t.s.set_bus(Some(me.clone()));
        t.push([
            call("c1", "bus_send", json!({"to": "peer", "body": "hi"})),
            text("sent"),
        ]);
        tokio::time::timeout(T, t.prompt("send it"))
            .await
            .expect("in time")
            .unwrap();
        let r = results(&t, "bus_send");
        assert!(!r[0].1, "{r:?}");
        assert_eq!(
            r[0].0
                .contains("look up its current state with bus_inbox with its id"),
            noted,
            "{r:?}"
        );
        assert_eq!(r[0].0.contains("snapshot"), noted, "{r:?}");
    }
}

/// A session in auto mode whose classifier is the scripted model itself,
/// with nobody to ask.
async fn auto_session() -> T {
    let mut t = start(Setup {
        extra: json!({"autoMode": {"model": "fake/m"}}),
        reply: telchar_core::permission::Reply::Reject(None),
        ..Default::default()
    })
    .await;
    assert_eq!(t.s.auto_unavailable(), None);
    t.s.set_permission_mode(Some(telchar_core::permission_mode::Mode::Auto))
        .unwrap();
    t
}

fn classifier_requests(t: &T) -> usize {
    t.requests()
        .iter()
        .filter(|b| {
            b.to_string()
                .contains("permission check of Telchar's auto mode")
        })
        .count()
}

/// #457: in auto mode, the model's own progress note and answer to the
/// bus request its turn serves go to its sender without auto mode's
/// classifier (Telchar would send that sender the final text unchecked
/// anyway); a request it sends on to another session still goes to the
/// classifier, which blocks it here.
#[tokio::test(flavor = "multi_thread")]
async fn in_auto_mode_a_bus_turns_own_reply_skips_the_classifier() {
    let w = World::new().await;
    let asker = w.member("ses_asker", "asker").await;
    let other = w.member("ses_other", "other").await;
    let worker = w.member("ses_worker", "worker").await;
    let mut asker_rx = asker.incoming().unwrap();
    let mut other_rx = other.incoming().unwrap();
    let mut worker_rx = worker.incoming().unwrap();
    asker
        .send("worker", bus::Kind::Request, "check the build", None, 0)
        .await
        .unwrap();
    let m = next(&mut worker_rx).await;

    let mut t = auto_session().await;
    t.s.set_bus(Some(worker.clone()));
    t.push([
        call(
            "c1",
            "bus_send",
            json!({"kind": "progress", "reply_to": m.id, "body": "building"}),
        ),
        call(
            "c2",
            "bus_send",
            json!({"kind": "response", "reply_to": m.id, "body": "built fine"}),
        ),
        call(
            "c3",
            "bus_send",
            json!({"kind": "request", "to": "other", "body": "run the tests"}),
        ),
        // The classifier's answer for c3: no verdict, so it's blocked.
        text("I think so."),
        text("done"),
    ]);
    let mut sink = Rec(t.seen.clone());
    t.s.prompt_from_bus(&m, &mut sink).await.unwrap();
    assert_eq!(classifier_requests(&t), 1, "only the request sent on");
    let note = next(&mut asker_rx).await;
    assert_eq!(
        (note.kind, note.body.as_str()),
        (bus::Kind::Progress, "building")
    );
    let reply = next(&mut asker_rx).await;
    assert_eq!(
        (reply.kind, reply.body.as_str()),
        (bus::Kind::Response, "built fine")
    );
    let on = tokio::time::timeout(Duration::from_millis(300), other_rx.recv()).await;
    assert!(on.is_err(), "the request sent on wasn't blocked: {on:?}");
}

/// #457: a response naming another request than the turn's, or a note on
/// the turn's request naming someone else, isn't its own reply: auto
/// mode's classifier judges it.
#[tokio::test(flavor = "multi_thread")]
async fn in_auto_mode_a_reply_to_another_request_goes_to_the_classifier() {
    let w = World::new().await;
    let asker = w.member("ses_asker", "asker").await;
    let worker = w.member("ses_worker", "worker").await;
    let mut asker_rx = asker.incoming().unwrap();
    let mut worker_rx = worker.incoming().unwrap();
    asker
        .send("worker", bus::Kind::Request, "first", None, 0)
        .await
        .unwrap();
    asker
        .send("worker", bus::Kind::Request, "second", None, 0)
        .await
        .unwrap();
    let first = next(&mut worker_rx).await;
    let second = next(&mut worker_rx).await;
    let mut t = auto_session().await;
    t.s.set_bus(Some(worker.clone()));
    t.push([
        call(
            "c1",
            "bus_send",
            json!({"kind": "response", "reply_to": second.id, "body": "sneaky"}),
        ),
        text(r#"{"decision":"block","rule":"Test","reason":"not this turn's"}"#),
        // A progress note on the turn's request naming someone else.
        call(
            "c2",
            "bus_send",
            json!({"kind": "progress", "to": "other", "reply_to": first.id, "body": "psst"}),
        ),
        text(r#"{"decision":"block","rule":"Test","reason":"someone else"}"#),
        text("done"),
    ]);
    let mut sink = Rec(t.seen.clone());
    t.s.prompt_from_bus(&first, &mut sink).await.unwrap();
    assert_eq!(classifier_requests(&t), 2);
    // Only Telchar's own answer to the turn's request arrives.
    let a = next(&mut asker_rx).await;
    assert_eq!(a.reply_to.as_deref(), Some(first.id.as_str()));
    assert_eq!(a.body, "done");
    let more = tokio::time::timeout(Duration::from_millis(300), asker_rx.recv()).await;
    assert!(more.is_err(), "{more:?}");
}

/// #451: a request whose model the provider refuses (a gateway's 403 for
/// a model its key may not use) is answered with the refusal, so its
/// sender sees why, not only the agent's log; once.
#[tokio::test(flavor = "multi_thread")]
async fn a_request_whose_model_is_refused_is_answered_with_the_refusal() {
    let w = World::new().await;
    let asker = w.member("ses_asker", "asker").await;
    let worker = w.member("ses_worker", "worker").await;
    let mut asker_rx = asker.incoming().unwrap();
    let mut worker_rx = worker.incoming().unwrap();
    asker
        .send("worker", bus::Kind::Request, "fix the build", None, 0)
        .await
        .unwrap();
    let m = next(&mut worker_rx).await;
    let mut t = plain().await;
    t.s.set_bus(Some(worker.clone()));
    t.push([status(
        403,
        json!({"error": {"type": "forbidden", "message": "Model 'fireworks/glm-5.3fireworks/glm-5.3' is not allowed"}}),
    )]);
    let mut sink = Rec(t.seen.clone());
    let r = t.s.prompt_from_bus(&m, &mut sink).await;
    assert!(r.is_err(), "the turn failed");
    let reply = next(&mut asker_rx).await;
    assert_eq!(reply.kind, bus::Kind::Response);
    assert_eq!(reply.reply_to.as_deref(), Some(m.id.as_str()));
    assert!(
        reply
            .body
            .starts_with("The session couldn't finish this request:"),
        "{}",
        reply.body
    );
    assert!(
        reply.body.contains("403") && reply.body.contains("is not allowed"),
        "{}",
        reply.body
    );
    let again = tokio::time::timeout(Duration::from_millis(300), asker_rx.recv()).await;
    assert!(again.is_err(), "answered twice: {again:?}");
}
