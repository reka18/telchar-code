//! Remote access through the real binary: `telchar remote mobile` (what
//! `/mobile` runs) in a
//! pseudo-terminal that is its controlling terminal, a fake phone (its own
//! device key, loopback iroh, relays off) claiming the code from the link
//! it prints, and every answer the confirmation takes. Also: nothing
//! touches the network until you opt in (a loopback stand-in relay that
//! records every connection), and a piped `y` with no terminal refuses.

use crate::harness::{Env, BIN};
use crate::model::{Model, Reply, Script, M};
use serde_json::{json, Value};
use std::net::SocketAddr;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use telchar::core::remote::{link::Link, phone};

const WAIT: Duration = Duration::from_secs(30);

/// Remote access set up in `e`'s global config, relays off (or `relay`).
fn remote_config(e: &Env, enabled: bool, relay: &str) {
    e.config(
        "http://127.0.0.1:9/v1",
        json!({"remote": {"enabled": enabled, "relay": relay}}),
    );
}

fn vars(e: &Env) -> Vec<(String, String)> {
    let mut v = e.vars();
    v.push(("TELCHAR_REMOTE_IDLE_MS".into(), "3000".into()));
    v
}

async fn run(e: &Env, args: &[&str]) -> crate::harness::Out {
    let mut c = e.command(args);
    c.env_clear().envs(vars(e));
    crate::harness::finish(c.spawn().unwrap()).await
}

/// A loopback listener standing in for a relay: it records every
/// connection and answers nothing.
struct Recorder {
    url: String,
    hits: Arc<Mutex<usize>>,
}

async fn recorder() -> Recorder {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", l.local_addr().unwrap());
    let hits = Arc::new(Mutex::new(0usize));
    let h = hits.clone();
    tokio::spawn(async move {
        while let Ok((s, _)) = l.accept().await {
            *h.lock().unwrap() += 1;
            drop(s);
        }
    });
    Recorder { url, hits }
}

/// G1: with nothing opted in, no command contacts the relay or starts the
/// gateway, a session's run included; `telchar remote start` (an opt-in)
/// does both, which shows the stand-in would have seen it.
#[tokio::test(flavor = "multi_thread")]
async fn nothing_touches_the_network_until_you_opt_in() {
    let e = Env::new();
    let relay = recorder().await;
    let m = Model::start(Script::new().titled("Hi").then(
        "hi",
        M::prompt("hi"),
        Reply::text("Hello."),
    ))
    .await;
    e.config(
        &m.url,
        json!({"remote": {"enabled": false, "relay": relay.url}}),
    );
    for args in [
        vec!["remote", "id"],
        vec!["remote", "status"],
        vec!["remote", "status", "--json"],
        vec!["remote", "devices"],
        vec!["remote", "stop"],
        vec!["run", "hi"],
        vec!["debug", "config"],
    ] {
        let out = run(&e, &args).await;
        assert_ne!(out.code, None, "{args:?}");
    }
    let revoke = run(&e, &["remote", "revoke", "abcd"]).await;
    assert_ne!(revoke.code, Some(0), "no such device");
    assert_eq!(*relay.hits.lock().unwrap(), 0, "the relay was contacted");
    assert!(
        !e.root.join("rm").join("remote.json").exists(),
        "a gateway started"
    );
    assert!(
        !e.data.join("telchar/remote.db").exists(),
        "remote.db was made"
    );
    // `remote id` made the key only (no network).
    let id = run(&e, &["remote", "id"]).await;
    let id = id.stdout.trim().to_string();
    assert_eq!(id.len(), 64, "{id}");
    // Opting in reaches the relay.
    let out = run(&e, &["remote", "start"]).await;
    assert_eq!(out.code, Some(0), "{}", out.both());
    assert!(out.stdout.contains(&id), "{}", out.stdout);
    let deadline = tokio::time::Instant::now() + WAIT;
    while *relay.hits.lock().unwrap() == 0 {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the relay was never tried"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    // And `start` turned remote access on in the global config.
    let cfg: Value =
        serde_json::from_str(&std::fs::read_to_string(e.config_dir.join("telchar.json")).unwrap())
            .unwrap();
    assert_eq!(cfg["remote"]["enabled"], json!(true));
    let st = run(&e, &["remote", "status", "--json"]).await;
    let st: Value = serde_json::from_str(&st.stdout).unwrap();
    assert_eq!(st["running"], json!(true));
    assert_eq!(st["gateway"]["node_id"], json!(id));
    let out = run(&e, &["remote", "stop"]).await;
    assert_eq!(out.code, Some(0), "{}", out.both());
    assert!(out.stdout.contains("stopped"), "{}", out.stdout);
    // `start` right after `stop` starts a new gateway, though the old one
    // may still hold its lock while it shuts down; again and again.
    for round in 0..3 {
        let out = run(&e, &["remote", "start"]).await;
        assert_eq!(out.code, Some(0), "round {round}: {}", out.both());
        assert!(
            out.stdout.contains("running"),
            "round {round}: {}",
            out.stdout
        );
        let out = run(&e, &["remote", "stop"]).await;
        assert_eq!(out.code, Some(0), "round {round}: {}", out.both());
    }
}

/// P10, X3: a piped `y` with no terminal refuses, before anything starts.
#[tokio::test(flavor = "multi_thread")]
async fn a_piped_yes_with_no_terminal_refuses() {
    let e = Env::new();
    let relay = recorder().await;
    remote_config(&e, false, &relay.url);
    let mut c = e.command(&["remote", "mobile", "--session", "ses_1", "--title", "t"]);
    c.env_clear()
        .envs(vars(&e))
        .stdin(std::process::Stdio::piped());
    let mut child = c.spawn().unwrap();
    {
        use tokio::io::AsyncWriteExt;
        let mut stdin = child.stdin.take().unwrap();
        // It refuses without reading its input, so it may have exited
        // already: a broken pipe here is fine.
        let _ = stdin.write_all(b"y\ny\nyes\n").await;
    }
    let out = crate::harness::finish(child).await;
    assert_ne!(out.code, Some(0));
    assert!(
        out.stderr.contains("needs you at a terminal"),
        "{}",
        out.both()
    );
    assert_eq!(*relay.hits.lock().unwrap(), 0);
    assert!(!e.root.join("rm").join("remote.json").exists());
    // Remote access wasn't turned on either.
    let cfg = std::fs::read_to_string(e.config_dir.join("telchar.json")).unwrap();
    let cfg: Value = serde_json::from_str(&cfg).unwrap();
    assert_eq!(cfg["remote"]["enabled"], json!(false));
}

/// `telchar remote mobile` (what `/mobile` runs) with a pseudo-terminal as
/// its controlling terminal.
struct Pairing {
    master: std::fs::File,
    screen: Arc<Mutex<String>>,
    /// The terminal as drawn from `screen` (updated under its lock): the
    /// app redraws only what changed, so typed text is split in the byte
    /// stream (#469), and waits for it look at the screen itself.
    term: Arc<Mutex<vt100::Parser>>,
    child: tokio::process::Child,
    /// The gateway's folder.
    dir: std::path::PathBuf,
}

impl Pairing {
    fn start(e: &Env, args: &[&str], extra: &[(&str, &str)]) -> Pairing {
        Pairing::start_on(e, args, extra, false)
    }

    /// The terminal app, drawing on the pseudo-terminal (stdio on it too).
    fn app(e: &Env, args: &[&str]) -> Pairing {
        Pairing::start_on(e, args, &[("TERM", "xterm-256color")], true)
    }

    fn start_on(e: &Env, args: &[&str], extra: &[(&str, &str)], stdio: bool) -> Pairing {
        let (mut m, mut s) = (0, 0);
        let mut ws = libc::winsize {
            ws_row: 60,
            ws_col: 200,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        // SAFETY: openpty fills two descriptors this test then owns.
        let r = unsafe {
            libc::openpty(
                &mut m,
                &mut s,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                // A raw pointer: the window size is `*mut` on macOS and
                // `*const` on Linux, and `&mut` trips clippy on Linux.
                std::ptr::addr_of_mut!(ws),
            )
        };
        assert_eq!(r, 0);
        // SAFETY: fresh descriptors from openpty.
        let (master, slave) = unsafe { (OwnedFd::from_raw_fd(m), OwnedFd::from_raw_fd(s)) };
        let mut c = tokio::process::Command::new(BIN);
        c.args(args)
            .current_dir(&e.project)
            .env_clear()
            .envs(vars(e))
            .envs(extra.iter().map(|(k, v)| (k.to_string(), v.to_string())))
            .kill_on_drop(true);
        if stdio {
            let io = |f: &OwnedFd| std::process::Stdio::from(f.try_clone().unwrap());
            c.stdin(io(&slave)).stdout(io(&slave)).stderr(io(&slave));
        } else {
            c.stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped());
        }
        let fd = slave.as_raw_fd();
        // SAFETY: only async-signal-safe calls between fork and exec.
        unsafe {
            c.pre_exec(move || {
                libc::setsid();
                if libc::ioctl(fd, libc::TIOCSCTTY as _, 0) == -1 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let child = c.spawn().unwrap();
        drop(slave);
        let master: std::fs::File = master.into();
        let screen = Arc::new(Mutex::new(String::new()));
        let term = Arc::new(Mutex::new(vt100::Parser::new(ws.ws_row, ws.ws_col, 0)));
        let (sc, tc, mut rd) = (screen.clone(), term.clone(), master.try_clone().unwrap());
        std::thread::spawn(move || {
            use std::io::Read;
            let mut buf = [0u8; 4096];
            while let Ok(n) = rd.read(&mut buf) {
                if n == 0 {
                    break;
                }
                let mut s = sc.lock().unwrap();
                s.push_str(&String::from_utf8_lossy(&buf[..n]));
                tc.lock().unwrap().process(&buf[..n]);
            }
        });
        Pairing {
            master,
            screen,
            term,
            child,
            dir: e.root.join("rm"),
        }
    }

    /// Wait until the screen, from `from` on, contains `text`; the
    /// screen's length then.
    async fn until(&self, from: usize, text: &str) -> usize {
        let deadline = tokio::time::Instant::now() + WAIT;
        loop {
            {
                let s = self.screen.lock().unwrap();
                if let Some(i) = s.get(from..).and_then(|t| t.find(text)) {
                    return from + i + text.len();
                }
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "{text:?} never showed; the screen:\n{}",
                self.screen.lock().unwrap().get(from..).unwrap_or("")
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// Wait until `text`, just typed, shows in the line being typed (the
    /// row with the cursor, as drawn); the screen's length then. Not a
    /// search of the byte stream: the app redraws only what changed, so a
    /// line typed in more than one read is drawn in pieces with cursor
    /// moves and other redraws (the command palette) between (#469). Not a
    /// search of the whole screen either: the palette lists `/new` once
    /// `/` is typed.
    async fn typed(&self, text: &str) -> usize {
        let deadline = tokio::time::Instant::now() + WAIT;
        loop {
            {
                let s = self.screen.lock().unwrap();
                if typed_on(self.term.lock().unwrap().screen(), text) {
                    return s.len();
                }
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "{text:?} was never typed; the screen:\n{}",
                self.term.lock().unwrap().screen().contents()
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// Wait until `ok` holds for the screen as drawn, or fail saying
    /// `what` never showed.
    async fn drawn(&self, what: &str, ok: impl Fn(&str) -> bool) {
        let deadline = tokio::time::Instant::now() + WAIT;
        loop {
            let shown = self.term.lock().unwrap().screen().contents();
            if ok(&shown) {
                return;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "{what} never showed; the screen:\n{shown}"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// The newest link on the screen after `from`.
    async fn link(&self, from: usize) -> (Link, usize) {
        let at = self.until(from, "Link: telchar://pair?").await;
        let end = self.until(at, "\n").await;
        let s = self.screen.lock().unwrap();
        let url = format!("telchar://pair?{}", s[at..end].trim());
        (Link::parse(&url).unwrap(), end)
    }

    fn keys(&mut self, text: &str) {
        use std::io::Write;
        self.master.write_all(text.as_bytes()).unwrap();
    }
}

/// Whether the row with the cursor on `screen` shows `text` (runs of
/// whitespace counted as one space).
fn typed_on(screen: &vt100::Screen, text: &str) -> bool {
    let (row, _) = screen.cursor_position();
    let (_, cols) = screen.size();
    let line = screen.rows(0, cols).nth(row as usize).unwrap_or_default();
    let words = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ");
    words(&line).contains(&words(text))
}

/// #469: a line typed in more than one read, drawn the way the failing CI
/// run drew it: `/`, the command palette, `model`, then ` fake/other`,
/// with cursor moves between. Never one contiguous string in the stream,
/// yet typed once the last piece is drawn, and not before.
#[test]
fn typed_text_drawn_in_pieces_is_seen_on_the_screen() {
    let pieces: [&[u8]; 4] = [
        b"\x1b[2J\x1b[58;1H\xe2\x80\xba \x1b[58;3H/",
        b"\x1b[50;3H/model  switch the model\x1b[51;3H/new  a new session\x1b[58;4H",
        b"\x1b[50;3H\x1b[1m/model\x1b[0m\x1b[51;3H\x1b[K\x1b[58;4Hmodel",
        b"\x1b[58;9H fake/other",
    ];
    let typed = "/model fake/other";
    let mut p = vt100::Parser::new(60, 200, 0);
    let mut stream = String::new();
    for (i, piece) in pieces.iter().enumerate() {
        p.process(piece);
        stream.push_str(&String::from_utf8_lossy(piece));
        let last = i == pieces.len() - 1;
        assert_eq!(typed_on(p.screen(), typed), last, "after piece {i}");
    }
    assert!(!stream.contains(typed), "never contiguous in the stream");
    // The palette shows `/new` once `/` is typed: not typed yet.
    let mut p = vt100::Parser::new(60, 200, 0);
    p.process(pieces[0]);
    p.process(pieces[1]);
    assert!(p.screen().contents().contains("/new"));
    assert!(!typed_on(p.screen(), "/new"));
    p.process(b"new");
    assert!(typed_on(p.screen(), "/new"));
}

/// Where the phone on this machine dials the gateway whose folder is
/// `dir`: loopback, at the port its IPv4 addresses share. The port comes
/// from the gateway's status, not the link, whose capped `a=` (D80) may
/// carry no address on a machine without a LAN or a tailnet.
async fn addrs(dir: &std::path::Path) -> Vec<SocketAddr> {
    let st = telchar::core::remote::control::status(dir).await.unwrap();
    let a: SocketAddr = st
        .addrs
        .iter()
        .map(|a| a.parse::<SocketAddr>().unwrap())
        .find(|a| a.is_ipv4())
        .expect("an IPv4 direct address");
    vec![SocketAddr::from(([127, 0, 0, 1], a.port()))]
}

/// A phone claims the code in `l`; its response, once `answer` is typed
/// after the confirmation shows (from `from` on the screen).
async fn claim_and_answer(
    p: &mut Pairing,
    phone: &phone::Phone,
    l: &Link,
    from: usize,
    answer: &[&str],
) -> (u16, Value, usize) {
    let conn = phone
        .connect(
            &l.node_id,
            &addrs(&p.dir).await,
            telchar::core::remote::PAIR_ALPN,
        )
        .await
        .unwrap();
    let body = json!({"code": l.code, "device": {"name": "Test Phone", "platform": "ios"}});
    let claim = tokio::spawn(async move { phone::claim(&conn, &body).await.unwrap() });
    let at = p.until(from, "Check code on the phone: ").await;
    // The confirmation takes keys once it shows "Answer:".
    let at = p.until(at, "Answer: ").await;
    for a in answer {
        p.keys(a);
    }
    let r = tokio::time::timeout(WAIT, claim).await.unwrap().unwrap();
    (r.status, r.body, at)
}

fn have_pty() -> bool {
    std::path::Path::new("/dev/ptmx").exists()
}

#[tokio::test(flavor = "multi_thread")]
async fn pairing_at_a_terminal_refuses_everything_but_yes() {
    if !have_pty() {
        eprintln!("skipped: no pseudo-terminals");
        return;
    }
    let e = Env::new();
    remote_config(&e, false, "none");
    let mut p = Pairing::start(
        &e,
        &[
            "remote",
            "mobile",
            "--session",
            "ses_test1",
            "--title",
            "fix the login page",
        ],
        &[("TELCHAR_REMOTE_CONFIRM_MS", "4000")],
    );
    let phone = phone::Phone::new().await.unwrap();
    let (l, at) = p.link(0).await;
    assert_eq!(l.session.as_deref(), Some("ses_test1"));
    assert_eq!(newest_link(&p), l);
    p.keys("c");
    let at = p.until(at, "Link copied").await;
    let mut at = at;
    // n, Enter alone, Esc, `a`, `all` and `w` (D62, D81: anything else),
    // and no answer in time each refuse, and a new code shows.
    for answer in [
        &["n\r"][..],
        &["\r"],
        &["\x1b"],
        &["a\r"],
        &["all\r"],
        &["w\r"],
        &[],
    ] {
        let l = newest_link(&p);
        let (status, body, next) = claim_and_answer(&mut p, &phone, &l, at, answer).await;
        assert_eq!(status, 403, "{answer:?}: {body}");
        assert_eq!(body["error"]["code"], "pairing_refused");
        let why = if answer.is_empty() {
            "Not paired: no answer in time"
        } else {
            "Not paired: refused at the terminal"
        };
        at = p.until(next, why).await;
    }
    // The prompt showed the device, its short id and the check code, and
    // only yes or no.
    {
        let s = p.screen.lock().unwrap();
        assert!(s.contains("[y] yes   [n] no"), "{s}");
        assert!(
            !s.contains("all sessions") && !s.contains("No session"),
            "{s}"
        );
        assert!(s.contains("The phone gets this session only"), "{s}");
        let short = &phone.id()[..10];
        assert!(
            s.contains(&format!(
                "Allow \"Test Phone\" (ios, {short}) to control \"fix the login page\"?"
            )),
            "{s}"
        );
    }
    // y allows, with control of the session.
    let l = newest_link(&p);
    let (status, body, _) = claim_and_answer(&mut p, &phone, &l, at, &["y\r"]).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(
        body["grants"],
        json!([{"session": "ses_test1", "scope": "control"}])
    );
    // D80: the link carries at most three addresses, and the answer the
    // machine's full list.
    assert!(l.addrs.len() <= 3, "{:?}", l.addrs);
    let full: Vec<&str> = body["machine"]["addrs"]
        .as_array()
        .expect("machine.addrs")
        .iter()
        .map(|a| a.as_str().unwrap())
        .collect();
    assert!(
        l.addrs.iter().all(|a| full.contains(&a.as_str())),
        "{:?} in {full:?}",
        l.addrs
    );
    let check = telchar::core::remote::link::check_code(&l.code, &l.node_id, &phone.id());
    assert!(p.screen.lock().unwrap().contains(&check));
    let out = tokio::time::timeout(WAIT, p.child.wait())
        .await
        .unwrap()
        .unwrap();
    assert!(out.success());
    let devs = run(&e, &["remote", "devices", "--json"]).await;
    let devs: Value = serde_json::from_str(&devs.stdout).unwrap();
    assert_eq!(devs[0]["id"], json!(phone.id()));
    assert_eq!(devs[0]["grants"][0]["scope"], json!("control"));
    // Revoked from the command line, it's gone.
    let out = run(&e, &["remote", "revoke", &phone.id()[..10]]).await;
    assert_eq!(out.code, Some(0), "{}", out.both());
    let devs = run(&e, &["remote", "devices", "--json"]).await;
    assert_eq!(devs.stdout.trim(), "[]");
    let _ = run(&e, &["remote", "stop"]).await;
}

/// The newest link on the screen (a new one shows after each refusal,
/// before its "Not paired" note).
fn newest_link(p: &Pairing) -> Link {
    let s = p.screen.lock().unwrap().clone();
    let i = s.rfind("Link: telchar://pair?").unwrap();
    let rest = &s[i + "Link: ".len()..];
    let end = rest.find('\n').unwrap();
    Link::parse(rest[..end].trim()).unwrap()
}

/// Pair `phone` from session `session` with `/mobile`'s command (the
/// QR code, then `y`).
/// The store links the QR screen gives (D84).
const APP_STORE: &str = "https://apps.apple.com/app/id6841624451";
const GOOGLE_PLAY: &str =
    "https://play.google.com/store/apps/details?id=com.skepticdogsoftware.telchar";

/// Whether `screen` says anything about getting the app.
fn mentions_the_app(screen: &str) -> bool {
    screen.contains("No Telchar app")
        || screen.contains("apps.apple.com")
        || screen.contains("play.google.com")
}

async fn pair_from(e: &Env, phone: &phone::Phone, session: &str, args: &[&str]) {
    let mut a = vec!["remote", "mobile", "--session", session, "--title", session];
    a.extend_from_slice(args);
    let mut p = Pairing::start(e, &a, &[]);
    let (l, at) = p.link(0).await;
    assert_eq!(l.session.as_deref(), Some(session));
    // Pairing says where to get the app (D84), above the link.
    {
        let screen = p.screen.lock().unwrap();
        assert!(screen.contains("No Telchar app yet?"), "{screen}");
        assert!(screen.contains(APP_STORE), "{screen}");
        assert!(screen.contains(GOOGLE_PLAY), "{screen}");
    }
    let (status, body, _) = claim_and_answer(&mut p, phone, &l, at, &["y\r"]).await;
    assert_eq!(status, 200, "{body}");
    tokio::time::timeout(WAIT, p.child.wait())
        .await
        .unwrap()
        .unwrap();
}

/// D81: with a phone paired, `/mobile` in a session run with no terminal
/// (input piped, as an agent or a script would) refuses before sharing:
/// the phone gets no grant on that session.
#[tokio::test(flavor = "multi_thread")]
async fn sharing_with_no_terminal_refuses_and_grants_nothing() {
    if !have_pty() {
        eprintln!("skipped: no pseudo-terminals");
        return;
    }
    let e = Env::new();
    remote_config(&e, true, "none");
    let one = phone::Phone::new().await.unwrap();
    pair_from(&e, &one, "ses_a", &[]).await;
    let mut c = e.command(&["remote", "mobile", "--session", "ses_z", "--title", "z"]);
    c.env_clear()
        .envs(vars(&e))
        .stdin(std::process::Stdio::piped());
    let mut child = c.spawn().unwrap();
    {
        use tokio::io::AsyncWriteExt;
        let mut stdin = child.stdin.take().unwrap();
        let _ = stdin.write_all(b"y\n").await;
    }
    let out = crate::harness::finish(child).await;
    assert_ne!(out.code, Some(0), "{}", out.both());
    assert!(
        out.stderr.contains("needs you at a terminal"),
        "{}",
        out.both()
    );
    assert!(!out.both().contains("now shows on"), "{}", out.both());
    let devs = run(&e, &["remote", "devices", "--json"]).await;
    let devs: Value = serde_json::from_str(&devs.stdout).unwrap();
    let sessions: Vec<&str> = devs[0]["grants"]
        .as_array()
        .unwrap()
        .iter()
        .map(|g| g["session"].as_str().unwrap())
        .collect();
    assert_eq!(devs.as_array().unwrap().len(), 1, "{devs}");
    assert_eq!(sessions, ["ses_a"], "{devs}");
}

/// D81: `/mobile` in another session with phones paired shows that
/// session on every one at once, with no QR code and nothing asked on the
/// phones, and says which; `/mobile pair` shows a QR code even then. A
/// paired phone stays listed by `telchar remote devices` with its
/// sessions, and sees a shared session in its list.
#[tokio::test(flavor = "multi_thread")]
async fn mobile_in_another_session_shows_it_on_every_paired_phone() {
    if !have_pty() {
        eprintln!("skipped: no pseudo-terminals");
        return;
    }
    let e = Env::new();
    remote_config(&e, true, "none");
    let one = phone::Phone::new().await.unwrap();
    let two = phone::Phone::new().await.unwrap();
    pair_from(&e, &one, "ses_a", &[]).await;
    // `/mobile pair` in another session: a QR code, though one is paired.
    pair_from(&e, &two, "ses_b", &["--pair"]).await;
    // `/mobile` in a third: no QR code, both phones get it.
    let mut p = Pairing::start(
        &e,
        &["remote", "mobile", "--session", "ses_c", "--title", "c"],
        &[],
    );
    p.until(
        0,
        "This session now shows on \"Test Phone\" and \"Test Phone\".",
    )
    .await;
    let out = tokio::time::timeout(WAIT, p.child.wait())
        .await
        .unwrap()
        .unwrap();
    assert!(out.success());
    assert!(
        !p.screen.lock().unwrap().contains("Link: "),
        "no QR code or link"
    );
    assert!(
        !mentions_the_app(&p.screen.lock().unwrap()),
        "no store links when only showing a session (D84)"
    );
    let devs = run(&e, &["remote", "devices", "--json"]).await;
    let devs: Value = serde_json::from_str(&devs.stdout).unwrap();
    let mut grants: Vec<(String, Vec<String>)> = devs
        .as_array()
        .unwrap()
        .iter()
        .map(|d| {
            (
                d["id"].as_str().unwrap().to_string(),
                d["grants"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|g| g["session"].as_str().unwrap().to_string())
                    .collect(),
            )
        })
        .collect();
    grants.sort();
    let mut want = vec![
        (one.id(), vec!["ses_a".to_string(), "ses_c".to_string()]),
        (two.id(), vec!["ses_b".to_string(), "ses_c".to_string()]),
    ];
    want.sort();
    assert_eq!(grants, want);
    let out = run(&e, &["remote", "devices"]).await;
    assert!(out.stdout.contains("control: ses_c"), "{}", out.stdout);
    assert!(!out.stdout.contains("every session"), "{}", out.stdout);
    // Revoked, a phone is no longer told.
    let out = run(&e, &["remote", "revoke", &two.id()[..10]]).await;
    assert_eq!(out.code, Some(0), "{}", out.both());
    let mut p = Pairing::start(
        &e,
        &["remote", "mobile", "--session", "ses_d", "--title", "d"],
        &[],
    );
    p.until(0, "This session now shows on \"Test Phone\".")
        .await;
    tokio::time::timeout(WAIT, p.child.wait())
        .await
        .unwrap()
        .unwrap();
    assert!(!mentions_the_app(&p.screen.lock().unwrap()));
    let _ = run(&e, &["remote", "stop"]).await;
}

/// D81: `telchar remote pair` is gone, in every form: it's an unknown
/// command, and nothing starts or turns on. `mobile`, which `/mobile`
/// runs, isn't in the help.
#[tokio::test(flavor = "multi_thread")]
async fn remote_pair_is_gone_and_starts_nothing() {
    let e = Env::new();
    let relay = recorder().await;
    remote_config(&e, false, &relay.url);
    for args in [
        &["remote", "pair"][..],
        &["remote", "pair", "--session", "ses_1"],
        &["remote", "pair", "--all"],
        &["remote", "pair", "--watch"],
    ] {
        let out = run(&e, args).await;
        assert_eq!(out.code, Some(2), "{args:?}: {}", out.both());
        assert!(
            out.stderr.contains("unrecognized subcommand 'pair'"),
            "{args:?}: {}",
            out.both()
        );
    }
    assert_eq!(*relay.hits.lock().unwrap(), 0);
    assert!(!e.root.join("rm").join("remote.json").exists());
    let cfg = std::fs::read_to_string(e.config_dir.join("telchar.json")).unwrap();
    let cfg: Value = serde_json::from_str(&cfg).unwrap();
    assert_eq!(cfg["remote"]["enabled"], json!(false));
    let help = run(&e, &["remote", "--help"]).await;
    assert!(
        !help
            .stdout
            .lines()
            .any(|l| l.starts_with("  pair") || l.starts_with("  mobile")),
        "{}",
        help.stdout
    );
    assert!(help.stdout.contains("/mobile"), "{}", help.stdout);
}

/// Type `/mobile` in the terminal app `ui`, with a phone already paired:
/// the app's session shows on it at once (D81), with no QR code. Back in
/// the app after.
async fn mobile(ui: &mut Pairing, e: &Env) {
    // The app holds its session once it registered with the gateway.
    let dir = e.root.join("rm");
    let deadline = tokio::time::Instant::now() + WAIT;
    while telchar::core::remote::control::status(&dir)
        .await
        .is_none_or(|s| s.owners == 0)
    {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the app never registered"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    // Drawn, and reading keys: a typed key shows in the prompt.
    let from = ui.until(0, "Telchar").await;
    let from = ui.until(from, "\x1b[").await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    ui.keys("/mobile");
    let from = ui.typed("/mobile").await.max(from);
    ui.keys("\r");
    let at = ui
        .until(from, "This session now shows on \"Test Phone\".")
        .await;
    assert!(
        !ui.screen.lock().unwrap()[from..].contains("Link: "),
        "no QR code"
    );
    assert!(
        !mentions_the_app(&ui.screen.lock().unwrap()[from..]),
        "no store links (D84)"
    );
    ui.until(at, "Press Enter").await;
    ui.keys("\r");
    ui.until(at, "done").await;
}

/// A GET through the phone's connection to the gateway.
async fn phone_get(c: &phone::Connection, path: &str) -> Value {
    let r = tokio::time::timeout(WAIT, phone::request(c, "GET", path, &[], b""))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(r.status, 200, "{path}: {}", r.body);
    r.body
}

/// S7, S25: a prompt typed in the terminal reaches a paired phone exactly
/// as typed, live (`user_message`) and in the snapshot (`text`), though
/// the stored message has the mentioned skill's content in it too.
#[tokio::test(flavor = "multi_thread")]
async fn a_prompt_typed_in_the_terminal_reaches_the_phone_as_typed() {
    if !have_pty() {
        eprintln!("skipped: no pseudo-terminals");
        return;
    }
    let e = Env::new();
    let m = Model::start(Script::new().titled("Effect").then(
        "answer",
        M::tools().and(M::prompt("Use Effect")),
        Reply::text("Using it."),
    ))
    .await;
    e.config(
        &m.url,
        json!({"remote": {"enabled": true, "relay": "none"}}),
    );
    let dir = e.project.join(".telchar/skills/effect");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("SKILL.md"),
        "---\nname: effect\ndescription: The effect skill\n---\nUse Effect\n",
    )
    .unwrap();
    // A phone paired from another session; `/mobile` in the terminal
    // app shows the app's session on it (D81).
    let phone = phone::Phone::new().await.unwrap();
    let mut p = Pairing::start(
        &e,
        &["remote", "mobile", "--session", "ses_x", "--title", "x"],
        &[],
    );
    let (l, at) = p.link(0).await;
    let (status, body, _) = claim_and_answer(&mut p, &phone, &l, at, &["y\r"]).await;
    assert_eq!(status, 200, "{body}");
    tokio::time::timeout(WAIT, p.child.wait())
        .await
        .unwrap()
        .unwrap();
    let c = phone
        .connect(
            &l.node_id,
            &addrs(&e.root.join("rm")).await,
            telchar::core::remote::REMOTE_ALPN,
        )
        .await
        .unwrap();
    // The terminal app sends the prompt as it opens.
    let typed = "Use @effect here";
    let mut ui = Pairing::app(&e, &["--prompt", typed]);
    ui.until(0, "Using").await;
    mobile(&mut ui, &e).await;
    // Its session is held by the terminal app, and its turn is over.
    let deadline = tokio::time::Instant::now() + WAIT;
    let (sid, snap) = loop {
        let list = phone_get(&c, "/v1/sessions").await;
        let held = list
            .as_array()
            .into_iter()
            .flatten()
            .find(|s| s["owner"] != "closed")
            .and_then(|s| s["id"].as_str().map(str::to_string));
        if let Some(sid) = held {
            let snap = phone_get(&c, &format!("/v1/sessions/{sid}")).await;
            if snap["busy"] == json!(false)
                && snap["messages"].as_array().is_some_and(|m| m.len() >= 2)
            {
                break (sid, snap);
            }
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "no idle held session: {list}"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    let user = &snap["messages"][0];
    assert_eq!(user["role"], "user", "{snap}");
    assert_eq!(user["text"], typed, "{user}");
    assert!(
        user.to_string().contains("Use Effect"),
        "the stored parts have the skill's content: {user}"
    );
    // Live, the turn's `user_message` is the same text.
    let cursor = format!("{}:0", snap["epoch"].as_str().unwrap());
    let mut ev = tokio::time::timeout(
        WAIT,
        phone::events(&c, &format!("/v1/sessions/{sid}/events"), Some(&cursor)),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(ev.status, 200);
    let said = loop {
        let (_, v) = tokio::time::timeout(WAIT, ev.event())
            .await
            .unwrap()
            .expect("the stream is open");
        if v["type"] == "user_message" {
            break v;
        }
    };
    assert_eq!(said["text"], typed, "{said}");
    drop(ui);
    let _ = run(&e, &["remote", "stop"]).await;
}

/// Phase B (C1, C2, S9, S11): a phone sends a prompt to a real terminal
/// app; the turn runs there as the phone's (`📱 From Test Phone`), its
/// permission request shows on both, the phone's answer wins and the
/// terminal's dialog closes, and the session goes idle (C10).
#[tokio::test(flavor = "multi_thread")]
async fn a_phone_drives_the_terminal_app() {
    if !have_pty() {
        eprintln!("skipped: no pseudo-terminals");
        return;
    }
    let e = Env::new();
    let check = M::tools().and(M::prompt("run the check"));
    let m = Model::start(
        Script::new()
            .titled("Check")
            .then(
                "run",
                check.clone().and(M::step(0)),
                Reply::call(
                    "shell",
                    json!({"command": "echo CHECKED", "description": "Check"}),
                ),
            )
            .then("end", check.and(M::step(1)), Reply::text("All checked."))
            .then(
                "slow",
                M::tools().and(M::prompt("take your time")),
                Reply::text("Thinking it over").then_stall(),
            ),
    )
    .await;
    e.config(
        &m.url,
        json!({"remote": {"enabled": true, "relay": "none"},
               "permissions": [{"action": "shell", "resource": "*", "effect": "ask"}]}),
    );
    let phone = phone::Phone::new().await.unwrap();
    let mut p = Pairing::start(
        &e,
        &["remote", "mobile", "--session", "ses_x", "--title", "x"],
        &[],
    );
    let (l, at) = p.link(0).await;
    let (status, body, _) = claim_and_answer(&mut p, &phone, &l, at, &["y\r"]).await;
    assert_eq!(status, 200, "{body}");
    tokio::time::timeout(WAIT, p.child.wait())
        .await
        .unwrap()
        .unwrap();
    let c = phone
        .connect(
            &l.node_id,
            &addrs(&e.root.join("rm")).await,
            telchar::core::remote::REMOTE_ALPN,
        )
        .await
        .unwrap();
    let mut ui = Pairing::app(&e, &[]);
    mobile(&mut ui, &e).await;
    // The terminal app's session, once it's held.
    let deadline = tokio::time::Instant::now() + WAIT;
    let sid = loop {
        let list = phone_get(&c, "/v1/sessions").await;
        if let Some(s) = list
            .as_array()
            .into_iter()
            .flatten()
            .find(|s| s["owner"] == "tui")
        {
            break s["id"].as_str().unwrap().to_string();
        }
        assert!(tokio::time::Instant::now() < deadline, "not held: {list}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    let snap = phone_get(&c, &format!("/v1/sessions/{sid}")).await;
    let cursor = format!(
        "{}:{}",
        snap["epoch"].as_str().unwrap(),
        snap["events_seq"].as_u64().unwrap()
    );
    let mut ev = tokio::time::timeout(
        WAIT,
        phone::events(&c, &format!("/v1/sessions/{sid}/events"), Some(&cursor)),
    )
    .await
    .unwrap()
    .unwrap();
    let mut until = async |t: &str| -> Value {
        loop {
            let (_, v) = tokio::time::timeout(WAIT, ev.event())
                .await
                .unwrap_or_else(|_| panic!("no {t}"))
                .expect("the stream is open");
            if v["type"] == t {
                return v;
            }
        }
    };
    let post = |path: String, body: Value| {
        let c = c.clone();
        async move {
            let b = serde_json::to_vec(&body).unwrap();
            tokio::time::timeout(WAIT, phone::request(&c, "POST", &path, &[], &b))
                .await
                .unwrap()
                .unwrap()
        }
    };
    let r = post(
        format!("/v1/sessions/{sid}/messages"),
        json!({"text": "run the check", "client_id": "c1"}),
    )
    .await;
    assert_eq!(r.status, 202, "{}", r.body);
    let start = until("turn_start").await;
    assert_eq!(start["turn"], r.body["turn"]);
    assert_eq!(
        start["origin"],
        json!({"kind": "device", "name": "Test Phone"})
    );
    let said = until("user_message").await;
    assert_eq!(said["text"], "run the check");
    assert_eq!(said["client_id"], "c1");
    // Only a message from another agent says whose it is (D123).
    assert!(said.get("origin").is_none(), "{said}");
    // The emoji and the name are drawn apart: look for the name.
    let at = ui.until(0, "From Test Phone").await;
    let perm = until("permission").await;
    assert_eq!(perm["action"], "shell");
    // The terminal shows the request too.
    let at = ui.until(at, "echo CHECKED").await;
    let busy = post(format!("/v1/sessions/{sid}/messages"), json!({"text": "x"})).await;
    assert_eq!(busy.status, 409);
    let r = post(
        format!(
            "/v1/sessions/{sid}/permissions/{}",
            perm["id"].as_str().unwrap()
        ),
        json!({"reply": "once"}),
    )
    .await;
    assert_eq!(r.status, 200, "{}", r.body);
    let resolved = until("prompt_resolved").await;
    assert_eq!(
        resolved["by"],
        json!({"kind": "device", "name": "Test Phone"})
    );
    ui.until(at, "Answered on Test Phone").await;
    let done = until("done").await;
    assert!(done["error"].is_null(), "{done}");
    assert_eq!(until("session_status").await["busy"], false);
    ui.until(at, "checked.").await;
    // A turn the phone stops: a snapshot afterwards still has it, as the
    // store does, so a phone opening the session then doesn't lose it.
    let r = post(
        format!("/v1/sessions/{sid}/messages"),
        json!({"text": "take your time"}),
    )
    .await;
    assert_eq!(r.status, 202, "{}", r.body);
    until("text").await;
    let r = post(format!("/v1/sessions/{sid}/abort"), json!({})).await;
    assert_eq!(r.body["aborted"], true, "{}", r.body);
    assert_eq!(until("done").await["error"], "aborted");
    assert_eq!(until("session_status").await["busy"], false);
    let snap = phone_get(&c, &format!("/v1/sessions/{sid}")).await;
    let typed: Vec<&str> = snap["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|m| m["text"].as_str())
        .collect();
    assert_eq!(typed, ["run the check", "take your time"], "{snap}");
    assert!(snap["turn"].is_null());
    drop(ui);
    let _ = run(&e, &["remote", "stop"]).await;
}

/// A terminal app with `env`, held and watched by a paired phone, against
/// a model whose script answers `prompt`: the app, the phone's connection,
/// the session's id, its event stream from now on, and what must outlive
/// them (the model and the phone's endpoint).
async fn watched_app(
    e: &Env,
    prompt: &str,
    env: &[(&str, &str)],
) -> (
    Pairing,
    phone::Connection,
    String,
    phone::Events,
    (Model, phone::Phone),
) {
    let m = Model::start(Script::new().titled("Relayed").then(
        "answer",
        M::prompt(prompt),
        Reply::text("Done."),
    ))
    .await;
    e.config(
        &m.url,
        json!({"remote": {"enabled": true, "relay": "none"}}),
    );
    let phone = phone::Phone::new().await.unwrap();
    let mut p = Pairing::start(
        e,
        &["remote", "mobile", "--session", "ses_x", "--title", "x"],
        &[],
    );
    let (l, at) = p.link(0).await;
    let (status, body, _) = claim_and_answer(&mut p, &phone, &l, at, &["y\r"]).await;
    assert_eq!(status, 200, "{body}");
    tokio::time::timeout(WAIT, p.child.wait())
        .await
        .unwrap()
        .unwrap();
    let c = phone
        .connect(
            &l.node_id,
            &addrs(&e.root.join("rm")).await,
            telchar::core::remote::REMOTE_ALPN,
        )
        .await
        .unwrap();
    let mut env = env.to_vec();
    env.push(("TERM", "xterm-256color"));
    let mut ui = Pairing::start_on(e, &[], &env, true);
    mobile(&mut ui, e).await;
    let deadline = tokio::time::Instant::now() + WAIT;
    let sid = loop {
        let list = phone_get(&c, "/v1/sessions").await;
        if let Some(s) = list
            .as_array()
            .into_iter()
            .flatten()
            .find(|s| s["owner"] == "tui")
        {
            break s["id"].as_str().unwrap().to_string();
        }
        assert!(tokio::time::Instant::now() < deadline, "not held: {list}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    let snap = phone_get(&c, &format!("/v1/sessions/{sid}")).await;
    let cursor = format!(
        "{}:{}",
        snap["epoch"].as_str().unwrap(),
        snap["events_seq"].as_u64().unwrap()
    );
    let ev = tokio::time::timeout(
        WAIT,
        phone::events(&c, &format!("/v1/sessions/{sid}/events"), Some(&cursor)),
    )
    .await
    .unwrap()
    .unwrap();
    // The phone's endpoint and the model live as long as the test.
    (ui, c, sid, ev, (m, phone))
}

/// The next event of type `t` on `ev`.
async fn next_of(ev: &mut phone::Events, t: &str) -> Value {
    loop {
        let (_, v) = tokio::time::timeout(WAIT, ev.event())
            .await
            .unwrap_or_else(|_| panic!("no {t}"))
            .expect("the stream is open");
        if v["type"] == t {
            return v;
        }
    }
}

/// D123, through a real host: the turn a relayed message started sends a
/// `user_message` with the same `origin` as its `turn_start` and the body
/// as its text, and stored history then has that `origin` beside the body.
async fn relayed_turn_tells_the_phone(
    c: &phone::Connection,
    sid: &str,
    ev: &mut phone::Events,
    name: &str,
    body: &str,
) {
    let start = next_of(ev, "turn_start").await;
    assert_eq!(
        start["origin"],
        json!({"kind": "bus", "name": name}),
        "{start}"
    );
    let said = next_of(ev, "user_message").await;
    assert_eq!(said["origin"], start["origin"], "{said}");
    assert_eq!(said["text"], body);
    assert!(next_of(ev, "done").await["error"].is_null());
    let snap = phone_get(c, &format!("/v1/sessions/{sid}")).await;
    let users: Vec<&Value> = snap["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|m| m["role"] == "user" && m.get("text").is_some())
        .collect();
    assert_eq!(users.len(), 1, "{snap}");
    assert_eq!(users[0]["text"], body);
    assert_eq!(users[0]["origin"], start["origin"], "{snap}");
}

/// The phone's list entry for session `sid` once `ok` holds for it,
/// and every session the terminal app holds then.
async fn listed_when(
    c: &phone::Connection,
    sid: &str,
    ok: impl Fn(&Value) -> bool,
) -> (Value, Vec<String>) {
    let deadline = tokio::time::Instant::now() + WAIT;
    loop {
        let list = phone_get(c, "/v1/sessions").await;
        let all = list.as_array().cloned().unwrap_or_default();
        if let Some(s) = all.iter().find(|s| s["id"] == sid && ok(s)) {
            let held = all
                .iter()
                .filter(|s| s["owner"] == "tui")
                .filter_map(|s| s["id"].as_str().map(str::to_string))
                .collect();
            return (s.clone(), held);
        }
        assert!(tokio::time::Instant::now() < deadline, "{sid}: {list}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// #447: `/model` in a session the phone was shown on keeps its id, sent
/// or not: the phone's `config` and session list follow it to the new
/// model, and it stays the one session the terminal holds. `/new` then
/// starts one with an id of its own, and the old one is let go.
#[tokio::test(flavor = "multi_thread")]
async fn model_keeps_the_session_on_the_phone_before_and_after_a_message() {
    if !have_pty() {
        eprintln!("skipped: no pseudo-terminals");
        return;
    }
    let e = Env::new();
    // Tabs off (as under herdr): `/new` leaves this session in this tab.
    let (mut ui, c, sid, mut ev, _keep) = watched_app(&e, "say hello", &[("HERDR_ENV", "1")]).await;
    assert!(e.store().get(&sid).unwrap().is_none(), "nothing sent yet");
    let model = async |ui: &mut Pairing, ev: &mut phone::Events, spec: &str| {
        let typed = format!("/model {spec}");
        ui.keys(&typed);
        ui.typed(&typed).await;
        ui.keys("\r");
        // The screen is redrawn by differences: the phone's `config` says.
        let cfg = next_of(ev, "config").await;
        assert_eq!(cfg["model"], spec, "{cfg}");
        let (item, held) = listed_when(&c, &sid, |s| s["model"] == spec).await;
        assert_eq!(item["owner"], "tui", "{item}");
        assert_eq!(
            held,
            std::slice::from_ref(&sid),
            "the same session, held once"
        );
        let got = phone_get(&c, &format!("/v1/sessions/{sid}/config")).await;
        assert_eq!(got["model"], spec, "{got}");
    };
    // Not stored yet: the id is kept, and nothing is stored early.
    model(&mut ui, &mut ev, "fake/other").await;
    assert!(e.store().get(&sid).unwrap().is_none(), "still nothing sent");
    // An agent change rebuilds it too, on the same id.
    for agent in ["plan", "build"] {
        let typed = format!("/agent {agent}");
        ui.keys(&typed);
        ui.typed(&typed).await;
        ui.keys("\r");
        let cfg = next_of(&mut ev, "config").await;
        assert_eq!(cfg["agent"], agent, "{cfg}");
        let (item, held) = listed_when(&c, &sid, |s| s["agent"] == agent).await;
        assert_eq!(item["owner"], "tui", "{item}");
        assert_eq!(held, std::slice::from_ref(&sid), "the same session");
    }
    assert!(e.store().get(&sid).unwrap().is_none(), "still nothing sent");
    // Stored: kept as before, and the message sent goes on the same id.
    ui.keys("say hello");
    let from = ui.typed("say hello").await;
    ui.keys("\r");
    ui.until(from, "Done.").await;
    let stored = e.store().get(&sid).unwrap().expect("stored under its id");
    assert_eq!(stored.model, "fake/other");
    let deadline = tokio::time::Instant::now() + WAIT;
    while e.store().list(None, false).unwrap().len() != 1 {
        assert!(tokio::time::Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    // Let the turn end before switching again.
    listed_when(&c, &sid, |s| s["busy"] == false).await;
    model(&mut ui, &mut ev, "fake/m").await;
    assert_eq!(e.store().get(&sid).unwrap().unwrap().model, "fake/m");
    // `/new` is a new session: a new id, and the phone's is let go.
    ui.keys("/new");
    let from = ui.typed("/new").await;
    ui.keys("\r");
    ui.until(from, "new session").await;
    listed_when(&c, &sid, |s| s["owner"] != "tui").await;
    drop(ui);
    let _ = run(&e, &["remote", "stop"]).await;
}

/// #447: a session deleted elsewhere after it was stored doesn't come
/// back under its id when `/model` rebuilds it: it gets a new one, and the
/// phone's is let go.
#[tokio::test(flavor = "multi_thread")]
async fn model_after_a_delete_elsewhere_starts_a_new_session() {
    if !have_pty() {
        eprintln!("skipped: no pseudo-terminals");
        return;
    }
    let e = Env::new();
    let (mut ui, c, sid, _ev, _keep) = watched_app(&e, "say hello", &[]).await;
    ui.keys("say hello");
    let from = ui.typed("say hello").await;
    ui.keys("\r");
    ui.until(from, "Done.").await;
    listed_when(&c, &sid, |s| s["busy"] == false).await;
    assert!(e.store().get(&sid).unwrap().is_some());
    let out = run(&e, &["session", "delete", &sid]).await;
    assert!(out.stdout.contains("Deleted"), "{}", out.both());
    ui.keys("/model fake/other");
    let from = ui.typed("/model fake/other").await;
    ui.keys("\r");
    ui.until(from, "model: fake/other").await;
    let deadline = tokio::time::Instant::now() + WAIT;
    loop {
        let list = phone_get(&c, "/v1/sessions").await;
        let held = list
            .as_array()
            .into_iter()
            .flatten()
            .any(|s| s["id"] == sid.as_str() && s["owner"] == "tui");
        if !held {
            break;
        }
        assert!(tokio::time::Instant::now() < deadline, "still held: {list}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(e.store().get(&sid).unwrap().is_none(), "not brought back");
    drop(ui);
    let _ = run(&e, &["remote", "stop"]).await;
}

/// A local bus request to a terminal app the phone watches
/// (`Runner::bus_next`).
#[tokio::test(flavor = "multi_thread")]
async fn a_bus_turn_on_the_terminal_app_tells_the_phone_who_sent_it() {
    if !have_pty() {
        eprintln!("skipped: no pseudo-terminals");
        return;
    }
    let e = Env::new();
    let body = "please summarize the plan";
    let (ui, c, sid, mut ev, _m) = watched_app(&e, body, &[]).await;
    // Another of the user's sessions on this machine sends it a request.
    let sender = crate::headless::member(
        &e,
        "ses_planner",
        Some(telchar::core::bus::SessionKind::Interactive),
    )
    .await;
    // The terminal app is on the bus once the broker knows its session.
    let deadline = tokio::time::Instant::now() + WAIT;
    while !sender
        .peers()
        .await
        .unwrap_or_default()
        .iter()
        .any(|p| p.session == sid)
    {
        assert!(tokio::time::Instant::now() < deadline, "not on the bus");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    crate::headless::send(&sender, &sid, body).await;
    relayed_turn_tells_the_phone(&c, &sid, &mut ev, "ses-planner", body).await;
    drop(ui);
    let _ = run(&e, &["remote", "stop"]).await;
}

/// A tailbus request to a terminal app the phone watches
/// (`Runner::tailbus_next`), from a fake `tailbus mcp`.
#[tokio::test(flavor = "multi_thread")]
async fn a_tailbus_turn_on_the_terminal_app_tells_the_phone_who_sent_it() {
    if !have_pty() {
        eprintln!("skipped: no pseudo-terminals");
        return;
    }
    let Some(py) = crate::harness::python() else {
        return;
    };
    let e = Env::new();
    let b = crate::headless::fake_tailbus(&e, py);
    let body = "what is the status of the build";
    let bin = b.bin.to_str().unwrap().to_string();
    let (ui, c, sid, mut ev, _m) =
        watched_app(&e, body, &[("TAILBUS_AGENT", "me"), ("TAILBUS_BIN", &bin)]).await;
    // The request arrives once the phone watches: written whole, so the
    // fake never reads half of it.
    let tmp = e.root.join("inbox.tmp");
    std::fs::write(
        &tmp,
        json!([{"id": "01REQ", "kind": "request", "from": "helper@m", "to": "me@m",
                "body": body, "reply_to": null, "expects_reply": true,
                "created_at": 1, "owner": null}])
        .to_string(),
    )
    .unwrap();
    std::fs::rename(&tmp, &b.inbox).unwrap();
    relayed_turn_tells_the_phone(&c, &sid, &mut ev, "helper@m", body).await;
    drop(ui);
    let _ = run(&e, &["remote", "stop"]).await;
}

/// D113 end to end: a phone changes the terminal app's permission mode
/// with the selection change. Into auto mode at once while idle (the
/// header and `session_status` follow); a block comes as an
/// `auto_blocked` notice with the transcript's text; mid-turn a change is
/// pending until the turn ends; a mode Telchar never sets is refused.
#[tokio::test(flavor = "multi_thread")]
async fn a_phone_changes_the_terminal_apps_permission_mode() {
    if !have_pty() {
        eprintln!("skipped: no pseudo-terminals");
        return;
    }
    let e = Env::new();
    let block =
        r#"{"decision":"block","rule":"Destructive git","reason":"it rewrites shared history"}"#;
    let m = Model::start(
        Script::new()
            .titled("Modes")
            .always(
                "classifier",
                M::system("permission check of Telchar's auto mode"),
                Reply::text(block),
            )
            .then(
                "push",
                M::tools().and(M::prompt("push it")).and(M::step(0)),
                Reply::call(
                    "shell",
                    json!({"command": "git push --force origin main", "description": "Push"}),
                ),
            )
            .then(
                "after",
                M::tools().and(M::prompt("push it")).and(M::step(1)),
                Reply::text("Not pushed."),
            )
            .then(
                "slow",
                M::tools().and(M::prompt("take your time")),
                Reply::text("Thinking it over").then_stall(),
            ),
    )
    .await;
    e.config(
        &m.url,
        json!({"remote": {"enabled": true, "relay": "none"}, "autoMode": {"model": "fake/m"}}),
    );
    let phone = phone::Phone::new().await.unwrap();
    let mut p = Pairing::start(
        &e,
        &["remote", "mobile", "--session", "ses_x", "--title", "x"],
        &[],
    );
    let (l, at) = p.link(0).await;
    let (status, body, _) = claim_and_answer(&mut p, &phone, &l, at, &["y\r"]).await;
    assert_eq!(status, 200, "{body}");
    tokio::time::timeout(WAIT, p.child.wait())
        .await
        .unwrap()
        .unwrap();
    let c = phone
        .connect(
            &l.node_id,
            &addrs(&e.root.join("rm")).await,
            telchar::core::remote::REMOTE_ALPN,
        )
        .await
        .unwrap();
    let mut ui = Pairing::app(&e, &[]);
    mobile(&mut ui, &e).await;
    let deadline = tokio::time::Instant::now() + WAIT;
    let sid = loop {
        let list = phone_get(&c, "/v1/sessions").await;
        if let Some(s) = list
            .as_array()
            .into_iter()
            .flatten()
            .find(|s| s["owner"] == "tui")
        {
            break s["id"].as_str().unwrap().to_string();
        }
        assert!(tokio::time::Instant::now() < deadline, "not held: {list}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    let snap = phone_get(&c, &format!("/v1/sessions/{sid}")).await;
    let cursor = format!(
        "{}:{}",
        snap["epoch"].as_str().unwrap(),
        snap["events_seq"].as_u64().unwrap()
    );
    let mut ev = tokio::time::timeout(
        WAIT,
        phone::events(&c, &format!("/v1/sessions/{sid}/events"), Some(&cursor)),
    )
    .await
    .unwrap()
    .unwrap();
    let mut until = async |f: &dyn Fn(&Value) -> bool, what: &str| -> Value {
        loop {
            let (_, v) = tokio::time::timeout(WAIT, ev.event())
                .await
                .unwrap_or_else(|_| panic!("no {what}"))
                .expect("the stream is open");
            if f(&v) {
                return v;
            }
        }
    };
    let send = |method: &'static str, path: String, body: Value| {
        let c = c.clone();
        async move {
            let b = serde_json::to_vec(&body).unwrap();
            tokio::time::timeout(WAIT, phone::request(&c, method, &path, &[], &b))
                .await
                .unwrap()
                .unwrap()
        }
    };
    let config = format!("/v1/sessions/{sid}/config");
    let cfg = phone_get(&c, &config).await;
    assert_eq!(cfg["permission_mode"], "build", "{cfg}");
    assert_eq!(
        cfg["permission_modes"],
        json!(["build", "plan", "auto", "acceptEdits"]),
        "{cfg}"
    );
    // Modes Telchar never sets are refused, and nothing changes.
    for never in ["bypassPermissions", "dontAsk"] {
        let r = send("PUT", config.clone(), json!({"permission_mode": never})).await;
        assert_eq!(r.status, 400, "{}", r.body);
    }
    // Idle: at once.
    let r = send("PUT", config.clone(), json!({"permission_mode": "auto"})).await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(r.body["permission_mode"], "auto", "{}", r.body);
    let st = until(
        &|v| v["type"] == "session_status" && v["permission_mode"] == "auto",
        "session_status auto",
    )
    .await;
    assert_eq!(st["busy"], false);
    let at = ui.until(0, "auto mode on").await;
    // A block reaches the phone apart, with the transcript's text.
    let r = send(
        "POST",
        format!("/v1/sessions/{sid}/messages"),
        json!({"text": "push it"}),
    )
    .await;
    assert_eq!(r.status, 202, "{}", r.body);
    let n = until(
        &|v| v["type"] == "notice" && v["kind"] == "auto_blocked",
        "auto_blocked",
    )
    .await;
    assert_eq!(n["message"], "shell blocked by auto mode · Destructive git");
    assert_eq!(n["tool"], "shell");
    assert_eq!(n["rule"], "Destructive git");
    assert_eq!(n["reason"], "it rewrites shared history");
    let at = ui.until(at, "shell blocked by auto mode").await;
    until(&|v| v["type"] == "done", "done").await;
    // Mid-turn: pending until the turn ends.
    let r = send(
        "POST",
        format!("/v1/sessions/{sid}/messages"),
        json!({"text": "take your time"}),
    )
    .await;
    assert_eq!(r.status, 202, "{}", r.body);
    until(&|v| v["type"] == "text", "text").await;
    // Leaving auto mode mid-turn applies at once, as Shift+Tab does.
    let r = send("PUT", config.clone(), json!({"permission_mode": "build"})).await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(r.body["permission_mode"], "build", "at once: {}", r.body);
    assert!(r.body["pending"].is_null(), "{}", r.body);
    let st = until(
        &|v| v["type"] == "session_status" && v["permission_mode"] == "build",
        "session_status build",
    )
    .await;
    assert_eq!(st["busy"], true, "mid-turn");
    let at = ui.until(at, "build mode on").await;
    // Into Plan switches the agent: pending until the turn ends (an abort
    // included).
    let r = send("PUT", config.clone(), json!({"permission_mode": "plan"})).await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(r.body["permission_mode"], "build", "not yet: {}", r.body);
    assert_eq!(r.body["pending"]["permission_mode"], "plan", "{}", r.body);
    let r = send("POST", format!("/v1/sessions/{sid}/abort"), json!({})).await;
    assert_eq!(r.body["aborted"], true, "{}", r.body);
    until(
        &|v| v["type"] == "session_status" && v["permission_mode"] == "plan",
        "session_status plan",
    )
    .await;
    ui.until(at, "plan mode on").await;
    let cfg = phone_get(&c, &config).await;
    assert_eq!(cfg["permission_mode"], "plan", "{cfg}");
    assert!(cfg["pending"].is_null(), "{cfg}");
    // An agent that disagrees with the mode is refused, and nothing changes.
    let r = send(
        "PUT",
        config.clone(),
        json!({"agent": "plan", "permission_mode": "build"}),
    )
    .await;
    assert_eq!(r.status, 400, "{}", r.body);
    let cfg = phone_get(&c, &config).await;
    assert_eq!(cfg["permission_mode"], "plan", "{cfg}");
    drop(ui);
    let _ = run(&e, &["remote", "stop"]).await;
}

/// D113: auto mode a session can't enter (no classifier model for its
/// provider) is refused to a phone with why, and the mode stays.
#[tokio::test(flavor = "multi_thread")]
async fn a_phone_asking_for_unavailable_auto_mode_is_told_why() {
    if !have_pty() {
        eprintln!("skipped: no pseudo-terminals");
        return;
    }
    let e = Env::new();
    let m = Model::start(Script::new().titled("Modes")).await;
    e.config(
        &m.url,
        json!({"remote": {"enabled": true, "relay": "none"}}),
    );
    let phone = phone::Phone::new().await.unwrap();
    let mut p = Pairing::start(
        &e,
        &["remote", "mobile", "--session", "ses_x", "--title", "x"],
        &[],
    );
    let (l, at) = p.link(0).await;
    let (status, body, _) = claim_and_answer(&mut p, &phone, &l, at, &["y\r"]).await;
    assert_eq!(status, 200, "{body}");
    tokio::time::timeout(WAIT, p.child.wait())
        .await
        .unwrap()
        .unwrap();
    let c = phone
        .connect(
            &l.node_id,
            &addrs(&e.root.join("rm")).await,
            telchar::core::remote::REMOTE_ALPN,
        )
        .await
        .unwrap();
    let mut ui = Pairing::app(&e, &[]);
    mobile(&mut ui, &e).await;
    let deadline = tokio::time::Instant::now() + WAIT;
    let sid = loop {
        let list = phone_get(&c, "/v1/sessions").await;
        if let Some(s) = list
            .as_array()
            .into_iter()
            .flatten()
            .find(|s| s["owner"] == "tui")
        {
            break s["id"].as_str().unwrap().to_string();
        }
        assert!(tokio::time::Instant::now() < deadline, "not held: {list}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    let config = format!("/v1/sessions/{sid}/config");
    let cfg = phone_get(&c, &config).await;
    assert_eq!(
        cfg["permission_modes"],
        json!(["build", "plan", "acceptEdits"]),
        "{cfg}"
    );
    let b = serde_json::to_vec(&json!({"permission_mode": "auto"})).unwrap();
    let r = tokio::time::timeout(WAIT, phone::request(&c, "PUT", &config, &[], &b))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(r.status, 409, "{}", r.body);
    assert_eq!(r.body["error"]["code"], "mode_unavailable", "{}", r.body);
    assert!(
        r.body["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .contains("auto mode needs a classifier model"),
        "{}",
        r.body
    );
    let cfg = phone_get(&c, &config).await;
    assert_eq!(cfg["permission_mode"], "build", "{cfg}");
    drop(ui);
    let _ = run(&e, &["remote", "stop"]).await;
}

/// D113 review fix: a PUT with a model and auto mode is checked whole
/// before anything changes: auto mode the chosen model can't classify for
/// is refused, and the model stays as it was.
#[tokio::test(flavor = "multi_thread")]
async fn a_phone_change_of_model_and_mode_is_checked_before_anything_changes() {
    if !have_pty() {
        eprintln!("skipped: no pseudo-terminals");
        return;
    }
    let e = Env::new();
    let m = Model::start(Script::new().titled("Modes")).await;
    let provider = |url: &str| {
        json!({
            "protocol": "openai-chat", "local": false,
            "settings": {"baseURL": url, "apiKey": "test-key"},
            "models": {"m": {"limit": {"context": 100000}}}
        })
    };
    // The session's model classifies for itself (a tested provider's
    // name); the other model can't, and no autoMode.model is set.
    e.config(
        &m.url,
        json!({
            "remote": {"enabled": true, "relay": "none"},
            "model": "anthropic/m",
            "providers": {"anthropic": provider(&m.url), "fake": provider(&m.url)}
        }),
    );
    let phone = phone::Phone::new().await.unwrap();
    let mut p = Pairing::start(
        &e,
        &["remote", "mobile", "--session", "ses_x", "--title", "x"],
        &[],
    );
    let (l, at) = p.link(0).await;
    let (status, body, _) = claim_and_answer(&mut p, &phone, &l, at, &["y\r"]).await;
    assert_eq!(status, 200, "{body}");
    tokio::time::timeout(WAIT, p.child.wait())
        .await
        .unwrap()
        .unwrap();
    let c = phone
        .connect(
            &l.node_id,
            &addrs(&e.root.join("rm")).await,
            telchar::core::remote::REMOTE_ALPN,
        )
        .await
        .unwrap();
    let mut ui = Pairing::app(&e, &[]);
    mobile(&mut ui, &e).await;
    let deadline = tokio::time::Instant::now() + WAIT;
    let sid = loop {
        let list = phone_get(&c, "/v1/sessions").await;
        if let Some(s) = list
            .as_array()
            .into_iter()
            .flatten()
            .find(|s| s["owner"] == "tui")
        {
            break s["id"].as_str().unwrap().to_string();
        }
        assert!(tokio::time::Instant::now() < deadline, "not held: {list}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    let config = format!("/v1/sessions/{sid}/config");
    let cfg = phone_get(&c, &config).await;
    assert_eq!(cfg["model"], "anthropic/m", "{cfg}");
    assert!(
        cfg["permission_modes"]
            .as_array()
            .unwrap()
            .contains(&json!("auto")),
        "{cfg}"
    );
    let b = serde_json::to_vec(&json!({"model": "fake/m", "permission_mode": "auto"})).unwrap();
    let r = tokio::time::timeout(WAIT, phone::request(&c, "PUT", &config, &[], &b))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(r.status, 409, "{}", r.body);
    assert_eq!(r.body["error"]["code"], "mode_unavailable", "{}", r.body);
    let cfg = phone_get(&c, &config).await;
    assert_eq!(cfg["model"], "anthropic/m", "nothing changed: {cfg}");
    assert_eq!(cfg["permission_mode"], "build", "{cfg}");
    assert!(cfg["pending"].is_null(), "{cfg}");
    drop(ui);
    let _ = run(&e, &["remote", "stop"]).await;
}

/// D51 end to end: a phone uploads a photo to a session the terminal app
/// holds and sends it with a message; the terminal shows it under the
/// phone's text, the stream's `user_message` lists it without its data,
/// and the scripted model gets the image after the text.
#[tokio::test(flavor = "multi_thread")]
async fn a_phones_photo_reaches_the_model() {
    if !have_pty() {
        eprintln!("skipped: no pseudo-terminals");
        return;
    }
    const PIXEL: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";
    let e = Env::new();
    let m = Model::start(Script::new().titled("Photo").then(
        "look",
        M::tools().and(M::f(|b| b.to_string().contains("look at the photo"))),
        Reply::text("A single dot."),
    ))
    .await;
    e.config(
        &m.url,
        json!({"remote": {"enabled": true, "relay": "none"}}),
    );
    let phone = phone::Phone::new().await.unwrap();
    let mut p = Pairing::start(
        &e,
        &["remote", "mobile", "--session", "ses_x", "--title", "x"],
        &[],
    );
    let (l, at) = p.link(0).await;
    let (status, body, _) = claim_and_answer(&mut p, &phone, &l, at, &["y\r"]).await;
    assert_eq!(status, 200, "{body}");
    tokio::time::timeout(WAIT, p.child.wait())
        .await
        .unwrap()
        .unwrap();
    let c = phone
        .connect(
            &l.node_id,
            &addrs(&e.root.join("rm")).await,
            telchar::core::remote::REMOTE_ALPN,
        )
        .await
        .unwrap();
    let mut ui = Pairing::app(&e, &[]);
    mobile(&mut ui, &e).await;
    let deadline = tokio::time::Instant::now() + WAIT;
    let sid = loop {
        let list = phone_get(&c, "/v1/sessions").await;
        if let Some(s) = list
            .as_array()
            .into_iter()
            .flatten()
            .find(|s| s["owner"] == "tui")
        {
            break s["id"].as_str().unwrap().to_string();
        }
        assert!(tokio::time::Instant::now() < deadline, "not held: {list}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    let snap = phone_get(&c, &format!("/v1/sessions/{sid}")).await;
    let cursor = format!(
        "{}:{}",
        snap["epoch"].as_str().unwrap(),
        snap["events_seq"].as_u64().unwrap()
    );
    let mut ev = tokio::time::timeout(
        WAIT,
        phone::events(&c, &format!("/v1/sessions/{sid}/events"), Some(&cursor)),
    )
    .await
    .unwrap()
    .unwrap();
    let png = telchar::core::media::unbase64(PIXEL).unwrap();
    let up = tokio::time::timeout(
        WAIT,
        phone::request(
            &c,
            "POST",
            &format!("/v1/sessions/{sid}/attachments?name=dot.png"),
            &[],
            &png,
        ),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(up.status, 200, "{}", up.body);
    let b = serde_json::to_vec(
        &json!({"text": "look at the photo", "attachments": [{"id": up.body["id"]}]}),
    )
    .unwrap();
    let r = tokio::time::timeout(
        WAIT,
        phone::request(&c, "POST", &format!("/v1/sessions/{sid}/messages"), &[], &b),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(r.status, 202, "{}", r.body);
    let said = loop {
        let (_, v) = tokio::time::timeout(WAIT, ev.event())
            .await
            .unwrap()
            .expect("the stream is open");
        if v["type"] == "user_message" {
            break v;
        }
    };
    assert_eq!(said["attachments"][0]["name"], "dot.png");
    assert!(said["attachments"][0].get("data").is_none());
    // Words are drawn apart: look for the photo's name, then the answer.
    let at = ui.until(0, "dot.png,").await;
    ui.until(at, "single").await;
    let asked = m.by("look");
    assert_eq!(asked.len(), 1);
    let sent = asked[0].to_string();
    assert!(
        sent.contains(&format!("data:image/png;base64,{PIXEL}")),
        "the model got the photo: {sent}"
    );
    drop(ui);
    let _ = run(&e, &["remote", "stop"]).await;
}

/// D52 end to end: a phone's message makes the terminal app's model write
/// a file; the phone undoes the turn (the file goes, the stream gets
/// `reset history`, the terminal says so), redoes it (the file is back),
/// and its diff shows the change; undo while a turn runs is busy.
#[tokio::test(flavor = "multi_thread")]
async fn a_phone_undoes_and_redoes_a_turn_in_the_terminal_app() {
    if !have_pty() {
        eprintln!("skipped: no pseudo-terminals");
        return;
    }
    let e = Env::new();
    let ask = M::tools().and(M::prompt("write the note"));
    let m = Model::start(
        Script::new()
            .titled("Note")
            .then(
                "write",
                ask.clone().and(M::step(0)),
                Reply::call("write", json!({"path": "note.txt", "content": "hello\n"})),
            )
            .then("done", ask.and(M::step(1)), Reply::text("Wrote it.")),
    )
    .await;
    e.config(
        &m.url,
        json!({"remote": {"enabled": true, "relay": "none"}}),
    );
    let phone = phone::Phone::new().await.unwrap();
    let mut p = Pairing::start(
        &e,
        &["remote", "mobile", "--session", "ses_x", "--title", "x"],
        &[],
    );
    let (l, at) = p.link(0).await;
    let (status, body, _) = claim_and_answer(&mut p, &phone, &l, at, &["y\r"]).await;
    assert_eq!(status, 200, "{body}");
    tokio::time::timeout(WAIT, p.child.wait())
        .await
        .unwrap()
        .unwrap();
    let c = phone
        .connect(
            &l.node_id,
            &addrs(&e.root.join("rm")).await,
            telchar::core::remote::REMOTE_ALPN,
        )
        .await
        .unwrap();
    let mut ui = Pairing::app(&e, &[]);
    mobile(&mut ui, &e).await;
    let deadline = tokio::time::Instant::now() + WAIT;
    let sid = loop {
        let list = phone_get(&c, "/v1/sessions").await;
        if let Some(s) = list
            .as_array()
            .into_iter()
            .flatten()
            .find(|s| s["owner"] == "tui")
        {
            break s["id"].as_str().unwrap().to_string();
        }
        assert!(tokio::time::Instant::now() < deadline, "not held: {list}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    let snap = phone_get(&c, &format!("/v1/sessions/{sid}")).await;
    let cursor = format!(
        "{}:{}",
        snap["epoch"].as_str().unwrap(),
        snap["events_seq"].as_u64().unwrap()
    );
    let mut ev = tokio::time::timeout(
        WAIT,
        phone::events(&c, &format!("/v1/sessions/{sid}/events"), Some(&cursor)),
    )
    .await
    .unwrap()
    .unwrap();
    let mut until = async |t: &str| -> Value {
        loop {
            let (_, v) = tokio::time::timeout(WAIT, ev.event())
                .await
                .unwrap_or_else(|_| panic!("no {t}"))
                .expect("the stream is open");
            if v["type"] == t {
                return v;
            }
        }
    };
    let post = |path: String| {
        let c = c.clone();
        async move {
            tokio::time::timeout(WAIT, phone::request(&c, "POST", &path, &[], b""))
                .await
                .unwrap()
                .unwrap()
        }
    };
    let b = serde_json::to_vec(&json!({"text": "write the note"})).unwrap();
    let r = tokio::time::timeout(
        WAIT,
        phone::request(&c, "POST", &format!("/v1/sessions/{sid}/messages"), &[], &b),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(r.status, 202, "{}", r.body);
    until("session_status").await;
    let note = e.project.join("note.txt");
    assert!(note.exists());
    let d = phone_get(&c, &format!("/v1/sessions/{sid}/diff")).await;
    assert_eq!(
        d["files"],
        json!([{"path": "note.txt", "status": "added"}]),
        "{d}"
    );
    assert!(d["diff"].as_str().unwrap().contains("+hello"));
    let r = post(format!("/v1/sessions/{sid}/undo")).await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(r.body, json!({"done": true, "files": ["note.txt"]}));
    assert!(!note.exists(), "undone");
    assert_eq!(until("reset").await["reason"], "history");
    ui.until(0, "undid").await;
    let r = post(format!("/v1/sessions/{sid}/redo")).await;
    assert_eq!(r.body["done"], true, "{}", r.body);
    assert!(note.exists(), "redone");
    assert_eq!(until("reset").await["reason"], "history");
    drop(ui);
    let _ = run(&e, &["remote", "stop"]).await;
}

/// D61, through the real binary's TUI: a phone sends a photo with no text.
/// The terminal shows `📱 From <device>` and the photo's line; the scripted
/// model gets a user message of the image alone (no text block, none made
/// up) and no title request; the phone then loads the session with
/// `?media=meta`, which describes the photo without its data, and fetches
/// it by its `ref`: the same bytes the model got.
#[tokio::test(flavor = "multi_thread")]
async fn a_phones_photo_without_text_is_loaded_light_and_fetched() {
    if !have_pty() {
        eprintln!("skipped: no pseudo-terminals");
        return;
    }
    const PIXEL: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";
    let url = format!("data:image/png;base64,{PIXEL}");
    let alone = json!([{"type": "image_url", "image_url": {"url": url}}]);
    let want = alone.clone();
    let e = Env::new();
    let m = Model::start(Script::new().titled("Photo").then(
        "photo",
        M::tools().and(M::f(move |b| {
            b["messages"]
                .as_array()
                .and_then(|m| m.last())
                .is_some_and(|m| m["role"] == "user" && m["content"] == want)
        })),
        Reply::text("A lone dot."),
    ))
    .await;
    e.config(
        &m.url,
        json!({"remote": {"enabled": true, "relay": "none"}}),
    );
    let phone = phone::Phone::new().await.unwrap();
    let mut p = Pairing::start(
        &e,
        &["remote", "mobile", "--session", "ses_x", "--title", "x"],
        &[],
    );
    let (l, at) = p.link(0).await;
    let (status, body, _) = claim_and_answer(&mut p, &phone, &l, at, &["y\r"]).await;
    assert_eq!(status, 200, "{body}");
    tokio::time::timeout(WAIT, p.child.wait())
        .await
        .unwrap()
        .unwrap();
    let c = phone
        .connect(
            &l.node_id,
            &addrs(&e.root.join("rm")).await,
            telchar::core::remote::REMOTE_ALPN,
        )
        .await
        .unwrap();
    let mut ui = Pairing::app(&e, &[]);
    mobile(&mut ui, &e).await;
    let deadline = tokio::time::Instant::now() + WAIT;
    let sid = loop {
        let list = phone_get(&c, "/v1/sessions").await;
        if let Some(s) = list
            .as_array()
            .into_iter()
            .flatten()
            .find(|s| s["owner"] == "tui")
        {
            break s["id"].as_str().unwrap().to_string();
        }
        assert!(tokio::time::Instant::now() < deadline, "not held: {list}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    let features = phone_get(&c, "/v1/machine").await;
    assert!(features["features"]
        .as_array()
        .unwrap()
        .contains(&json!("media_meta")));
    let snap = phone_get(&c, &format!("/v1/sessions/{sid}")).await;
    let cursor = format!(
        "{}:{}",
        snap["epoch"].as_str().unwrap(),
        snap["events_seq"].as_u64().unwrap()
    );
    let mut ev = tokio::time::timeout(
        WAIT,
        phone::events(&c, &format!("/v1/sessions/{sid}/events"), Some(&cursor)),
    )
    .await
    .unwrap()
    .unwrap();
    let png = telchar::core::media::unbase64(PIXEL).unwrap();
    let up = tokio::time::timeout(
        WAIT,
        phone::request(
            &c,
            "POST",
            &format!("/v1/sessions/{sid}/attachments?name=dot.png"),
            &[],
            &png,
        ),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(up.status, 200, "{}", up.body);
    let b = serde_json::to_vec(&json!({"attachments": [{"id": up.body["id"]}]})).unwrap();
    let r = tokio::time::timeout(
        WAIT,
        phone::request(&c, "POST", &format!("/v1/sessions/{sid}/messages"), &[], &b),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(r.status, 202, "{}", r.body);
    let mut said = None;
    loop {
        let (_, v) = tokio::time::timeout(WAIT, ev.event())
            .await
            .unwrap()
            .expect("the stream is open");
        if v["type"] == "user_message" {
            said = Some(v.clone());
        }
        if v["type"] == "session_status" && v["busy"] == false && said.is_some() {
            break;
        }
    }
    let said = said.unwrap();
    assert_eq!(said["text"], "", "nothing made up");
    assert_eq!(said["attachments"][0]["name"], "dot.png");
    // `📱 From Test Phone`, then the photo's line on the next row: no
    // empty line for the text it didn't have.
    let from = ui.until(0, "From Test Phone").await;
    let at = ui.until(from, "[Photo dot.png,").await;
    {
        let screen = ui.screen.lock().unwrap();
        // The row of the last cursor move (`ESC[<row>;<col>H`) before `end`.
        let row = |end: usize| -> u32 {
            let mut s = &screen[..end];
            loop {
                let i = s.rfind("\x1b[").unwrap();
                let rest = &screen[i + 2..];
                let n = rest
                    .find(|c: char| !c.is_ascii_digit() && c != ';')
                    .unwrap();
                if rest[n..].starts_with('H') {
                    if let Some((r, _)) = rest[..n].split_once(';') {
                        if let Ok(r) = r.parse() {
                            return r;
                        }
                    }
                }
                s = &screen[..i];
            }
        };
        let photo = at - "[Photo dot.png,".len();
        assert_eq!(row(photo), row(from) + 1, "{:?}", &screen[from - 40..at]);
    }
    ui.until(at, "lone").await;
    assert_eq!(m.by("photo").len(), 1, "the model got the image alone");
    assert!(m.unmatched().is_empty(), "{:?}", m.unmatched());
    assert!(m.by("title").is_empty(), "no title from no text");
    // Light: the photo described, without its data, and fetched by ref.
    let light = phone_get(&c, &format!("/v1/sessions/{sid}?media=meta")).await;
    assert!(!light.to_string().contains(PIXEL), "no data: {light}");
    let msg = light["messages"]
        .as_array()
        .unwrap()
        .iter()
        .rev()
        .find(|m| m["role"] == "user" && m["text"] == "")
        .unwrap_or_else(|| panic!("the photo's message: {light}"));
    let parts = msg["parts"].as_array().unwrap();
    assert_eq!(parts.len(), 1, "the photo alone, no text part: {msg}");
    let d = &parts[0]["data"];
    assert_eq!(
        (d["type"].clone(), d["name"].clone(), d["bytes"].clone()),
        (json!("image/png"), json!("dot.png"), json!(png.len()))
    );
    assert_eq!(
        (d["width"].clone(), d["height"].clone()),
        (json!(1), json!(1))
    );
    let got = tokio::time::timeout(
        WAIT,
        phone::fetch(
            &c,
            &format!("/v1/sessions/{sid}/media/{}", d["ref"].as_str().unwrap()),
        ),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(got.status, 200);
    assert_eq!(got.header("content-type"), Some("image/png"));
    assert_eq!(got.body, png, "the bytes the model got");
    drop(ui);
    let _ = run(&e, &["remote", "stop"]).await;
}

/// D63 end to end, through the real binary's TUI: a phone follows in low
/// detail while the model reads a long file. Its stream has no output or
/// reasoning events and a cut `tool_end` that says how much there is; the
/// whole result comes from the output route, page by page, and is what
/// the full snapshot has; a limited low snapshot carries the newest
/// messages only, with the result cut the same way. D64: a second stream
/// of the same turn, framed, carries the same events in far fewer bytes,
/// and the output's pages come coded when asked.
#[tokio::test(flavor = "multi_thread")]
async fn a_phone_follows_in_low_detail_and_fetches_a_calls_output() {
    if !have_pty() {
        eprintln!("skipped: no pseudo-terminals");
        return;
    }
    let e = Env::new();
    let rows: String = (0..3000).map(|i| format!("row {i:04} é\n")).collect();
    std::fs::write(e.project.join("big.txt"), &rows).unwrap();
    let ask = M::tools().and(M::prompt("read the log"));
    let m = Model::start(
        Script::new()
            .titled("Log")
            .then(
                "read",
                ask.clone().and(M::step(0)),
                Reply::call("read", json!({"path": "big.txt"})),
            )
            .then("done", ask.and(M::step(1)), Reply::text("Read it.")),
    )
    .await;
    e.config(
        &m.url,
        json!({"remote": {"enabled": true, "relay": "none"}}),
    );
    let phone = phone::Phone::new().await.unwrap();
    let mut p = Pairing::start(
        &e,
        &["remote", "mobile", "--session", "ses_x", "--title", "x"],
        &[],
    );
    let (l, at) = p.link(0).await;
    let (status, body, _) = claim_and_answer(&mut p, &phone, &l, at, &["y\r"]).await;
    assert_eq!(status, 200, "{body}");
    tokio::time::timeout(WAIT, p.child.wait())
        .await
        .unwrap()
        .unwrap();
    let c = phone
        .connect(
            &l.node_id,
            &addrs(&e.root.join("rm")).await,
            telchar::core::remote::REMOTE_ALPN,
        )
        .await
        .unwrap();
    let mut ui = Pairing::app(&e, &[]);
    mobile(&mut ui, &e).await;
    let deadline = tokio::time::Instant::now() + WAIT;
    let sid = loop {
        let list = phone_get(&c, "/v1/sessions").await;
        if let Some(s) = list
            .as_array()
            .into_iter()
            .flatten()
            .find(|s| s["owner"] == "tui")
        {
            break s["id"].as_str().unwrap().to_string();
        }
        assert!(tokio::time::Instant::now() < deadline, "not held: {list}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    let features = phone_get(&c, "/v1/machine").await["features"].clone();
    for f in ["detail_low", "tool_output", "snapshot_limit", "compression"] {
        assert!(
            features.as_array().unwrap().contains(&json!(f)),
            "{features}"
        );
    }
    // The state alone, then the stream from its cursor, both in low detail.
    let snap = phone_get(&c, &format!("/v1/sessions/{sid}?limit=0&detail=low")).await;
    assert_eq!(snap["messages"], json!([]));
    let cursor = format!(
        "{}:{}",
        snap["epoch"].as_str().unwrap(),
        snap["events_seq"].as_u64().unwrap()
    );
    let mut ev = tokio::time::timeout(
        WAIT,
        phone::events(
            &c,
            &format!("/v1/sessions/{sid}/events?detail=low"),
            Some(&cursor),
        ),
    )
    .await
    .unwrap()
    .unwrap();
    let mut framed = tokio::time::timeout(
        WAIT,
        phone::frames(
            &c,
            &format!("/v1/sessions/{sid}/events?detail=low"),
            Some(&cursor),
        ),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(
        framed.content_type,
        telchar::core::remote::frames::MEDIA_TYPE
    );
    let b = serde_json::to_vec(&json!({"text": "read the log"})).unwrap();
    let r = tokio::time::timeout(
        WAIT,
        phone::request(&c, "POST", &format!("/v1/sessions/{sid}/messages"), &[], &b),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(r.status, 202, "{}", r.body);
    let mut got: Vec<Value> = vec![];
    loop {
        let (_, v) = tokio::time::timeout(WAIT, ev.event())
            .await
            .expect("an event in time")
            .expect("the stream is open");
        let idle = v["type"] == "session_status";
        got.push(v);
        if idle {
            break;
        }
    }
    let kinds: Vec<&str> = got.iter().map(|v| v["type"].as_str().unwrap()).collect();
    for left_out in ["tool_output", "tool_progress", "reasoning"] {
        assert!(!kinds.contains(&left_out), "{kinds:?}");
    }
    let mut prev = 0;
    for v in &got {
        let seq = v["seq"].as_u64().unwrap();
        assert!(seq > prev, "{kinds:?}");
        prev = seq;
    }
    let end = got.iter().find(|v| v["type"] == "tool_end").unwrap();
    let short = end["output"].as_str().unwrap();
    let full_bytes = end["full_bytes"].as_u64().unwrap() as usize;
    assert_eq!(end["truncated"], json!(true), "{end}");
    assert!(
        full_bytes > rows.len() / 2 && short.len() < 4300,
        "{full_bytes}, {}",
        short.len()
    );
    assert!(short.contains(" bytes not sent]\n"), "{short}");
    assert!(
        short.contains("row 0000") && !short.contains("row 0100"),
        "{short}"
    );
    let text: String = got
        .iter()
        .filter(|v| v["type"] == "text")
        .map(|v| v["delta"].as_str().unwrap())
        .collect();
    assert_eq!(text, "Read it.");
    ui.until(0, "Read a file").await;
    // The framed stream: the same events (text may be merged at other
    // moments), for far fewer bytes.
    let mut same: Vec<Value> = vec![];
    loop {
        let (id, v) = tokio::time::timeout(WAIT, framed.event())
            .await
            .expect("a frame in time")
            .expect("the framed stream is open");
        assert_eq!(
            id,
            Some(format!("{}:{}", v["epoch"].as_str().unwrap(), v["seq"]))
        );
        let idle = v["type"] == "session_status";
        same.push(v);
        if idle {
            break;
        }
    }
    assert!(framed.refused.is_none());
    let rest = |evs: &[Value]| -> Vec<Value> {
        evs.iter()
            .filter(|v| v["type"] != "text")
            .cloned()
            .collect()
    };
    assert_eq!(rest(&same), rest(&got));
    let said: String = same
        .iter()
        .filter(|v| v["type"] == "text")
        .map(|v| v["delta"].as_str().unwrap())
        .collect();
    assert_eq!(said, "Read it.");
    assert!(
        framed.received * 2 < ev.received,
        "{} of {}",
        framed.received,
        ev.received
    );
    // The whole result, in pages.
    let call = end["id"].as_str().unwrap();
    let (mut whole, mut offset, mut pages) = (String::new(), 0u64, 0);
    loop {
        let page = phone_get(
            &c,
            &format!("/v1/sessions/{sid}/tools/{call}/output?offset={offset}"),
        )
        .await;
        assert_eq!(
            (page["running"].clone(), page["error"].clone()),
            (json!(false), json!(false))
        );
        whole.push_str(page["output"].as_str().unwrap());
        offset = page["next"].as_u64().unwrap();
        pages += 1;
        if page["more"] == json!(false) {
            break;
        }
    }
    assert_eq!(whole.len(), full_bytes);
    assert!(whole.contains("row 0100") && whole.contains("row 0999"));
    // A page, coded: the same JSON in a fraction of the bytes.
    let page = format!("/v1/sessions/{sid}/tools/{call}/output");
    let plain = phone::fetch(&c, &page).await.unwrap();
    let coded = phone::fetch_with(&c, &page, &[("accept-encoding", "zstd, gzip")])
        .await
        .unwrap();
    assert_eq!(plain.header("content-encoding"), None);
    assert_eq!(coded.header("content-encoding"), Some("zstd"));
    assert!(coded.body.len() * 4 < plain.body.len());
    assert_eq!(
        telchar::core::remote::frames::decode(&coded.body, "zstd", 1 << 20).unwrap(),
        plain.body
    );
    assert_eq!(pages, full_bytes.div_ceil(64 * 1024));
    // It's what the full snapshot has, and the low one has it cut.
    let result = |snap: &Value| -> Value {
        snap["messages"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|m| m["parts"].as_array().unwrap().clone())
            .find(|p| p["type"] == "tool_result")
            .unwrap_or_else(|| panic!("a result in {snap}"))["data"]
            .clone()
    };
    let full = phone_get(&c, &format!("/v1/sessions/{sid}")).await;
    assert_eq!(result(&full)["content"], json!(whole));
    let n = full["messages"].as_array().unwrap().len();
    let low = phone_get(
        &c,
        &format!("/v1/sessions/{sid}?detail=low&limit={}", n - 1),
    )
    .await;
    assert_eq!(low["messages"].as_array().unwrap().len(), n - 1);
    assert_eq!(low["more"], json!(true));
    assert_eq!(
        (low["epoch"].clone(), low["events_seq"].clone()),
        (full["epoch"].clone(), full["events_seq"].clone())
    );
    let cut = result(&low);
    assert_eq!(cut["content"], json!(short));
    assert_eq!(
        (cut["truncated"].clone(), cut["full_bytes"].clone()),
        (json!(true), json!(full_bytes))
    );
    assert!(low.to_string().len() * 3 < full.to_string().len());
    drop(ui);
    let _ = run(&e, &["remote", "stop"]).await;
}

// D85: every /mobile starts the gateway, however the last one ended, and
// a session brings back one that dies while phones are paired.

/// The gateway's registration in `e`'s world, if it has one.
fn registration(e: &Env) -> Option<telchar::core::remote::control::Registration> {
    telchar::core::remote::control::read_registration(&e.root.join("rm")).ok()
}

/// Kill the running gateway outright, as a crash would: its registration
/// and socket stay behind. Its pid.
async fn kill_gateway(e: &Env) -> u32 {
    let dir = e.root.join("rm");
    let pid = telchar::core::remote::control::status(&dir)
        .await
        .expect("a gateway runs")
        .pid;
    // SAFETY: a plain kill of the gateway this test started.
    unsafe { libc::kill(pid as i32, libc::SIGKILL) };
    let deadline = tokio::time::Instant::now() + WAIT;
    while telchar::core::remote::control::status(&dir).await.is_some() {
        assert!(tokio::time::Instant::now() < deadline, "it didn't die");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    pid
}

/// Wait until a gateway other than `old` answers; its pid.
async fn running_again(e: &Env, old: u32) -> u32 {
    let dir = e.root.join("rm");
    let deadline = tokio::time::Instant::now() + WAIT;
    loop {
        if let Some(s) = telchar::core::remote::control::status(&dir).await {
            if s.pid != old {
                return s.pid;
            }
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "no gateway came back"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// `/mobile` in `session` with a phone paired: it shows there at once.
async fn share(e: &Env, session: &str) {
    let mut p = Pairing::start(
        e,
        &["remote", "mobile", "--session", session, "--title", session],
        &[],
    );
    p.until(0, "This session now shows on").await;
    let st = tokio::time::timeout(WAIT, p.child.wait())
        .await
        .unwrap()
        .unwrap();
    assert!(st.success());
}

/// D85: a gateway that died and left its registration and socket behind
/// is started again by `/mobile` on each path: showing a session (a phone
/// paired) and `/mobile pair`.
#[tokio::test(flavor = "multi_thread")]
async fn mobile_starts_a_gateway_that_died_on_every_path() {
    if !have_pty() {
        eprintln!("skipped: no pseudo-terminals");
        return;
    }
    let e = Env::new();
    remote_config(&e, true, "none");
    let one = phone::Phone::new().await.unwrap();
    pair_from(&e, &one, "ses_a", &[]).await;
    let dead = kill_gateway(&e).await;
    assert!(registration(&e).is_some(), "the registration stays behind");
    share(&e, "ses_b").await;
    let pid = running_again(&e, dead).await;
    let dead = kill_gateway(&e).await;
    assert_eq!(dead, pid);
    let two = phone::Phone::new().await.unwrap();
    pair_from(&e, &two, "ses_c", &["--pair"]).await;
    running_again(&e, dead).await;
    let _ = run(&e, &["remote", "stop"]).await;
}

/// D85: a first pairing starts the gateway past a stale registration (a
/// pid that's gone), a stale socket and stale lock files; and `/mobile`
/// replaces an older gateway that's still running.
#[tokio::test(flavor = "multi_thread")]
async fn mobile_starts_past_stale_files_and_replaces_an_older_gateway() {
    if !have_pty() {
        eprintln!("skipped: no pseudo-terminals");
        return;
    }
    use telchar::core::remote::{control, gateway, settings::Relay};
    let e = Env::new();
    remote_config(&e, true, "none");
    let dir = e.root.join("rm");
    {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new().mode(0o700).create(&dir).unwrap();
    }
    let stale = control::Registration {
        pid: 999_999,
        protocol: control::PROTOCOL,
        version: "0.0.1".into(),
        token: "stale".into(),
        node_id: "0".repeat(64),
        started: 0,
    };
    telchar::core::paths::write_private(
        &dir.join("remote.json"),
        &serde_json::to_vec(&stale).unwrap(),
    )
    .unwrap();
    for f in ["remote.sock", "remote.lock", "start.lock"] {
        telchar::core::paths::write_private(&dir.join(f), b"").unwrap();
    }
    let one = phone::Phone::new().await.unwrap();
    pair_from(&e, &one, "ses_a", &[]).await;
    let reg = registration(&e).unwrap();
    assert_ne!(reg.pid, stale.pid);
    assert_eq!(reg.version, env!("CARGO_PKG_VERSION"));
    let _ = run(&e, &["remote", "stop"]).await;
    // `stop` can return while the stopped gateway still holds its lock as
    // it shuts down; one started in this test before it exits would find
    // the lock taken and return at once. Wait for the process to go.
    let deadline = tokio::time::Instant::now() + WAIT;
    // SAFETY: kill with signal 0 only checks that the process exists.
    while unsafe { libc::kill(reg.pid as i32, 0) } == 0 {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the stopped gateway never exited"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    // An older gateway, running in this test, on the same files.
    let mut o = gateway::Options::new(dir.clone(), Relay::None);
    o.key = e.data.join("telchar/remote-key");
    o.db = e.data.join("telchar/remote.db");
    o.config_dir = None;
    o.sessions_db = None;
    o.loopback = true;
    o.version = "0.0.1".into();
    let (tx, rx) = tokio::sync::oneshot::channel();
    let old = tokio::spawn(gateway::serve(o, Some(tx)));
    tokio::time::timeout(WAIT, rx).await.unwrap().unwrap();
    assert_eq!(registration(&e).unwrap().version, "0.0.1");
    share(&e, "ses_b").await;
    // The old one made way, and this version's runs.
    tokio::time::timeout(WAIT, old)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let reg = registration(&e).unwrap();
    assert_eq!(reg.version, env!("CARGO_PKG_VERSION"));
    assert!(control::status(&dir).await.is_some());
    let _ = run(&e, &["remote", "stop"]).await;
}

/// D85: a gateway that can't start is said plainly at the terminal, with
/// why and what to do, and `/mobile` fails rather than going quiet.
#[tokio::test(flavor = "multi_thread")]
async fn mobile_says_why_the_gateway_cant_start() {
    if !have_pty() {
        eprintln!("skipped: no pseudo-terminals");
        return;
    }
    use std::os::unix::fs::PermissionsExt;
    let e = Env::new();
    remote_config(&e, true, "none");
    // A machine key others can read: the gateway refuses to start.
    let key = e.data.join("telchar/remote-key");
    std::fs::create_dir_all(key.parent().unwrap()).unwrap();
    std::fs::write(&key, [7u8; 32]).unwrap();
    std::fs::set_permissions(&key, std::fs::Permissions::from_mode(0o644)).unwrap();
    let p = Pairing::start(
        &e,
        &["remote", "mobile", "--session", "ses_a", "--title", "a"],
        &[],
    );
    let out = tokio::time::timeout(WAIT, crate::harness::finish(p.child))
        .await
        .unwrap();
    assert_ne!(out.code, Some(0), "{}", out.both());
    for want in [
        "couldn't start the remote-access gateway",
        "only you can read",
        "telchar remote start",
    ] {
        assert!(out.stderr.contains(want), "{want}: {}", out.both());
    }
}

/// Pair a device with `e`'s machine straight in remote.db: no dialog.
fn paired_in_db(e: &Env, id: &str) {
    let s = telchar::core::remote::store::Store::open(&e.data.join("telchar/remote.db")).unwrap();
    s.pair(id, "Test Phone", "ios", None, None, Some("ses_a"))
        .unwrap();
}

/// The terminal app, once it registered with the gateway.
async fn app_registered(e: &Env) -> Pairing {
    let ui = Pairing::app(e, &[]);
    registered(e).await;
    ui
}

/// Wait until a session is registered with the running gateway.
async fn registered(e: &Env) {
    let dir = e.root.join("rm");
    let deadline = tokio::time::Instant::now() + WAIT;
    while telchar::core::remote::control::status(&dir)
        .await
        .is_none_or(|s| s.owners == 0)
    {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the app never registered"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// Whether a gateway answers in `e`'s world at any point in `wait`.
async fn comes_back_within(e: &Env, wait: Duration) -> bool {
    let dir = e.root.join("rm");
    let deadline = tokio::time::Instant::now() + wait;
    while tokio::time::Instant::now() < deadline {
        if telchar::core::remote::control::status(&dir).await.is_some() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    false
}

/// Wait for the gateway to stop, then whether one answers again in `wait`.
async fn comes_back_after_it_stops(e: &Env, wait: Duration) -> bool {
    let dir = e.root.join("rm");
    let deadline = tokio::time::Instant::now() + WAIT;
    while telchar::core::remote::control::status(&dir).await.is_some() {
        assert!(tokio::time::Instant::now() < deadline, "it didn't stop");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    comes_back_within(e, wait).await
}

/// D85: with remote access on and a phone paired, the terminal app brings
/// a killed gateway back on its own; after `telchar remote stop` it leaves
/// it stopped and says so once, and `telchar remote status` says how to
/// fix it; `telchar remote start` lets it bring the gateway back again.
#[tokio::test(flavor = "multi_thread")]
async fn a_session_brings_a_killed_gateway_back() {
    if !have_pty() {
        eprintln!("skipped: no pseudo-terminals");
        return;
    }
    let e = Env::new();
    remote_config(&e, true, "none");
    let p = phone::Phone::new().await.unwrap();
    paired_in_db(&e, &p.id());
    run(&e, &["remote", "start"]).await.ok();
    let ui = app_registered(&e).await;
    let dead = kill_gateway(&e).await;
    let back = running_again(&e, dead).await;
    assert_ne!(back, dead);
    registered(&e).await;
    // Stopped on purpose: it stays stopped, and the app says so once.
    let from = ui.screen.lock().unwrap().len();
    run(&e, &["remote", "stop"]).await.ok();
    assert!(
        !comes_back_within(&e, Duration::from_secs(6)).await,
        "started again after telchar remote stop"
    );
    // One word: the screen's drawing may skip the spaces between.
    ui.until(from, "gateway").await;
    let st = run(&e, &["remote", "status"]).await;
    assert!(
        st.stdout
            .contains("Your paired phone can't reach this machine"),
        "{}",
        st.both()
    );
    assert!(st.stdout.contains("telchar remote start"), "{}", st.both());
    // An opt-in clears it: started, then killed (here before the app
    // reconnected, its files left behind), it comes back again.
    run(&e, &["remote", "start"]).await.ok();
    let dead = kill_gateway(&e).await;
    running_again(&e, dead).await;
    drop(ui);
    let _ = run(&e, &["remote", "stop"]).await;
}

/// D85: with no phone paired, or remote access off, a gateway that's gone
/// stays gone: nothing would use it.
#[tokio::test(flavor = "multi_thread")]
async fn no_gateway_is_brought_back_with_nothing_paired_or_remote_off() {
    if !have_pty() {
        eprintln!("skipped: no pseudo-terminals");
        return;
    }
    // Nothing paired.
    let e = Env::new();
    remote_config(&e, true, "none");
    run(&e, &["remote", "start"]).await.ok();
    let ui = app_registered(&e).await;
    // Killed, leaving its files, unless it already went idle.
    if telchar::core::remote::control::status(&e.root.join("rm"))
        .await
        .is_some()
    {
        kill_gateway(&e).await;
    }
    assert!(!comes_back_after_it_stops(&e, Duration::from_secs(6)).await);
    let st = run(&e, &["remote", "status"]).await;
    assert!(!st.stdout.contains("can't reach"), "{}", st.both());
    drop(ui);
    // Remote access turned off, a phone paired.
    let e = Env::new();
    remote_config(&e, true, "none");
    let p = phone::Phone::new().await.unwrap();
    paired_in_db(&e, &p.id());
    run(&e, &["remote", "start"]).await.ok();
    let ui = app_registered(&e).await;
    remote_config(&e, false, "none");
    // The gateway sees it's off and stops; nothing starts it again.
    assert!(
        !comes_back_after_it_stops(&e, Duration::from_secs(6)).await,
        "started with remote access off"
    );
    drop(ui);
}

/// Whether process `pid` still exists.
fn alive(pid: u32) -> bool {
    // SAFETY: signal 0 only checks that the process exists.
    unsafe { libc::kill(pid as i32, 0) == 0 }
}

/// `run`, with `extra` environment variables.
async fn run_with(e: &Env, args: &[&str], extra: &[(&str, &str)]) -> crate::harness::Out {
    let mut c = e.command(args);
    c.env_clear().envs(vars(e)).envs(extra.iter().copied());
    crate::harness::finish(c.spawn().unwrap()).await
}

/// Replace a gateway nothing can reach however young it is: the gateways
/// in these tests started moments ago.
const ANY_AGE: (&str, &str) = ("TELCHAR_REMOTE_REPLACE_AGE_MS", "0");

/// The gateway log's lines for `event` naming `pid`.
fn logged(e: &Env, event: &str, pid: u32) -> Vec<String> {
    let log = e.home.join(".state/telchar/remote/gateway.log");
    std::fs::read_to_string(log)
        .unwrap_or_default()
        .lines()
        .filter(|l| l.contains(&format!(" {event} ")) && l.contains(&format!("pid={pid} ")))
        .map(String::from)
        .collect()
}

/// Wait until process `pid` is gone.
async fn gone(pid: u32) {
    let deadline = tokio::time::Instant::now() + WAIT;
    while alive(pid) {
        assert!(tokio::time::Instant::now() < deadline, "{pid} still runs");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// #427: a gateway whose registration macOS deleted runs on, holding its
/// lock, and nothing can reach it. `telchar remote status` says so, and
/// `telchar remote start` (and so /mobile and the sessions' watchdog)
/// stops it, since it's this user's gateway for this folder, and starts a
/// new one: found by the pid in its lock, or by its command line when the
/// lock names none (a gateway from before this change). Each replacement
/// is in the gateway log.
#[tokio::test(flavor = "multi_thread")]
async fn a_gateway_whose_registration_was_deleted_is_replaced() {
    let e = Env::new();
    remote_config(&e, true, "none");
    let p = phone::Phone::new().await.unwrap();
    // Paired: it doesn't go idle while the test runs.
    paired_in_db(&e, &p.id());
    let dir = e.root.join("rm");
    let out = run(&e, &["remote", "start"]).await;
    assert_eq!(out.code, Some(0), "{}", out.both());
    let mut old = registration(&e).unwrap().pid;
    let lock = dir.join("remote.lock");
    assert_eq!(
        std::fs::read_to_string(&lock).unwrap().trim(),
        old.to_string(),
        "the gateway's pid is in its lock"
    );
    for older in [false, true] {
        std::fs::remove_file(dir.join("remote.json")).unwrap();
        if older {
            // As a gateway from before this change: an empty lock.
            std::fs::OpenOptions::new()
                .write(true)
                .open(&lock)
                .unwrap()
                .set_len(0)
                .unwrap();
        }
        assert!(telchar::core::remote::control::status(&dir).await.is_none());
        assert!(alive(old));
        // Found either way: by the lock's pid, or by its command line.
        let st = run(&e, &["remote", "status"]).await;
        let said = format!("not answering (pid {old} runs, but its registration is gone)");
        assert!(st.stdout.contains(&said), "older={older}: {}", st.both());
        let out = run_with(&e, &["remote", "start"], &[ANY_AGE]).await;
        assert_eq!(out.code, Some(0), "older={older}: {}", out.both());
        assert!(
            out.stderr.contains("Starting the remote-access gateway"),
            "{}",
            out.both()
        );
        let new = registration(&e).unwrap().pid;
        assert_ne!(new, old);
        assert!(telchar::core::remote::control::status(&dir).await.is_some());
        gone(old).await;
        let lines = logged(&e, "replaced_unreachable", old);
        assert!(
            lines.len() == 1 && lines[0].contains("registration=missing"),
            "{lines:?}"
        );
        assert!(logged(&e, "killed_unreachable", old).is_empty());
        old = new;
    }
    let _ = run(&e, &["remote", "stop"]).await;
}

/// #427, and never a war between versions: a gateway that holds its lock
/// but doesn't answer is left alone while it may still be starting, and
/// while its registration names it at this version or a newer one (only
/// slow, or this Telchar is the older one); `telchar remote start` says
/// why. Registered at an older version, it's replaced.
#[tokio::test(flavor = "multi_thread")]
async fn a_young_or_registered_gateway_that_doesnt_answer_is_left_alone() {
    use telchar::core::remote::control;
    let e = Env::new();
    remote_config(&e, true, "none");
    let p = phone::Phone::new().await.unwrap();
    paired_in_db(&e, &p.id());
    let dir = e.root.join("rm");
    let out = run(&e, &["remote", "start"]).await;
    assert_eq!(out.code, Some(0), "{}", out.both());
    let reg = registration(&e).unwrap();
    let pid = reg.pid;
    // Just started, its registration gone: it may still be starting.
    std::fs::remove_file(dir.join("remote.json")).unwrap();
    let out = run(&e, &["remote", "start"]).await;
    assert_ne!(out.code, Some(0), "{}", out.both());
    assert!(
        out.stderr.contains("may still be starting"),
        "{}",
        out.both()
    );
    assert!(alive(pid));
    // Registered at this version, but not answering (a token that isn't
    // its own stands for a gateway too busy to answer).
    let unanswered = |version: &str| control::Registration {
        token: "not-its-own".into(),
        version: version.into(),
        ..reg.clone()
    };
    let write = |r: &control::Registration| {
        telchar::core::paths::write_private(
            &dir.join("remote.json"),
            &serde_json::to_vec(r).unwrap(),
        )
        .unwrap()
    };
    write(&unanswered(env!("CARGO_PKG_VERSION")));
    let st = run(&e, &["remote", "status"]).await;
    let said = format!("not answering (pid {pid} runs, but it doesn't answer)");
    assert!(st.stdout.contains(&said), "{}", st.both());
    let out = run_with(&e, &["remote", "start"], &[ANY_AGE]).await;
    assert_ne!(out.code, Some(0), "{}", out.both());
    assert!(out.stderr.contains("is registered"), "{}", out.both());
    assert!(alive(pid));
    assert!(logged(&e, "replaced_unreachable", pid).is_empty());
    // Registered at an older version: replaced.
    write(&unanswered("0.0.1"));
    let out = run_with(&e, &["remote", "start"], &[ANY_AGE]).await;
    assert_eq!(out.code, Some(0), "{}", out.both());
    assert_ne!(registration(&e).unwrap().pid, pid);
    gone(pid).await;
    let lines = logged(&e, "replaced_unreachable", pid);
    assert!(
        lines.len() == 1 && lines[0].contains("registration=unanswered"),
        "{lines:?}"
    );
    let _ = run(&e, &["remote", "stop"]).await;
}

/// Each paired device's grants, by `telchar remote devices --json`: its
/// id and the sessions it has.
async fn grants_by_device(e: &Env) -> Vec<(String, Vec<String>)> {
    let devs = run(e, &["remote", "devices", "--json"]).await;
    let devs: Value = serde_json::from_str(&devs.stdout).unwrap();
    let mut out: Vec<(String, Vec<String>)> = devs
        .as_array()
        .unwrap()
        .iter()
        .map(|d| {
            let mut g: Vec<String> = d["grants"]
                .as_array()
                .unwrap()
                .iter()
                .map(|g| g["session"].as_str().unwrap().to_string())
                .collect();
            g.sort();
            (d["id"].as_str().unwrap().to_string(), g)
        })
        .collect();
    out.sort();
    out
}

/// The sessions device `id` has grants on.
async fn grants_of(e: &Env, id: &str) -> Vec<String> {
    grants_by_device(e)
        .await
        .into_iter()
        .find(|(d, _)| d == id)
        .map(|(_, g)| g)
        .unwrap_or_default()
}

/// The phone's list: each session's id and owner, sorted by id.
async fn phone_list(c: &phone::Connection) -> Vec<(String, String)> {
    let list = phone_get(c, "/v1/sessions").await;
    let mut out: Vec<(String, String)> = list
        .as_array()
        .unwrap()
        .iter()
        .map(|s| {
            (
                s["id"].as_str().unwrap().to_string(),
                s["owner"].as_str().unwrap().to_string(),
            )
        })
        .collect();
    out.sort();
    out
}

/// The session the terminal app holds in the phone's list once `ok`
/// holds for the list, other than `not`.
async fn held_besides(c: &phone::Connection, not: &[&str]) -> String {
    let deadline = tokio::time::Instant::now() + WAIT;
    loop {
        let list = phone_list(c).await;
        if let Some((id, _)) = list
            .iter()
            .find(|(id, owner)| owner == "tui" && !not.contains(&id.as_str()))
        {
            return id.clone();
        }
        assert!(tokio::time::Instant::now() < deadline, "{list:?}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// Wait until session `sid` is gone from the phone's list.
async fn unlisted(c: &phone::Connection, sid: &str) {
    let deadline = tokio::time::Instant::now() + WAIT;
    loop {
        let list = phone_list(c).await;
        if !list.iter().any(|(id, _)| id == sid) {
            return;
        }
        assert!(tokio::time::Instant::now() < deadline, "{sid}: {list:?}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// Type `text` and Enter in the app, once the typed text shows in the
/// line being typed; the screen's length then.
async fn command(ui: &mut Pairing, text: &str) -> usize {
    ui.keys(text);
    let from = ui.typed(text).await;
    ui.keys("\r");
    from
}

/// #448 with tabs off: once `/mobile` showed the tab on a phone, the phone
/// follows it. A session picked in `/sessions` and each `/new` are granted
/// to it at once, with `📱 now on Test Phone` in the terminal, and the
/// sessions it showed before stay listed. One never saved leaves the
/// phone's grants and list once the tab moves on. A phone paired since,
/// that never followed the tab, gets nothing; nor does the following one
/// once it's revoked.
#[tokio::test(flavor = "multi_thread")]
async fn the_phone_follows_the_tab_to_each_session_it_shows() {
    if !have_pty() {
        eprintln!("skipped: no pseudo-terminals");
        return;
    }
    let e = Env::new();
    let (mut ui, c, first, _ev, keep) = watched_app(&e, "say hello", &[("HERDR_ENV", "1")]).await;
    let one = keep.1.id();
    assert!(e.store().get(&first).unwrap().is_none(), "never saved");
    assert!(
        ui.screen.lock().unwrap().contains("now follows this tab"),
        "/mobile says the phone follows the tab"
    );
    // Another phone, paired from elsewhere: it never followed this tab.
    let two = phone::Phone::new().await.unwrap();
    pair_from(&e, &two, "ses_elsewhere", &["--pair"]).await;
    // An older session, picked in `/sessions`.
    let now = telchar::core::store::now();
    e.store()
        .create(&telchar::core::store::Info {
            id: "ses_older0000000000000000001".into(),
            directory: e.project.display().to_string(),
            title: Some("Older work".into()),
            agent: "build".into(),
            model: "fake/m".into(),
            parent_id: None,
            created: now - 60_000,
            updated: now - 60_000,
            usage: Default::default(),
        })
        .unwrap();
    let older = "ses_older0000000000000000001";
    let from = command(&mut ui, "/sessions").await;
    ui.until(from, "Older work").await;
    ui.keys("\r");
    ui.until(from, "now on Test Phone").await;
    held_besides(&c, &[&first]).await;
    assert!(phone_list(&c)
        .await
        .contains(&(older.to_string(), "tui".to_string())));
    // The first, never saved, is let go: gone from the list and grants.
    unlisted(&c, &first).await;
    assert_eq!(grants_of(&e, &one).await, [older, "ses_x"]);
    // `/new`: granted at once; the older one stays, closed now.
    let from = command(&mut ui, "/new").await;
    ui.until(from, "now on Test Phone").await;
    let new = held_besides(&c, &[older]).await;
    let mut want = vec![
        (new.clone(), "tui".to_string()),
        (older.to_string(), "closed".to_string()),
    ];
    want.sort();
    let deadline = tokio::time::Instant::now() + WAIT;
    while phone_list(&c).await != want {
        assert!(
            tokio::time::Instant::now() < deadline,
            "{:?}",
            phone_list(&c).await
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let mut g = vec!["ses_x".to_string(), older.to_string(), new.clone()];
    g.sort();
    assert_eq!(grants_of(&e, &one).await, g);
    assert_eq!(
        grants_of(&e, &two.id()).await,
        ["ses_elsewhere"],
        "never followed: nothing"
    );
    // Revoked: the next `/new` shows nowhere.
    let out = run(&e, &["remote", "revoke", &one[..10]]).await;
    assert_eq!(out.code, Some(0), "{}", out.both());
    let from = command(&mut ui, "/new").await;
    // Drawn by differences: the "new session" notice is the last `/new`'s,
    // left as it was; the status line's session changes.
    ui.drawn("the new session in the status line", |s| {
        s.contains("new session") && !s.contains(&new)
    })
    .await;
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert!(
        !ui.screen.lock().unwrap()[from..].contains("now on"),
        "nothing shown after the revoke"
    );
    assert_eq!(
        grants_by_device(&e).await,
        [(two.id(), vec!["ses_elsewhere".to_string()])]
    );
    drop(ui);
    let _ = run(&e, &["remote", "stop"]).await;
}

/// #448 with tabs on: the phone follows the tab `/mobile` ran in, and the
/// tabs opened from it. `/new` there opens a tab that's followed too: its
/// session is granted and listed at once. Back in the first tab (switching
/// grants nothing; the new tab, left empty, closes and its unsaved session
/// leaves the phone), a rebuild that changes the id (the session deleted
/// elsewhere, then `/model`) is granted at once. Closing that tab ends it:
/// the tab that takes its place wasn't opened from it, so its session
/// isn't granted, and the one the closed tab showed, never saved, leaves
/// the phone.
#[tokio::test(flavor = "multi_thread")]
async fn the_phone_follows_a_tab_and_the_tabs_opened_from_it() {
    if !have_pty() {
        eprintln!("skipped: no pseudo-terminals");
        return;
    }
    let e = Env::new();
    let (mut ui, c, first, _ev, keep) = watched_app(&e, "say hello", &[]).await;
    let one = keep.1.id();
    let from = command(&mut ui, "say hello").await;
    ui.until(from, "Done.").await;
    listed_when(&c, &first, |s| s["busy"] == false).await;
    assert!(e.store().get(&first).unwrap().is_some());
    // `/new` opens a tab of its own, opened from the followed one: it's
    // followed too, its session granted and listed at once.
    let from = command(&mut ui, "/new").await;
    ui.until(from, "now on Test Phone").await;
    let second = held_besides(&c, &[&first]).await;
    let mut want = vec![
        (first.clone(), "tui".to_string()),
        (second.clone(), "tui".to_string()),
    ];
    want.sort();
    assert_eq!(phone_list(&c).await, want);
    let mut want = vec![first.clone(), second.clone(), "ses_x".to_string()];
    want.sort();
    assert_eq!(grants_of(&e, &one).await, want);
    // Back to the first tab: a switch between tabs grants nothing. The
    // new tab, nothing done in it, closes as it's left, and its session,
    // never saved, leaves the phone.
    let from = ui.screen.lock().unwrap().len();
    ui.keys("\x18");
    tokio::time::sleep(Duration::from_millis(100)).await;
    ui.keys("1");
    unlisted(&c, &second).await;
    tokio::time::sleep(Duration::from_millis(1000)).await;
    assert!(!ui.screen.lock().unwrap()[from..].contains("now on"));
    let mut want = vec![first.clone(), "ses_x".to_string()];
    want.sort();
    assert_eq!(grants_of(&e, &one).await, want);
    // Deleted elsewhere, then `/model`: a new id, granted.
    let out = run(&e, &["session", "delete", &first]).await;
    assert!(out.stdout.contains("Deleted"), "{}", out.both());
    let from = command(&mut ui, "/model fake/other").await;
    ui.until(from, "now on Test Phone").await;
    let rebuilt = held_besides(&c, &[&first]).await;
    assert!(grants_of(&e, &one).await.contains(&rebuilt));
    // Close the followed tab, its session never saved: a new session in a
    // new tab takes its place, not granted, and the old one leaves.
    let from = ui.screen.lock().unwrap().len();
    ui.keys("\x18");
    tokio::time::sleep(Duration::from_millis(100)).await;
    ui.keys("w");
    // Drawn by differences: the phone says it closed.
    unlisted(&c, &rebuilt).await;
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert!(!ui.screen.lock().unwrap()[from..].contains("now on"));
    assert!(
        phone_list(&c).await.iter().all(|(_, owner)| owner != "tui"),
        "{:?}",
        phone_list(&c).await
    );
    // The rebuilt one, never saved, is gone. The first keeps its grant:
    // its owner had it saved when it let it go (it was deleted elsewhere,
    // so the phone doesn't list it).
    let mut want = vec![first.clone(), "ses_x".to_string()];
    want.sort();
    assert_eq!(grants_of(&e, &one).await, want);
    drop(ui);
    let _ = run(&e, &["remote", "stop"]).await;
}

/// #448 with tabs on: a session opened from `/sessions`, and a `/fork`,
/// in a followed tab open in tabs of their own that are followed too:
/// each is granted at once with `now on Test Phone`, and listed.
#[tokio::test(flavor = "multi_thread")]
async fn tabs_opened_from_sessions_and_fork_in_a_followed_tab_follow() {
    if !have_pty() {
        eprintln!("skipped: no pseudo-terminals");
        return;
    }
    let e = Env::new();
    let (mut ui, c, first, _ev, keep) = watched_app(&e, "say hello", &[]).await;
    let one = keep.1.id();
    let from = command(&mut ui, "say hello").await;
    ui.until(from, "Done.").await;
    listed_when(&c, &first, |s| s["busy"] == false).await;
    let now = telchar::core::store::now();
    let older = "ses_older0000000000000000002";
    e.store()
        .create(&telchar::core::store::Info {
            id: older.into(),
            directory: e.project.display().to_string(),
            title: Some("Older work".into()),
            agent: "build".into(),
            model: "fake/m".into(),
            parent_id: None,
            created: now - 60_000,
            updated: now - 60_000,
            usage: Default::default(),
        })
        .unwrap();
    // `/sessions`: this one first, then the older one.
    let from = command(&mut ui, "/sessions").await;
    ui.until(from, "Older work").await;
    ui.keys("\x1b[B\r");
    ui.until(from, "now on Test Phone").await;
    held_besides(&c, &[&first]).await;
    assert!(grants_of(&e, &one).await.contains(&older.to_string()));
    // Back to the first tab (the older one's stays open), then `/fork`,
    // the whole session: a tab of its own, followed too.
    ui.keys("\x18");
    tokio::time::sleep(Duration::from_millis(100)).await;
    ui.keys("1");
    tokio::time::sleep(Duration::from_millis(500)).await;
    let from = command(&mut ui, "/fork").await;
    ui.until(from, "the whole session").await;
    ui.keys("\r");
    ui.until(from, "now on Test Phone").await;
    let fork = held_besides(&c, &[&first, older]).await;
    assert!(grants_of(&e, &one).await.contains(&fork));
    assert!(e.store().get(&fork).unwrap().is_some(), "a fork is saved");
    drop(ui);
    let _ = run(&e, &["remote", "stop"]).await;
}

/// #448: only the owner knows its own session store. A terminal app on
/// another database than the gateway's: its saved session keeps its
/// grants when `/new` lets it go, though the gateway's store doesn't have
/// it, and the new session is granted.
#[tokio::test(flavor = "multi_thread")]
async fn a_saved_session_in_another_database_keeps_its_grants() {
    if !have_pty() {
        eprintln!("skipped: no pseudo-terminals");
        return;
    }
    let e = Env::new();
    let other = e.root.join("data/other.db").display().to_string();
    let (mut ui, c, first, _ev, keep) = watched_app(
        &e,
        "say hello",
        &[("HERDR_ENV", "1"), ("TELCHAR_DB", &other)],
    )
    .await;
    let one = keep.1.id();
    let from = command(&mut ui, "say hello").await;
    ui.until(from, "Done.").await;
    listed_when(&c, &first, |s| s["busy"] == false).await;
    assert!(
        e.store().get(&first).unwrap().is_none(),
        "not in the gateway's"
    );
    let from = command(&mut ui, "/new").await;
    ui.until(from, "now on Test Phone").await;
    let new = held_besides(&c, &[&first]).await;
    // Let go, saved elsewhere: its grant stays.
    unlisted(&c, &first).await;
    let mut want = vec![first.clone(), new, "ses_x".to_string()];
    want.sort();
    assert_eq!(grants_of(&e, &one).await, want);
    drop(ui);
    let _ = run(&e, &["remote", "stop"]).await;
}
