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
