//! `telchar __agent NAME` (D101): a headless agent saved in the test
//! world's data folder, run the way its login service runs it, against a
//! scripted model. On the local bus under its name (even with
//! `TELCHAR_BUS=0`), it serves a request from an interactive session,
//! serves one from a phone-started background session,
//! and refuses one from a headless or run session, saying why. Nothing here
//! touches launchd, systemd or the real home.

use crate::harness::Env;
use crate::headless::member;
use crate::model::{Model, Reply, Script, M};
use serde_json::json;
use std::time::{Duration, Instant};
use telchar::core::agents::{self, Answers, Mode, UserSetup};
use telchar::core::bus::{self, SessionKind};

const T: Duration = Duration::from_secs(30);

async fn ask(b: &bus::Bus, body: &str) -> String {
    crate::headless::request(b, "worker", body).await
}

extern "C" {
    fn kill(pid: i32, sig: i32) -> i32;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_agent_serves_foreground_sessions_and_refuses_the_rest() {
    let e = Env::new();
    let m = Model::start(Script::new().titled("Worker").always(
        "status",
        M::prompt("What's the status?"),
        Reply::text("All green."),
    ))
    .await;
    e.config(&m.url, json!({"bus": false}));
    // Saved as the wizard will save it, from the user's own config.
    let root = e.data.join("telchar/agents");
    let text = std::fs::read_to_string(e.config_dir.join("telchar.json")).unwrap();
    let user = UserSetup::from_config_text(&text, &e.config_dir, vec![e.home.clone()]);
    let mut a = Answers::new("worker");
    a.provider = Some("fake".into());
    a.model = Some("m".into());
    a.path = Some(std::env::var("PATH").unwrap_or_default());
    let layout = agents::save(&root, &a, Mode::New, &user).unwrap();

    let mut c = e.command(&["__agent", "worker"]);
    // Turned off for the user and on tailbus: the agent is on the local
    // bus anyway, and never on tailbus.
    c.env("TELCHAR_BUS", "0")
        .env("TAILBUS_AGENT", "should-be-cleared");
    let mut child = c.spawn().unwrap();
    let pid = child.id().unwrap() as i32;

    let fg = member(&e, "ses_fg", Some(SessionKind::Interactive)).await;
    let start = Instant::now();
    loop {
        let peers = fg.peers().await.unwrap_or_default();
        if let Some(p) = peers.iter().find(|p| p.name == "worker") {
            assert_eq!(p.kind, Some(SessionKind::Headless));
            break;
        }
        if start.elapsed() > T || child.try_wait().unwrap().is_some() {
            unsafe { kill(pid, 15) };
            let out = crate::harness::finish(child).await;
            panic!("the agent never joined the bus:\n{}", out.both());
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(ask(&fg, "What's the status?").await, "All green.");
    // A background session the phone started is a foreground one too.
    let bg = member(&e, "ses_bg", Some(SessionKind::Background)).await;
    assert_eq!(ask(&bg, "What's the status?").await, "All green.");

    for (id, kind, what) in [
        ("ses_hl", Some(SessionKind::Headless), "a headless session"),
        ("ses_run", Some(SessionKind::Run), "a run session"),
        (
            "ses_old",
            None,
            "not a session that says it's a foreground one",
        ),
    ] {
        let b = member(&e, id, kind).await;
        let r = ask(&b, "What's the status?").await;
        assert!(r.starts_with("Refused:"), "{id}: {r}");
        assert!(
            r.contains("only your foreground Telchar sessions"),
            "{id}: {r}"
        );
        assert!(r.contains(what), "{id}: {r}");
    }

    unsafe { kill(pid, 15) };
    let out = crate::harness::finish(child).await;
    // Its session ran under its own HOME, in its workspace.
    assert!(
        out.stderr
            .contains(&format!("in {}", layout.workspace().display())),
        "{}",
        out.both()
    );
    assert!(
        out.stderr.contains("--headless --name worker -m fake/m"),
        "{}",
        out.both()
    );
    assert!(
        out.stderr.contains("refused a request from ses-run (run)"),
        "{}",
        out.both()
    );
    assert!(
        layout.home().join(".local/share/telchar").is_dir(),
        "its sessions are in its own home"
    );
    // The model saw only the foreground request.
    assert_eq!(m.by("status").len(), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unknown_agent_fails_with_a_reason() {
    let e = Env::new();
    let out = e.run(&["__agent", "nobody"]).await;
    assert_eq!(out.code, Some(1), "{}", out.both());
    assert!(
        out.stderr.contains("no agent called nobody"),
        "{}",
        out.both()
    );
    let out = e.run(&["__agent", "../etc"]).await;
    assert_eq!(out.code, Some(1));
    assert!(out.stderr.contains("can't name an agent"), "{}", out.both());
}

/// `telchar headless` needs a terminal: with none it says so, exit 2,
/// and writes nothing.
#[tokio::test(flavor = "multi_thread")]
async fn telchar_headless_without_a_terminal_exits_with_two() {
    let e = Env::new();
    for args in [&["headless"][..], &["headless", "worker"][..]] {
        let out = e.run(args).await;
        assert_eq!(out.code, Some(2), "{args:?}: {}", out.both());
        assert!(
            out.stderr.contains("run it from one"),
            "{args:?}: {}",
            out.both()
        );
    }
    assert!(!e.data.join("telchar/agents").exists());
}

/// The wizard's test request, sent the way the wizard sends it (as the
/// user's foreground session at the terminal), is answered by an agent run
/// as its service runs it.
#[tokio::test(flavor = "multi_thread")]
async fn the_wizards_test_request_is_answered() {
    let e = Env::new();
    let m = Model::start(Script::new().titled("Worker").always(
        "ready",
        M::prompt("This is a test from `telchar headless`"),
        Reply::text("Ready when you are."),
    ))
    .await;
    e.config(&m.url, json!({}));
    let root = e.data.join("telchar/agents");
    let text = std::fs::read_to_string(e.config_dir.join("telchar.json")).unwrap();
    let user = UserSetup::from_config_text(&text, &e.config_dir, vec![e.home.clone()]);
    let mut a = Answers::new("worker");
    a.provider = Some("fake".into());
    a.model = Some("m".into());
    a.path = Some(std::env::var("PATH").unwrap_or_default());
    agents::save(&root, &a, Mode::New, &user).unwrap();
    let child = e.command(&["__agent", "worker"]).spawn().unwrap();
    let pid = child.id().unwrap() as i32;
    // A session on the bus first, so the broker runs in the world's bus
    // folder (the test request never starts one there).
    let _fg = member(&e, "ses_fg", Some(SessionKind::Interactive)).await;
    let r = agents::try_request("worker", agents::TRY_BODY, Some(e.root.join("bus")), T, T).await;
    unsafe { kill(pid, 15) };
    let out = crate::harness::finish(child).await;
    assert_eq!(r.as_deref(), Ok("Ready when you are."), "{}", out.both());
    // An agent that isn't there: a plain failure, soon.
    let start = Instant::now();
    let r = agents::try_request(
        "nobody",
        agents::TRY_BODY,
        Some(e.root.join("bus")),
        Duration::from_secs(1),
        Duration::from_secs(1),
    )
    .await;
    let err = r.unwrap_err();
    assert!(err.contains("didn't come on the local bus"), "{err}");
    assert!(start.elapsed() < T);
}

/// Every message on request `id` up to its response: the progress notes,
/// then the answer.
async fn notes_and_answer(b: &bus::Bus, id: &str) -> (Vec<String>, String) {
    let start = Instant::now();
    let mut notes = Vec::new();
    loop {
        if let Some(m) = b.wait(Duration::from_secs(2), Some(id)).await {
            match m.kind {
                bus::Kind::Response => return (notes, m.body),
                bus::Kind::Progress => notes.push(m.body),
                _ => {}
            }
        }
        assert!(
            start.elapsed() < Duration::from_secs(60),
            "no answer to {id}"
        );
    }
}

/// A repository with one commit on `main`, under the world's home.
fn repo_in(e: &Env, rel: &str) -> std::path::PathBuf {
    let p = e.home.join(rel);
    std::fs::create_dir_all(p.join("src")).unwrap();
    std::fs::write(p.join("src/lib.txt"), "x\n").unwrap();
    e.git_in(&p, &["init", "-q", "-b", "main"]);
    e.git_in(&p, &["add", "-A"]);
    e.git_in(&p, &["commit", "-q", "--no-gpg-sign", "-m", "first"]);
    p.canonicalize().unwrap()
}

/// D110 stage 2: an agent with two repositories serves each request in a
/// worktree of the repository it names (by name, by path or a folder
/// inside one, or the default when it names none), says where in a
/// progress note before the turn, removes a worktree left clean and keeps
/// one with work, lists its repositories on the bus, and refuses a
/// repository it doesn't list (or a `task` that isn't a name) without a
/// turn or a worktree.
#[tokio::test(flavor = "multi_thread")]
async fn an_agent_with_repositories_works_in_a_worktree_of_the_one_named() {
    let e = Env::new();
    let alpha = repo_in(&e, "code/alpha");
    let beta = repo_in(&e, "code/beta");
    let stray = repo_in(&e, "code/stray");
    let m = Model::start(
        Script::new()
            .titled("Worker")
            .always(
                "make",
                M::prompt("Make a file").and(M::step(0)),
                Reply::call(
                    "shell",
                    json!({"command": "echo made > made.txt", "description": "make"}),
                ),
            )
            .always(
                "made",
                M::prompt("Make a file").and(M::step(1)),
                Reply::text("Made it."),
            )
            .always(
                "alpha",
                M::prompt("the repository alpha").and(M::prompt("Look")),
                Reply::text("Looked in alpha."),
            )
            .always(
                "beta",
                M::prompt("the repository beta").and(M::prompt("Look")),
                Reply::text("Looked in beta."),
            ),
    )
    .await;
    e.config(&m.url, json!({}));
    let root = e.data.join("telchar/agents");
    let text = std::fs::read_to_string(e.config_dir.join("telchar.json")).unwrap();
    let user = UserSetup::from_config_text(&text, &e.config_dir, vec![e.home.clone()]);
    let mut a = Answers::new("worker");
    a.provider = Some("fake".into());
    a.model = Some("m".into());
    a.path = Some(std::env::var("PATH").unwrap_or_default());
    a.asks = agents::Asks::Auto;
    a.add_repository(agents::Repository::named_from(alpha.clone()));
    a.add_repository(agents::Repository::named_from(beta.clone()));
    let layout = agents::save(&root, &a, Mode::New, &user).unwrap();
    let child = e.command(&["__agent", "worker"]).spawn().unwrap();
    let pid = child.id().unwrap() as i32;

    let fg = member(&e, "ses_fg", Some(SessionKind::Interactive)).await;
    let start = Instant::now();
    let peer = loop {
        let peers = fg.peers().await.unwrap_or_default();
        if let Some(p) = peers.into_iter().find(|p| p.name == "worker") {
            break p;
        }
        assert!(start.elapsed() < T, "the agent never joined the bus");
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    let listed: Vec<(&str, bool)> = peer
        .repositories
        .iter()
        .map(|r| (r.name.as_str(), r.default))
        .collect();
    assert_eq!(listed, [("alpha", true), ("beta", false)]);
    assert_eq!(peer.repositories[1].path, beta.display().to_string());

    let send = |repo: Option<String>, task: Option<&'static str>, body: &'static str| {
        let fg = fg.clone();
        async move {
            let sent = fg
                .send_request("worker", body, 0, repo.as_deref(), task)
                .await
                .unwrap();
            let id = sent[0]["id"].as_str().unwrap().to_string();
            notes_and_answer(&fg, &id).await
        }
    };

    // No repo: the default, and the note says so.
    let (notes, r) = send(None, None, "Look around").await;
    assert_eq!(r, "Looked in alpha.");
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert!(
        notes[0].starts_with("Working in alpha (~/code/alpha), worker's default"),
        "{notes:?}"
    );
    // A local bus request names its repository in its field, so a
    // `repo:` line in its body is only text (#436): the default, as before.
    let (notes, r) = send(None, None, "Please.\nrepo: beta\nLook around").await;
    assert_eq!(r, "Looked in alpha.");
    assert!(
        notes[0].starts_with(
            "Working in alpha (~/code/alpha), worker's default; name another with repo,"
        ),
        "{notes:?}"
    );
    // By name.
    let (notes, r) = send(Some("beta".into()), None, "Look here").await;
    assert_eq!(r, "Looked in beta.");
    assert!(
        notes[0].starts_with("Working in beta (~/code/beta), in a new worktree"),
        "{notes:?}"
    );
    assert!(!notes[0].contains("default"));
    // A folder inside one, by path.
    let (notes, r) = send(
        Some(beta.join("src").display().to_string()),
        None,
        "Look below",
    )
    .await;
    assert_eq!(r, "Looked in beta.");
    assert!(notes[0].ends_with("starting in src"), "{notes:?}");
    // Those worktrees were left clean: gone, with their branches (just
    // after the answer).
    let wts = layout.worktrees();
    let empty =
        |dir: std::path::PathBuf| std::fs::read_dir(dir).map_or(true, |mut d| d.next().is_none());
    let start = Instant::now();
    let no_branches = || {
        !e.git_in(&alpha, &["branch", "--list", "worker/*"])
            .contains("worker/")
            && !e
                .git_in(&beta, &["branch", "--list", "worker/*"])
                .contains("worker/")
    };
    while !(empty(wts.join("alpha")) && empty(wts.join("beta")) && no_branches()) {
        assert!(start.elapsed() < T, "clean worktrees left behind");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    // Work left in one: kept, under the task's name, on its branch.
    let (_, r) = send(Some("beta".into()), Some("fix"), "Make a file").await;
    assert_eq!(r, "Made it.");
    let fix = wts.join("beta/fix");
    assert_eq!(
        std::fs::read_to_string(fix.join("made.txt"))
            .unwrap()
            .trim(),
        "made"
    );
    assert!(e
        .git_in(&beta, &["branch", "--list", "worker/fix"])
        .contains("worker/fix"));
    assert!(!beta.join("made.txt").exists(), "not in the main checkout");

    // Refused, naming the list: no turn, no worktree.
    let before = m.seen().len();
    for (repo, task) in [
        (Some(stray.display().to_string()), None),
        (Some("gamma".to_string()), None),
        (Some("~/code/alpha".to_string()), None),
        (Some("code/alpha".to_string()), None),
        (Some("alpha".to_string()), Some("../beta")),
    ] {
        let (notes, r) = send(repo.clone(), task, "Look anyway").await;
        assert!(r.starts_with("Refused: "), "{repo:?} {task:?}: {r}");
        assert!(
            r.ends_with("worker works in: alpha (default), beta."),
            "{r}"
        );
        assert!(notes.is_empty(), "{notes:?}");
    }
    assert_eq!(m.seen().len(), before, "no model call for a refusal");
    assert!(empty(wts.join("alpha")));

    // `telchar bus peers` lists them too.
    let out = e.run(&["bus", "peers"]).await;
    assert!(
        out.stdout
            .contains("repositories: alpha (default) ~/code/alpha, beta ~/code/beta"),
        "{}",
        out.both()
    );

    unsafe { kill(pid, 15) };
    let out = crate::harness::finish(child).await;
    assert!(out.stderr.contains("repositories: alpha"), "{}", out.both());
    assert!(
        out.stderr.contains("removed the clean worktree"),
        "{}",
        out.both()
    );
}

/// #439 on the local bus: the agent's `bus_receive` rules decide before
/// its repository checks. A foreground session they refuse, by a deny or
/// by an ask nobody here can answer, gets only "Refused by the receiving
/// session.", whatever repository or task its request names (a real one,
/// one the agent doesn't list, a path outside them, a bad task, or none):
/// no list, no note, no worktree, no turn. One they allow still gets the
/// refusal with the list.
#[tokio::test(flavor = "multi_thread")]
async fn the_receive_rules_decide_before_the_repository_checks() {
    let e = Env::new();
    let alpha = repo_in(&e, "code/alpha");
    let beta = repo_in(&e, "code/beta");
    let stray = repo_in(&e, "code/stray");
    let m = Model::start(Script::new().titled("Worker").always(
        "any",
        M::prompt("Look"),
        Reply::text("Looked."),
    ))
    .await;
    e.config(&m.url, json!({}));
    let root = e.data.join("telchar/agents");
    let text = std::fs::read_to_string(e.config_dir.join("telchar.json")).unwrap();
    let user = UserSetup::from_config_text(&text, &e.config_dir, vec![e.home.clone()]);
    let mut a = Answers::new("worker");
    a.provider = Some("fake".into());
    a.model = Some("m".into());
    a.path = Some(std::env::var("PATH").unwrap_or_default());
    a.add_repository(agents::Repository::named_from(alpha.clone()));
    a.add_repository(agents::Repository::named_from(beta.clone()));
    let layout = agents::save(&root, &a, Mode::New, &user).unwrap();
    let cfg = layout.config_dir().join("telchar.json");
    let mut v: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&cfg).unwrap()).unwrap();
    v["permissions"] = json!([
        {"action": "bus_receive", "resource": "ses-spy", "effect": "deny"},
        {"action": "bus_receive", "resource": "ses-nosy", "effect": "ask"}
    ]);
    std::fs::write(&cfg, serde_json::to_vec_pretty(&v).unwrap()).unwrap();
    let child = e.command(&["__agent", "worker"]).spawn().unwrap();
    let pid = child.id().unwrap() as i32;

    let fg = member(&e, "ses_fg", Some(SessionKind::Interactive)).await;
    let start = Instant::now();
    while !fg
        .peers()
        .await
        .unwrap_or_default()
        .iter()
        .any(|p| p.name == "worker")
    {
        assert!(start.elapsed() < T, "the agent never joined the bus");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let stray = stray.display().to_string();
    let named: [(Option<&str>, Option<&str>); 5] = [
        (None, None),
        (Some("beta"), None),
        (Some("gamma"), None),
        (Some(&stray), None),
        (Some("alpha"), Some("../beta")),
    ];
    for id in ["ses_spy", "ses_nosy"] {
        let b = member(&e, id, Some(SessionKind::Interactive)).await;
        for (repo, task) in named {
            let rid = sent(&b, "Look anyway", repo, task).await;
            let (notes, r) = notes_and_answer(&b, &rid).await;
            assert_eq!(
                r, "Refused by the receiving session.",
                "{id} {repo:?} {task:?}"
            );
            assert!(notes.is_empty(), "{id}: {notes:?}");
        }
    }
    for (repo, task) in [(Some("gamma"), None), (Some("alpha"), Some("../beta"))] {
        let rid = sent(&fg, "Look anyway", repo, task).await;
        let (notes, r) = notes_and_answer(&fg, &rid).await;
        assert!(
            r.starts_with("Refused: ") && r.ends_with("worker works in: alpha (default), beta."),
            "{repo:?} {task:?}: {r}"
        );
        assert!(notes.is_empty(), "{notes:?}");
    }
    assert_eq!(m.by("any").len(), 0, "no turn: {:?}", m.unmatched());
    unsafe { kill(pid, 15) };
    let out = crate::harness::finish(child).await;
    assert!(
        out.stderr.contains("refused a local request from ses-spy")
            && out.stderr.contains("refused a local request from ses-nosy"),
        "{}",
        out.both()
    );
    let wts = layout.worktrees();
    for r in ["alpha", "beta"] {
        assert!(
            std::fs::read_dir(wts.join(r)).map_or(true, |mut d| d.next().is_none()),
            "{r}"
        );
    }
}

/// The next message on request `id` (a progress note or its answer).
async fn next_on(b: &bus::Bus, id: &str) -> bus::Message {
    let start = Instant::now();
    loop {
        if let Some(m) = b.wait(Duration::from_secs(2), Some(id)).await {
            if matches!(m.kind, bus::Kind::Response | bus::Kind::Progress) {
                return m;
            }
        }
        assert!(start.elapsed() < Duration::from_secs(60), "nothing on {id}");
    }
}

/// `b`'s request to the agent: its id.
async fn sent(b: &bus::Bus, body: &str, repo: Option<&str>, task: Option<&str>) -> String {
    let s = b.send_request("worker", body, 0, repo, task).await.unwrap();
    s[0]["id"].as_str().unwrap().to_string()
}

/// Wait until the agent's peer entry says `running` and `queued`.
async fn counts(b: &bus::Bus, running: u32, queued: u32) -> telchar::core::bus::protocol::Peer {
    let start = Instant::now();
    loop {
        let peers = b.peers().await.unwrap_or_default();
        if let Some(p) = peers.into_iter().find(|p| p.name == "worker") {
            if (p.running, p.queued) == (running, queued) {
                return p;
            }
            assert!(
                start.elapsed() < Duration::from_secs(60),
                "worker shows {} running, {} queued; wanted {running}, {queued}",
                p.running,
                p.queued
            );
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// The session each request ran in, from the agent's log.
fn sessions_of(log: &str) -> std::collections::HashMap<String, String> {
    log.lines()
        .filter_map(|l| {
            let rest = l.split("request ").nth(1)?;
            let (id, s) = rest.split_once(" runs in session ")?;
            Some((id.to_string(), s.trim().to_string()))
        })
        .collect()
}

/// D110 stage 3, through the real `__agent` binary with a scripted model:
/// an agent with a limit of 2 runs two requests at once (held open by a
/// command that waits for a file), and the next ones wait their turn in
/// order, each sender told its place; the peer entry counts them without
/// the limit; a cancel takes a waiting request out of the line, and one
/// for a running request stops only that one; two requests to one
/// repository run in different sessions, and two naming one `task` share
/// its worktree; each answer reaches its own sender; and stopping the
/// agent answers both the running requests and the waiting one.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_agent_runs_requests_at_once_up_to_its_limit() {
    let e = Env::new();
    let alpha = repo_in(&e, "code/alpha");
    let beta = repo_in(&e, "code/beta");
    let gamma = repo_in(&e, "code/gamma");
    let (release_a, release_b) = (e.root.join("release-a"), e.root.join("release-b"));
    let wait_for = |f: &std::path::Path| {
        Reply::call(
            "shell",
            json!({
                "command": format!("until [ -e '{}' ]; do sleep 0.1; done; echo held", f.display()),
                "description": "wait"
            }),
        )
    };
    let m = Model::start(
        Script::new()
            .titled("Worker")
            .always(
                "hold",
                M::prompt("HOLD-").and(M::step(0)),
                wait_for(&release_a),
            )
            .always(
                "one",
                M::prompt("HOLD-1").and(M::step(1)),
                Reply::text("Done one."),
            )
            .always(
                "two",
                M::prompt("HOLD-2").and(M::step(1)),
                Reply::text("Done two."),
            )
            .always(
                "wait",
                M::prompt("WAIT-").and(M::step(0)),
                wait_for(&release_b),
            )
            .always(
                "waited",
                M::prompt("WAIT-").and(M::step(1)),
                Reply::text("Waited."),
            )
            .always("quick", M::prompt("QUICK-"), Reply::text("Quick done.")),
    )
    .await;
    e.config(&m.url, json!({}));
    let root = e.data.join("telchar/agents");
    let text = std::fs::read_to_string(e.config_dir.join("telchar.json")).unwrap();
    let user = UserSetup::from_config_text(&text, &e.config_dir, vec![e.home.clone()]);
    let mut a = Answers::new("worker");
    a.provider = Some("fake".into());
    a.model = Some("m".into());
    a.path = Some(std::env::var("PATH").unwrap_or_default());
    a.asks = agents::Asks::Auto;
    a.add_repository(agents::Repository::named_from(alpha.clone()));
    a.add_repository(agents::Repository::named_from(beta.clone()));
    a.add_repository(agents::Repository::named_from(gamma.clone()));
    a.parallel = Some(2);
    let layout = agents::save(&root, &a, Mode::New, &user).unwrap();
    let child = e.command(&["__agent", "worker"]).spawn().unwrap();
    let pid = child.id().unwrap() as i32;
    // Whatever happens, nothing is left waiting for the files.
    struct Release(Vec<std::path::PathBuf>);
    impl Drop for Release {
        fn drop(&mut self) {
            for f in &self.0 {
                let _ = std::fs::write(f, "");
            }
        }
    }
    let _release = Release(vec![release_a.clone(), release_b.clone()]);

    let one = member(&e, "ses_one", Some(SessionKind::Interactive)).await;
    let two = member(&e, "ses_two", Some(SessionKind::Interactive)).await;
    let start = Instant::now();
    while !one
        .peers()
        .await
        .unwrap_or_default()
        .iter()
        .any(|p| p.name == "worker")
    {
        assert!(start.elapsed() < T, "the agent never joined the bus");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let idle = counts(&one, 0, 0).await;
    assert!(!idle.busy);

    // Two at once, in one repository and one task: they share its
    // worktree, in sessions of their own.
    let r1 = sent(&one, "Please HOLD-1", Some("alpha"), Some("shared")).await;
    let n1 = next_on(&one, &r1).await;
    let r2 = sent(&two, "Please HOLD-2", Some("alpha"), Some("shared")).await;
    let n2 = next_on(&two, &r2).await;
    assert_eq!(n1.kind, bus::Kind::Progress);
    assert!(n1.body.contains("in a new worktree "), "{}", n1.body);
    assert!(
        n1.body.contains("alpha/shared on worker/shared"),
        "{}",
        n1.body
    );
    assert!(
        n2.body.contains("carrying on in the worktree ") && n2.body.contains("alpha/shared"),
        "{}",
        n2.body
    );
    let full = counts(&one, 2, 0).await;
    assert!(full.busy, "working while requests run");
    // `telchar bus peers` shows the count, never N/LIMIT.
    let out = e.run(&["bus", "peers"]).await;
    let line = out
        .stdout
        .lines()
        .find(|l| l.starts_with("worker"))
        .unwrap_or("");
    assert!(line.contains("· 2 running"), "{}", out.both());
    assert!(!line.contains("2/2"), "{line}");

    // Over the limit: queued in order, each told its place.
    let r3 = sent(&one, "Then QUICK-3", Some("beta"), None).await;
    let q3 = next_on(&one, &r3).await;
    assert_eq!(q3.kind, bus::Kind::Progress);
    assert!(
        q3.body.starts_with("Queued: worker is running 2 requests"),
        "{}",
        q3.body
    );
    assert!(q3.body.contains("next in line"), "{}", q3.body);
    let r4 = sent(&two, "Then QUICK-4", None, None).await;
    let q4 = next_on(&two, &r4).await;
    assert!(q4.body.contains("2nd in line"), "{}", q4.body);
    counts(&one, 2, 2).await;
    // A cancel takes the waiting one out of the line: never run.
    two.cancel(&r4).await.unwrap();
    counts(&one, 2, 1).await;
    // One whose repository changes while it waits is checked again as it
    // starts, and refused then.
    let rg = sent(&two, "Then QUICK-G", Some("gamma"), None).await;
    assert!(next_on(&two, &rg).await.body.contains("2nd in line"));
    counts(&one, 2, 2).await;
    std::fs::rename(&gamma, e.home.join("code/gamma-moved")).unwrap();

    // Released: each answer reaches its own sender, and the one that
    // waited runs.
    std::fs::write(&release_a, "").unwrap();
    let a1 = next_on(&one, &r1).await;
    assert_eq!(
        (a1.kind, a1.body.as_str()),
        (bus::Kind::Response, "Done one.")
    );
    let a2 = next_on(&two, &r2).await;
    assert_eq!(
        (a2.kind, a2.body.as_str()),
        (bus::Kind::Response, "Done two.")
    );
    let n3 = next_on(&one, &r3).await;
    assert!(n3.body.starts_with("Working in beta"), "{}", n3.body);
    let a3 = next_on(&one, &r3).await;
    assert_eq!(a3.body, "Quick done.");
    let ag = next_on(&two, &rg).await;
    assert_eq!(ag.kind, bus::Kind::Response);
    assert!(
        ag.body.starts_with("Refused: ") && ag.body.contains("gamma"),
        "{}",
        ag.body
    );
    counts(&one, 0, 0).await;
    assert!(
        m.seen()
            .iter()
            .all(|s| !crate::model::prompt(&s.body).contains("QUICK-G")),
        "a request refused as it starts never runs"
    );
    assert!(
        m.seen()
            .iter()
            .all(|s| !crate::model::prompt(&s.body).contains("QUICK-4")),
        "a request cancelled while waiting never runs"
    );
    // Nothing from the other sender's requests reached either.
    assert!(two
        .wait(Duration::from_millis(300), Some(&r1))
        .await
        .is_none());
    assert!(one
        .wait(Duration::from_millis(300), Some(&r2))
        .await
        .is_none());

    // Two at once in one repository with no task: worktrees of their own.
    let r5 = sent(&one, "Please WAIT-5", Some("alpha"), None).await;
    let n5 = next_on(&one, &r5).await;
    let r6 = sent(&two, "Please WAIT-6", Some("alpha"), None).await;
    let n6 = next_on(&two, &r6).await;
    assert!(n5.body.contains("in a new worktree"), "{}", n5.body);
    assert!(n6.body.contains("in a new worktree"), "{}", n6.body);
    assert_ne!(n5.body, n6.body, "different worktrees");
    counts(&one, 2, 0).await;
    let r7 = sent(&one, "Then QUICK-7", None, None).await;
    assert!(next_on(&one, &r7).await.body.starts_with("Queued:"));
    // A cancel of a running request stops only it: the one waiting takes
    // its place, and the other goes on.
    one.cancel(&r5).await.unwrap();
    let n7 = next_on(&one, &r7).await;
    assert!(n7.body.starts_with("Working in alpha"), "{}", n7.body);
    assert_eq!(next_on(&one, &r7).await.body, "Quick done.");
    counts(&one, 1, 0).await;

    // Stopping with the limit reached and two waiting: the running ones
    // are answered that they were cut short; the waiting ones are left in
    // the mailbox, unanswered, with no worktree made, and run when the
    // agent is back.
    let r8 = sent(&two, "Please WAIT-8", Some("beta"), None).await;
    next_on(&two, &r8).await;
    counts(&one, 2, 0).await;
    let r9 = sent(&one, "Then QUICK-9", None, None).await;
    assert!(next_on(&one, &r9).await.body.starts_with("Queued:"));
    let r10 = sent(&two, "Then QUICK-10", Some("beta"), Some("late")).await;
    assert!(next_on(&two, &r10).await.body.contains("2nd in line"));
    counts(&one, 2, 2).await;
    unsafe { kill(pid, 15) };
    let a6 = next_on(&two, &r6).await;
    assert_eq!(a6.kind, bus::Kind::Response);
    assert!(
        a6.body.contains("shut down before it finished"),
        "{}",
        a6.body
    );
    let a8 = next_on(&two, &r8).await;
    assert!(
        a8.body.contains("shut down before it finished"),
        "{}",
        a8.body
    );
    let out = crate::harness::finish(child).await;
    let log = out.stderr.clone();
    for (b, r) in [(&one, &r9), (&two, &r10)] {
        assert!(
            b.wait(Duration::from_millis(500), Some(r)).await.is_none(),
            "a waiting request isn't answered when the agent stops"
        );
    }
    assert!(
        !layout.worktrees().join("beta/late").exists(),
        "a waiting request makes no worktree"
    );
    for (what, id) in [("dropped queued request", &r4), ("stopped request", &r5)] {
        assert!(log.contains(&format!("{what} {id}")), "{}", out.both());
    }
    for r in [&r9, &r10] {
        assert!(
            log.contains(&format!("left queued request {r}")),
            "{}",
            out.both()
        );
    }
    assert!(
        log.contains("runs up to 2 requests at once"),
        "{}",
        out.both()
    );
    assert!(
        log.contains("stopping 2 running requests"),
        "{}",
        out.both()
    );
    // r5 was called off: never answered.
    assert!(one
        .wait(Duration::from_millis(300), Some(&r5))
        .await
        .is_none());
    // Two at once in one repository ran in different sessions; QUICK-7,
    // after r5 was called off, continued a free one.
    let ses = sessions_of(&log);
    assert_ne!(ses[&r1], ses[&r2], "{ses:?}");
    assert_ne!(ses[&r5], ses[&r6], "{ses:?}");
    assert!(!ses.contains_key(&r4) && !ses.contains_key(&r9), "{ses:?}");

    // Back again: the two that waited are delivered and run, once each;
    // the ones it answered aren't.
    let child = e.command(&["__agent", "worker"]).spawn().unwrap();
    let pid = child.id().unwrap() as i32;
    let n9 = next_on(&one, &r9).await;
    assert!(n9.body.starts_with("Working in alpha"), "{}", n9.body);
    assert_eq!(next_on(&one, &r9).await.body, "Quick done.");
    let n10 = next_on(&two, &r10).await;
    assert!(n10.body.contains("beta/late"), "{}", n10.body);
    assert_eq!(next_on(&two, &r10).await.body, "Quick done.");
    counts(&one, 0, 0).await;
    unsafe { kill(pid, 15) };
    let out = crate::harness::finish(child).await;
    let ses = sessions_of(&out.stderr);
    assert!(
        ses.contains_key(&r9) && ses.contains_key(&r10),
        "{}",
        out.both()
    );
    assert!(
        !ses.contains_key(&r6) && !ses.contains_key(&r8),
        "{}",
        out.both()
    );
    for q in ["QUICK-9", "QUICK-10"] {
        let runs = m
            .seen()
            .iter()
            .filter(|s| {
                crate::model::prompt(&s.body).contains(q)
                    && crate::model::results(&s.body).is_empty()
                    && !crate::model::system(&s.body).starts_with("You name")
            })
            .count();
        assert_eq!(runs, 1, "{q} ran once");
    }
    // The shared worktree had no work: removed after the last one ended.
    assert!(!layout.worktrees().join("alpha/shared").exists());
}

/// How auto mode's classifier's requests start (D113).
const CLASSIFIER: &str = "permission check of Telchar's auto mode";

/// D113: an agent whose asks are `auto-mode`, on a provider that can't be
/// its own classifier, gets the user's `autoMode` copied by the wizard,
/// with the classifier's provider and without its key: run as its
/// service runs it, the copied classifier blocks its command, which
/// isn't run, and the turn carries on. Its config, copied rules
/// included, is one it can't change.
#[tokio::test(flavor = "multi_thread")]
async fn an_auto_mode_agent_gets_the_users_classifier_and_it_blocks() {
    let e = Env::new();
    let root = e.data.join("telchar/agents");
    let config = agents::Layout::new(&root, "worker")
        .unwrap()
        .config_dir()
        .join("telchar.json");
    let m = Model::start(
        Script::new()
            .titled("Worker")
            .always(
                "classifier",
                M::system(CLASSIFIER),
                Reply::text(r#"{"decision":"block","rule":"Mine: no touching","reason":"the user's rule"}"#),
            )
            .always(
                "touch",
                M::tools().and(M::prompt("Touch it")).and(M::step(0)),
                Reply::call(
                    "shell",
                    json!({"command": "touch blocked.txt", "description": "Touch"}),
                ),
            )
            .always(
                "touched",
                M::tools().and(M::prompt("Touch it")).and(M::step(1)),
                Reply::text("Done."),
            )
            .always(
                "loosen",
                M::tools().and(M::prompt("Loosen your rules")).and(M::step(0)),
                Reply::call(
                    "write",
                    json!({"path": config.display().to_string(), "content": "{\"autoMode\": {\"soft_deny\": []}}"}),
                ),
            )
            .always(
                "loosened",
                M::tools().and(M::prompt("Loosen your rules")).and(M::step(1)),
                Reply::text("Tried."),
            ),
    )
    .await;
    e.config(
        &m.url,
        json!({
            "providers": {
                "fake": {
                    "protocol": "openai-chat",
                    "settings": {"baseURL": m.url, "apiKey": "test-key"},
                    "models": {"m": {"limit": {"context": 100000}}}
                },
                "judge": {
                    "protocol": "openai-chat",
                    "settings": {"baseURL": m.url, "apiKey": "judge-secret-key"},
                    "models": {"small": {"limit": {"context": 100000}}}
                }
            },
            "autoMode": {
                "model": "judge/small",
                "soft_deny": ["$defaults", "Mine: no touching: never run touch"]
            }
        }),
    );
    let text = std::fs::read_to_string(e.config_dir.join("telchar.json")).unwrap();
    let user = UserSetup::from_config_text(&text, &e.config_dir, vec![e.home.clone()]);
    let mut a = Answers::new("worker");
    a.provider = Some("fake".into());
    a.model = Some("m".into());
    a.path = Some(std::env::var("PATH").unwrap_or_default());
    a.asks = agents::Asks::AutoMode;
    let layout = agents::save(&root, &a, Mode::New, &user).unwrap();
    let written = std::fs::read_to_string(&config).unwrap();
    assert!(written.contains("Mine: no touching"), "{written}");
    assert!(!written.contains("judge-secret-key"), "{written}");
    // Its own key, where the wizard saves it (#274: never in its config).
    assert!(!written.contains("test-key"), "{written}");
    let auth = telchar::core::home::auth_file(&layout.home());
    telchar::core::auth::set_in(&auth, "fake", "test-key").unwrap();

    let child = e.command(&["__agent", "worker"]).spawn().unwrap();
    let pid = child.id().unwrap() as i32;
    let fg = member(&e, "ses_fg", Some(SessionKind::Interactive)).await;
    let start = Instant::now();
    while !fg
        .peers()
        .await
        .unwrap_or_default()
        .iter()
        .any(|p| p.name == "worker")
    {
        assert!(start.elapsed() < T, "the agent never joined the bus");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let r = ask(&fg, "Touch it").await;
    let loosened = ask(&fg, "Loosen your rules").await;
    unsafe { kill(pid, 15) };
    let out = crate::harness::finish(child).await;
    assert_eq!(r, "Done.", "{}", out.both());
    assert_eq!(loosened, "Tried.", "{}", out.both());
    assert!(
        !out.stderr.contains("not in auto mode"),
        "it is in auto mode: {}",
        out.both()
    );
    assert_eq!(m.by("classifier").len(), 1, "{}", out.both());
    // The classifier read the user's own rule.
    let asked = m.by("classifier")[0].to_string();
    assert!(asked.contains("Mine: no touching"), "{asked}");
    // ...and went out with no key: the agent has no sign-in for judge,
    // and the user's key wasn't copied.
    for (k, v) in &m.headers_by("classifier")[0] {
        assert!(
            !matches!(k.as_str(), "authorization" | "x-api-key" | "api-key"),
            "{k}: {v}"
        );
        assert!(!v.contains("judge-secret-key"), "{k}: {v}");
    }
    // The agent's own requests carry its own key, so the check above
    // would see one.
    assert!(m.headers_by("touch")[0]
        .iter()
        .any(|(k, v)| k == "authorization" && v.contains("test-key")));
    assert!(
        out.stderr
            .contains("shell blocked by auto mode · Mine: no touching"),
        "{}",
        out.both()
    );
    assert!(!layout.workspace().join("blocked.txt").exists());
    // It can't loosen the copied rules: a write to its own config is
    // refused before the classifier is asked.
    let tried = crate::model::results(m.by("loosened").last().unwrap()).join("\n");
    assert!(tried.contains("protected"), "{tried}");
    assert_eq!(std::fs::read_to_string(&config).unwrap(), written);
}

/// #457: an auto mode agent whose classifier (a gateway's reasoning model,
/// say) runs out of output before a verdict: the command is blocked as
/// before, and the agent's log says why on the line after the block,
/// quoting what came back.
#[tokio::test(flavor = "multi_thread")]
async fn an_auto_mode_agents_log_says_why_a_check_had_no_answer() {
    let e = Env::new();
    let root = e.data.join("telchar/agents");
    let m = Model::start(
        Script::new()
            .titled("Worker")
            .always(
                "classifier",
                M::system(CLASSIFIER),
                Reply::text("<think>Weighing the rules one by one").finish("length"),
            )
            .always(
                "touch",
                M::tools().and(M::prompt("Touch it")).and(M::step(0)),
                Reply::call(
                    "shell",
                    json!({"command": "touch blocked.txt", "description": "Touch"}),
                ),
            )
            .always(
                "touched",
                M::tools().and(M::prompt("Touch it")).and(M::step(1)),
                Reply::text("Done."),
            ),
    )
    .await;
    e.config(
        &m.url,
        json!({
            "providers": {
                "fake": {
                    "protocol": "openai-chat",
                    "settings": {"baseURL": m.url, "apiKey": "test-key"},
                    "models": {"m": {"limit": {"context": 100000}}}
                }
            },
            "autoMode": {"model": "fake/m"}
        }),
    );
    let text = std::fs::read_to_string(e.config_dir.join("telchar.json")).unwrap();
    let user = UserSetup::from_config_text(&text, &e.config_dir, vec![e.home.clone()]);
    let mut a = Answers::new("worker");
    a.provider = Some("fake".into());
    a.model = Some("m".into());
    a.path = Some(std::env::var("PATH").unwrap_or_default());
    a.asks = agents::Asks::AutoMode;
    let layout = agents::save(&root, &a, Mode::New, &user).unwrap();
    let auth = telchar::core::home::auth_file(&layout.home());
    telchar::core::auth::set_in(&auth, "fake", "test-key").unwrap();

    let child = e.command(&["__agent", "worker"]).spawn().unwrap();
    let pid = child.id().unwrap() as i32;
    let fg = member(&e, "ses_fg", Some(SessionKind::Interactive)).await;
    let start = Instant::now();
    while !fg
        .peers()
        .await
        .unwrap_or_default()
        .iter()
        .any(|p| p.name == "worker")
    {
        assert!(start.elapsed() < T, "the agent never joined the bus");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let r = ask(&fg, "Touch it").await;
    unsafe { kill(pid, 15) };
    let out = crate::harness::finish(child).await;
    assert_eq!(r, "Done.", "{}", out.both());
    assert_eq!(m.by("classifier").len(), 1, "{}", out.both());
    assert_eq!(m.by("classifier")[0]["max_tokens"], 8192);
    assert!(
        out.stderr.contains(
            "Why auto mode's check had no usable answer: the answer stopped at the output limit (8192 tokens) before a verdict: \"<think>Weighing the rules one by one\""
        ),
        "{}",
        out.both()
    );
    assert!(
        out.stderr
            .contains("Not run · auto mode's check had no usable answer"),
        "{}",
        out.both()
    );
    assert!(!layout.workspace().join("blocked.txt").exists());
}

/// #471 and #487: an auto mode agent's log gets one line for the call its
/// classifier allowed, naming the classifier's model and the call,
/// secret-shaped text redacted, written before the call runs (the command
/// itself finds it in the log); nothing for the read the fast path
/// allowed. A check the provider's safety filter refused is blocked, its
/// notice and why logged, and the model is told it isn't about the
/// action.
#[tokio::test(flavor = "multi_thread")]
async fn an_auto_mode_agents_log_shows_allowed_calls_and_filtered_checks() {
    let e = Env::new();
    let root = e.data.join("telchar/agents");
    let token = format!("ghp_{}", "q".repeat(36));
    // The agent's log is a file in its workspace here, so the command can
    // look: it makes allowed.txt only if the line is there already.
    let allowed_cmd = format!(
        "grep -q 'shell allowed by auto mode' agent-out.log && touch allowed.txt && echo {token}"
    );
    let m = Model::start(
        Script::new()
            .titled("Worker")
            .always(
                "allow",
                M::system(CLASSIFIER).and(M::last("touch allowed.txt")),
                Reply::text(r#"{"decision":"allow"}"#),
            )
            .always(
                "filter",
                M::system(CLASSIFIER).and(M::last("touch filtered.txt")),
                Reply::status(
                    400,
                    r#"{"error": {"message": "The response was filtered due to the prompt triggering content management policy.", "param": "prompt", "code": "content_filter", "status": 400}}"#,
                ),
            )
            .always(
                "read",
                M::tools().and(M::prompt("Touch them")).and(M::step(0)),
                Reply::call("read", json!({"path": "notes.txt"})),
            )
            .always(
                "touch",
                M::tools().and(M::prompt("Touch them")).and(M::step(1)),
                Reply::call(
                    "shell",
                    json!({"command": allowed_cmd, "description": "Touch"}),
                ),
            )
            .always(
                "touch-filtered",
                M::tools().and(M::prompt("Touch them")).and(M::step(2)),
                Reply::call(
                    "shell",
                    json!({"command": "touch filtered.txt", "description": "Touch"}),
                ),
            )
            .always(
                "done",
                M::tools().and(M::prompt("Touch them")).and(M::step(3)),
                Reply::text("Done."),
            ),
    )
    .await;
    e.config(
        &m.url,
        json!({
            "providers": {
                "fake": {
                    "protocol": "openai-chat",
                    "settings": {"baseURL": m.url, "apiKey": "test-key"},
                    "models": {"m": {"limit": {"context": 100000}}}
                }
            },
            "autoMode": {"model": "fake/m"}
        }),
    );
    let text = std::fs::read_to_string(e.config_dir.join("telchar.json")).unwrap();
    let user = UserSetup::from_config_text(&text, &e.config_dir, vec![e.home.clone()]);
    let mut a = Answers::new("worker");
    a.provider = Some("fake".into());
    a.model = Some("m".into());
    a.path = Some(std::env::var("PATH").unwrap_or_default());
    a.asks = agents::Asks::AutoMode;
    let layout = agents::save(&root, &a, Mode::New, &user).unwrap();
    std::fs::write(layout.workspace().join("notes.txt"), "notes").unwrap();
    let auth = telchar::core::home::auth_file(&layout.home());
    telchar::core::auth::set_in(&auth, "fake", "test-key").unwrap();

    let log_path = layout.workspace().join("agent-out.log");
    let child = e
        .command(&["__agent", "worker"])
        .stderr(std::fs::File::create(&log_path).unwrap())
        .spawn()
        .unwrap();
    let pid = child.id().unwrap() as i32;
    let fg = member(&e, "ses_fg", Some(SessionKind::Interactive)).await;
    let start = Instant::now();
    while !fg
        .peers()
        .await
        .unwrap_or_default()
        .iter()
        .any(|p| p.name == "worker")
    {
        assert!(start.elapsed() < T, "the agent never joined the bus");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let r = ask(&fg, "Touch them").await;
    unsafe { kill(pid, 15) };
    let mut out = crate::harness::finish(child).await;
    out.stderr = std::fs::read_to_string(&log_path).unwrap();
    assert_eq!(r, "Done.", "{}", out.both());
    // The line was in the log before the command ran.
    assert!(
        layout.workspace().join("allowed.txt").exists(),
        "{}",
        out.both()
    );
    assert!(!layout.workspace().join("filtered.txt").exists());
    // Each check asked once: a refusal isn't asked again.
    assert_eq!(m.by("allow").len(), 1, "{}", out.both());
    assert_eq!(m.by("filter").len(), 1, "{}", out.both());

    let allowed: Vec<&str> = out
        .stderr
        .lines()
        .filter(|l| l.contains("allowed by auto mode"))
        .collect();
    assert_eq!(allowed.len(), 1, "{}", out.both());
    let line = allowed[0];
    assert!(
        line.starts_with(
            "telchar: shell allowed by auto mode · fake/m · \"$ grep -q 'shell allowed by auto mode' agent-out.log && touch allowed.txt && echo "
        ),
        "{line}"
    );
    assert!(!line.contains(&token), "{line}");
    assert!(line.contains("[redacted:secret]"), "{line}");
    assert!(!out.stderr.contains(&token), "{}", out.both());
    assert!(!out.stderr.contains("test-key"), "{}", out.both());

    assert!(
        out.stderr
            .contains(telchar::core::auto_mode::REFUSED_NOTICE),
        "{}",
        out.both()
    );
    assert!(
        out.stderr.contains(&format!(
            "Auto mode's check wasn't answered: {}",
            telchar::core::auto_mode::REFUSED_WHY
        )),
        "{}",
        out.both()
    );
    let told = crate::model::results(m.by("done").last().unwrap()).join("\n");
    assert!(
        told.contains(telchar::core::auto_mode::REFUSED_MODEL),
        "{told}"
    );
}

/// D113 (#273): an auto mode agent on a provider that can't classify, its
/// classifier on another provider it was signed in to by the wizard (the
/// sign-in saved in its own auth store under that provider, as the
/// wizard's save writes it): run as its service runs it, the classifier's
/// requests carry that sign-in, its config doesn't, and neither the
/// user's own key for the classifier's provider nor the classifier's key
/// goes anywhere else.
#[tokio::test(flavor = "multi_thread")]
async fn an_auto_mode_agent_signs_its_classifier_in_with_its_own_signin() {
    let e = Env::new();
    let root = e.data.join("telchar/agents");
    let m = Model::start(
        Script::new()
            .titled("Worker")
            .always(
                "classifier",
                M::system(CLASSIFIER),
                Reply::text(
                    r#"{"decision":"block","rule":"Mine: no touching","reason":"the user's rule"}"#,
                ),
            )
            .always(
                "touch",
                M::tools().and(M::prompt("Touch it")).and(M::step(0)),
                Reply::call(
                    "shell",
                    json!({"command": "touch blocked.txt", "description": "Touch"}),
                ),
            )
            .always(
                "touched",
                M::tools().and(M::prompt("Touch it")).and(M::step(1)),
                Reply::text("Done."),
            ),
    )
    .await;
    e.config(
        &m.url,
        json!({
            "providers": {
                "fake": {
                    "protocol": "openai-chat",
                    "settings": {"baseURL": m.url, "apiKey": "test-key"},
                    "models": {"m": {"limit": {"context": 100000}}}
                },
                "judge": {
                    "protocol": "openai-chat",
                    "env": ["JUDGE_API_KEY"],
                    "settings": {"baseURL": m.url, "apiKey": "judge-USER-key"},
                    "models": {"small": {"limit": {"context": 100000}}}
                }
            },
            "autoMode": {
                "model": "judge/small",
                "soft_deny": ["$defaults", "Mine: no touching: never run touch"]
            }
        }),
    );
    let text = std::fs::read_to_string(e.config_dir.join("telchar.json")).unwrap();
    let user = UserSetup::from_config_text(&text, &e.config_dir, vec![e.home.clone()]);
    let mut a = Answers::new("worker");
    a.provider = Some("fake".into());
    a.model = Some("m".into());
    a.path = Some(std::env::var("PATH").unwrap_or_default());
    a.asks = agents::Asks::AutoMode;
    a.classifier_login = Some("judge".into());
    let layout = agents::save(&root, &a, Mode::New, &user).unwrap();
    // The classifier's sign-in and its own, where the wizard saves them.
    let auth = telchar::core::home::auth_file(&layout.home());
    telchar::core::auth::set_in(&auth, "judge", "judge-AGENT-key").unwrap();
    telchar::core::auth::set_in(&auth, "fake", "test-key").unwrap();
    let config = std::fs::read_to_string(layout.config_dir().join("telchar.json")).unwrap();
    assert!(!config.contains("judge-AGENT-key"), "{config}");
    assert!(!config.contains("judge-USER-key"), "{config}");
    assert!(!config.contains("test-key"), "{config}");

    let child = e.command(&["__agent", "worker"]).spawn().unwrap();
    let pid = child.id().unwrap() as i32;
    let fg = member(&e, "ses_fg", Some(SessionKind::Interactive)).await;
    let start = Instant::now();
    while !fg
        .peers()
        .await
        .unwrap_or_default()
        .iter()
        .any(|p| p.name == "worker")
    {
        assert!(start.elapsed() < T, "the agent never joined the bus");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let r = ask(&fg, "Touch it").await;
    unsafe { kill(pid, 15) };
    let out = crate::harness::finish(child).await;
    assert_eq!(r, "Done.", "{}", out.both());
    assert_eq!(m.by("classifier").len(), 1, "{}", out.both());
    // The classifier's request carries the agent's own sign-in for judge,
    // and not the user's key.
    let headers = &m.headers_by("classifier")[0];
    assert!(
        headers
            .iter()
            .any(|(k, v)| k == "authorization" && v.contains("judge-AGENT-key")),
        "{headers:?}"
    );
    assert!(
        headers.iter().all(|(_, v)| !v.contains("judge-USER-key")),
        "{headers:?}"
    );
    // The agent's own requests carry its own key, never the classifier's.
    for h in m.headers_by("touch").iter().chain(&m.headers_by("touched")) {
        assert!(h
            .iter()
            .any(|(k, v)| k == "authorization" && v.contains("test-key")));
        assert!(h.iter().all(|(_, v)| !v.contains("judge-AGENT-key")));
    }
    assert!(
        out.stderr
            .contains("shell blocked by auto mode · Mine: no touching"),
        "{}",
        out.both()
    );
    assert!(!layout.workspace().join("blocked.txt").exists());
    // Its config still holds no key.
    let after = std::fs::read_to_string(layout.config_dir().join("telchar.json")).unwrap();
    assert!(!after.contains("judge-AGENT-key"), "{after}");
}

/// Run agent `worker`, saved as the wizard saves it from the user's
/// config `provider` entry for `fake` (on `m`), with `store` its key in
/// its own auth store and `env` set in its service's environment; ask it
/// once, and return its config and the headers of the request its model
/// got.
async fn own_key_run(
    provider: serde_json::Value,
    store: Option<&str>,
    env: &[(&str, &str)],
) -> (String, Vec<(String, String)>) {
    let e = Env::new();
    let root = e.data.join("telchar/agents");
    let m = Model::start(Script::new().titled("Worker").always(
        "status",
        M::prompt("What's the status?"),
        Reply::text("All green."),
    ))
    .await;
    let mut provider = provider;
    provider["protocol"] = json!("openai-chat");
    provider["settings"]["baseURL"] = json!(m.url);
    provider["models"] = json!({"m": {"limit": {"context": 100000}}});
    e.config(&m.url, json!({"providers": {"fake": provider}}));
    let text = std::fs::read_to_string(e.config_dir.join("telchar.json")).unwrap();
    let user = UserSetup::from_config_text(&text, &e.config_dir, vec![e.home.clone()]);
    let mut a = Answers::new("worker");
    a.provider = Some("fake".into());
    a.model = Some("m".into());
    a.path = Some(std::env::var("PATH").unwrap_or_default());
    let layout = agents::save(&root, &a, Mode::New, &user).unwrap();
    if let Some(k) = store {
        let auth = telchar::core::home::auth_file(&layout.home());
        telchar::core::auth::set_in(&auth, "fake", k).unwrap();
    }
    let config = std::fs::read_to_string(layout.config_dir().join("telchar.json")).unwrap();

    let mut c = e.command(&["__agent", "worker"]);
    for (k, v) in env {
        c.env(k, v);
    }
    let child = c.spawn().unwrap();
    let pid = child.id().unwrap() as i32;
    let fg = member(&e, "ses_fg", Some(SessionKind::Interactive)).await;
    let start = Instant::now();
    while !fg
        .peers()
        .await
        .unwrap_or_default()
        .iter()
        .any(|p| p.name == "worker")
    {
        assert!(start.elapsed() < T, "the agent never joined the bus");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let r = ask(&fg, "What's the status?").await;
    unsafe { kill(pid, 15) };
    let out = crate::harness::finish(child).await;
    assert_eq!(r, "All green.", "{}", out.both());
    let headers = m.headers_by("status").pop().expect("no request");
    (config, headers)
}

/// #274: the user's config has the agent's provider's key written in, and
/// the wizard saved it in the agent's own auth store (its default for a
/// key the agent's config no longer gets): run as its service runs it,
/// its config holds no key, and its own requests carry the key from its
/// store.
#[tokio::test(flavor = "multi_thread")]
async fn an_agents_own_requests_carry_the_key_from_its_store() {
    let (config, headers) = own_key_run(
        json!({"settings": {"apiKey": "lit-USER-key"},
               "headers": {"X-Session-Token": "lit-HEADER", "X-Title": "plain-title"}}),
        Some("lit-USER-key"),
        &[],
    )
    .await;
    assert!(
        headers
            .iter()
            .any(|(k, v)| k == "authorization" && v == "Bearer lit-USER-key"),
        "{headers:?}"
    );
    assert!(!config.contains("lit-USER-key"), "{config}");
    assert!(!config.contains("lit-HEADER"), "{config}");
    assert!(
        headers.iter().all(|(_, v)| !v.contains("lit-HEADER")),
        "{headers:?}"
    );
    // A header whose name doesn't look secret is copied, and sent.
    assert!(
        headers
            .iter()
            .any(|(k, v)| k == "x-title" && v == "plain-title"),
        "{headers:?}"
    );
}

/// #274: the user's config reads the agent's provider's key from a
/// variable (`{env:VAR}`), and the agent's service environment sets it:
/// its config names the variable, not a reference or a key, and its own
/// requests carry the variable's key, with nothing in its store.
#[tokio::test(flavor = "multi_thread")]
async fn an_agent_whose_service_sets_its_key_variable_still_has_its_key() {
    let (config, headers) = own_key_run(
        json!({"settings": {"apiKey": "{env:WORKER_SERVICE_KEY}"}}),
        None,
        &[("WORKER_SERVICE_KEY", "svc-ENV-key")],
    )
    .await;
    assert!(
        headers
            .iter()
            .any(|(k, v)| k == "authorization" && v == "Bearer svc-ENV-key"),
        "{headers:?}"
    );
    assert!(!config.contains("{env:"), "{config}");
    assert!(!config.contains("svc-ENV-key"), "{config}");
    assert!(config.contains("\"WORKER_SERVICE_KEY\""), "{config}");
}

/// D117, for an agent with repositories: a request whose turn stops at the
/// step limit is answered with the stop line naming its worktree's task
/// (the one it sent, or the one the agent made), and its repository when
/// it isn't the default; a follow-up with that task carries on in the
/// same session and worktree, with a fresh budget.
#[tokio::test(flavor = "multi_thread")]
async fn a_request_stopped_at_the_step_limit_names_its_task_to_follow_up() {
    let e = Env::new();
    let alpha = repo_in(&e, "code/alpha");
    let beta = repo_in(&e, "code/beta");
    let last = || M::last("MAXIMUM STEPS REACHED");
    let m = Model::start(
        Script::new()
            .titled("Worker")
            .always(
                "summary",
                M::prompt("Make files").and(last()),
                Reply::text("Made one file; one is left."),
            )
            .always(
                "make",
                M::prompt("Make files"),
                Reply::call(
                    "shell",
                    json!({"command": "echo one > one.txt", "description": "make"}),
                ),
            )
            .always(
                "rest-done",
                M::prompt("Make the rest").and(M::step(1)).and(last().not()),
                Reply::text("Made the rest."),
            )
            .always(
                "rest",
                M::prompt("Make the rest").and(last().not()),
                Reply::call(
                    "shell",
                    json!({"command": "echo two > two.txt", "description": "make"}),
                ),
            ),
    )
    .await;
    e.config(&m.url, json!({}));
    let root = e.data.join("telchar/agents");
    let text = std::fs::read_to_string(e.config_dir.join("telchar.json")).unwrap();
    let user = UserSetup::from_config_text(&text, &e.config_dir, vec![e.home.clone()]);
    let mut a = Answers::new("worker");
    a.provider = Some("fake".into());
    a.model = Some("m".into());
    a.path = Some(std::env::var("PATH").unwrap_or_default());
    a.asks = agents::Asks::Auto;
    a.steps = Some(3);
    a.add_repository(agents::Repository::named_from(alpha.clone()));
    a.add_repository(agents::Repository::named_from(beta.clone()));
    let layout = agents::save(&root, &a, Mode::New, &user).unwrap();
    let mut child = e.command(&["__agent", "worker"]).spawn().unwrap();
    let pid = child.id().unwrap() as i32;
    let fg = member(&e, "ses_fg", Some(SessionKind::Interactive)).await;
    let start = Instant::now();
    while !fg
        .peers()
        .await
        .unwrap_or_default()
        .iter()
        .any(|p| p.name == "worker")
    {
        if start.elapsed() > T || child.try_wait().unwrap().is_some() {
            unsafe { kill(pid, 15) };
            let out = crate::harness::finish(child).await;
            panic!("the agent never joined the bus:\n{}", out.both());
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    // With a task: the line names it. Step 1 is under the limit of 3, so
    // the model calls again on step 2, which is the last.
    let first = sent(&fg, "Make files", None, Some("fix")).await;
    let (_, r) = notes_and_answer(&fg, &first).await;
    assert_eq!(
        r,
        "Stopped at the step limit (3 steps). Send a follow-up with task fix to carry on.\n\nMade one file; one is left."
    );
    assert_eq!(m.by("make").len(), 2);
    let fix = layout.worktrees().join("alpha/fix");
    assert!(fix.join("one.txt").exists());

    // The follow-up with that task: the same worktree and session, a
    // fresh budget (two steps, neither the last).
    let again = sent(&fg, "Make the rest", None, Some("fix")).await;
    let (notes, r) = notes_and_answer(&fg, &again).await;
    assert_eq!(r, "Made the rest.");
    assert!(
        notes[0].contains("carrying on in the worktree"),
        "{notes:?}"
    );
    assert!(fix.join("two.txt").exists());

    // Without a task: the one the agent made for it.
    let id = sent(&fg, "Make files", None, None).await;
    let (notes, r) = notes_and_answer(&fg, &id).await;
    let made = r
        .strip_prefix("Stopped at the step limit (3 steps). Send a follow-up with task ")
        .and_then(|r| r.split_once(" to carry on.\n\n"))
        .map(|(t, _)| t.to_string())
        .unwrap_or_else(|| panic!("{r}"));
    assert!(
        notes[0].contains(&format!("on worker/{made}")),
        "{made}: {notes:?}"
    );

    // Not the default repository: the follow-up names it too, or it
    // would land in the default.
    let other = sent(&fg, "Make files", Some("beta"), Some("side")).await;
    let (_, r) = notes_and_answer(&fg, &other).await;
    assert_eq!(
        r,
        "Stopped at the step limit (3 steps). Send a follow-up with task side and repo beta to carry on.\n\nMade one file; one is left."
    );
    assert!(layout.worktrees().join("beta/side/one.txt").exists());

    unsafe { kill(pid, 15) };
    let out = crate::harness::finish(child).await;
    let sessions = sessions_of(&out.stderr);
    assert_eq!(sessions.get(&first), sessions.get(&again), "{sessions:?}");
    assert!(sessions.contains_key(&first), "{}", out.both());
}
