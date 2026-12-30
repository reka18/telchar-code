//! Watching sessions end to end, in process: the gateway on loopback iroh
//! with relays off, an owner's hub on its control socket, fake device keys
//! ([`super::phone`]), and a session store on disk. Waits are on
//! responses, events and the hub's sync, never on sleeps.

use super::client::{Transcript, Verdict};
use super::control::{self, Request};
use super::gateway::{self, Options, Ready};
use super::http::Response;
use super::phone::{self, Events, Phone, Sse};
use super::settings::Relay;
use super::store::Store;
use super::tap::{kind, Hub, Info, Limits, Origin, Tap};
use super::REMOTE_ALPN;
use serde_json::{json, Value};
use std::path::PathBuf;
use std::time::Duration;
use telchar_ai::{Message, Part, Role};

pub(super) const WAIT: Duration = Duration::from_secs(20);

pub(super) struct W {
    _tmp: tempfile::TempDir,
    pub(super) dir: PathBuf,
    pub(super) db: PathBuf,
    sessions: PathBuf,
    pub(super) ready: Ready,
    task: tokio::task::JoinHandle<std::io::Result<()>>,
    pub(super) hub: Hub,
    opts: Options,
}

pub(super) fn instant() -> Limits {
    Limits {
        merge_window: Duration::ZERO,
        ..Default::default()
    }
}

impl W {
    pub(super) async fn start(limits: Limits) -> W {
        W::start_with(limits, |_| {}).await
    }

    pub(super) async fn start_with(limits: Limits, tweak: impl FnOnce(&mut Options)) -> W {
        let tmp = tempfile::tempdir_in("/tmp").unwrap();
        let base = tmp.path().canonicalize().unwrap();
        let mut o = Options::new(base.join("run"), Relay::None);
        o.key = base.join("data/remote-key");
        o.db = base.join("data/remote.db");
        o.sessions_db = Some(base.join("data/telchar.db"));
        o.config_dir = None;
        o.loopback = true;
        o.online_wait = Duration::ZERO;
        o.idle = Duration::from_secs(3600);
        o.machine = "test-mac".into();
        tweak(&mut o);
        let (dir, db, sessions) = (o.dir.clone(), o.db.clone(), o.sessions_db.clone().unwrap());
        let opts = o.clone();
        let (tx, rx) = tokio::sync::oneshot::channel();
        let task = tokio::spawn(gateway::serve(o, Some(tx)));
        let ready = tokio::time::timeout(WAIT, rx).await.unwrap().unwrap();
        let hub = Hub::connect_to(kind::TUI, dir.clone(), limits, Duration::from_millis(20));
        W {
            _tmp: tmp,
            dir,
            db,
            sessions,
            ready,
            task,
            hub,
            opts,
        }
    }

    /// Stop the gateway and start it again on the same files: its key,
    /// its store, the session store and its folders. Phones connect again.
    pub(super) async fn restart(&mut self) {
        let _ = self.ready.stop.send(true);
        let task = std::mem::replace(&mut self.task, tokio::spawn(async { Ok(()) }));
        tokio::time::timeout(WAIT, task)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        (self.task, self.ready) = serve_again(&self.opts).await;
    }

    /// Connect phone `p` (already paired) to the gateway.
    pub(super) async fn connect(&self, p: &Phone) -> iroh::endpoint::Connection {
        tokio::time::timeout(
            WAIT,
            p.connect(&self.ready.node_id, &self.ready.addrs, REMOTE_ALPN),
        )
        .await
        .unwrap()
        .unwrap()
    }

    pub(super) fn store(&self) -> Store {
        Store::open(&self.db).unwrap()
    }

    pub(super) fn sessions_db(&self) -> PathBuf {
        self.sessions.clone()
    }

    pub(super) fn sessions(&self) -> crate::store::Store {
        crate::store::Store::open(&self.sessions).unwrap()
    }

    /// A session in the store, titled after its id.
    pub(super) fn stored(&self, id: &str) {
        let now = crate::store::now();
        self.sessions()
            .create(&crate::store::Info {
                id: id.into(),
                directory: "/p".into(),
                title: Some(format!("title of {id}")),
                agent: "build".into(),
                model: "m/x".into(),
                parent_id: None,
                created: now,
                updated: now,
                usage: Default::default(),
            })
            .unwrap();
    }

    pub(super) fn append(&self, id: &str, m: Message) -> i64 {
        self.sessions()
            .append(id, &crate::store::Record::Message { message: m })
            .unwrap()
    }

    /// The hub's tap for stored session `id`, registered with the gateway.
    pub(super) async fn tap(&self, id: &str) -> Tap {
        let t = self.hub.tap_for(
            id,
            Info {
                title: Some(format!("title of {id}")),
                agent: "build".into(),
                model: "m/x".into(),
                directory: "/p".into(),
                effort: None,
            },
            self.sessions().last_seq(id).unwrap(),
        );
        assert!(self.hub.sync().await, "the hub connected");
        t
    }

    /// A paired phone with these grants.
    pub(super) async fn phone(&self, grants: &[&str]) -> (Phone, iroh::endpoint::Connection) {
        let p = Phone::new().await.unwrap();
        let s = self.store();
        s.pair(&p.id(), "Phone", "ios", None, None, None).unwrap();
        for session in grants {
            s.pair(&p.id(), "Phone", "ios", None, None, Some(session))
                .unwrap();
        }
        let c = tokio::time::timeout(
            WAIT,
            p.connect(&self.ready.node_id, &self.ready.addrs, REMOTE_ALPN),
        )
        .await
        .unwrap()
        .unwrap();
        (p, c)
    }

    pub(super) async fn stop(self) {
        drop(self.hub);
        let _ = self.ready.stop.send(true);
        tokio::time::timeout(WAIT, self.task)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
    }
}

/// A gateway started again on `opts`' files, once it serves. A child
/// process another test forks has a copy of every descriptor until it
/// execs, the stopped gateway's lock among them: a gateway started in that
/// moment finds the lock taken and leaves at once, as it does when another
/// gateway runs, and a restart under a full `cargo test --workspace` then
/// failed with `RecvError`. Telchar waits for the lock to be free before
/// it starts a gateway (`control::start`); this tries again likewise.
pub(super) async fn serve_again(
    opts: &Options,
) -> (tokio::task::JoinHandle<std::io::Result<()>>, Ready) {
    let start = tokio::time::Instant::now();
    let end = start + WAIT;
    let mut tries = 0;
    loop {
        tries += 1;
        let (tx, rx) = tokio::sync::oneshot::channel();
        let task = tokio::spawn(gateway::serve(opts.clone(), Some(tx)));
        match tokio::time::timeout_at(end, rx).await {
            Ok(Ok(ready)) => return (task, ready),
            Ok(Err(_)) => {
                // It returned without serving: an error fails here, and
                // only the lock being taken comes back as `Ok`.
                if let Err(e) = task.await.unwrap() {
                    panic!(
                        "the restarted gateway failed: {e}\n{}",
                        seen(opts, start.elapsed(), tries)
                    );
                }
                assert!(
                    tokio::time::Instant::now() < end,
                    "the gateway's lock stayed taken\n{}",
                    seen(opts, start.elapsed(), tries)
                );
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            Err(_) => panic!(
                "the restarted gateway never served\n{}",
                seen(opts, start.elapsed(), tries)
            ),
        }
    }
}

/// What a gateway restart saw, for a failure (#373): how long it waited and
/// how many gateways it started, whether the lock is free now, the
/// gateway's files, and the end of its log.
pub(super) fn seen(opts: &Options, waited: Duration, tries: u32) -> String {
    let lock = match std::fs::File::open(opts.dir.join(super::LOCK)) {
        Ok(f) if crate::daemon::fs::try_lock(&f) => "free",
        Ok(_) => "taken",
        Err(_) => "missing",
    };
    let file = |name: &str| {
        if opts.dir.join(name).exists() {
            "present"
        } else {
            "absent"
        }
    };
    let log = opts
        .log
        .as_ref()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .map(|t| {
            let lines: Vec<&str> = t.lines().collect();
            lines[lines.len().saturating_sub(20)..].join("\n")
        })
        .unwrap_or_else(|| "(none)".into());
    format!(
        "waited {waited:?}, {tries} gateway(s) started; the lock is {lock}, \
         registration {}, socket {}; the gateway's log:\n{log}",
        file(super::REGISTRATION),
        file(super::SOCKET),
    )
}

/// Take the gateway's lock in `opts.dir`, as another holder would, once the
/// stopped gateway's is let go: a child another test forks keeps a copy of
/// it until it execs (#373).
async fn take_lock(opts: &Options) -> std::fs::File {
    let f = std::fs::File::open(opts.dir.join(super::LOCK)).unwrap();
    let start = tokio::time::Instant::now();
    while !crate::daemon::fs::try_lock(&f) {
        assert!(
            start.elapsed() < WAIT,
            "the stopped gateway's lock stayed taken\n{}",
            seen(opts, start.elapsed(), 0)
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    f
}

/// Fork a child that keeps only the descriptors of `path`'s file (the
/// gateway's lock) until `release` is dropped: what a child another test
/// forks has between its fork and its exec, without the rest of this
/// process's descriptors, so other tests' locks stay free.
fn fork_holding(path: &std::path::Path) -> (std::os::unix::net::UnixStream, libc::pid_t) {
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::MetadataExt;
    let m = std::fs::metadata(path).unwrap();
    let (dev, ino) = (m.dev(), m.ino());
    let (release, wait) = std::os::unix::net::UnixStream::pair().unwrap();
    let keep = wait.as_raw_fd();
    // SAFETY: getdtablesize only reads a limit.
    let top = unsafe { libc::getdtablesize() }.clamp(0, 65_536);
    // SAFETY: the child only calls async-signal-safe functions (fstat,
    // close, read, _exit) on memory set up before the fork.
    unsafe {
        let mut st: libc::stat = std::mem::zeroed();
        let pid = libc::fork();
        assert!(pid >= 0, "fork failed");
        if pid == 0 {
            for fd in 0..top {
                if fd == keep {
                    continue;
                }
                if libc::fstat(fd, &mut st) == 0
                    && st.st_dev as u64 == dev
                    && st.st_ino as u64 == ino
                {
                    continue;
                }
                libc::close(fd);
            }
            let mut b = 0u8;
            // Returns once every copy of `release` is closed.
            libc::read(keep, (&mut b as *mut u8).cast(), 1);
            libc::_exit(0);
        }
        (release, pid)
    }
}

pub(super) async fn get(c: &iroh::endpoint::Connection, path: &str) -> Response {
    tokio::time::timeout(WAIT, phone::request(c, "GET", path, &[], b""))
        .await
        .unwrap()
        .unwrap()
}

pub(super) async fn stream(
    c: &iroh::endpoint::Connection,
    path: &str,
    cursor: Option<&str>,
) -> Events {
    tokio::time::timeout(WAIT, phone::events(c, path, cursor))
        .await
        .unwrap()
        .unwrap()
}

/// Follow a session as the apps do: take its snapshot, then subscribe from
/// the snapshot's cursor, so events sent while the stream is being set up
/// are replayed, not missed (as a slow machine otherwise can).
///
/// The stream's 200 doesn't mean the hub has attached it: the subscribe is
/// queued to the hub, and events numbered before the hub takes it come in
/// the replay, where a running turn's deltas are merged (S19). Nothing is
/// lost, but a test that counts events or reads their seqs also waits for
/// the attach with `w.hub.sync()` before it pushes.
pub(super) async fn subscribe(c: &iroh::endpoint::Connection, session: &str) -> Events {
    let snap = get(c, &format!("/v1/sessions/{session}")).await.body;
    let cursor = format!(
        "{}:{}",
        snap["epoch"].as_str().unwrap(),
        snap["events_seq"].as_u64().unwrap()
    );
    stream(c, &format!("/v1/sessions/{session}/events"), Some(&cursor)).await
}

pub(super) async fn next(e: &mut Events) -> (Option<String>, Value) {
    tokio::time::timeout(WAIT, e.event())
        .await
        .expect("an event in time")
        .expect("the stream is open")
}

/// Read `e` into `t` until it has applied `last`.
async fn follow(e: &mut Events, t: &mut Transcript, last: u64) {
    while t.cursor.as_ref().is_none_or(|c| c.seq < last) {
        let (id, data) = next(e).await;
        let v = t.deliver(id.as_deref(), &data);
        assert!(!matches!(v, Verdict::Reset(_)), "{v:?} at {data}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_machine_and_the_granted_sessions() {
    let w = W::start(instant()).await;
    for id in ["ses_a", "ses_b", "ses_c"] {
        w.stored(id);
    }
    let _a = w.tap("ses_a").await;
    let (_p, c) = w.phone(&["ses_a", "ses_c"]).await;
    let m = get(&c, "/v1/machine").await;
    assert_eq!(m.status, 200);
    assert_eq!(m.body["id"], w.ready.node_id);
    assert_eq!(m.body["name"], "test-mac");
    assert_eq!(
        m.body["features"],
        json!([
            "watch",
            "control",
            "session_reply",
            "attachments",
            "undo",
            "diff",
            "jobs",
            "read_state",
            "media_meta",
            "detail_low",
            "tool_output",
            "snapshot_limit",
            "compression",
            "session_files",
            "share_upload",
            "artifacts",
            "claude_always",
            "agents",
            "ask_comment",
            "permission_mode",
            "permission_mode_change",
            "auto_blocked",
            "step_limit_ask",
            "history_origin",
            "rate_limit"
        ])
    );
    let l = get(&c, "/v1/sessions").await;
    let items = l.body.as_array().unwrap();
    let ids: Vec<&str> = items.iter().map(|i| i["id"].as_str().unwrap()).collect();
    assert_eq!(ids, ["ses_a", "ses_c"], "granted only (S2)");
    assert_eq!(items[0]["owner"], "tui");
    assert_eq!(items[0]["busy"], json!(false), "a JSON boolean");
    assert_eq!(items[0]["title"], "title of ses_a");
    for k in ["id", "title", "agent", "model", "directory", "busy"] {
        assert!(items[1].get(k).is_some(), "S12: {k}");
    }
    assert_eq!(items[1]["owner"], "closed", "S3");
    // Every grant is control (D62); `scope` stays for the apps.
    assert!(items.iter().all(|i| i["scope"] == "control"), "{items:?}");
    // No grant: 404 on every route of it, never 403.
    for path in [
        "/v1/sessions/ses_b",
        "/v1/sessions/ses_b/messages",
        "/v1/sessions/nope",
    ] {
        let r = get(&c, path).await;
        assert_eq!(r.status, 404, "{path}");
        assert_eq!(r.body["error"]["code"], "not_found", "E1");
    }
    let e = stream(&c, "/v1/sessions/ses_b/events", None).await;
    assert_eq!(e.status, 404);
    // Control: a grant is let through (to a 400 here, for a message
    // without text, and a 409 for a session nobody holds); never 403
    // (D62). See control_tests.
    let r = phone::request(&c, "POST", "/v1/sessions/ses_c/abort", &[], b"")
        .await
        .unwrap();
    assert_eq!(
        (r.status, r.body["error"]["code"].as_str()),
        (409, Some("closed"))
    );
    let r = phone::request(&c, "POST", "/v1/sessions/ses_a/messages", &[], b"{}")
        .await
        .unwrap();
    assert_eq!(r.status, 400);
    let r = phone::request(&c, "POST", "/v1/sessions/ses_b/abort", &[], b"")
        .await
        .unwrap();
    assert_eq!(r.status, 404, "ungranted: 404 even for control");
    w.stop().await;
}

/// The ids `GET /v1/sessions` lists for `c`.
async fn listed(c: &iroh::endpoint::Connection) -> Vec<String> {
    get(c, "/v1/sessions")
        .await
        .body
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["id"].as_str().unwrap().to_string())
        .collect()
}

/// `/mobile` in session `id` with phones paired (D81): the gateway's
/// `share`. The names of the devices it now shows on.
async fn share(w: &W, id: &str) -> Vec<String> {
    match control::call(
        &w.dir,
        Request::Share {
            session: id.to_string(),
        },
    )
    .await
    .unwrap()
    {
        control::Frame::Shared { devices } => devices,
        f => panic!("{f:?}"),
    }
}

/// D81: a phone sees only the sessions it was paired from or that
/// `/mobile` shared: not the machine's other running or stored sessions,
/// nor one created after pairing, until `/mobile` is typed in it. Then it
/// shows at once, on every paired phone: listed, readable, and on each
/// `GET /v1/events` as a `session_granted` (no SSE id) followed by its
/// events. (That a grant reaches only its own device's streams is
/// `owners::tests::a_grant_reaches_only_its_device`: here every paired
/// device gets it.)
#[tokio::test(flavor = "multi_thread")]
async fn only_shared_sessions_show_and_a_share_shows_at_once() {
    let w = W::start(instant()).await;
    w.stored("ses_old");
    let a = w.tap("ses_a").await;
    let _other = w.tap("ses_other").await;
    let (_p, c) = w.phone(&["ses_a"]).await;
    let (_q, c2) = w.phone(&["ses_a"]).await;
    assert_eq!(listed(&c).await, ["ses_a"]);
    for id in ["ses_other", "ses_old"] {
        assert_eq!(get(&c, &format!("/v1/sessions/{id}")).await.status, 404);
    }
    let mut ev = stream(&c, "/v1/events", None).await;
    let mut ev2 = stream(&c2, "/v1/events", None).await;
    // A session made after pairing: not on the phone.
    let new = w.tap("ses_new").await;
    assert!(w.hub.sync().await);
    new.push(json!({"type": "notice", "message": "unseen"}));
    a.push(json!({"type": "notice", "message": "a1"}));
    for e in [&mut ev, &mut ev2] {
        // The new session's event never came: the next is ses_a's.
        let (_, x) = next(e).await;
        assert_eq!(
            (x["session"].as_str(), x["message"].as_str()),
            (Some("ses_a"), Some("a1"))
        );
    }
    assert_eq!(listed(&c).await, ["ses_a"]);
    assert_eq!(get(&c, "/v1/sessions/ses_new").await.status, 404);
    // `/mobile` in it: both phones get it, without being asked.
    let mut names = share(&w, "ses_new").await;
    names.sort();
    assert_eq!(names, ["Phone", "Phone"]);
    for e in [&mut ev, &mut ev2] {
        let (id, g) = next(e).await;
        assert_eq!(id, None, "no SSE id: it doesn't move a cursor");
        assert_eq!(g["type"], "session_granted");
        assert_eq!(g["session"], "ses_new");
    }
    new.push(json!({"type": "notice", "message": "seen"}));
    for e in [&mut ev, &mut ev2] {
        let (_, x) = next(e).await;
        assert_eq!(
            (x["session"].as_str(), x["message"].as_str()),
            (Some("ses_new"), Some("seen"))
        );
    }
    for conn in [&c, &c2] {
        let mut l = listed(conn).await;
        l.sort();
        assert_eq!(l, ["ses_a", "ses_new"]);
        assert_eq!(get(conn, "/v1/sessions/ses_new").await.status, 200);
        assert_eq!(get(conn, "/v1/sessions/ses_other").await.status, 404);
    }
    // Sharing again (or the session they paired from) changes nothing
    // and still names the phones: no second `session_granted`, and no
    // second audit entry.
    assert_eq!(share(&w, "ses_new").await.len(), 2);
    assert_eq!(share(&w, "ses_a").await.len(), 2);
    new.push(json!({"type": "notice", "message": "after"}));
    for e in [&mut ev, &mut ev2] {
        let (_, x) = next(e).await;
        assert_eq!(
            (x["type"].as_str(), x["message"].as_str()),
            (Some("notice"), Some("after")),
            "no second session_granted"
        );
    }
    let added: Vec<Option<String>> = w
        .store()
        .log(None, 100)
        .unwrap()
        .into_iter()
        .filter(|e| e.action == "grant_added")
        .map(|e| e.session)
        .collect();
    assert_eq!(
        added,
        [Some("ses_new".to_string()), Some("ses_new".to_string())]
    );
    // No `*`, and no bad id.
    for bad in ["*", "a/b", ""] {
        match control::call(
            &w.dir,
            Request::Share {
                session: bad.into(),
            },
        )
        .await
        .unwrap()
        {
            control::Frame::Error { .. } => {}
            f => panic!("{bad}: {f:?}"),
        }
    }
    w.stop().await;
}

/// An owner never registers with a gateway older than itself (one left
/// running from before an upgrade, with the old wire names or grants): its
/// sessions don't reach that gateway, and its phones see none of them.
#[tokio::test(flavor = "multi_thread")]
async fn an_older_gateway_gets_no_owners() {
    let w = W::start_with(instant(), |o| o.version = "0.0.1".into()).await;
    w.stored("ses_a");
    let _t = w.hub.tap_for(
        "ses_a",
        Info {
            title: Some("t".into()),
            agent: "build".into(),
            model: "m/x".into(),
            directory: "/p".into(),
            effort: None,
        },
        0,
    );
    let (_p, c) = w.phone(&["ses_a"]).await;
    // Many of the hub's 20 ms retries.
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert_eq!(control::status(&w.dir).await.unwrap().owners, 0);
    let l = get(&c, "/v1/sessions").await.body;
    assert_eq!(l[0]["owner"], "closed", "{l}");
    w.stop().await;
}

/// D81: a paired phone stays paired when every session closes; it sees
/// its sessions closed, and one of them opening again comes alive on it
/// (its stream says `reset`, reason `epoch`, and it reloads to a held
/// session).
#[tokio::test(flavor = "multi_thread")]
async fn a_phone_stays_paired_with_every_session_closed() {
    let w = W::start(instant()).await;
    w.stored("ses_a");
    let t = w.tap("ses_a").await;
    let (p, c) = w.phone(&["ses_a"]).await;
    t.release();
    drop(t);
    assert!(w.hub.sync().await);
    assert!(w.store().is_paired(&p.id()).unwrap());
    let l = get(&c, "/v1/sessions").await.body;
    assert_eq!(l[0]["id"], "ses_a");
    assert_eq!(l[0]["owner"], "closed", "{l}");
    let mut e = stream(&c, "/v1/sessions/ses_a/events", None).await;
    let _t = w.tap("ses_a").await;
    let (_, r) = next(&mut e).await;
    assert_eq!(
        (r["type"].as_str(), r["reason"].as_str()),
        (Some("reset"), Some("epoch"))
    );
    let l = get(&c, "/v1/sessions").await.body;
    assert_ne!(l[0]["owner"], "closed", "{l}");
    w.stop().await;
}

// A user's message comes with `text`, the prompt as typed when the store
// kept it, else its stored text; a tool result's message has none.
#[tokio::test(flavor = "multi_thread")]
async fn snapshot_user_messages_show_what_was_typed() {
    let w = W::start(instant()).await;
    w.stored("ses_a");
    let joined = Message {
        role: Role::User,
        parts: vec![
            Part::text("<skill_content name=\"effect\">Use Effect</skill_content>"),
            Part::text("Use @effect here"),
        ],
    };
    let seq = w.append("ses_a", joined);
    w.sessions()
        .append(
            "ses_a",
            &crate::store::Record::Typed {
                seq,
                text: "Use @effect here".into(),
            },
        )
        .unwrap();
    w.append("ses_a", Message::user("older, as stored"));
    w.append(
        "ses_a",
        Message {
            role: Role::User,
            parts: vec![Part::ToolResult {
                id: "c1".into(),
                name: "shell".into(),
                content: "a\n".into(),
                is_error: false,
                media: vec![],
            }],
        },
    );
    let (_p, c) = w.phone(&["ses_a"]).await;
    for path in ["/v1/sessions/ses_a", "/v1/sessions/ses_a/messages"] {
        let s = get(&c, path).await;
        let m = &s.body["messages"];
        assert_eq!(m[0]["text"], "Use @effect here", "{path}");
        assert_eq!(
            m[0]["parts"].as_array().unwrap().len(),
            2,
            "the parts as stored"
        );
        assert_eq!(m[1]["text"], "older, as stored", "{path}");
        assert!(m[2].get("text").is_none(), "{path}: {}", m[2]);
    }
    let mut t = Transcript::default();
    t.load(&get(&c, "/v1/sessions/ses_a").await.body);
    let users: Vec<&Value> = t.items.iter().filter(|i| i["kind"] == "user").collect();
    assert_eq!(
        users
            .iter()
            .map(|i| i["text"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["Use @effect here", "older, as stored"]
    );
    w.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_closed_session_is_read_only_from_the_store() {
    let w = W::start(instant()).await;
    w.stored("ses_a");
    w.append("ses_a", Message::user("hello"));
    w.append(
        "ses_a",
        Message {
            role: Role::Assistant,
            parts: vec![Part::text("hi")],
        },
    );
    let (_p, c) = w.phone(&["ses_a"]).await;
    let s = get(&c, "/v1/sessions/ses_a").await;
    assert_eq!(s.status, 200, "{}", s.body);
    assert_eq!(s.body["owner"], "closed");
    assert_eq!(s.body["busy"], json!(false));
    assert_eq!(s.body["epoch"], "closed");
    assert_eq!(s.body["events_seq"], 0);
    assert!(s.body["turn"].is_null());
    assert_eq!(s.body["messages"][0]["parts"][0]["data"], "hello");
    let mut t = Transcript::default();
    t.load(&s.body);
    assert_eq!(t.items.len(), 2);
    // Its stream waits, from the closed epoch; from another it resets.
    let mut e = stream(&c, "/v1/sessions/ses_a/events", Some("closed:0")).await;
    assert_eq!(e.status, 200);
    let mut old = stream(&c, "/v1/sessions/ses_a/events", Some("e1:5")).await;
    let (id, r) = next(&mut old).await;
    assert_eq!(
        (id, r["type"].as_str(), r["reason"].as_str()),
        (None, Some("reset"), Some("epoch"))
    );
    assert!(
        tokio::time::timeout(WAIT, old.event())
            .await
            .unwrap()
            .is_none(),
        "it ends"
    );
    // An owner taking it makes the waiting stream reload.
    let _tap = w.tap("ses_a").await;
    let (_, r) = next(&mut e).await;
    assert_eq!(r["reason"], "epoch");
    // Messages page.
    let m = get(&c, "/v1/sessions/ses_a/messages?limit=1").await;
    assert_eq!(m.body["messages"].as_array().unwrap().len(), 1);
    assert_eq!(m.body["more"], json!(true));
    let before = m.body["seqs"][0].as_i64().unwrap();
    let m = get(
        &c,
        &format!("/v1/sessions/ses_a/messages?limit=5&before={before}"),
    )
    .await;
    assert_eq!(m.body["messages"][0]["parts"][0]["data"], "hello");
    assert_eq!(m.body["more"], json!(false));
    assert_eq!(
        get(&c, "/v1/sessions/ses_a/messages?limit=x").await.status,
        400
    );
    w.stop().await;
}

/// The scripted turn of [`the_cut_points`]: each step's events, and what
/// the store holds once it ends.
fn step(t: &Tap, i: usize) {
    match i {
        0 => {
            t.turn_start(&Origin::terminal(), Some("list files"));
        }
        1 => t.push(json!({"type": "text", "delta": "Look"})),
        2 => t.push(json!({"type": "text", "delta": "ing."})),
        3 => t.push(json!({"type": "tool_start", "id": "c1", "name": "shell", "input": {"command": "ls"}})),
        4 => t.push(json!({"type": "tool_output", "id": "c1", "delta": "a\n"})),
        5 => t.push(json!({"type": "permission", "id": "p1", "action": "edit", "resources": ["db.rs"], "title": "Edit db.rs"})),
        6 => t.push(json!({"type": "prompt_resolved", "id": "p1", "kind": "permission", "reply": "once", "by": {"kind": "terminal", "name": ""}})),
        7 => t.push(json!({"type": "tool_end", "id": "c1", "name": "shell", "output": "a\n", "error": false})),
        8 => t.push(json!({"type": "text", "delta": "Done."})),
        _ => unreachable!(),
    }
}

const STEPS: usize = 9;

/// The turn ends: its messages are stored, then `done` says so, then the
/// session goes idle.
fn finish(w: &W, t: &Tap) {
    w.append("ses_a", Message::user("list files"));
    w.append(
        "ses_a",
        Message {
            role: Role::Assistant,
            parts: vec![
                Part::text("Looking."),
                Part::ToolCall {
                    id: "c1".into(),
                    name: "shell".into(),
                    input: json!({"command": "ls"}),
                    meta: None,
                },
            ],
        },
    );
    w.append(
        "ses_a",
        Message {
            role: Role::User,
            parts: vec![Part::ToolResult {
                id: "c1".into(),
                name: "shell".into(),
                content: "a\n".into(),
                is_error: false,
                media: vec![],
            }],
        },
    );
    let last = w.append(
        "ses_a",
        Message {
            role: Role::Assistant,
            parts: vec![Part::text("Done.")],
        },
    );
    t.mirror().unwrap().done(None, json!({}), last, None);
}

/// S22: a client that GETs at any point of a turn and subscribes from
/// `events_seq` rebuilds the transcript a client that watched it live
/// has: before `turn_start`, before the first text, mid-text, mid-tool,
/// during a permission prompt, just before and after `done`, and once
/// idle. Permission cards keep their place; `done` applies once.
#[tokio::test(flavor = "multi_thread")]
async fn the_cut_points() {
    for cut in 0..=STEPS + 2 {
        let w = W::start(instant()).await;
        w.stored("ses_a");
        w.append("ses_a", Message::user("earlier"));
        let tap = w.tap("ses_a").await;
        let (_p, c) = w.phone(&["ses_a"]).await;
        let mut live = Transcript::default();
        let plan = live.load(&get(&c, "/v1/sessions/ses_a").await.body);
        let mut le = stream(
            &c,
            "/v1/sessions/ses_a/events",
            plan.cursor.map(|c| c.id()).as_deref(),
        )
        .await;
        let mut late = None;
        for i in 0..=STEPS + 1 {
            if i == cut {
                let snap = get(&c, "/v1/sessions/ses_a").await.body;
                let mut t = Transcript::default();
                let p = t.load(&snap);
                if (1..=STEPS).contains(&cut) {
                    assert!(snap["turn"]["id"].is_string(), "mid-turn at {cut}");
                    assert_eq!(snap["busy"], json!(true));
                    assert!(p.replaying_turn.is_some());
                }
                let e = stream(
                    &c,
                    "/v1/sessions/ses_a/events",
                    p.cursor.map(|c| c.id()).as_deref(),
                )
                .await;
                late = Some((t, e));
            }
            match i {
                i if i < STEPS => step(&tap, i),
                i if i == STEPS => finish(&w, &tap),
                _ => tap.idle(),
            }
        }
        let snap_cut = cut == STEPS + 2;
        if snap_cut {
            let snap = get(&c, "/v1/sessions/ses_a").await.body;
            let mut t = Transcript::default();
            t.load(&snap);
            let e = stream(
                &c,
                "/v1/sessions/ses_a/events",
                t.cursor.as_ref().map(|c| c.id()).as_deref(),
            )
            .await;
            late = Some((t, e));
        }
        let last = tap.mirror().unwrap().last_seq();
        follow(&mut le, &mut live, last).await;
        let (mut t, mut e) = late.unwrap();
        if !snap_cut {
            follow(&mut e, &mut t, last).await;
        }
        // A prompt's card is the live stream's alone: the stored history
        // a snapshot after `done` reads has the turn's messages, not its
        // prompts.
        let cards = |items: &[Value]| -> Vec<Value> {
            items
                .iter()
                .filter(|i| cut <= STEPS || (i["kind"] != "permission" && i["kind"] != "question"))
                .cloned()
                .collect()
        };
        assert_eq!(cards(&t.items), cards(&live.items), "cut {cut}");
        assert_eq!(t.busy, live.busy, "cut {cut}");
        assert!(!live.busy);
        assert_eq!(live.items.len(), 6, "{:?}", live.items);
        assert_eq!(live.items[4]["kind"], "permission");
        assert_eq!(live.items[4]["answered"], "once");
        // `done` never twice: resuming from it replays nothing of it.
        let done_seq = last - 1;
        let mut again = stream(
            &c,
            "/v1/sessions/ses_a/events",
            Some(&format!("{}:{done_seq}", w.hub.epoch())),
        )
        .await;
        let (_, ev) = next(&mut again).await;
        assert_eq!(ev["type"], "session_status");
        w.stop().await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn resuming_mid_turn_leaves_no_gap_and_a_new_epoch_resets() {
    let w = W::start(instant()).await;
    w.stored("ses_a");
    let tap = w.tap("ses_a").await;
    let (_p, c) = w.phone(&["ses_a"]).await;
    let mut e = subscribe(&c, "ses_a").await;
    step(&tap, 0);
    step(&tap, 1);
    let (id1, ev) = next(&mut e).await;
    assert_eq!(ev["type"], "turn_start");
    assert_eq!(
        id1.as_deref(),
        Some(format!("{}:1", w.hub.epoch()).as_str()),
        "SSE id is epoch:seq"
    );
    drop(e);
    for i in 2..STEPS {
        step(&tap, i);
    }
    let mut e = stream(&c, "/v1/sessions/ses_a/events", id1.as_deref()).await;
    let mut seqs = vec![];
    while seqs.last() != Some(&tap.mirror().unwrap().last_seq()) {
        let (_, ev) = next(&mut e).await;
        seqs.push(ev["seq"].as_u64().unwrap());
    }
    assert_eq!(seqs[0], 2, "from the one after the cursor");
    assert!(seqs.windows(2).all(|w| w[0] < w[1]));
    // The owner goes and another process (a new epoch) takes the session.
    w.hub.release("ses_a");
    assert!(w.hub.sync().await);
    assert!(
        tokio::time::timeout(WAIT, e.event())
            .await
            .unwrap()
            .is_none(),
        "the stream ends"
    );
    let other = Hub::connect_to(
        kind::SERVE,
        w.dir.clone(),
        instant(),
        Duration::from_millis(20),
    );
    let _t2 = other.tap_for("ses_a", Info::default(), 0);
    assert!(other.sync().await);
    let mut e = stream(&c, "/v1/sessions/ses_a/events", id1.as_deref()).await;
    let (id, ev) = next(&mut e).await;
    assert_eq!(
        (id, ev["type"].as_str(), ev["reason"].as_str()),
        (None, Some("reset"), Some("epoch"))
    );
    let s = get(&c, "/v1/sessions/ses_a").await;
    assert_eq!(s.body["owner"], "serve");
    assert_eq!(s.body["epoch"], other.epoch());
    w.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_gap_older_than_the_ring_resets() {
    let w = W::start(Limits {
        ring_events: 5,
        ..instant()
    })
    .await;
    let tap = w.tap("ses_a").await;
    let (_p, c) = w.phone(&["ses_a"]).await;
    for i in 0..20 {
        tap.config("build", &format!("m/{i}"), None);
    }
    let mut e = stream(
        &c,
        "/v1/sessions/ses_a/events",
        Some(&format!("{}:2", w.hub.epoch())),
    )
    .await;
    assert_eq!(next(&mut e).await.1["reason"], "gap");
    // A fresh snapshot's cursor doesn't.
    let s = get(&c, "/v1/sessions/ses_a").await.body;
    assert_eq!(s["events_seq"], 20);
    assert_eq!(s["model"], "m/19");
    let mut e = stream(
        &c,
        "/v1/sessions/ses_a/events",
        Some(&format!("{}:20", w.hub.epoch())),
    )
    .await;
    tap.config("plan", "m/x", None);
    assert_eq!(next(&mut e).await.1["type"], "config");
    w.stop().await;
}

/// S20 end to end: a turn over its cap resets a resume inside it, and the
/// snapshot's partial and partial_seq resume without one.
#[tokio::test(flavor = "multi_thread")]
async fn an_oversized_turn_gives_a_partial_to_resume_from() {
    let w = W::start(Limits {
        turn_bytes: 32 * 1024,
        event_bytes: 4096,
        ..instant()
    })
    .await;
    let tap = w.tap("ses_a").await;
    let (_p, c) = w.phone(&["ses_a"]).await;
    tap.turn_start(&Origin::terminal(), Some("big"));
    for i in 0..100 {
        tap.push(json!({"type": "tool_start", "id": format!("c{i}"), "name": "read", "input": {"p": "x".repeat(400)}}));
    }
    let mut e = stream(
        &c,
        "/v1/sessions/ses_a/events",
        Some(&format!("{}:0", w.hub.epoch())),
    )
    .await;
    assert_eq!(next(&mut e).await.1["reason"], "turn_too_large");
    let s = get(&c, "/v1/sessions/ses_a").await.body;
    let mut t = Transcript::default();
    let plan = t.load(&s);
    assert!(plan.partial);
    assert_eq!(t.items.len(), 101, "the prompt and its calls");
    let mut e = stream(
        &c,
        "/v1/sessions/ses_a/events",
        plan.cursor.map(|c| c.id()).as_deref(),
    )
    .await;
    tap.push(json!({"type": "text", "delta": "and so"}));
    let (_, ev) = next(&mut e).await;
    assert!(matches!(t.deliver(None, &ev), Verdict::Apply(_)));
    assert_eq!(t.items.last().unwrap()["text"], "and so");
    w.stop().await;
}

/// The four ways a phone can take a session's events: SSE or frames, in
/// full or low detail.
const STREAM_KINDS: [(&str, bool); 4] = [
    ("/v1/sessions/ses_a/events", false),
    ("/v1/sessions/ses_a/events?detail=low", false),
    ("/v1/sessions/ses_a/events", true),
    ("/v1/sessions/ses_a/events?detail=low", true),
];

async fn open_stream(
    c: &iroh::endpoint::Connection,
    (path, framed): (&str, bool),
    cursor: Option<&str>,
) -> Events {
    if !framed {
        return stream(c, path, cursor).await;
    }
    let e = tokio::time::timeout(WAIT, phone::frames(c, path, cursor))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(e.content_type, super::frames::MEDIA_TYPE);
    e
}

/// S6 and D71 end to end: a phone that reconnects while a permission
/// request and a question are open gets both again, without an id, on
/// every kind of stream. It applies them, its cursor doesn't move, and
/// each card shows once; then the stream goes on live from the cursor.
#[tokio::test(flavor = "multi_thread")]
async fn a_phone_that_comes_back_while_prompts_are_open_shows_each_once() {
    let w = W::start(instant()).await;
    w.stored("ses_a");
    let tap = w.tap("ses_a").await;
    let (_p, c) = w.phone(&["ses_a"]).await;
    let mut t = Transcript::default();
    let plan = t.load(&get(&c, "/v1/sessions/ses_a").await.body);
    let mut e = stream(
        &c,
        "/v1/sessions/ses_a/events",
        plan.cursor.map(|c| c.id()).as_deref(),
    )
    .await;
    tap.turn_start(&Origin::terminal(), Some("pick a db"));
    tap.push(
        json!({"type": "permission", "id": "perm_a", "action": "edit",
                    "resources": ["db.rs"], "title": "Edit db.rs"}),
    );
    tap.push(json!({"type": "question", "id": "q_b", "prompts": [{"question": "Which?"}]}));
    tap.push(json!({"type": "text", "delta": "Waiting."}));
    assert!(w.hub.sync().await);
    let last = tap.mirror().unwrap().last_seq();
    follow(&mut e, &mut t, last).await;
    drop(e);
    // This phone answers the permission; the machine hasn't had it yet.
    t.answer("perm_a", json!("once"));
    let shown = t.items.clone();
    let cards = |items: &[Value]| {
        items
            .iter()
            .filter(|i| i["kind"] == "permission" || i["kind"] == "question")
            .count()
    };
    assert_eq!(cards(&shown), 2);
    for kind in STREAM_KINDS {
        let cursor = t.cursor.clone().unwrap();
        let mut again = open_stream(&c, kind, Some(&cursor.id())).await;
        let mut ids = vec![];
        for _ in 0..2 {
            let (id, data) = next(&mut again).await;
            assert_eq!(id, None, "{kind:?}: sent again without an id");
            assert!(data["seq"].as_u64().unwrap() <= cursor.seq, "{kind:?}");
            assert_eq!(t.deliver(None, &data), Verdict::Apply(None), "{kind:?}");
            ids.push(data["id"].as_str().unwrap().to_string());
        }
        ids.sort();
        assert_eq!(ids, ["perm_a", "q_b"], "{kind:?}");
        assert_eq!(t.cursor.as_ref(), Some(&cursor), "{kind:?}");
        assert_eq!(t.items, shown, "{kind:?}: once each, still answered here");
        assert_eq!(t.items[1]["answered"], "once");
        // Then it's live, numbered, from the cursor on.
        tap.push(json!({"type": "notice", "message": "still here"}));
        let (id, data) = next(&mut again).await;
        assert_eq!(data["type"], "notice", "{kind:?}");
        assert_eq!(id, Some(format!("{}:{}", cursor.epoch, data["seq"])));
        assert!(matches!(
            t.deliver(id.as_deref(), &data),
            Verdict::Apply(Some(_))
        ));
    }
    w.stop().await;
}

/// The bug D71 fixes, end to end: a turn over its cap gives a partial
/// snapshot, which has no prompt cards, and a cursor past the open
/// permission request. The phone subscribes from it and gets the request
/// again without an id; it shows it, on every kind of stream. The old
/// rule placed it by its envelope's seq, at or below the cursor, and
/// skipped it, so the phone never showed a request the turn waited on.
#[tokio::test(flavor = "multi_thread")]
async fn a_partial_snapshot_still_shows_the_open_prompt() {
    let w = W::start(Limits {
        turn_bytes: 32 * 1024,
        event_bytes: 4096,
        ..instant()
    })
    .await;
    let tap = w.tap("ses_a").await;
    let (_p, c) = w.phone(&["ses_a"]).await;
    tap.turn_start(&Origin::terminal(), Some("big"));
    tap.push(
        json!({"type": "permission", "id": "perm_a", "action": "edit",
                    "resources": ["db.rs"], "title": "Edit db.rs"}),
    );
    for i in 0..100 {
        tap.push(json!({"type": "tool_start", "id": format!("c{i}"), "name": "read", "input": {"p": "x".repeat(400)}}));
    }
    assert!(w.hub.sync().await);
    let s = get(&c, "/v1/sessions/ses_a").await.body;
    for kind in STREAM_KINDS {
        let mut t = Transcript::default();
        let plan = t.load(&s);
        assert!(plan.partial);
        let cursor = plan.cursor.clone().unwrap();
        assert!(t.items.iter().all(|i| i["kind"] != "permission"));
        let mut e = open_stream(&c, kind, Some(&cursor.id())).await;
        let (id, data) = next(&mut e).await;
        assert_eq!((id, data["type"].clone()), (None, json!("permission")));
        assert!(data["seq"].as_u64().unwrap() < cursor.seq, "{kind:?}");
        assert_eq!(t.deliver(None, &data), Verdict::Apply(None), "{kind:?}");
        assert_eq!(t.cursor.as_ref(), Some(&cursor), "{kind:?}");
        let card = t.items.last().unwrap();
        assert_eq!(
            (
                card["kind"].clone(),
                card["requestId"].clone(),
                card["answered"].clone()
            ),
            (json!("permission"), json!("perm_a"), Value::Null),
            "{kind:?}"
        );
    }
    w.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn grants_keep_sessions_and_events_apart() {
    let w = W::start(instant()).await;
    let a = w.tap("ses_a").await;
    let b = w.tap("ses_b").await;
    let (_pa, ca) = w.phone(&["ses_a"]).await;
    let (_pb, cb) = w.phone(&["ses_b"]).await;
    let mut ea = stream(&ca, "/v1/events", None).await;
    let mut eb = stream(&cb, "/v1/events", None).await;
    assert_eq!(
        stream(&ca, "/v1/sessions/ses_b/events", None).await.status,
        404
    );
    for i in 0..5 {
        b.push(json!({"type": "notice", "message": format!("b{i}")}));
        a.push(json!({"type": "notice", "message": format!("a{i}")}));
    }
    for i in 0..5 {
        let (_, x) = next(&mut ea).await;
        assert_eq!(
            (x["session"].as_str(), x["message"].as_str()),
            (Some("ses_a"), Some(format!("a{i}").as_str()))
        );
        let (_, y) = next(&mut eb).await;
        assert_eq!(y["session"], "ses_b");
    }
    let l = get(&ca, "/v1/sessions").await;
    assert_eq!(l.body.as_array().unwrap().len(), 1);
    assert_eq!(get(&ca, "/v1/sessions/ses_b").await.status, 404);
    w.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn streams_ping_and_events_are_at_most_a_mebibyte() {
    let w = W::start_with(instant(), |o| o.ping = Duration::from_millis(100)).await;
    let tap = w.tap("ses_a").await;
    let (_p, c) = w.phone(&["ses_a"]).await;
    let mut e = subscribe(&c, "ses_a").await;
    assert_eq!(
        tokio::time::timeout(WAIT, e.next()).await.unwrap(),
        Some(Sse::Comment("ping".into()))
    );
    tap.turn_start(&Origin::terminal(), None);
    tap.push(json!({"type": "tool_end", "id": "c", "name": "shell", "output": "z".repeat(3 << 20), "error": false}));
    let _ = next(&mut e).await;
    let (_, big) = next(&mut e).await;
    assert_eq!(big["type"], "tool_end");
    assert!(big.to_string().len() <= 1 << 20);
    assert_eq!(big["truncated"], json!(true));
    w.stop().await;
}

/// S8 end to end: a burst of deltas arrives as a few merged events.
#[tokio::test(flavor = "multi_thread")]
async fn a_burst_of_deltas_arrives_merged() {
    let w = W::start(Limits::default()).await;
    let tap = w.tap("ses_a").await;
    let (_p, c) = w.phone(&["ses_a"]).await;
    let mut e = subscribe(&c, "ses_a").await;
    tap.turn_start(&Origin::terminal(), None);
    for _ in 0..200 {
        tap.push(json!({"type": "text", "delta": "x"}));
    }
    tap.push(json!({"type": "notice", "message": "end"}));
    let _ = next(&mut e).await;
    let mut text = String::new();
    let mut n = 0;
    loop {
        let (_, ev) = next(&mut e).await;
        if ev["type"] == "notice" {
            break;
        }
        text.push_str(ev["delta"].as_str().unwrap());
        n += 1;
    }
    assert_eq!(text, "x".repeat(200));
    assert!(n < 10, "{n} events for a burst");
    w.stop().await;
}

/// How a closed connection shows up to the side that was writing or about to
/// read: a broken pipe or a reset; or, on macOS when the close lands while
/// the write is under way, not connected (#495).
fn refused(e: &std::io::Error) -> bool {
    matches!(
        e.kind(),
        std::io::ErrorKind::BrokenPipe
            | std::io::ErrorKind::ConnectionReset
            | std::io::ErrorKind::NotConnected
    )
}

/// I9: an owner needs the registration's token and this user's uid.
#[tokio::test(flavor = "multi_thread")]
async fn owner_registration_needs_the_token_and_the_uid() {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
    let w = W::start(instant()).await;
    let mut s = tokio::net::UnixStream::connect(w.dir.join(super::SOCKET))
        .await
        .unwrap();
    s.write_all(b"{\"token\":\"wrong\",\"protocol\":1,\"version\":\"0\",\"request\":{\"op\":\"owner\",\"kind\":\"tui\",\"pid\":1}}\n{\"op\":\"hold\",\"session\":\"ses_x\",\"info\":{},\"busy\":false}\n")
        .await
        .unwrap();
    let mut line = String::new();
    tokio::io::BufReader::new(s)
        .read_line(&mut line)
        .await
        .unwrap();
    assert!(line.contains("authentication failed"), "{line}");
    // The hub connects in the background; wait for it before counting.
    assert!(w.hub.sync().await, "the hub connected");
    assert_eq!(
        control::status(&w.dir).await.unwrap().owners,
        1,
        "only the hub"
    );
    let (_p, c) = w.phone(&["ses_x"]).await;
    assert_eq!(get(&c, "/v1/sessions").await.body, json!([]));
    w.stop().await;
    // A gateway expecting another uid closes an owner's connection unanswered.
    // It can close before the owner has written its request (a broken pipe,
    // or on Linux a reset), while it writes (on macOS, not connected) or
    // just after (on Linux a reset on the first read; elsewhere the owner
    // reads the end of the stream). Each is a refusal, and none gives a
    // reply.
    let w = W::start_with(instant(), |o| o.uid = crate::daemon::fs::euid() + 1).await;
    match control::connect(
        &w.dir,
        Request::Owner {
            kind: "tui".into(),
            pid: 1,
        },
    )
    .await
    {
        // Connected: the first read sees the end of the stream, or (on
        // Linux) a reset.
        Ok(mut conn) => match tokio::time::timeout(WAIT, conn.next()).await.unwrap() {
            Ok(None) => {}
            Err(e) => assert!(refused(&e), "{e}"),
            Ok(Some(reply)) => panic!("an owner with another uid got a reply: {reply:?}"),
        },
        Err(e) => assert!(refused(&e), "{e}"),
    }
    w.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_first_holder_keeps_a_session() {
    let w = W::start(instant()).await;
    let _a = w.tap("ses_a").await;
    let other = Hub::connect_to(
        kind::ACP,
        w.dir.clone(),
        instant(),
        Duration::from_millis(20),
    );
    let b = other.tap_for("ses_a", Info::default(), 0);
    assert!(other.sync().await);
    b.push(json!({"type": "notice", "message": "not mine"}));
    let (_p, c) = w.phone(&["ses_a"]).await;
    let s = get(&c, "/v1/sessions/ses_a").await.body;
    assert_eq!(s["owner"], "tui");
    assert_eq!(s["epoch"], w.hub.epoch());
    assert_eq!(control::status(&w.dir).await.map(|s| s.owners), Some(2));
    w.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_restarted_gateway_gets_the_sessions_again() {
    let w = W::start(instant()).await;
    let tap = w.tap("ses_a").await;
    tap.turn_start(&Origin::terminal(), Some("x"));
    let dir = w.dir.clone();
    let _ = w.ready.stop.send(true);
    tokio::time::timeout(WAIT, w.task)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    // Meanwhile the turn goes on.
    tap.push(json!({"type": "text", "delta": "while away"}));
    let mut o = Options::new(dir, Relay::None);
    o.key = w.db.with_file_name("remote-key");
    o.db = w.db.clone();
    o.sessions_db = Some(w.sessions.clone());
    o.config_dir = None;
    o.loopback = true;
    o.idle = Duration::from_secs(3600);
    let (task, ready) = serve_again(&o).await;
    assert!(w.hub.sync().await, "the hub came back");
    let p = Phone::new().await.unwrap();
    Store::open(&w.db)
        .unwrap()
        .pair(&p.id(), "P", "ios", None, None, Some("ses_a"))
        .unwrap();
    let c = p
        .connect(&ready.node_id, &ready.addrs, REMOTE_ALPN)
        .await
        .unwrap();
    let s = get(&c, "/v1/sessions/ses_a").await.body;
    assert_eq!(s["busy"], json!(true));
    let mut t = Transcript::default();
    let plan = t.load(&s);
    let mut e = stream(
        &c,
        "/v1/sessions/ses_a/events",
        plan.cursor.map(|c| c.id()).as_deref(),
    )
    .await;
    follow(&mut e, &mut t, 3).await;
    assert_eq!(t.items[1]["text"], "while away", "nothing lost meanwhile");
    drop(w.hub);
    let _ = ready.stop.send(true);
    tokio::time::timeout(WAIT, task)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
}

/// A gateway started while something still holds the stopped one's lock
/// (a child another test forked, until it execs) leaves without serving;
/// [`serve_again`] starts it once the lock is free. The test takes the
/// lock itself only once the stopped gateway's is let go: it once asserted
/// it free at once, and a child another test forked in that moment failed
/// it (#373); a child forked here, holding it until released, shows the
/// wait.
#[tokio::test(flavor = "multi_thread")]
async fn a_restart_while_the_lock_is_held_serves_once_it_is_free() {
    let mut w = W::start_with(instant(), |o| o.log = Some(o.dir.join("gateway.log"))).await;
    let (release, pid) = fork_holding(&w.dir.join(super::LOCK));
    let _ = w.ready.stop.send(true);
    let task = std::mem::replace(&mut w.task, tokio::spawn(async { Ok(()) }));
    tokio::time::timeout(WAIT, task)
        .await
        .expect("the gateway didn't stop")
        .unwrap()
        .unwrap();
    {
        let probe = std::fs::File::open(w.dir.join(super::LOCK)).unwrap();
        assert!(
            !crate::daemon::fs::try_lock(&probe),
            "the forked child keeps the stopped gateway's lock"
        );
    }
    let released = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(300));
        drop(release);
        // SAFETY: reaps the child forked above.
        unsafe { libc::waitpid(pid, std::ptr::null_mut(), 0) };
    });
    // The lock as such a child has it: another hold on the same file.
    let held = take_lock(&w.opts).await;
    released.join().unwrap();
    let (tx, rx) = tokio::sync::oneshot::channel();
    gateway::serve(w.opts.clone(), Some(tx)).await.unwrap();
    assert!(rx.await.is_err(), "it left without serving");
    let child = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(300));
        drop(held);
    });
    let start = std::time::Instant::now();
    (w.task, w.ready) = serve_again(&w.opts).await;
    child.join().unwrap();
    assert!(
        control::status(&w.dir).await.is_some(),
        "it serves\n{}",
        seen(&w.opts, start.elapsed(), 1)
    );
    w.stop().await;
}

/// Stress: many phones follow one session while it streams; each gets
/// every event once, in order.
#[tokio::test(flavor = "multi_thread")]
async fn many_followers_get_every_event_in_order() {
    let w = W::start(instant()).await;
    let tap = w.tap("ses_a").await;
    let mut followers = vec![];
    for _ in 0..8 {
        let (p, c) = w.phone(&["ses_a"]).await;
        let e = stream(
            &c,
            "/v1/sessions/ses_a/events",
            Some(&format!("{}:0", w.hub.epoch())),
        )
        .await;
        followers.push((p, c, e));
    }
    let pushing = {
        let tap = tap.clone();
        std::thread::spawn(move || {
            tap.turn_start(&Origin::terminal(), Some("go"));
            for i in 0..1500 {
                tap.push(json!({"type": "notice", "message": format!("{i}")}));
            }
        })
    };
    pushing.join().unwrap();
    let last = tap.mirror().unwrap().last_seq();
    let mut tasks = tokio::task::JoinSet::new();
    for (p, c, mut e) in followers {
        tasks.spawn(async move {
            let mut want = 1;
            while want <= last {
                let (_, ev) = next(&mut e).await;
                assert_eq!(ev["seq"].as_u64(), Some(want));
                want += 1;
            }
            drop((p, c));
        });
    }
    while let Some(r) = tasks.join_next().await {
        r.unwrap();
    }
    w.stop().await;
}

/// G4: the published schema's required fields are in what the machine
/// sends: the machine, the list, a snapshot (idle and mid-turn), a page of
/// messages, and every event of a scripted turn.
#[tokio::test(flavor = "multi_thread")]
async fn the_bodies_and_events_match_the_published_schema() {
    let schema: Value =
        serde_json::from_str(include_str!("../../../../docs/remote-protocol.schema.json")).unwrap();
    let defs = &schema["$defs"];
    let has = |def: &Value, v: &Value, what: &str| {
        for k in def["required"].as_array().unwrap() {
            assert!(v.get(k.as_str().unwrap()).is_some(), "{what}: {k} in {v}");
        }
    };
    let w = W::start(instant()).await;
    w.stored("ses_a");
    w.append("ses_a", Message::user("earlier"));
    let tap = w.tap("ses_a").await;
    let (_p, c) = w.phone(&["ses_a"]).await;
    has(
        &defs["machine"],
        &get(&c, "/v1/machine").await.body,
        "machine",
    );
    for i in get(&c, "/v1/sessions").await.body.as_array().unwrap() {
        has(&defs["sessionItem"], i, "sessionItem");
    }
    has(
        &defs["snapshot"],
        &get(&c, "/v1/sessions/ses_a").await.body,
        "snapshot",
    );
    has(
        &defs["messagesPage"],
        &get(&c, "/v1/sessions/ses_a/messages").await.body,
        "messagesPage",
    );
    let mut e = subscribe(&c, "ses_a").await;
    for i in 0..STEPS {
        step(&tap, i);
    }
    let mid = get(&c, "/v1/sessions/ses_a").await.body;
    has(&defs["snapshot"], &mid, "snapshot mid-turn");
    has(&defs["turn"], &mid["turn"], "turn");
    tap.queued(1, Some("next"));
    tap.config("plan", "m/y", None);
    finish(&w, &tap);
    tap.idle();
    let last = tap.mirror().unwrap().last_seq();
    let mut types = std::collections::BTreeSet::new();
    loop {
        let (_, ev) = next(&mut e).await;
        has(&defs["envelope"], &ev, "envelope");
        let t = ev["type"].as_str().unwrap().to_string();
        let def = &defs["events"]["properties"][&t];
        assert!(def.is_object(), "{t} is in the schema");
        has(def, &ev, &t);
        types.insert(t);
        if ev["seq"].as_u64() == Some(last) {
            break;
        }
    }
    assert_eq!(types.len(), 12, "{types:?}");
    w.stop().await;
}
