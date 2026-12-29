//! Control (Phase B, C1–C10) end to end, in process: the gateway on
//! loopback iroh with relays off, an owner's hub with a scripted
//! [`Controller`], prompts asked through a [`TapSlot`] as the owners ask
//! them, and fake device keys. Waits are on responses, events and
//! conditions with deadlines, never on fixed sleeps.

use super::http::Response;
use super::phone::{self, Events};
use super::tap::{Command, Controlled, Controller, Device, Origin, Refusal, Tap, TapSlot};
use super::watch_tests::{get, instant, next, subscribe, W, WAIT};
use crate::permission::{Asker, Reply, Request};
use crate::question::{Answers, Prompt, Questioner};
use crate::race::Race;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::mpsc;

pub(super) async fn send(
    c: &iroh::endpoint::Connection,
    method: &str,
    path: &str,
    body: &Value,
) -> Response {
    let body = if body.is_null() {
        vec![]
    } else {
        serde_json::to_vec(body).unwrap()
    };
    tokio::time::timeout(WAIT, phone::request(c, method, path, &[], &body))
        .await
        .unwrap()
        .unwrap()
}

pub(super) async fn post(c: &iroh::endpoint::Connection, path: &str, body: Value) -> Response {
    send(c, "POST", path, &body).await
}

pub(super) fn code(r: &Response) -> (u16, Option<&str>) {
    (r.status, r.body["error"]["code"].as_str())
}

/// The next event of type `t`, skipping others.
pub(super) async fn until(e: &mut Events, t: &str) -> Value {
    loop {
        let (_, v) = next(e).await;
        if v["type"] == t {
            return v;
        }
    }
}

/// A scripted owner: a message starts a turn on the session's tap and
/// hands it to the test; abort ends it as stopped and goes idle (C10).
#[derive(Default)]
pub(super) struct Owner {
    taps: Mutex<HashMap<String, Tap>>,
    busy: Mutex<HashSet<String>>,
    turns: Mutex<Option<mpsc::UnboundedSender<(String, String, Device)>>>,
    config: Mutex<Value>,
    /// Hold the next command until this says go.
    pub(super) gate: Mutex<Option<tokio::sync::oneshot::Receiver<()>>>,
    /// Told the deadline of the command the gate holds, once it holds one.
    pub(super) held: Mutex<Option<tokio::sync::oneshot::Sender<std::time::Instant>>>,
    /// The photos each message brought, in order.
    pub(super) photos: Mutex<Vec<Vec<super::tap::Photo>>>,
    /// The shared files each message named, in order (D105).
    pub(super) shared: Mutex<Vec<Vec<super::tap::SharedFile>>>,
    /// Refuse the next message with this, as an owner would.
    pub(super) refuse: Mutex<Option<Refusal>>,
    /// The undos (true) and redos asked, in order.
    pub(super) undos: Mutex<Vec<bool>>,
    /// Answer config changes as an older owner does: knowing nothing of
    /// the permission mode.
    pub(super) older: std::sync::atomic::AtomicBool,
}

impl Owner {
    pub(super) fn new(
        taps: &[&Tap],
    ) -> (
        Arc<Owner>,
        mpsc::UnboundedReceiver<(String, String, Device)>,
    ) {
        let (tx, rx) = mpsc::unbounded_channel();
        let o = Owner::default();
        for t in taps {
            o.taps
                .lock()
                .unwrap()
                .insert(t.session().to_string(), (*t).clone());
        }
        *o.turns.lock().unwrap() = Some(tx);
        *o.config.lock().unwrap() = json!({"agent": "build", "model": "m/x", "effort": null,
            "pending": null, "agents": [], "models": [], "efforts": []});
        (Arc::new(o), rx)
    }

    /// The turn of `session` ended.
    pub(super) fn finish(&self, session: &str) {
        let tap = self.taps.lock().unwrap()[session].clone();
        let seq = tap.mirror().unwrap().snapshot().history_seq;
        tap.mirror().unwrap().done(None, json!({}), seq, None);
        tap.idle();
        self.busy.lock().unwrap().remove(session);
    }
}

impl Controller for Owner {
    fn control(
        &self,
        session: &str,
        device: &Device,
        command: Command,
        deadline: std::time::Instant,
    ) -> Controlled {
        if let Some(gate) = self.gate.lock().unwrap().take() {
            if let Some(held) = self.held.lock().unwrap().take() {
                let _ = held.send(deadline);
            }
            // Held up, as a busy UI loop would be (without blocking a
            // runtime thread), then checked as owners check it: refused
            // when it's past the deadline by then.
            return Box::pin(async move {
                let _ = gate.await;
                if std::time::Instant::now() >= deadline {
                    Err(Refusal::late())
                } else {
                    Err(Refusal::new(500, "internal", "a gated test command"))
                }
            });
        }
        if std::time::Instant::now() >= deadline {
            return Box::pin(async { Err(Refusal::late()) });
        }
        let tap = self.taps.lock().unwrap().get(session).cloned();
        let r = match (command, tap) {
            (_, None) => Err(Refusal::new(409, "closed", "not here")),
            (
                Command::Message {
                    text,
                    client_id,
                    attachments,
                    shared,
                },
                Some(tap),
            ) => {
                if let Some(r) = self.refuse.lock().unwrap().take() {
                    Err(r)
                } else if !self.busy.lock().unwrap().insert(session.to_string()) {
                    Err(Refusal::busy())
                } else {
                    let id = tap.turn_start_with(
                        &Origin::device(&device.name),
                        Some(&text),
                        client_id.as_deref(),
                        &attachments,
                    );
                    self.photos.lock().unwrap().push(attachments);
                    self.shared.lock().unwrap().push(shared);
                    if let Some(tx) = self.turns.lock().unwrap().as_ref() {
                        let _ = tx.send((session.to_string(), text, device.clone()));
                    }
                    Ok(json!({ "turn": id }))
                }
            }
            (Command::Abort, Some(tap)) => {
                let running = self.busy.lock().unwrap().remove(session);
                if running {
                    tap.end_stopped("aborted");
                    tap.idle();
                }
                Ok(json!({ "aborted": running }))
            }
            (Command::GetConfig, Some(_)) => Ok(self.config.lock().unwrap().clone()),
            (Command::Config(c), Some(_)) => {
                let mut cfg = self.config.lock().unwrap();
                if let Some(a) = c.agent {
                    cfg["agent"] = json!(a);
                }
                if self.older.load(std::sync::atomic::Ordering::SeqCst) {
                    let mut old = cfg.clone();
                    if let Some(o) = old.as_object_mut() {
                        o.remove("permission_mode");
                    }
                    Ok(old)
                } else {
                    if let Some(m) = c.permission_mode {
                        cfg["permission_mode"] = json!(m);
                    }
                    Ok(cfg.clone())
                }
            }
            (Command::Commands, Some(_)) => Ok(json!([{"name": "review", "description": "r"}])),
            (Command::Undo(undo), Some(tap)) => {
                if self.busy.lock().unwrap().contains(session) {
                    Err(Refusal::busy())
                } else if let Some(r) = self.refuse.lock().unwrap().take() {
                    Err(r)
                } else {
                    self.undos.lock().unwrap().push(undo);
                    let seq = tap.mirror().unwrap().snapshot().history_seq;
                    tap.mirror().unwrap().history_changed(seq + 1);
                    Ok(super::tap::undone(Some(crate::snapshot::Restored {
                        changes: vec![crate::snapshot::Change {
                            status: 'M',
                            path: "a.rs".into(),
                        }],
                        ..Default::default()
                    })))
                }
            }
            (_, Some(_)) => Err(Refusal::bad("the hub answers it")),
        };
        Box::pin(async move { r })
    }
}

/// The terminal's side of a prompt: it hands each one to the test, and
/// stops asking once a phone wins.
struct Terminal(mpsc::UnboundedSender<tokio::sync::oneshot::Sender<Reply>>);

impl Asker for Terminal {
    fn ask(&self, _: &Request) -> Reply {
        unreachable!("asked racing")
    }
    fn ask_racing(&self, _: &Request, _: Option<&str>, race: &Race<Reply>) -> Option<Reply> {
        let (tx, mut rx) = tokio::sync::oneshot::channel();
        let _ = self.0.send(tx);
        loop {
            if race.wait(Duration::from_millis(5)).is_some() {
                return None;
            }
            match rx.try_recv() {
                Ok(r) => return Some(r),
                Err(tokio::sync::oneshot::error::TryRecvError::Closed) => return None,
                Err(_) => {}
            }
        }
    }
}

struct Asked(mpsc::UnboundedSender<tokio::sync::oneshot::Sender<Answers>>);

impl Questioner for Asked {
    fn ask(&self, _: &[Prompt]) -> Answers {
        unreachable!("asked racing")
    }
    fn ask_racing(&self, _: &[Prompt], race: &Race<Answers>) -> Option<Answers> {
        let (tx, mut rx) = tokio::sync::oneshot::channel();
        let _ = self.0.send(tx);
        loop {
            if race.wait(Duration::from_millis(5)).is_some() {
                return None;
            }
            match rx.try_recv() {
                Ok(a) => return Some(a),
                Err(tokio::sync::oneshot::error::TryRecvError::Closed) => return None,
                Err(_) => {}
            }
        }
    }
}

pub(super) type Pending = mpsc::UnboundedReceiver<tokio::sync::oneshot::Sender<Reply>>;

/// An asker for `tap`'s session, as the owners wrap theirs, and where the
/// terminal's side of its prompts comes out.
pub(super) fn asker(tap: &Tap) -> (Arc<dyn Asker>, Pending) {
    let slot = TapSlot::default();
    slot.set(tap.clone());
    let (tx, rx) = mpsc::unbounded_channel();
    (slot.asker(Arc::new(Terminal(tx))), rx)
}

pub(super) fn edit(path: &str) -> Request {
    Request {
        action: "edit".into(),
        resources: vec![path.into()],
        save: vec![],
        title: format!("Edit {path}"),
        access: None,
    }
}

/// Ask `req` on a blocking thread; its reply comes out of the handle.
pub(super) fn ask_in_background(
    a: &Arc<dyn Asker>,
    req: Request,
) -> std::thread::JoinHandle<Reply> {
    let a = a.clone();
    std::thread::spawn(move || a.ask(&req))
}

/// C1, S7, S25, S26: a message answers 202 with the turn's id at once;
/// the turn's events name the device as its origin and carry the text as
/// sent, with its client_id; another while it runs is 409 busy; once
/// it's done and idle, the next one goes.
#[tokio::test(flavor = "multi_thread")]
async fn a_message_starts_a_turn_from_the_device() {
    let w = W::start(instant()).await;
    w.stored("ses_a");
    let tap = w.tap("ses_a").await;
    let (owner, mut turns) = Owner::new(&[&tap]);
    w.hub.set_controller(owner.clone());
    let (_p, c) = w.phone(&["ses_a"]).await;
    let mut e = subscribe(&c, "ses_a").await;
    let text = "  fix the tést @src/a.rs  \n";
    let r = post(
        &c,
        "/v1/sessions/ses_a/messages",
        json!({"text": text, "client_id": "c_1.x-y"}),
    )
    .await;
    assert_eq!(r.status, 202, "{:?}", r.body);
    let turn = r.body["turn"].as_str().unwrap().to_string();
    let (session, said, device) = turns.recv().await.unwrap();
    assert_eq!((session.as_str(), said.as_str()), ("ses_a", text));
    assert_eq!(device.name, "Phone");
    let start = until(&mut e, "turn_start").await;
    assert_eq!(start["turn"], turn.as_str(), "the 202's id is the turn's");
    assert_eq!(start["origin"], json!({"kind": "device", "name": "Phone"}));
    let m = until(&mut e, "user_message").await;
    assert_eq!(m["text"], text, "exactly as sent");
    assert_eq!(m["client_id"], "c_1.x-y");
    let r = post(&c, "/v1/sessions/ses_a/messages", json!({"text": "again"})).await;
    assert_eq!(code(&r), (409, Some("busy")));
    owner.finish("ses_a");
    assert_eq!(until(&mut e, "done").await["error"], Value::Null);
    assert_eq!(until(&mut e, "session_status").await["busy"], false);
    let r = post(&c, "/v1/sessions/ses_a/messages", json!({"text": "again"})).await;
    assert_eq!(r.status, 202);
    assert_ne!(r.body["turn"], turn.as_str(), "a new turn");
    w.stop().await;
}

/// C10: an abort answers at once; `done {error: aborted}` then
/// `session_status {busy: false}` follow; an abort of an idle session
/// does nothing.
#[tokio::test(flavor = "multi_thread")]
async fn an_abort_ends_the_turn_and_says_when_it_is_idle() {
    let w = W::start(instant()).await;
    w.stored("ses_a");
    let tap = w.tap("ses_a").await;
    let (owner, _turns) = Owner::new(&[&tap]);
    w.hub.set_controller(owner.clone());
    let (_p, c) = w.phone(&["ses_a"]).await;
    let mut e = subscribe(&c, "ses_a").await;
    let r = post(&c, "/v1/sessions/ses_a/abort", Value::Null).await;
    assert_eq!((r.status, r.body["aborted"].clone()), (200, json!(false)));
    assert_eq!(
        post(&c, "/v1/sessions/ses_a/messages", json!({"text": "go"}))
            .await
            .status,
        202
    );
    let r = post(&c, "/v1/sessions/ses_a/abort", Value::Null).await;
    assert_eq!((r.status, r.body["aborted"].clone()), (200, json!(true)));
    assert_eq!(until(&mut e, "done").await["error"], "aborted");
    assert_eq!(until(&mut e, "session_status").await["busy"], false);
    let log = w.store().log(None, 100).unwrap();
    assert_eq!(
        log.iter().filter(|a| a.action == "abort").count(),
        2,
        "U1: audited"
    );
    w.stop().await;
}

/// S2, C9: a session the device has no grant for is 404 on every control
/// route and read, never 403 (D62: there's no watch grant); a session no
/// process holds is 409 closed; the routes C9 rules out don't exist,
/// even with a grant.
#[tokio::test(flavor = "multi_thread")]
async fn grants_and_routes_never_offered() {
    let w = W::start(instant()).await;
    for id in ["ses_a", "ses_b", "ses_c", "ses_closed"] {
        w.stored(id);
    }
    let a = w.tap("ses_a").await;
    let b = w.tap("ses_b").await;
    let cc = w.tap("ses_c").await;
    let (owner, _turns) = Owner::new(&[&a, &b, &cc]);
    w.hub.set_controller(owner);
    let (_p, c) = w.phone(&["ses_a", "ses_b", "ses_closed"]).await;
    // Another device has control of ses_c; this one has nothing there.
    let (_q, _qc) = w.phone(&["ses_c"]).await;
    let routes: [(&str, &str, Value); 14] = [
        ("POST", "messages", json!({"text": "x"})),
        ("POST", "undo", Value::Null),
        ("POST", "redo", Value::Null),
        ("GET", "diff", Value::Null),
        ("GET", "jobs", Value::Null),
        ("GET", "jobs/job_1/output", Value::Null),
        ("POST", "jobs/job_1/cancel", Value::Null),
        ("POST", "background", Value::Null),
        ("POST", "attachments", Value::Null),
        ("POST", "abort", Value::Null),
        ("POST", "permissions/perm_x", json!({"reply": "once"})),
        ("POST", "questions/q_x", json!({"answers": [["a"]]})),
        ("PUT", "config", json!({"agent": "plan"})),
        ("POST", "messages", json!({})),
    ];
    for (m, r, body) in &routes {
        for other in ["ses_c", "ses_nope"] {
            let got = send(&c, m, &format!("/v1/sessions/{other}/{r}"), body).await;
            assert_eq!(
                code(&got),
                (404, Some("not_found")),
                "no grant: {m} {other} {r}"
            );
        }
    }
    // Reads need a grant too.
    assert_eq!(get(&c, "/v1/sessions/ses_a/config").await.status, 200);
    assert_eq!(get(&c, "/v1/sessions/ses_a/commands").await.status, 200);
    assert_eq!(get(&c, "/v1/sessions/ses_c/config").await.status, 404);
    // Closed: nothing runs it.
    let got = post(&c, "/v1/sessions/ses_closed/messages", json!({"text": "x"})).await;
    assert_eq!(code(&got), (409, Some("closed")));
    // C9: never offered, even with control.
    for (m, r) in [
        ("POST", "/v1/sessions/ses_b/fork"),
        ("DELETE", "/v1/sessions/ses_b"),
        ("PATCH", "/v1/sessions/ses_b"),
        ("POST", "/v1/sessions/ses_b/archive"),
        ("GET", "/v1/sessions/ses_b/environment"),
        ("PUT", "/v1/sessions/ses_b/environment"),
        ("POST", "/v1/sessions/ses_b/shell"),
        ("GET", "/v1/permissions/saved"),
        ("PATCH", "/v1/permissions/saved/x"),
        ("DELETE", "/v1/permissions/saved/x"),
        ("POST", "/v1/sessions/ses_b/permissions/x/always"),
    ] {
        let got = send(&c, m, r, &json!({"variables": {"A": "b"}})).await;
        assert_eq!(code(&got), (404, Some("not_found")), "{m} {r}");
    }
    w.stop().await;
}

/// Bodies a control route refuses with 400, and one over the limit with
/// 413; none of them reaches the owner.
#[tokio::test(flavor = "multi_thread")]
async fn bad_bodies_are_refused() {
    let w = W::start(instant()).await;
    w.stored("ses_a");
    let tap = w.tap("ses_a").await;
    let (owner, mut turns) = Owner::new(&[&tap]);
    w.hub.set_controller(owner);
    let (_p, c) = w.phone(&["ses_a"]).await;
    let m = "/v1/sessions/ses_a/messages";
    for (path, body) in [
        (m, json!({})),
        (m, json!({"text": ""})),
        (m, json!({"text": " \n\t"})),
        (m, json!({"text": 3})),
        (m, json!({"text": "x", "attachments": {}})),
        (m, json!({"text": "x", "attachments": [1]})),
        (m, json!({"text": "x", "attachments": [{}]})),
        (
            m,
            json!({"text": "x", "attachments": [{"id": "../etc/passwd"}]}),
        ),
        (m, json!({"text": "x", "attachments": [{"id": "att_x"}]})),
        (
            m,
            json!({"text": "x", "attachments": [{"id": "att_00000000000000000000000000000000"}, {"id": "att_00000000000000000000000000000000"}]}),
        ),
        (
            m,
            json!({"text": "x", "attachments": [{"id": "att_00000000000000000000000000000000"}, {"id": "att_11111111111111111111111111111111"}, {"id": "att_22222222222222222222222222222222"}, {"id": "att_33333333333333333333333333333333"}]}),
        ),
        // Photos without text are taken now (D61): no text and no photos
        // isn't.
        (m, json!({"attachments": []})),
        (m, json!({"text": null})),
        (m, json!({"text": "x", "client_id": ""})),
        (m, json!({"text": "x", "client_id": "a b"})),
        (m, json!({"text": "x", "client_id": "x".repeat(65)})),
        (m, json!("text")),
        (m, json!([1])),
        ("/v1/sessions/ses_a/permissions/p", json!({"reply": "yes"})),
        ("/v1/sessions/ses_a/permissions/p", json!({})),
        (
            "/v1/sessions/ses_a/permissions/p",
            json!({"reply": "reject", "message": "x".repeat(4097)}),
        ),
        (
            "/v1/sessions/ses_a/permissions/p",
            json!({"reply": "once", "comment": "x".repeat(4097)}),
        ),
        (
            "/v1/sessions/ses_a/permissions/p",
            json!({"reply": "once", "comment": 3}),
        ),
        ("/v1/sessions/ses_a/questions/q", json!({"answers": "a"})),
        ("/v1/sessions/ses_a/questions/q", json!({"answers": [[1]]})),
        ("/v1/sessions/ses_a/questions/q", json!({})),
    ] {
        let r = post(&c, path, body.clone()).await;
        assert_eq!(code(&r), (400, Some("bad_request")), "{path} {body}");
    }
    let r = send(&c, "PUT", "/v1/sessions/ses_a/config", &json!({})).await;
    assert_eq!(code(&r), (400, Some("bad_request")));
    let r = send(&c, "PUT", "/v1/sessions/ses_a/config", &json!({"model": 4})).await;
    assert_eq!(code(&r), (400, Some("bad_request")));
    // D113: a mode Telchar never sets, or none, never reaches the owner.
    for m in [
        json!("bypassPermissions"),
        json!("dontAsk"),
        json!("yolo"),
        json!(4),
        json!(""),
    ] {
        let r = send(
            &c,
            "PUT",
            "/v1/sessions/ses_a/config",
            &json!({"permission_mode": m}),
        )
        .await;
        assert_eq!(code(&r), (400, Some("bad_request")), "{m}");
    }
    let r = post(&c, m, json!({"text": "x".repeat(70 * 1024)})).await;
    assert_eq!(code(&r), (413, Some("too_large")));
    // A body that isn't JSON at all.
    let r = tokio::time::timeout(WAIT, phone::request(&c, "POST", m, &[], b"{nope"))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(code(&r), (400, Some("bad_request")));
    assert!(turns.try_recv().is_err(), "nothing reached the owner");
    w.stop().await;
}

/// S9, S15, C2, E3: a permission request shows on the phone with its
/// origin; the phone's answer wins, the terminal stops asking, and every
/// side gets `prompt_resolved` with the same id and the device as `by`.
/// A second answer, from anywhere, is 404; so is an answer to that id
/// through another session.
#[tokio::test(flavor = "multi_thread")]
async fn a_phone_answers_a_permission_first() {
    let w = W::start(instant()).await;
    w.stored("ses_a");
    w.stored("ses_b");
    let tap = w.tap("ses_a").await;
    let _b = w.tap("ses_b").await;
    let (owner, _turns) = Owner::new(&[&tap]);
    w.hub.set_controller(owner);
    let (_p, c) = w.phone(&["ses_a", "ses_b"]).await;
    let (_q, c2) = w.phone(&["ses_a"]).await;
    let mut e = subscribe(&c, "ses_a").await;
    let mut e2 = subscribe(&c2, "ses_a").await;
    let (a, mut terminal) = asker(&tap);
    assert_eq!(
        post(
            &c,
            "/v1/sessions/ses_a/messages",
            json!({"text": "edit it"})
        )
        .await
        .status,
        202
    );
    // Each option it offers ("session" isn't one: the edit saves no rule
    // and isn't marked as fully decided by its text, #464).
    for (reply, want) in [
        ("once", Reply::Once(None)),
        ("reject", Reply::Reject(Some("not that file".into()))),
    ] {
        let asking = ask_in_background(&a, edit("a.rs"));
        let _shown = terminal.recv().await.unwrap();
        let p = until(&mut e, "permission").await;
        assert_eq!(
            until(&mut e2, "permission").await["id"],
            p["id"],
            "both phones"
        );
        assert_eq!(
            p["origin"],
            json!({"kind": "device", "name": "Phone"}),
            "C6"
        );
        let id = p["id"].as_str().unwrap();
        // Not through another session, even one this device has.
        let r = post(
            &c,
            &format!("/v1/sessions/ses_b/permissions/{id}"),
            json!({"reply": "once"}),
        )
        .await;
        assert_eq!(code(&r), (404, Some("not_found")));
        let r = post(
            &c,
            &format!("/v1/sessions/ses_a/permissions/{id}"),
            json!({"reply": reply, "message": "not that file"}),
        )
        .await;
        assert_eq!((r.status, r.body.clone()), (200, json!({"ok": true})));
        assert_eq!(asking.join().unwrap(), want);
        for e in [&mut e, &mut e2] {
            let done = until(e, "prompt_resolved").await;
            assert_eq!(done["id"], id, "S15");
            assert_eq!(done["reply"], reply);
            assert_eq!(done["by"], json!({"kind": "device", "name": "Phone"}));
        }
        // Answered: 404 from every phone.
        for c in [&c, &c2] {
            let r = post(
                c,
                &format!("/v1/sessions/ses_a/permissions/{id}"),
                json!({"reply": "once"}),
            )
            .await;
            assert_eq!(code(&r), (404, Some("not_found")), "E3");
        }
    }
    let log = w.store().log(None, 100).unwrap();
    let replies: Vec<&str> = log
        .iter()
        .filter(|a| a.action == "permission_reply")
        .filter_map(|a| a.detail.as_deref())
        .collect();
    assert!(replies.contains(&"reject"), "{replies:?}");
    assert!(
        log.iter()
            .all(|a| !a.detail.as_deref().unwrap_or("").contains("not that file")),
        "U1: no content in the log"
    );
    w.stop().await;
}

/// #301: a phone is sent what a bare `Read` allow from Claude Code covers,
/// in the `save` line it shows by "always": every file, anywhere. Its
/// "always" still saves it, as Claude Code's own prompt would.
#[tokio::test(flavor = "multi_thread")]
async fn a_phone_is_told_a_bare_read_rule_is_every_file_anywhere() {
    let w = W::start(instant()).await;
    w.stored("ses_a");
    let tap = w.tap("ses_a").await;
    let (_p, c) = w.phone(&["ses_a"]).await;
    let mut e = subscribe(&c, "ses_a").await;
    let (a, mut terminal) = asker(&tap);
    tap.turn_start(&Origin::terminal(), Some("x"));
    let ask = telchar_ai::claude_agent::relay::ask_of(&json!({
        "tool_name": "Read", "input": {"file_path": "/w/a.rs"},
        "permission_suggestions": [
            {"type": "addRules", "behavior": "allow", "destination": "localSettings",
             "rules": [{"toolName": "Read"}]},
            {"type": "addRules", "behavior": "deny", "destination": "localSettings",
             "rules": [{"toolName": "Edit"}]}]}));
    let req = Request {
        action: ask.tool.clone(),
        resources: vec![ask.title.clone()],
        save: ask.save.clone(),
        title: format!("{}{}", crate::permission::CLAUDE_CODE_ASKS, ask.title),
        access: None,
    };
    let asking = std::thread::spawn(move || {
        let _r = crate::permission::relaying();
        a.ask(&req)
    });
    let shown = terminal.recv().await.unwrap();
    let p = until(&mut e, "permission").await;
    assert_eq!(p["always"], true, "{p}");
    assert_eq!(
        p["save"],
        json!(["in this project: allow Read, every file anywhere on this computer"]),
        "{p}"
    );
    let id = p["id"].as_str().unwrap().to_string();
    let path = format!("/v1/sessions/ses_a/permissions/{id}");
    let r = post(&c, &path, json!({"reply": "always"})).await;
    assert_eq!((r.status, r.body.clone()), (200, json!({"ok": true})));
    assert_eq!(asking.join().unwrap(), Reply::Always(None));
    drop(shown);
    w.stop().await;
}

/// #359: a phone is sent what other tools' allow rules with no limit
/// cover, in the `save` lines it shows by "always": every shell command,
/// every web address, every tool on an MCP server. A rule with a limit
/// reads as before, and the phone's "always" still saves them.
#[tokio::test(flavor = "multi_thread")]
async fn a_phone_is_told_what_a_rule_with_no_limit_covers() {
    let w = W::start(instant()).await;
    w.stored("ses_a");
    let tap = w.tap("ses_a").await;
    let (_p, c) = w.phone(&["ses_a"]).await;
    let mut e = subscribe(&c, "ses_a").await;
    let (a, mut terminal) = asker(&tap);
    tap.turn_start(&Origin::terminal(), Some("x"));
    let ask = telchar_ai::claude_agent::relay::ask_of(&json!({
        "tool_name": "Bash", "input": {"command": "npm test"},
        "permission_suggestions": [
            {"type": "addRules", "behavior": "allow", "destination": "localSettings",
             "rules": [{"toolName": "Bash"}, {"toolName": "WebFetch"},
                       {"toolName": "mcp__github"},
                       {"toolName": "Bash", "ruleContent": "npm test:*"}]}]}));
    let req = Request {
        action: ask.tool.clone(),
        resources: vec![ask.title.clone()],
        save: ask.save.clone(),
        title: format!("{}{}", crate::permission::CLAUDE_CODE_ASKS, ask.title),
        access: None,
    };
    let asking = std::thread::spawn(move || {
        let _r = crate::permission::relaying();
        a.ask(&req)
    });
    let shown = terminal.recv().await.unwrap();
    let p = until(&mut e, "permission").await;
    assert_eq!(p["always"], true, "{p}");
    assert_eq!(
        p["save"],
        json!([
            "in this project: allow Bash, every shell command",
            "in this project: allow WebFetch, every web address",
            "in this project: allow mcp__github, every tool on the MCP server github",
            "in this project: allow Bash(npm test:*)",
        ]),
        "{p}"
    );
    let id = p["id"].as_str().unwrap().to_string();
    let path = format!("/v1/sessions/ses_a/permissions/{id}");
    let r = post(&c, &path, json!({"reply": "always"})).await;
    assert_eq!((r.status, r.body.clone()), (200, json!({"ok": true})));
    assert_eq!(asking.join().unwrap(), Reply::Always(None));
    drop(shown);
    w.stop().await;
}

/// D108: a phone answers "always" to a prompt Claude Code asks in the
/// session's own turn (its event says `"always": true`), and Claude Code
/// saves the rule. Everywhere else "always" is still refused, 400, and the
/// prompt stays open: Telchar's own prompts (D42), a prompt only titled
/// like Claude Code's, one with nothing to save, and one asked for another
/// session (D24).
#[tokio::test(flavor = "multi_thread")]
async fn a_phone_answers_always_only_to_claude_codes_own_prompts() {
    let w = W::start(instant()).await;
    w.stored("ses_a");
    let tap = w.tap("ses_a").await;
    let (_p, c) = w.phone(&["ses_a"]).await;
    let mut e = subscribe(&c, "ses_a").await;
    let (a, mut terminal) = asker(&tap);
    tap.turn_start(&Origin::terminal(), Some("x"));
    let claude = |save: &[&str]| Request {
        action: "mcp__plugin_tailbus_tailbus__msg_send".into(),
        resources: vec!["mcp__plugin_tailbus_tailbus__msg_send: {}".into()],
        save: save.iter().map(|s| s.to_string()).collect(),
        title: format!(
            "{}mcp__plugin_tailbus_tailbus__msg_send: {{}}",
            crate::permission::CLAUDE_CODE_ASKS
        ),
        access: None,
    };
    let rule = "in every folder: allow mcp__plugin_tailbus_tailbus__msg_send";
    // (request, relayed by Telchar's Claude Code relay, asked for another
    // session, "always" allowed)
    let cases: Vec<(Request, bool, Option<&str>, bool)> = vec![
        (claude(&[rule]), true, None, true),
        (edit("a.rs"), false, None, false),
        (edit("a.rs"), true, None, false),
        (claude(&[rule]), false, None, false),
        (claude(&[]), true, None, false),
        (claude(&[rule]), true, Some("worker"), false),
    ];
    for (req, relayed, by, allowed) in cases {
        let a = a.clone();
        let by_name = by;
        let by = by.map(str::to_string);
        let asking = std::thread::spawn(move || {
            let _r = relayed.then(crate::permission::relaying);
            match &by {
                Some(b) => a.ask_for(&req, b),
                None => a.ask(&req),
            }
        });
        let shown = terminal.recv().await.unwrap();
        let p = until(&mut e, "permission").await;
        let id = p["id"].as_str().unwrap().to_string();
        let path = format!("/v1/sessions/ses_a/permissions/{id}");
        let r = post(&c, &path, json!({"reply": "always"})).await;
        if allowed {
            assert_eq!(p["always"], true, "{p}");
            assert_eq!(p["save"], json!([rule]));
            assert_eq!((r.status, r.body.clone()), (200, json!({"ok": true})));
            assert_eq!(asking.join().unwrap(), Reply::Always(None));
            let done = until(&mut e, "prompt_resolved").await;
            assert_eq!(done["reply"], "always");
            assert_eq!(done["by"]["kind"], "device");
            drop(shown);
        } else {
            assert!(p.get("always").is_none(), "{p}");
            if relayed && by_name.is_some() {
                assert_eq!(
                    p["save"],
                    json!(["for this session: allow mcp__plugin_tailbus_tailbus__msg_send"]),
                    "only this session's rule is shown"
                );
            }
            assert_eq!(code(&r), (400, Some("bad_request")), "{p}");
            // Still open: the terminal answers it.
            shown.send(Reply::Once(None)).unwrap();
            assert_eq!(asking.join().unwrap(), Reply::Once(None));
            let done = until(&mut e, "prompt_resolved").await;
            assert_eq!(done["by"]["kind"], "terminal");
        }
    }
    // A reply that isn't one of the four is still refused at the route.
    let r = post(
        &c,
        "/v1/sessions/ses_a/permissions/p",
        json!({"reply": "forever"}),
    )
    .await;
    assert_eq!(code(&r), (400, Some("bad_request")));
    // "always" to a prompt that isn't open is 404, as any answer.
    let r = post(
        &c,
        "/v1/sessions/ses_a/permissions/p",
        json!({"reply": "always"}),
    )
    .await;
    assert_eq!(code(&r), (404, Some("not_found")));
    w.stop().await;
}

/// D112 (`ask_comment`): a permission event lists its options as the
/// terminal words them, and a phone's answer may carry a comment. An
/// approval's reaches the model as the device's user's words, as another
/// session's does on the bus; a refusal's is its reason. "always" with a
/// comment is still only taken where the event offered it.
#[tokio::test(flavor = "multi_thread")]
async fn a_phone_answers_with_a_comment() {
    let w = W::start(instant()).await;
    w.stored("ses_a");
    let tap = w.tap("ses_a").await;
    let (_p, c) = w.phone(&["ses_a"]).await;
    let mut e = subscribe(&c, "ses_a").await;
    let (a, mut terminal) = asker(&tap);
    tap.turn_start(&Origin::terminal(), Some("x"));
    let rule = "in every folder: allow mcp__a__b";
    let claude = |tool: &str| Request {
        action: tool.into(),
        resources: vec![format!("{tool}: {{}}")],
        save: vec![rule.into()],
        title: if tool == "ExitPlanMode" {
            crate::permission::plan_title(crate::permission::CLAUDE_CODE_ASKS, None, "# Plan")
        } else {
            format!("{}{tool}: {{}}", crate::permission::CLAUDE_CODE_ASKS)
        },
        access: None,
    };
    // (request, relayed, body, what the asker gets)
    fn peer(r: &Reply) -> bool {
        match r {
            Reply::Once(Some(c)) | Reply::Always(Some(c)) | Reply::Session(Some(c)) => {
                c.starts_with(telchar_ai::claude_agent::relay::SAID_BY_PEER)
                    && c.contains("'s user approved this and said: run the tests")
            }
            _ => false,
        }
    }
    type Check = Box<dyn Fn(&Reply) -> bool>;
    let cases: Vec<(Request, bool, Value, Value, Check)> = vec![
        (
            claude("mcp__a__b"),
            true,
            json!({"reply": "always", "comment": "run the tests"}),
            json!([{"label": "Yes", "reply": "once"},
                   {"label": "Yes, and don't ask again for:", "reply": "always"},
                   {"label": "No", "reply": "reject"}]),
            Box::new(|r| matches!(r, Reply::Always(_)) && peer(r)),
        ),
        (
            edit("a.rs"),
            false,
            json!({"reply": "once", "comment": "run the tests"}),
            json!([{"label": "Yes", "reply": "once"}, {"label": "No", "reply": "reject"}]),
            Box::new(|r| matches!(r, Reply::Once(_)) && peer(r)),
        ),
        (
            edit("a.rs"),
            false,
            json!({"reply": "reject", "comment": "use b.rs"}),
            json!([{"label": "Yes", "reply": "once"}, {"label": "No", "reply": "reject"}]),
            Box::new(|r| *r == Reply::Reject(Some("use b.rs".into()))),
        ),
        (
            edit("a.rs"),
            false,
            json!({"reply": "once", "comment": "  "}),
            json!([{"label": "Yes", "reply": "once"}, {"label": "No", "reply": "reject"}]),
            Box::new(|r| *r == Reply::Once(None)),
        ),
        (
            claude("ExitPlanMode"),
            true,
            json!({"reply": "reject", "comment": "test first"}),
            json!([{"label": crate::permission::PLAN_YES, "reply": "once"},
                   {"label": crate::permission::PLAN_NO, "reply": "reject"}]),
            Box::new(|r| *r == Reply::Reject(Some("test first".into()))),
        ),
    ];
    for (req, relayed, body, options, check) in cases {
        let a = a.clone();
        let asking = std::thread::spawn(move || {
            let _r = relayed.then(crate::permission::relaying);
            a.ask(&req)
        });
        let _shown = terminal.recv().await.unwrap();
        let p = until(&mut e, "permission").await;
        assert_eq!(p["options"], options, "{p}");
        let id = p["id"].as_str().unwrap().to_string();
        let path = format!("/v1/sessions/ses_a/permissions/{id}");
        let r = post(&c, &path, body.clone()).await;
        assert_eq!(
            (r.status, r.body.clone()),
            (200, json!({"ok": true})),
            "{body}"
        );
        let got = asking.join().unwrap();
        assert!(check(&got), "{body}: {got:?}");
        until(&mut e, "prompt_resolved").await;
    }
    // "always" with a comment, where it isn't offered: refused, still open.
    let a2 = a.clone();
    let asking = std::thread::spawn(move || a2.ask(&edit("a.rs")));
    let shown = terminal.recv().await.unwrap();
    let p = until(&mut e, "permission").await;
    let path = format!(
        "/v1/sessions/ses_a/permissions/{}",
        p["id"].as_str().unwrap()
    );
    let r = post(&c, &path, json!({"reply": "always", "comment": "x"})).await;
    assert_eq!(code(&r), (400, Some("bad_request")));
    shown.send(Reply::Once(None)).unwrap();
    assert_eq!(asking.join().unwrap(), Reply::Once(None));
    until(&mut e, "prompt_resolved").await;
    // A plan Claude Code suggested rules for (its addRules): no always,
    // no save, and always or session is refused, the plan still open.
    let a3 = a.clone();
    let plan = claude("ExitPlanMode");
    let asking = std::thread::spawn(move || {
        let _r = crate::permission::relaying();
        a3.ask(&plan)
    });
    let shown = terminal.recv().await.unwrap();
    let p = until(&mut e, "permission").await;
    assert!(p.get("always").is_none(), "{p}");
    assert_eq!(p["save"], json!([]), "{p}");
    let path = format!(
        "/v1/sessions/ses_a/permissions/{}",
        p["id"].as_str().unwrap()
    );
    for reply in ["always", "session"] {
        let r = post(&c, &path, json!({"reply": reply})).await;
        assert_eq!(code(&r), (400, Some("bad_request")), "{reply}");
    }
    shown.send(Reply::Reject(None)).unwrap();
    assert_eq!(asking.join().unwrap(), Reply::Reject(None));
    w.stop().await;
}

/// D120: the step limit ask reaches the phone as a `permission` event
/// with `action: "step_limit"`, the count in its title, and Yes (`once`)
/// and No (`reject`) as its options, nothing to save. `always`,
/// `session`, and a comment or message with either answer are 400 and
/// leave it open; a plain `once` or `reject` answers it. A tool whose
/// action is merely named `step_limit` is an ordinary ask.
#[tokio::test(flavor = "multi_thread")]
async fn a_phone_answers_the_step_limit_ask() {
    let w = W::start(instant()).await;
    w.stored("ses_a");
    let tap = w.tap("ses_a").await;
    let (_p, c) = w.phone(&["ses_a"]).await;
    let mut e = subscribe(&c, "ses_a").await;
    let (a, mut terminal) = asker(&tap);
    tap.turn_start(&Origin::terminal(), Some("x"));
    let options = json!([{"label": "Yes, 50 more steps", "reply": "once"},
                         {"label": crate::permission::STEP_LIMIT_NO, "reply": "reject"}]);
    for (answer, want) in [("once", Reply::Once(None)), ("reject", Reply::Reject(None))] {
        let a2 = a.clone();
        let asking = std::thread::spawn(move || {
            let _marked = crate::permission::asking_step_limit();
            a2.ask(&crate::permission::step_limit_request(50))
        });
        let _shown = terminal.recv().await.unwrap();
        let p = until(&mut e, "permission").await;
        assert_eq!(p["action"], "step_limit", "{p}");
        assert_eq!(
            p["title"], "Reached the step limit (50 steps). Keep going?",
            "{p}"
        );
        assert_eq!(p["options"], options, "{p}");
        assert_eq!(p["save"], json!([]), "{p}");
        assert!(p.get("always").is_none(), "{p}");
        let path = format!(
            "/v1/sessions/ses_a/permissions/{}",
            p["id"].as_str().unwrap()
        );
        for refused in [
            json!({"reply": "always"}),
            json!({"reply": "session"}),
            json!({"reply": "once", "comment": "and test it"}),
            json!({"reply": "reject", "comment": "enough"}),
            json!({"reply": "reject", "message": "enough"}),
        ] {
            let r = post(&c, &path, refused.clone()).await;
            assert_eq!(code(&r), (400, Some("bad_request")), "{refused}");
        }
        let r = post(&c, &path, json!({"reply": answer})).await;
        assert_eq!((r.status, r.body), (200, json!({"ok": true})), "{answer}");
        assert_eq!(asking.join().unwrap(), want);
        until(&mut e, "prompt_resolved").await;
    }
    // Not the loop's ask: a tool named so gets the plain options.
    let a2 = a.clone();
    let asking = std::thread::spawn(move || a2.ask(&crate::permission::step_limit_request(50)));
    let shown = terminal.recv().await.unwrap();
    let p = until(&mut e, "permission").await;
    assert_eq!(
        p["options"],
        json!([{"label": "Yes", "reply": "once"}, {"label": "No", "reply": "reject"}]),
        "{p}"
    );
    shown.send(Reply::Once(None)).unwrap();
    assert_eq!(asking.join().unwrap(), Reply::Once(None));
    w.stop().await;
}

/// The terminal answering first resolves it everywhere as the terminal's,
/// and the phone's late answer is 404.
#[tokio::test(flavor = "multi_thread")]
async fn the_terminal_answers_first() {
    let w = W::start(instant()).await;
    w.stored("ses_a");
    let tap = w.tap("ses_a").await;
    let (_p, c) = w.phone(&["ses_a"]).await;
    let mut e = subscribe(&c, "ses_a").await;
    let (a, mut terminal) = asker(&tap);
    tap.turn_start(&Origin::terminal(), Some("x"));
    let asking = ask_in_background(&a, edit("a.rs"));
    let shown = terminal.recv().await.unwrap();
    let p = until(&mut e, "permission").await;
    assert_eq!(p["origin"]["kind"], "terminal");
    shown.send(Reply::Once(None)).unwrap();
    assert_eq!(asking.join().unwrap(), Reply::Once(None));
    let done = until(&mut e, "prompt_resolved").await;
    assert_eq!(done["by"]["kind"], "terminal");
    let r = post(
        &c,
        &format!(
            "/v1/sessions/ses_a/permissions/{}",
            p["id"].as_str().unwrap()
        ),
        json!({"reply": "once"}),
    )
    .await;
    assert_eq!(code(&r), (404, Some("not_found")));
    w.stop().await;
}

/// A question answered on the phone: one list per prompt (else 400, and
/// it stays open), or dismissed.
#[tokio::test(flavor = "multi_thread")]
async fn a_phone_answers_a_question() {
    let w = W::start(instant()).await;
    w.stored("ses_a");
    let tap = w.tap("ses_a").await;
    let (_p, c) = w.phone(&["ses_a"]).await;
    let mut e = subscribe(&c, "ses_a").await;
    let slot = TapSlot::default();
    slot.set(tap.clone());
    let (tx, mut shown) = mpsc::unbounded_channel();
    let q = slot.questioner(Some(Arc::new(Asked(tx)))).unwrap();
    let prompts: Vec<Prompt> = serde_json::from_value(json!([
        {"question": "Which?", "options": [{"label": "Bun"}]},
        {"question": "Sure?", "options": [{"label": "yes"}]}
    ]))
    .unwrap();
    tap.turn_start(&Origin::terminal(), Some("x"));
    for (body, want) in [
        (
            json!({"answers": [["Bun"], ["yes", "typed"]]}),
            Some(vec![
                vec!["Bun".to_string()],
                vec!["yes".into(), "typed".into()],
            ]),
        ),
        (json!({"dismiss": true}), None),
    ] {
        let (q2, p2) = (q.clone(), prompts.clone());
        let asking = std::thread::spawn(move || q2.ask(&p2));
        let _t = shown.recv().await.unwrap();
        let ev = until(&mut e, "question").await;
        let path = format!(
            "/v1/sessions/ses_a/questions/{}",
            ev["id"].as_str().unwrap()
        );
        let r = post(&c, &path, json!({"answers": [["Bun"]]})).await;
        assert_eq!(code(&r), (400, Some("bad_request")), "one list per prompt");
        let r = post(&c, &path, body).await;
        assert_eq!(r.status, 200, "{:?}", r.body);
        assert_eq!(asking.join().unwrap(), want);
        let done = until(&mut e, "prompt_resolved").await;
        assert_eq!(done["kind"], "question");
        assert_eq!(done["by"]["kind"], "device");
        // A question id isn't a permission's.
        let r = post(
            &c,
            &path.replace("questions", "permissions"),
            json!({"reply": "once"}),
        )
        .await;
        assert_eq!(r.status, 404);
    }
    w.stop().await;
}

/// C6: an edit's permission request carries its unified diff, from the
/// running call it's for.
#[tokio::test(flavor = "multi_thread")]
async fn an_edit_request_carries_its_diff() {
    let w = W::start(instant()).await;
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().canonicalize().unwrap();
    std::fs::write(cwd.join("a.rs"), "one\ntwo\n").unwrap();
    let tap = w.hub.tap_for(
        "ses_a",
        super::tap::Info {
            title: None,
            agent: "build".into(),
            model: "m/x".into(),
            directory: cwd.display().to_string(),
            effort: None,
        },
        0,
    );
    assert!(w.hub.sync().await);
    let (_p, c) = w.phone(&["ses_a"]).await;
    let mut e = super::watch_tests::stream(&c, "/v1/sessions/ses_a/events", None).await;
    // Followed from now on: attached at the hub before anything happens.
    assert!(w.hub.sync().await);
    let (a, mut terminal) = asker(&tap);
    tap.turn_start(&Origin::terminal(), Some("x"));
    tap.push(json!({"type": "tool_start", "id": "c1", "name": "edit",
        "input": {"path": "a.rs", "oldString": "two", "newString": "2"}}));
    let asking = ask_in_background(&a, edit(&cwd.join("a.rs").display().to_string()));
    let shown = terminal.recv().await.unwrap();
    let p = until(&mut e, "permission").await;
    assert_eq!(
        p["diff"], "--- a/a.rs\n+++ b/a.rs\n@@ -2,1 +2,1 @@\n-two\n+2\n",
        "{p}"
    );
    assert!(p.get("diff_truncated").is_none());
    shown.send(Reply::Once(None)).unwrap();
    asking.join().unwrap();
    // A huge write is cut.
    tap.push(json!({"type": "tool_end", "id": "c1", "name": "edit", "output": "", "error": false}));
    let big = "line\n".repeat(80_000);
    tap.push(json!({"type": "tool_start", "id": "c2", "name": "write",
        "input": {"path": "b.rs", "content": big}}));
    let asking = ask_in_background(&a, edit("b.rs"));
    let shown = terminal.recv().await.unwrap();
    let p = until(&mut e, "permission").await;
    assert_eq!(p["diff_truncated"], true);
    let d = p["diff"].as_str().unwrap();
    assert!(d.len() <= super::diff::MAX && d.ends_with('\n'));
    shown.send(Reply::Once(None)).unwrap();
    asking.join().unwrap();
    // A non-edit request has none.
    let asking = ask_in_background(
        &a,
        Request {
            action: "shell".into(),
            resources: vec!["ls".into()],
            save: vec![],
            title: "ls".into(),
            access: None,
        },
    );
    let shown = terminal.recv().await.unwrap();
    let p = until(&mut e, "permission").await;
    assert!(p.get("diff").is_none());
    shown.send(Reply::Once(None)).unwrap();
    asking.join().unwrap();
    w.stop().await;
}

/// Wait until the hub hears that some device has control of `session`.
async fn controlled(w: &W, session: &str) {
    let deadline = tokio::time::Instant::now() + WAIT;
    while !w.hub.controlled(session) {
        assert!(tokio::time::Instant::now() < deadline, "never controlled");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// C7: in a session a device has control of, a prompt nobody answers is
/// refused after `remote.prompt_timeout`, as `by: timeout`; the asker
/// stops asking. Without a control grant there's no timeout of ours.
#[tokio::test(flavor = "multi_thread")]
async fn a_prompt_nobody_answers_times_out() {
    let w = W::start(instant()).await;
    w.stored("ses_a");
    let tap = w.tap("ses_a").await;
    w.hub.set_prompt_timeout(Some(Duration::from_millis(300)));
    let (_p, c) = w.phone(&["ses_a"]).await;
    controlled(&w, "ses_a").await;
    assert!(!w.hub.controlled("ses_other"));
    let mut e = subscribe(&c, "ses_a").await;
    let (a, mut terminal) = asker(&tap);
    tap.turn_start(&Origin::terminal(), Some("x"));
    let asking = ask_in_background(&a, edit("a.rs"));
    let _shown = terminal.recv().await.unwrap();
    let r = asking.join().unwrap();
    assert_eq!(
        r,
        Reply::Reject(Some("Nobody answered within 300 milliseconds.".into())),
        "C7: the model hears how long"
    );
    let done = until(&mut e, "prompt_resolved").await;
    assert_eq!(done["by"]["kind"], "timeout");
    assert_eq!(done["reply"], "reject");
    // Revoking the grant takes the timeout away (the gateway says so).
    let id = _p.id();
    w.store().revoke(&id).unwrap();
    let deadline = tokio::time::Instant::now() + WAIT;
    while w.hub.controlled("ses_a") {
        assert!(tokio::time::Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    w.stop().await;
}

/// D101: a prompt asked with a race of the caller's own (an ask from a
/// headless agent, which it may withdraw) closes here and on the phone
/// when that race is won first, and the asker gets no answer; one
/// answered here is the answer, as before.
#[tokio::test(flavor = "multi_thread")]
async fn a_prompt_won_by_the_callers_race_closes_everywhere() {
    let w = W::start(instant()).await;
    w.stored("ses_a");
    let tap = w.tap("ses_a").await;
    let (_p, c) = w.phone(&["ses_a"]).await;
    let mut e = subscribe(&c, "ses_a").await;
    let (a, mut terminal) = asker(&tap);
    tap.turn_start(&Origin::terminal(), Some("x"));
    let outer: Race<Reply> = Race::new(false);
    let asking = {
        let (a, outer) = (a.clone(), outer.clone());
        std::thread::spawn(move || {
            a.ask_racing(&edit("a.rs"), Some("worker (headless agent)"), &outer)
        })
    };
    let _shown = terminal.recv().await.unwrap();
    until(&mut e, "permission").await;
    assert!(outer.settle(Reply::Reject(None), crate::race::Answerer::timeout()));
    assert_eq!(asking.join().unwrap(), None);
    let done = until(&mut e, "prompt_resolved").await;
    assert_eq!(done["by"]["kind"], "timeout");
    // Answered here first: that's the answer.
    let outer: Race<Reply> = Race::new(false);
    let asking = {
        let (a, outer) = (a.clone(), outer.clone());
        std::thread::spawn(move || a.ask_racing(&edit("b.rs"), None, &outer))
    };
    let shown = terminal.recv().await.unwrap();
    shown.send(Reply::Session(None)).unwrap();
    assert_eq!(asking.join().unwrap(), Some(Reply::Session(None)));
    // One answer settles both races (#238): the caller's is won by the
    // terminal, so a withdrawal now takes that answer back instead.
    assert_eq!(
        outer.won(),
        Some((Reply::Session(None), crate::race::Answerer::terminal()))
    );
    assert!(!outer.settle(Reply::Reject(None), crate::race::Answerer::timeout()));
    w.stop().await;
}

/// #238: a phone's answer and Claude Code's withdrawal are decided under
/// one lock. Answered on the phone first (200, `prompt_resolved` by the
/// device), a withdrawal before the answer is sent takes it back: the
/// phones then get `prompt_resolved` by `withdrawn`. Withdrawn first, the
/// phone's answer is 404, and the phone is told it was withdrawn.
#[tokio::test(flavor = "multi_thread")]
async fn a_phone_answer_and_a_withdrawal_have_one_winner() {
    use crate::race::Answerer;
    let w = W::start(instant()).await;
    w.stored("ses_a");
    let tap = w.tap("ses_a").await;
    let (_p, c) = w.phone(&["ses_a"]).await;
    let mut e = subscribe(&c, "ses_a").await;
    let (a, mut terminal) = asker(&tap);
    tap.turn_start(&Origin::terminal(), Some("x"));

    let outer: Race<Reply> = Race::new(false);
    let asking = {
        let (a, outer) = (a.clone(), outer.clone());
        std::thread::spawn(move || a.ask_racing(&edit("a.rs"), None, &outer))
    };
    let _shown = terminal.recv().await.unwrap();
    let p = until(&mut e, "permission").await;
    let r = post(
        &c,
        &format!(
            "/v1/sessions/ses_a/permissions/{}",
            p["id"].as_str().unwrap()
        ),
        json!({"reply": "once"}),
    )
    .await;
    assert_eq!(r.status, 200);
    assert_eq!(
        outer.won(),
        Some((Reply::Once(None), Answerer::device("Phone")))
    );
    assert_eq!(asking.join().unwrap(), Some(Reply::Once(None)));
    let done = until(&mut e, "prompt_resolved").await;
    assert_eq!(done["by"]["kind"], "device");
    // Claude Code withdrew it before the answer went.
    assert!(outer.revoke(Answerer::withdrawn("Claude Code")));
    let again = until(&mut e, "prompt_resolved").await;
    assert_eq!(again["id"], p["id"]);
    assert_eq!(again["by"]["kind"], "withdrawn");
    assert_eq!(again["by"]["name"], "Claude Code");
    assert_eq!(again["reply"], "reject");

    let outer: Race<Reply> = Race::new(false);
    let asking = {
        let (a, outer) = (a.clone(), outer.clone());
        std::thread::spawn(move || a.ask_racing(&edit("b.rs"), None, &outer))
    };
    let _shown = terminal.recv().await.unwrap();
    let p = until(&mut e, "permission").await;
    assert!(outer.settle(Reply::Reject(None), Answerer::withdrawn("Claude Code")));
    let r = post(
        &c,
        &format!(
            "/v1/sessions/ses_a/permissions/{}",
            p["id"].as_str().unwrap()
        ),
        json!({"reply": "once"}),
    )
    .await;
    assert_eq!(code(&r), (404, Some("not_found")));
    assert_eq!(asking.join().unwrap(), None);
    let done = until(&mut e, "prompt_resolved").await;
    assert_eq!(done["by"]["kind"], "withdrawn");

    // #245: answered on the phone, but the answer never reached Claude
    // Code (it had exited): the phones are told as for a withdrawal.
    let outer: Race<Reply> = Race::new(false);
    let asking = {
        let (a, outer) = (a.clone(), outer.clone());
        std::thread::spawn(move || a.ask_racing(&edit("c.rs"), None, &outer))
    };
    let _shown = terminal.recv().await.unwrap();
    let p = until(&mut e, "permission").await;
    let r = post(
        &c,
        &format!(
            "/v1/sessions/ses_a/permissions/{}",
            p["id"].as_str().unwrap()
        ),
        json!({"reply": "once"}),
    )
    .await;
    assert_eq!(r.status, 200);
    assert_eq!(asking.join().unwrap(), Some(Reply::Once(None)));
    assert_eq!(
        until(&mut e, "prompt_resolved").await["by"]["kind"],
        "device"
    );
    assert!(outer.revoke(Answerer::lost("Claude Code")));
    let again = until(&mut e, "prompt_resolved").await;
    assert_eq!(again["id"], p["id"]);
    assert_eq!(again["by"]["kind"], "withdrawn");
    assert_eq!(again["by"]["name"], "Claude Code");
    w.stop().await;
}

/// #203: a prompt Claude Code withdraws (its relay's race, won by
/// `withdrawn`) closes on the terminal and the phone, which gets
/// `prompt_resolved` by `{"kind": "withdrawn", "name": "Claude Code"}`;
/// the asker gets no answer, and the phone's late answer is 404. A
/// question goes the same way, dismissed.
#[tokio::test(flavor = "multi_thread")]
async fn a_prompt_claude_code_withdraws_closes_everywhere() {
    use crate::race::Answerer;
    let w = W::start(instant()).await;
    w.stored("ses_a");
    let tap = w.tap("ses_a").await;
    let (_p, c) = w.phone(&["ses_a"]).await;
    let mut e = subscribe(&c, "ses_a").await;
    let (a, mut terminal) = asker(&tap);
    tap.turn_start(&Origin::terminal(), Some("x"));
    let outer: Race<Reply> = Race::new(false);
    let asking = {
        let (a, outer) = (a.clone(), outer.clone());
        std::thread::spawn(move || a.ask_racing(&edit("a.rs"), None, &outer))
    };
    let shown = terminal.recv().await.unwrap();
    let p = until(&mut e, "permission").await;
    assert!(outer.settle(Reply::Reject(None), Answerer::withdrawn("Claude Code")));
    assert_eq!(asking.join().unwrap(), None);
    let done = until(&mut e, "prompt_resolved").await;
    assert_eq!(done["id"], p["id"]);
    assert_eq!(done["by"]["kind"], "withdrawn");
    assert_eq!(done["by"]["name"], "Claude Code");
    assert_eq!(done["reply"], "reject");
    assert!(shown.is_closed(), "the terminal stopped asking");
    let r = post(
        &c,
        &format!(
            "/v1/sessions/ses_a/permissions/{}",
            p["id"].as_str().unwrap()
        ),
        json!({"reply": "once"}),
    )
    .await;
    assert_eq!(code(&r), (404, Some("not_found")));

    let slot = TapSlot::default();
    slot.set(tap.clone());
    let (tx, mut asked) = mpsc::unbounded_channel();
    let q = slot.questioner(Some(Arc::new(Asked(tx)))).unwrap();
    let prompts: Vec<Prompt> =
        serde_json::from_value(json!([{"question": "Which?", "options": [{"label": "Bun"}]}]))
            .unwrap();
    let outer: Race<Answers> = Race::new(false);
    let asking = {
        let (q, outer) = (q.clone(), outer.clone());
        std::thread::spawn(move || q.ask_racing(&prompts, &outer))
    };
    let _shown = asked.recv().await.unwrap();
    let ev = until(&mut e, "question").await;
    assert!(outer.settle(None, Answerer::withdrawn("Claude Code")));
    assert_eq!(asking.join().unwrap(), None);
    let done = until(&mut e, "prompt_resolved").await;
    assert_eq!(done["id"], ev["id"]);
    assert_eq!(done["kind"], "question");
    assert_eq!(done["by"]["kind"], "withdrawn");
    assert!(done["reply"].is_null());
    let r = post(
        &c,
        &format!(
            "/v1/sessions/ses_a/questions/{}",
            ev["id"].as_str().unwrap()
        ),
        json!({"answers": [["Bun"]]}),
    )
    .await;
    assert_eq!(code(&r), (404, Some("not_found")));
    w.stop().await;
}

/// D62: a remote.db a development build left with `watch` grants opens
/// with them deleted and audited. The device stays paired but has no
/// grant there: 404 on every route of the session, never control, and the
/// owner is asked nothing. Its control grant elsewhere still works.
#[tokio::test(flavor = "multi_thread")]
async fn watch_grants_from_an_older_build_are_gone_and_give_404() {
    let p = phone::Phone::new().await.unwrap();
    let id = p.id();
    let w = W::start_with(instant(), |o| {
        crate::paths::ensure_parent(&o.db).unwrap();
        drop(super::store::Store::open(&o.db).unwrap());
        let c = rusqlite::Connection::open(&o.db).unwrap();
        c.execute(
            "INSERT INTO devices (id, name, platform, paired) VALUES (?1, 'Phone', 'ios', 1)",
            [&id],
        )
        .unwrap();
        for (session, scope) in [("ses_a", "watch"), ("*", "watch"), ("ses_b", "control")] {
            c.execute(
                "INSERT INTO grants (device, session, scope, granted) VALUES (?1, ?2, ?3, 1)",
                [&id, session, scope],
            )
            .unwrap();
        }
    })
    .await;
    for s in ["ses_a", "ses_b"] {
        w.stored(s);
    }
    let a = w.tap("ses_a").await;
    let b = w.tap("ses_b").await;
    let (owner, mut turns) = Owner::new(&[&a, &b]);
    w.hub.set_controller(owner);
    let c = tokio::time::timeout(
        WAIT,
        p.connect(&w.ready.node_id, &w.ready.addrs, super::REMOTE_ALPN),
    )
    .await
    .unwrap()
    .unwrap();
    for (m, path, body) in [
        ("GET", "/v1/sessions/ses_a", Value::Null),
        ("GET", "/v1/sessions/ses_a/events", Value::Null),
        ("GET", "/v1/sessions/ses_a/config", Value::Null),
        // Light loading (D61) is behind the same check.
        ("GET", "/v1/sessions/ses_a?media=meta", Value::Null),
        ("GET", "/v1/sessions/ses_a/messages?media=meta", Value::Null),
        ("GET", "/v1/sessions/ses_a/media/1/0", Value::Null),
        // Low data mode's routes and parameters (D63) are too.
        ("GET", "/v1/sessions/ses_a?detail=low&limit=1", Value::Null),
        ("GET", "/v1/sessions/ses_a/events?detail=low", Value::Null),
        ("GET", "/v1/sessions/ses_a/tools/c1/output", Value::Null),
        ("POST", "/v1/sessions/ses_a/messages", json!({"text": "x"})),
        ("POST", "/v1/sessions/ses_a/abort", Value::Null),
        ("PUT", "/v1/sessions/ses_a/config", json!({"agent": "plan"})),
    ] {
        let r = send(&c, m, path, &body).await;
        assert_eq!(code(&r), (404, Some("not_found")), "{m} {path}");
    }
    assert!(turns.try_recv().is_err(), "the owner was asked nothing");
    let l = get(&c, "/v1/sessions").await.body;
    let ids: Vec<&str> = l
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, ["ses_b"], "the `*` watch grant is gone too");
    assert_eq!(l[0]["scope"], "control");
    let r = post(&c, "/v1/sessions/ses_b/messages", json!({"text": "hi"})).await;
    assert_eq!(r.status, 202, "{:?}", r.body);
    let removed: Vec<(Option<String>, Option<String>)> = w
        .store()
        .log(Some(&p.id()), 50)
        .unwrap()
        .into_iter()
        .filter(|e| e.action == "grant_removed")
        .inspect(|e| {
            assert_eq!(
                e.detail.as_deref(),
                Some("watch grants are no longer supported")
            )
        })
        .map(|e| (e.device, e.session))
        .collect();
    assert_eq!(
        removed,
        [
            (Some(p.id()), Some("*".to_string())),
            (Some(p.id()), Some("ses_a".to_string())),
        ]
    );
    w.stop().await;
}

/// Revoked while connected, or its grant turned to `watch` by an older
/// Telchar writing remote.db (D62): the next control request is 404,
/// never 403 and never let through as control, before it reaches the
/// owner.
#[tokio::test(flavor = "multi_thread")]
async fn a_revoked_or_watch_rewritten_device_is_refused() {
    let w = W::start(instant()).await;
    w.stored("ses_a");
    let tap = w.tap("ses_a").await;
    let (owner, mut turns) = Owner::new(&[&tap]);
    w.hub.set_controller(owner);
    let (p, c) = w.phone(&["ses_a"]).await;
    // As an older Telchar's `[w]` would leave it.
    rusqlite::Connection::open(&w.db)
        .unwrap()
        .execute(
            "UPDATE grants SET scope = 'watch' WHERE device = ?1",
            [p.id()],
        )
        .unwrap();
    for (m, path, body) in [
        ("POST", "/v1/sessions/ses_a/messages", json!({"text": "x"})),
        ("POST", "/v1/sessions/ses_a/abort", Value::Null),
        ("GET", "/v1/sessions/ses_a", Value::Null),
        ("GET", "/v1/sessions/ses_a/config", Value::Null),
    ] {
        let r = send(&c, m, path, &body).await;
        assert_eq!(code(&r), (404, Some("not_found")), "{m} {path}");
    }
    assert_eq!(get(&c, "/v1/sessions").await.body, json!([]));
    // Control again, then revoked.
    w.store()
        .pair(&p.id(), "Phone", "ios", None, None, Some("ses_a"))
        .unwrap();
    assert_eq!(get(&c, "/v1/sessions/ses_a/config").await.status, 200);
    w.store().revoke(&p.id()).unwrap();
    let r = post(&c, "/v1/sessions/ses_a/messages", json!({"text": "x"})).await;
    assert_eq!(r.status, 404);
    assert!(turns.try_recv().is_err());
    w.stop().await;
}

/// Stress: two phones and the terminal answer each of many prompts at
/// once; exactly one answer wins each, the others are 404, and the
/// prompt resolves once.
#[tokio::test(flavor = "multi_thread")]
async fn racing_answers_have_one_winner() {
    let w = W::start(instant()).await;
    w.stored("ses_a");
    let tap = w.tap("ses_a").await;
    let (_p, c) = w.phone(&["ses_a"]).await;
    let (_q, c2) = w.phone(&["ses_a"]).await;
    let mut e = subscribe(&c, "ses_a").await;
    let (a, mut terminal) = asker(&tap);
    tap.turn_start(&Origin::terminal(), Some("x"));
    for round in 0..20 {
        let asking = ask_in_background(&a, edit("a.rs"));
        let shown = terminal.recv().await.unwrap();
        let p = until(&mut e, "permission").await;
        let path = format!(
            "/v1/sessions/ses_a/permissions/{}",
            p["id"].as_str().unwrap()
        );
        let (r1, r2, ()) = tokio::join!(
            post(&c, &path, json!({"reply": "once"})),
            post(&c2, &path, json!({"reply": "reject"})),
            async {
                let _ = shown.send(Reply::Session(None));
            }
        );
        let reply = asking.join().unwrap();
        let wins = [&r1, &r2].iter().filter(|r| r.status == 200).count();
        for r in [&r1, &r2] {
            assert!(matches!(r.status, 200 | 404), "{round}: {:?}", r.body);
        }
        let done = until(&mut e, "prompt_resolved").await;
        let by = done["by"]["kind"].as_str().unwrap();
        match by {
            "device" => assert_eq!(wins, 1, "{round}"),
            "terminal" => {
                assert_eq!(wins, 0, "{round}");
                assert_eq!(reply, Reply::Session(None));
            }
            k => panic!("{k}"),
        }
        assert_eq!(done["id"], p["id"]);
    }
    w.stop().await;
}

/// A 503 is definite: a command its owner takes after the deadline
/// (its loop was busy) is refused, and nothing runs, even though the
/// gateway is still waiting for the answer.
#[tokio::test(flavor = "multi_thread")]
async fn a_command_taken_after_its_deadline_never_runs() {
    let w = W::start_with(instant(), |o| {
        o.control_deadline = Duration::from_millis(300);
    })
    .await;
    w.stored("ses_a");
    let tap = w.tap("ses_a").await;
    let (owner, mut turns) = Owner::new(&[&tap]);
    let (go, gate) = tokio::sync::oneshot::channel();
    *owner.gate.lock().unwrap() = Some(gate);
    let (held, holding) = tokio::sync::oneshot::channel();
    *owner.held.lock().unwrap() = Some(held);
    w.hub.set_controller(owner.clone());
    let (_p, c) = w.phone(&["ses_a"]).await;
    let sending = {
        let c = c.clone();
        tokio::spawn(async move {
            post(&c, "/v1/sessions/ses_a/messages", json!({"text": "late"})).await
        })
    };
    // The owner holds the command until past its deadline, then its loop
    // gets to it.
    let deadline = tokio::time::timeout(Duration::from_secs(10), holding)
        .await
        .expect("the owner never got the command")
        .unwrap();
    tokio::time::sleep_until(deadline.into()).await;
    go.send(()).unwrap();
    let r = sending.await.unwrap();
    assert_eq!(code(&r), (503, Some("unavailable")), "{:?}", r.body);
    assert!(turns.try_recv().is_err(), "nothing ran");
    assert!(!tap.mirror().unwrap().turn_running());
    // And the next one, in time, goes.
    let r = post(&c, "/v1/sessions/ses_a/messages", json!({"text": "now"})).await;
    assert_eq!(r.status, 202);
    w.stop().await;
}

/// The one case the gateway can't know: an owner that took the command
/// in time but didn't answer within the grace. That's 504
/// `outcome_unknown`, never 503.
#[tokio::test(flavor = "multi_thread")]
async fn an_owner_that_goes_quiet_leaves_the_outcome_unknown() {
    let w = W::start_with(instant(), |o| {
        o.control_deadline = Duration::from_millis(200);
        o.control_grace = Duration::from_millis(200);
    })
    .await;
    w.stored("ses_a");
    let tap = w.tap("ses_a").await;
    let (owner, _turns) = Owner::new(&[&tap]);
    let (go, gate) = tokio::sync::oneshot::channel();
    *owner.gate.lock().unwrap() = Some(gate);
    w.hub.set_controller(owner.clone());
    let (_p, c) = w.phone(&["ses_a"]).await;
    let r = post(&c, "/v1/sessions/ses_a/messages", json!({"text": "x"})).await;
    assert_eq!(code(&r), (504, Some("outcome_unknown")), "{:?}", r.body);
    assert!(r.body["error"]["message"]
        .as_str()
        .unwrap()
        .contains("client_id"));
    let _ = go.send(());
    w.stop().await;
}

/// An answer that comes after its deadline is refused under the same
/// lock the race is settled under, so it can never win afterwards: the
/// prompt stays open, and the terminal's answer settles it.
#[tokio::test(flavor = "multi_thread")]
async fn a_late_answer_can_never_win() {
    let w = W::start(instant()).await;
    w.stored("ses_a");
    let tap = w.tap("ses_a").await;
    let (_p, c) = w.phone(&["ses_a"]).await;
    let mut e = subscribe(&c, "ses_a").await;
    let (a, mut terminal) = asker(&tap);
    tap.turn_start(&Origin::terminal(), Some("x"));
    let asking = ask_in_background(&a, edit("a.rs"));
    let shown = terminal.recv().await.unwrap();
    let p = until(&mut e, "permission").await;
    let id = p["id"].as_str().unwrap();
    let phone = Device {
        id: "d".into(),
        name: "Phone".into(),
    };
    let past = std::time::Instant::now();
    let r = w.hub.answer_before(
        "ses_a",
        id,
        super::tap::Answer::Permission(Reply::Once(None)),
        &phone,
        Some(past),
    );
    assert_eq!(r.unwrap_err().status, 503);
    shown.send(Reply::Reject(None)).unwrap();
    assert_eq!(asking.join().unwrap(), Reply::Reject(None));
    assert_eq!(
        until(&mut e, "prompt_resolved").await["by"]["kind"],
        "terminal"
    );
    w.stop().await;
}

/// C7: the model is told how long nobody answered, in words.
#[test]
fn the_timeout_reason_says_how_long() {
    use super::tap::{human_duration, timeout_reason};
    assert_eq!(
        timeout_reason(Duration::from_secs(1800)),
        "Nobody answered within 30 minutes."
    );
    for (d, want) in [
        (Duration::from_secs(1), "1 second"),
        (Duration::from_secs(90), "1 minute 30 seconds"),
        (Duration::from_secs(3600), "1 hour"),
        (Duration::from_secs(7260), "2 hours 1 minute"),
        (Duration::from_secs(86_400 * 2), "2 days"),
        (Duration::from_millis(300), "300 milliseconds"),
        (Duration::from_millis(1500), "1 second"),
    ] {
        assert_eq!(human_duration(d), want);
    }
}

/// Stress the deadline's edge: a phone's answer due right about now
/// races the terminal's. Whatever happens, a refused answer (503) never
/// won, and an accepted one always did.
#[tokio::test(flavor = "multi_thread")]
async fn answers_at_the_deadline_are_won_or_refused_never_both() {
    let w = W::start(instant()).await;
    w.stored("ses_a");
    let tap = w.tap("ses_a").await;
    let (a, mut terminal) = asker(&tap);
    tap.turn_start(&Origin::terminal(), Some("x"));
    let m = tap.mirror().unwrap();
    for round in 0..40u64 {
        let asking = ask_in_background(&a, edit("a.rs"));
        let shown = terminal.recv().await.unwrap();
        let id = m
            .subscribe(Some((w.hub.epoch(), 0)))
            .events
            .iter()
            .rev()
            .find(|e| e["type"] == "permission")
            .unwrap()["id"]
            .as_str()
            .unwrap()
            .to_string();
        let deadline = std::time::Instant::now() + Duration::from_micros(round * 50);
        let hub = w.hub.clone();
        let phone = std::thread::spawn(move || {
            hub.answer_before(
                "ses_a",
                &id,
                super::tap::Answer::Permission(Reply::Once(None)),
                &Device {
                    id: "d".into(),
                    name: "Phone".into(),
                },
                Some(deadline),
            )
        });
        let _ = shown.send(Reply::Reject(None));
        let ok = phone.join().unwrap();
        let reply = asking.join().unwrap();
        let by = m
            .subscribe(Some((w.hub.epoch(), 0)))
            .events
            .iter()
            .rev()
            .find(|e| e["type"] == "prompt_resolved")
            .unwrap()["by"]["kind"]
            .clone();
        match ok {
            Ok(()) => assert_eq!((by, reply), (json!("device"), Reply::Once(None)), "{round}"),
            Err(e) => {
                assert!(matches!(e.status, 503 | 404), "{round}: {e:?}");
                assert_eq!(by, "terminal", "{round}");
            }
        }
    }
    w.stop().await;
}

/// A stopped turn's records reach the snapshot once its session is
/// rebuilt (`settled`, which every owner's rebuild runs through
/// `Hub::tap`): its `done` couldn't say, as the session hadn't come back.
/// `settled` does nothing mid-turn and never goes back.
#[tokio::test(flavor = "multi_thread")]
async fn a_stopped_turn_reaches_the_snapshot_once_settled() {
    use telchar_ai::{Message, Part, Role};
    let w = W::start(instant()).await;
    w.stored("ses_a");
    w.append("ses_a", Message::user("earlier"));
    let tap = w.tap("ses_a").await;
    let (_p, c) = w.phone(&["ses_a"]).await;
    let count = |v: &Value| v["messages"].as_array().unwrap().len();
    let before = count(&get(&c, "/v1/sessions/ses_a").await.body);
    tap.turn_start(&Origin::device("Phone"), Some("stop me"));
    w.append("ses_a", Message::user("stop me"));
    let last = w.append(
        "ses_a",
        Message {
            role: Role::Assistant,
            parts: vec![Part::text("Half an ans")],
        },
    );
    tap.settled(last);
    assert!(tap.mirror().unwrap().turn_running(), "mid-turn: no effect");
    tap.end_stopped("aborted");
    tap.idle();
    assert!(w.hub.sync().await);
    let snap = get(&c, "/v1/sessions/ses_a").await.body;
    assert_eq!(count(&snap), before, "until settled: what its done said");
    tap.settled(last);
    tap.settled(last - 1);
    assert!(w.hub.sync().await);
    let snap = get(&c, "/v1/sessions/ses_a").await.body;
    assert_eq!(count(&snap), before + 2, "{snap}");
    assert!(snap["turn"].is_null());
    // Its events are all at or before the cursor: nothing replays twice.
    assert_eq!(
        snap["events_seq"].as_u64(),
        Some(tap.mirror().unwrap().last_seq())
    );
    w.stop().await;
}

/// D101: a model's `telchar headless sign` asks with its whole signing
/// plan, and the phone's `permission` event carries it in `title`:
/// branches, commits, `diff --stat`, the scan and the exact message.
#[tokio::test(flavor = "multi_thread")]
async fn a_signing_request_carries_its_plan_to_the_phone() {
    let w = W::start(instant()).await;
    let env = crate::tool::testing::Env::new();
    let cwd = env.root();
    let tap = w.hub.tap_for(
        "ses_a",
        super::tap::Info {
            title: None,
            agent: "build".into(),
            model: "m/x".into(),
            directory: cwd.display().to_string(),
            effort: None,
        },
        0,
    );
    assert!(w.hub.sync().await);
    let (_p, c) = w.phone(&["ses_a"]).await;
    let mut e = super::watch_tests::stream(&c, "/v1/sessions/ses_a/events", None).await;
    assert!(w.hub.sync().await);
    let (a, mut terminal) = asker(&tap);
    tap.turn_start(&Origin::terminal(), Some("x"));
    let f = crate::sign_work::tests::Fixture::new();
    let wt = f.worktree("task");
    f.commit(&wt, "a.txt", "a\n", b"Add a\n");
    let mut rules = crate::permission::base_rules();
    rules.push(crate::permission::Rule::new(
        "*",
        "*",
        crate::permission::Effect::Allow,
    ));
    let mut env = env;
    env.gate = crate::permission::Gate::new(rules, a);
    // Declined below, so nothing runs (and no such program is needed).
    let command = format!(
        "/nonexistent/telchar headless sign --repo {} --worktrees {} --name 'Signer Person' --email signer@example.invalid --key ABCDEF0123456789 -m 'The whole change'",
        f.repo.display(),
        f.wts.display()
    );
    let running = tokio::spawn(async move {
        let ctx = env.ctx();
        let _ = crate::tool::shell::run(&ctx, &json!({ "command": command })).await;
    });
    let shown = terminal.recv().await.unwrap();
    let p = until(&mut e, "permission").await;
    let title = p["title"].as_str().unwrap();
    for want in [
        "Signing plan",
        "Sign as Signer Person <signer@example.invalid>",
        "task (",
        "Add a",
        "1 file changed",
        "  | The whole change",
        "Scan: no forbidden terms",
    ] {
        assert!(title.contains(want), "missing {want:?} in {p}");
    }
    assert_eq!(p["action"], "shell");
    shown.send(Reply::Reject(None)).unwrap();
    running.await.unwrap();
}

/// D113: a phone's change of permission mode goes to the owner with the
/// selection change, on its own or with the agent, and comes back as the
/// owner answers it.
#[tokio::test(flavor = "multi_thread")]
async fn a_permission_mode_change_reaches_the_owner() {
    let w = W::start(instant()).await;
    w.stored("ses_a");
    let tap = w.tap("ses_a").await;
    let (owner, _turns) = Owner::new(&[&tap]);
    w.hub.set_controller(owner.clone());
    let (_p, c) = w.phone(&["ses_a"]).await;
    let r = send(
        &c,
        "PUT",
        "/v1/sessions/ses_a/config",
        &json!({"permission_mode": "auto"}),
    )
    .await;
    assert_eq!(r.status, 200, "{:?}", r.body);
    assert_eq!(r.body["permission_mode"], "auto");
    let r = send(
        &c,
        "PUT",
        "/v1/sessions/ses_a/config",
        &json!({"agent": "plan", "permission_mode": "plan"}),
    )
    .await;
    assert_eq!(r.status, 200, "{:?}", r.body);
    assert_eq!(
        (&r.body["agent"], &r.body["permission_mode"]),
        (&json!("plan"), &json!("plan"))
    );
    w.stop().await;
}

/// D113: an older owner ignores `permission_mode`; its answer says nothing
/// of the mode, so the phone is told the mode didn't change instead of a
/// 200 that reads as done. A change without a mode is answered as before.
#[tokio::test(flavor = "multi_thread")]
async fn an_older_owner_ignoring_the_mode_is_unsupported() {
    let w = W::start(instant()).await;
    w.stored("ses_a");
    let tap = w.tap("ses_a").await;
    let (owner, _turns) = Owner::new(&[&tap]);
    owner.older.store(true, std::sync::atomic::Ordering::SeqCst);
    w.hub.set_controller(owner.clone());
    let (_p, c) = w.phone(&["ses_a"]).await;
    let r = send(
        &c,
        "PUT",
        "/v1/sessions/ses_a/config",
        &json!({"permission_mode": "auto"}),
    )
    .await;
    assert_eq!(code(&r), (409, Some("unsupported")), "{:?}", r.body);
    assert!(
        r.body["error"]["message"]
            .as_str()
            .unwrap()
            .contains("doesn't know permission_mode"),
        "{:?}",
        r.body
    );
    let r = send(
        &c,
        "PUT",
        "/v1/sessions/ses_a/config",
        &json!({"agent": "plan"}),
    )
    .await;
    assert_eq!(r.status, 200, "{:?}", r.body);
    w.stop().await;
}

/// D113: the owner line carries the mode, and an owner reads it back.
#[test]
fn a_config_commands_mode_survives_the_owner_line() {
    let c = Command::Config(crate::selection::Change {
        permission_mode: Some("acceptEdits".into()),
        ..Default::default()
    });
    let v = c.json();
    assert_eq!(v["permission_mode"], "acceptEdits");
    let Some(Command::Config(back)) = Command::from_json(&v) else {
        panic!("{v}")
    };
    assert_eq!(back.permission_mode.as_deref(), Some("acceptEdits"));
    // Without one the line is as before.
    let plain = Command::Config(crate::selection::Change {
        agent: Some("plan".into()),
        ..Default::default()
    })
    .json();
    assert!(plain.get("permission_mode").is_none());
}
