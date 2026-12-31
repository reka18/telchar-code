//! A `telchar headless` agent on tailbus too (D126): saved with
//! `"tailbus": true` and run the way its service runs it (`telchar
//! __agent NAME`), against a scripted model and the fake `tailbus mcp`
//! (`FAKE_TAILBUS_*`). Requests come from a peer on another machine; the
//! agent serves each in the repository it names, refuses one it doesn't
//! have, asks the sender as a tailbus ask, and answers waiting requests
//! "not taken" when it stops. No real tailbus, network, launchd or
//! systemd.
//!
//! The fake finds its "daemon" as tailbus does (#426): a `bus.sock` in the
//! tailbus folder its own environment names. The agent runs with its own
//! `HOME`, so it's found only through the user's folder, which the agent's
//! service names (`TELCHAR_USER_TAILBUS_HOME`), never through the agent's
//! home or the test's environment.

use crate::harness::{python, Env};
use crate::headless::{start_command, Agent};
use crate::model::{Model, Reply, Script, M};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::time::{Duration, Instant};
use telchar::core::agents::{self, Answers, Mode, UserSetup};
use telchar::core::tailbus_peer as peer;

const T: Duration = Duration::from_secs(60);

/// The fake tailbus, with `vars` set for it (`FAKE_TAILBUS_ON_ASK`, say).
struct Fake {
    log: PathBuf,
    bin: PathBuf,
}

fn fake(e: &Env, py: &str, inbox: &Value, vars: &[(&str, &str)]) -> Fake {
    let fixture = format!(
        "{}/../telchar-core/tests/fixtures/tailbus_mcp.py",
        env!("CARGO_MANIFEST_DIR")
    );
    let (log, inbox_file, bin) = (
        e.root.join("tailbus.log"),
        e.root.join("inbox.json"),
        e.root.join("tailbus"),
    );
    std::fs::write(&inbox_file, serde_json::to_vec(inbox).unwrap()).unwrap();
    let mut extra: String = vars.iter().map(|(k, v)| format!("{k}='{v}' ")).collect();
    extra.push_str("FAKE_TAILBUS_NEED_DAEMON=1 ");
    telchar_test_support::write_executable(
        &bin,
        format!(
            "#!/bin/sh\n{extra}FAKE_TAILBUS_LOG='{}' FAKE_TAILBUS_INBOX='{}' exec {py} {fixture} \"$@\"\n",
            log.display(),
            inbox_file.display(),
        ),
    );
    Fake { log, bin }
}

impl Fake {
    fn entries(&self) -> Vec<Value> {
        std::fs::read_to_string(&self.log)
            .unwrap_or_default()
            .lines()
            .filter_map(|l| serde_json::from_str::<Value>(l).ok())
            .collect()
    }

    fn calls(&self, tool: &str) -> Vec<Value> {
        self.entries()
            .into_iter()
            .filter(|e| e["call"] == tool)
            .map(|e| e["args"].clone())
            .collect()
    }

    /// The `msg_send`s replying to `id` that aren't progress notes.
    fn answers(&self, id: &str) -> Vec<String> {
        self.calls("msg_send")
            .into_iter()
            .filter(|a| a["reply_to"] == id && a["progress"] != json!(true))
            .map(|a| a["body"].as_str().unwrap_or("").to_string())
            .collect()
    }

    fn notes(&self, id: &str) -> Vec<String> {
        self.calls("msg_send")
            .into_iter()
            .filter(|a| a["reply_to"] == id && a["progress"] == json!(true))
            .map(|a| a["body"].as_str().unwrap_or("").to_string())
            .collect()
    }

    /// The one answer to `id`, once it comes.
    async fn answer(&self, agent: &Agent, id: &str) -> String {
        let start = Instant::now();
        loop {
            let a = self.answers(id);
            if let Some(first) = a.first() {
                return first.clone();
            }
            assert!(
                start.elapsed() < T,
                "no answer to {id}; the agent said:\n{}\ntailbus saw:\n{}",
                agent.said(),
                std::fs::read_to_string(&self.log).unwrap_or_default()
            );
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }
}

/// A tailbus request from a peer on another machine.
fn request(id: &str, body: &str) -> Value {
    json!({"id": id, "kind": "request", "from": "coord@far-mac", "to": "worker@this-mac",
           "body": body, "reply_to": null, "expects_reply": true, "ext": {}, "owner": null})
}

/// A repository with one commit on `main`, under the world's home.
fn repo_in(e: &Env, rel: &str) -> PathBuf {
    let p = e.home.join(rel);
    std::fs::create_dir_all(p.join("src")).unwrap();
    std::fs::write(p.join("src/lib.txt"), "x\n").unwrap();
    e.git_in(&p, &["init", "-q", "-b", "main"]);
    e.git_in(&p, &["add", "-A"]);
    e.git_in(&p, &["commit", "-q", "--no-gpg-sign", "-m", "first"]);
    p.canonicalize().unwrap()
}

/// The user's tailbus folder, as the wizard resolves it from the user's
/// environment (the test world's: `XDG_STATE_HOME` is set), with the
/// stand-in daemon's socket in it.
fn users_tailbus(e: &Env) -> PathBuf {
    let vars: std::collections::HashMap<String, String> = e.vars().into_iter().collect();
    let dir = telchar::core::tailbus_store::home_for(
        &|k| vars.get(k).map(std::ffi::OsString::from),
        &e.home,
    );
    assert!(!dir.starts_with(e.data.join("telchar/agents")), "{dir:?}");
    daemon_in(&dir);
    dir
}

/// A stand-in for tailbus's daemon in folder `dir`: its socket's name.
fn daemon_in(dir: &std::path::Path) {
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(dir.join("bus.sock"), "").unwrap();
}

/// How the agent's service names the user's tailbus folder.
enum Service {
    /// As the wizard writes it now (#426): the user's folder, resolved
    /// as the user, with the daemon in it.
    Named,
    /// As the wizard writes it now, for an agent whose own config runs
    /// the user's tailbus server (one named `tailbus`, running `tailbus
    /// mcp`), so Telchar adds none.
    NamedOwnServer,
    /// As 1.2.0 wrote it: none named, and no `XDG_STATE_HOME`, which a
    /// login service doesn't have. The account's own home is
    /// `TELCHAR_RELAY_HOME`'s (the test's stand-in for it).
    Unnamed { account_home: PathBuf },
    /// A folder with no daemon in it.
    NoDaemon(PathBuf),
}

/// Agent `worker` saved with `a`'s answers (on tailbus), its own config
/// given `remote`, then run as its service runs it with the fake tailbus.
fn run_agent(e: &Env, a: Answers, remote: Value, f: &Fake) -> Agent {
    run_agent_as(e, a, remote, f, Service::Named)
}

fn run_agent_as(e: &Env, a: Answers, remote: Value, f: &Fake, svc: Service) -> Agent {
    run_agent_own(e, a, json!({ "remote": remote }), f, svc)
}

/// [`run_agent_as`], with each of `own`'s keys set in the agent's own
/// config.
fn run_agent_own(e: &Env, a: Answers, own: Value, f: &Fake, svc: Service) -> Agent {
    run_agent_env(e, a, own, f, svc, &[])
}

/// [`run_agent_own`], with `vars` in the agent's environment.
fn run_agent_env(
    e: &Env,
    mut a: Answers,
    own: Value,
    f: &Fake,
    svc: Service,
    vars: &[(&str, &str)],
) -> Agent {
    let root = e.data.join("telchar/agents");
    let text = std::fs::read_to_string(e.config_dir.join("telchar.json")).unwrap();
    let user = UserSetup::from_config_text(&text, &e.config_dir, vec![e.home.clone()]);
    a.provider = Some("fake".into());
    a.model = Some("m".into());
    a.path = Some(std::env::var("PATH").unwrap_or_default());
    a.tailbus = true;
    let layout = agents::save(&root, &a, Mode::New, &user).unwrap();
    // The ask timeout (and the rest of `own`), in the agent's own config.
    let cfg = layout.config_dir().join("telchar.json");
    let mut v: Value = serde_json::from_str(&std::fs::read_to_string(&cfg).unwrap()).unwrap();
    for (k, x) in own.as_object().unwrap() {
        v[k] = x.clone();
    }
    if matches!(svc, Service::NamedOwnServer) {
        v["mcp"] = json!({"servers": {"tailbus": {
            "type": "local",
            "command": [f.bin.display().to_string(), "mcp"],
        }}});
    }
    std::fs::write(&cfg, serde_json::to_vec_pretty(&v).unwrap()).unwrap();
    let mut c = e.command(&["__agent", "worker"]);
    c.envs(vars.iter().copied());
    c.env("TAILBUS_BIN", &f.bin)
        // Whatever the service's caller had, the agent holds its own name.
        .env("TAILBUS_AGENT", "someone-else");
    match svc {
        Service::Named | Service::NamedOwnServer => {
            c.env(agents::USER_TAILBUS_VAR, users_tailbus(e));
        }
        Service::Unnamed { account_home } => {
            c.env("TELCHAR_RELAY_HOME", account_home);
            // A login service has no XDG_STATE_HOME: it names the user's
            // state folder instead.
            c.env_remove("XDG_STATE_HOME")
                .env(agents::USER_STATE_VAR, e.home.join(".state/telchar"));
        }
        Service::NoDaemon(dir) => {
            c.env(agents::USER_TAILBUS_VAR, dir);
            // A daemon in the agent's own home, where tailbus would look
            // with the agent's `HOME`: never the one it reaches.
            daemon_in(&layout.home().join(".local/state/tailbus"));
        }
    }
    start_command(e, "worker", c)
}

fn status(e: &Env) -> Option<agents::TailbusStatus> {
    let l = agents::Layout::new(&e.data.join("telchar/agents"), "worker").unwrap();
    agents::read_tailbus_status(&l.tailbus_status())
}

/// #426: the agent's tailbus server is given the user's tailbus folder as
/// `TAILBUS_HOME`, never one in the agent's own home, and reaches the
/// daemon there; the agent says it's on tailbus where the dashboard looks.
#[tokio::test(flavor = "multi_thread")]
async fn the_tailbus_server_finds_the_daemon_in_the_users_folder() {
    let Some(py) = python() else {
        eprintln!("skipped: python3 is not installed (the fake tailbus needs it)");
        return;
    };
    let e = Env::new();
    let m = Model::start(Script::new().titled("Worker").always(
        "any",
        M::prompt("Look"),
        Reply::text("Looked."),
    ))
    .await;
    e.config(&m.url, json!({}));
    let f = fake(&e, py, &json!([request("01R1", "Look around")]), &[]);
    let agent = run_agent(&e, Answers::new("worker"), json!({}), &f);
    assert_eq!(f.answer(&agent, "01R1").await, "Looked.");
    let started = f
        .entries()
        .into_iter()
        .find_map(|e| e.get("home").cloned())
        .unwrap();
    let users = users_tailbus(&e);
    assert_eq!(started["TAILBUS_HOME"], users.display().to_string());
    // Its own HOME is the agent's: without TAILBUS_HOME it'd look there.
    assert!(
        started["HOME"]
            .as_str()
            .unwrap()
            .contains("telchar/agents/worker/home"),
        "{started}"
    );
    agent.wait_for("on tailbus as worker").await;
    assert_eq!(status(&e), Some(agents::TailbusStatus::On));
    let (out, said) = agent.stop().await;
    assert_eq!(out.code, Some(0), "{}\n{said}", out.both());
}

/// #426: an agent whose own config runs the user's tailbus server gets
/// the user's tailbus folder for it too, and gets on through it.
#[tokio::test(flavor = "multi_thread")]
async fn the_agents_own_tailbus_server_finds_the_daemon_in_the_users_folder() {
    let Some(py) = python() else {
        eprintln!("skipped: python3 is not installed (the fake tailbus needs it)");
        return;
    };
    let e = Env::new();
    let m = Model::start(Script::new().titled("Worker").always(
        "any",
        M::prompt("Look"),
        Reply::text("Looked."),
    ))
    .await;
    e.config(&m.url, json!({}));
    let f = fake(&e, py, &json!([request("01R1", "Look around")]), &[]);
    let agent = run_agent_as(
        &e,
        Answers::new("worker"),
        json!({}),
        &f,
        Service::NamedOwnServer,
    );
    assert_eq!(f.answer(&agent, "01R1").await, "Looked.");
    let started: Vec<Value> = f
        .entries()
        .into_iter()
        .filter_map(|e| e.get("home").cloned())
        .collect();
    // Its own server only: Telchar added none.
    assert_eq!(started.len(), 1, "{started:?}");
    assert_eq!(
        started[0]["TAILBUS_HOME"],
        users_tailbus(&e).display().to_string()
    );
    assert_eq!(started_as(&f).as_deref(), Some("worker"));
    agent.wait_for("on tailbus as worker").await;
    let (out, said) = agent.stop().await;
    assert_eq!(out.code, Some(0), "{}\n{said}", out.both());
}

/// #426: an agent whose service names no tailbus folder (set up by 1.2.0)
/// uses the account's own home's, by tailbus's default rule, and gets on
/// without the wizard being run again.
#[tokio::test(flavor = "multi_thread")]
async fn an_agent_set_up_before_426_uses_the_accounts_tailbus_folder() {
    let Some(py) = python() else {
        eprintln!("skipped: python3 is not installed (the fake tailbus needs it)");
        return;
    };
    let e = Env::new();
    let m = Model::start(Script::new().titled("Worker").always(
        "any",
        M::prompt("Look"),
        Reply::text("Looked."),
    ))
    .await;
    e.config(&m.url, json!({}));
    let f = fake(&e, py, &json!([request("01R1", "Look around")]), &[]);
    let account = e.root.join("account");
    daemon_in(&account.join(".local/state/tailbus"));
    let agent = run_agent_as(
        &e,
        Answers::new("worker"),
        json!({}),
        &f,
        Service::Unnamed {
            account_home: account.clone(),
        },
    );
    assert_eq!(f.answer(&agent, "01R1").await, "Looked.");
    let started = f
        .entries()
        .into_iter()
        .find_map(|e| e.get("home").cloned())
        .unwrap();
    assert_eq!(
        started["TAILBUS_HOME"],
        account.join(".local/state/tailbus").display().to_string()
    );
    let (out, said) = agent.stop().await;
    assert_eq!(out.code, Some(0), "{}\n{said}", out.both());
}

/// #426: with no daemon in the user's folder (only in the agent's own
/// home, where tailbus must not look), the agent isn't on tailbus: it
/// says why in its log and where the dashboard looks, and stays on the
/// local bus.
#[tokio::test(flavor = "multi_thread")]
async fn no_daemon_in_the_users_folder_is_said_not_on_tailbus() {
    let Some(py) = python() else {
        eprintln!("skipped: python3 is not installed (the fake tailbus needs it)");
        return;
    };
    let e = Env::new();
    let m = Model::start(Script::new().titled("Worker")).await;
    e.config(&m.url, json!({}));
    let f = fake(&e, py, &json!([]), &[]);
    let empty = e.root.join("no-daemon/tailbus");
    std::fs::create_dir_all(&empty).unwrap();
    let agent = run_agent_as(
        &e,
        Answers::new("worker"),
        json!({}),
        &f,
        Service::NoDaemon(empty.clone()),
    );
    agent
        .wait_for("not on tailbus: tailbus refused worker: the tailbus daemon isn't running")
        .await;
    let start = Instant::now();
    let st = loop {
        if let Some(st) = status(&e) {
            break st;
        }
        assert!(start.elapsed() < T, "no status:\n{}", agent.said());
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    let agents::TailbusStatus::Off { reason } = st else {
        panic!("{st:?}");
    };
    assert!(
        reason.contains("the tailbus daemon isn't running")
            && reason.contains(&empty.display().to_string()),
        "{reason}"
    );
    let (out, said) = agent.stop().await;
    assert_eq!(out.code, Some(0), "{}\n{said}", out.both());
    assert!(!said.contains("on tailbus as worker"), "{said}");
}

fn started_as(f: &Fake) -> Option<String> {
    f.entries()
        .iter()
        .find_map(|e| e["started"]["TAILBUS_AGENT"].as_str().map(str::to_string))
}

/// D126 with repositories (requests at once): a tailbus request naming a
/// repository in its first line is served in a worktree of it, its sender
/// told where in a progress note and answered with the turn's text; one
/// naming a repository the agent doesn't have is refused with the list,
/// with no turn. The agent holds its own name on tailbus.
#[tokio::test(flavor = "multi_thread")]
async fn a_tailbus_request_is_served_in_the_repository_it_names_and_answered() {
    crate::need_git!();
    let Some(py) = python() else {
        eprintln!("skipped: python3 is not installed (the fake tailbus needs it)");
        return;
    };
    let e = Env::new();
    let alpha = repo_in(&e, "code/alpha");
    let beta = repo_in(&e, "code/beta");
    let m = Model::start(
        Script::new()
            .titled("Worker")
            .always(
                "beta",
                M::prompt("tailbus-message").and(M::prompt("Look here")),
                Reply::text("Looked in beta."),
            )
            .always("other", M::prompt("Look"), Reply::text("Looked.")),
    )
    .await;
    e.config(&m.url, json!({}));
    let f = fake(
        &e,
        py,
        &json!([
            request("01R1", "repo: beta\nLook here"),
            request("01R2", "repo: nope\nLook there"),
            request("01R3", "Look around"),
            request("01R4", "Repository: beta\nLook there"),
        ]),
        &[],
    );
    let mut a = Answers::new("worker");
    a.asks = agents::Asks::Auto;
    a.add_repository(agents::Repository::named_from(alpha.clone()));
    a.add_repository(agents::Repository::named_from(beta.clone()));
    let agent = run_agent(&e, a, json!({}), &f);

    assert_eq!(f.answer(&agent, "01R1").await, "Looked in beta.");
    let notes = f.notes("01R1");
    assert!(
        notes
            .iter()
            .any(|n| n.starts_with("Working in beta (~/code/beta)")),
        "{notes:?}"
    );
    let refused = f.answer(&agent, "01R2").await;
    assert!(refused.starts_with("Refused:"), "{refused}");
    assert!(
        refused.contains("alpha") && refused.contains("beta"),
        "{refused}"
    );
    assert_eq!(f.answers("01R1").len(), 1, "answered once");
    // Its place, in Telchar's words, outside the sender's message.
    let sent = serde_json::to_string(m.by("beta").last().unwrap()).unwrap();
    assert!(
        sent.contains("this request works in the repository beta"),
        "{sent}"
    );
    // No `repo:` line: the default repository.
    assert_eq!(f.answer(&agent, "01R3").await, "Looked.");
    assert!(
        f.notes("01R3")
            .iter()
            .any(|n| n.starts_with("Working in alpha (~/code/alpha), worker's default")),
        "{:?}",
        f.notes("01R3")
    );
    // A line that looks like one and isn't: refused, not the default.
    let refused = f.answer(&agent, "01R4").await;
    assert!(
        refused.starts_with("Refused:") && refused.contains("Repository: beta"),
        "{refused}"
    );
    assert_eq!(
        m.by("other").len(),
        1,
        "only the default one: {:?}",
        m.unmatched()
    );
    assert_eq!(started_as(&f).as_deref(), Some("worker"));
    let said = agent.said();
    assert!(said.contains("on tailbus as worker"), "{said}");
    assert!(
        said.contains("tailbus request 01R1 from coord@far-mac in beta"),
        "{said}"
    );
    let (out, said) = agent.stop().await;
    assert_eq!(out.code, Some(0), "{}\n{said}", out.both());
}

/// #436: a request that names no repository in its first lines but has a
/// `repo:` or `task:` line below them (after an introduction) is refused
/// with the reason, the list and an example of the right form, before any
/// worktree or turn: never run in the default repository. One in a fenced
/// code block is the request's own text, so that request runs in the
/// default, and its progress note says how to name another.
#[tokio::test(flavor = "multi_thread")]
async fn a_repo_line_below_the_first_lines_is_refused_not_run_in_the_default() {
    crate::need_git!();
    let Some(py) = python() else {
        eprintln!("skipped: python3 is not installed (the fake tailbus needs it)");
        return;
    };
    let e = Env::new();
    let alpha = repo_in(&e, "code/alpha");
    let beta = repo_in(&e, "code/beta");
    let m = Model::start(
        Script::new()
            .titled("Worker")
            .always(
                "fenced",
                M::prompt("Read the block"),
                Reply::text("Read it."),
            )
            .always("refused", M::prompt("Look there"), Reply::text("Looked.")),
    )
    .await;
    e.config(&m.url, json!({}));
    let f = fake(
        &e,
        py,
        &json!([
            request("01L1", "Hi, a request for you.\nrepo: beta\nLook there"),
            request("01L2", "Hi.\n\n  TASK: fix-it\nLook there"),
            request("01L3", "task: t1\nPlease\nRepo: beta\nLook there"),
            request("01L4", "Read the block:\n```\nrepo: beta\n```\nthen stop."),
        ]),
        &[],
    );
    let mut a = Answers::new("worker");
    a.asks = agents::Asks::Auto;
    a.add_repository(agents::Repository::named_from(alpha.clone()));
    a.add_repository(agents::Repository::named_from(beta.clone()));
    let agent = run_agent(&e, a, json!({}), &f);

    for (id, line) in [
        ("01L1", "repo: beta"),
        ("01L2", "TASK: fix-it"),
        ("01L3", "Repo: beta"),
    ] {
        let refused = f.answer(&agent, id).await;
        assert!(refused.starts_with("Refused: "), "{id}: {refused}");
        assert!(
            refused.contains("`repo:` and `task:` must be the first lines of the request")
                && refused.contains(&format!("{line:?}")),
            "{id}: {refused}"
        );
        assert!(
            refused.contains("worker works in: alpha (default), beta."),
            "{id}: {refused}"
        );
        assert!(
            refused.contains("put `repo: NAME` on the request's first line")
                && refused.contains("\nrepo: alpha\n"),
            "{id}: {refused}"
        );
        // Refused before any worktree: no progress note, answered once.
        assert!(f.notes(id).is_empty(), "{id}: {:?}", f.notes(id));
        assert_eq!(f.answers(id).len(), 1, "{id}");
    }
    // In a code block: the default, and the note says how to name one.
    assert_eq!(f.answer(&agent, "01L4").await, "Read it.");
    let notes = f.notes("01L4");
    assert!(
        notes.iter().any(|n| n.starts_with(
            "Working in alpha (~/code/alpha), worker's default; to name another, put `repo: NAME` on the request's first line"
        )),
        "{notes:?}"
    );
    assert_eq!(m.by("refused").len(), 0, "no turn for a refused one");
    assert_eq!(m.by("fenced").len(), 1, "{:?}", m.unmatched());
    let (out, said) = agent.stop().await;
    assert_eq!(out.code, Some(0), "{}\n{said}", out.both());
    for id in ["01L1", "01L2", "01L3"] {
        assert!(
            said.contains(&format!(
                "refused request {id} from coord@far-mac: a repo or task line after its first lines"
            )),
            "{id}: {said}"
        );
        assert!(
            !said.contains(&format!("request {id} from coord@far-mac in")),
            "{said}"
        );
    }
    // Nothing was made in either repository: beta was never touched, and
    // the code-block request's clean worktree in alpha is gone again.
    for repo in [&alpha, &beta] {
        assert_eq!(
            e.git_in(repo, &["worktree", "list", "--porcelain"])
                .matches("worktree ")
                .count(),
            1,
            "{}",
            repo.display()
        );
        assert_eq!(
            e.git_in(repo, &["branch", "--list", "worker/*"]),
            "",
            "{}",
            repo.display()
        );
    }
}

/// #436 for an agent with no repositories: a `repo:` line below the first
/// lines is refused as a first-line one is, with no turn; prose after
/// `Task:` (more than one word) is the request, and runs.
#[tokio::test(flavor = "multi_thread")]
async fn without_repositories_a_late_repo_line_is_refused_and_task_prose_runs() {
    let Some(py) = python() else {
        eprintln!("skipped: python3 is not installed (the fake tailbus needs it)");
        return;
    };
    let e = Env::new();
    let m = Model::start(
        Script::new()
            .titled("Worker")
            .always("prose", M::prompt("flaky date test"), Reply::text("Fixed."))
            .always("late", M::prompt("Look there"), Reply::text("Looked.")),
    )
    .await;
    e.config(&m.url, json!({}));
    let f = fake(
        &e,
        py,
        &json!([
            request("01N1", "Hi, a request for you.\nrepo: beta\nLook there"),
            request("01N2", "Hi.\nTask: fix the flaky date test in utils.rs"),
        ]),
        &[],
    );
    let mut a = Answers::new("worker");
    a.asks = agents::Asks::Auto;
    let agent = run_agent(&e, a, json!({}), &f);
    assert_eq!(
        f.answer(&agent, "01N1").await,
        "Refused: worker works in its own workspace and takes no repository or task."
    );
    assert_eq!(f.answer(&agent, "01N2").await, "Fixed.");
    assert_eq!(m.by("late").len(), 0, "no turn for the refused one");
    assert_eq!(m.by("prose").len(), 1, "{:?}", m.unmatched());
    let (out, said) = agent.stop().await;
    assert_eq!(out.code, Some(0), "{}\n{said}", out.both());
    assert!(
        said.contains(
            "refused request 01N1 from coord@far-mac: a repo or task line after its first lines"
        ),
        "{said}"
    );
}

/// What a sender the agent's receive rules refuse is answered, whatever
/// its request says (#439).
const NOT_RECEIVED: &str = "Refused by the receiving session.";

/// #439: the agent's `tailbus_receive` rules decide before its repository
/// checks. A peer they refuse, by a deny or by an ask nobody here can
/// answer, gets only the receive refusal, the same whether its request
/// names a real repository, one the agent doesn't have, a late `repo:`
/// line, an unreadable one, a bad `task` or none: never the agent's
/// repositories, no progress note, no worktree, no turn. A peer they
/// allow still gets each naming refusal (#436, #437).
#[tokio::test(flavor = "multi_thread")]
async fn the_receive_rules_decide_before_the_repository_checks() {
    crate::need_git!();
    let Some(py) = python() else {
        eprintln!("skipped: python3 is not installed (the fake tailbus needs it)");
        return;
    };
    let e = Env::new();
    let alpha = repo_in(&e, "code/alpha");
    let beta = repo_in(&e, "code/beta");
    let m = Model::start(Script::new().titled("Worker").always(
        "any",
        M::prompt("Look"),
        Reply::text("Looked."),
    ))
    .await;
    e.config(&m.url, json!({}));
    let bodies = [
        "repo: beta\nLook here",
        "repo: nope\nLook here",
        "Hi, a request for you.\nrepo: beta\nLook here",
        "Look around",
        "Repository: beta\nLook here",
        "repo: alpha\ntask: ../beta\nLook here",
    ];
    let from = |id: String, who: &str, body: &str| {
        let mut r = request(&id, body);
        r["from"] = json!(who);
        r
    };
    let mut inbox = Vec::new();
    for (i, body) in bodies.iter().enumerate() {
        inbox.push(from(format!("01S{i}"), "spy@far-mac", body));
        inbox.push(from(format!("01Q{i}"), "nosy@far-mac", body));
    }
    let allowed = [
        (
            "01C1",
            "repo: nope\nLook here",
            "worker works in: alpha (default), beta.",
        ),
        (
            "01C2",
            "Hi, a request for you.\nrepo: beta\nLook here",
            "`repo:` and `task:` must be the first lines of the request",
        ),
        ("01C3", "Repository: beta\nLook here", "Repository: beta"),
        (
            "01C4",
            "repo: alpha\ntask: ../beta\nLook here",
            "worker works in: alpha (default), beta.",
        ),
    ];
    for (id, body, _) in allowed {
        inbox.push(request(id, body));
    }
    let f = fake(&e, py, &json!(inbox), &[]);
    let mut a = Answers::new("worker");
    a.add_repository(agents::Repository::named_from(alpha.clone()));
    a.add_repository(agents::Repository::named_from(beta.clone()));
    let agent = run_agent_own(
        &e,
        a,
        json!({"permissions": [
            {"action": "tailbus_receive", "resource": "spy@far-mac", "effect": "deny"},
            {"action": "tailbus_receive", "resource": "nosy@far-mac", "effect": "ask"}
        ]}),
        &f,
        Service::Named,
    );

    for (id, _, says) in allowed {
        let refused = f.answer(&agent, id).await;
        assert!(refused.starts_with("Refused: "), "{id}: {refused}");
        assert!(refused.contains(says), "{id}: {refused}");
    }
    for (i, body) in bodies.iter().enumerate() {
        for id in [format!("01S{i}"), format!("01Q{i}")] {
            let refused = f.answer(&agent, &id).await;
            assert_eq!(refused, NOT_RECEIVED, "{id}: {body:?}");
            assert!(f.notes(&id).is_empty(), "{id}: {:?}", f.notes(&id));
            assert_eq!(f.answers(&id).len(), 1, "{id}");
        }
    }
    assert_eq!(m.by("any").len(), 0, "no turn: {:?}", m.unmatched());
    assert!(f.calls("ask_send").is_empty(), "nothing asked of a peer");
    let (out, said) = agent.stop().await;
    assert_eq!(out.code, Some(0), "{}\n{said}", out.both());
    assert!(
        said.contains("refused a tailbus request from spy@far-mac")
            && said.contains("refused a tailbus request from nosy@far-mac"),
        "{said}"
    );
    for repo in [&alpha, &beta] {
        assert_eq!(
            e.git_in(repo, &["worktree", "list", "--porcelain"])
                .matches("worktree ")
                .count(),
            1,
            "{}",
            repo.display()
        );
    }
}

/// The agent's own config with no `remote`: a file outside the project to
/// read, which asks.
fn outside(e: &Env, text: &str) -> String {
    let dir = e.root.join("outside");
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join("secret.txt");
    std::fs::write(&p, text).unwrap();
    p.display().to_string()
}

fn reads(path: &str) -> Script {
    Script::new()
        .titled("Worker")
        .always(
            "read",
            M::tools().and(M::prompt("Read it")).and(M::step(0)),
            Reply::call("read", json!({"path": path})),
        )
        .always(
            "done",
            M::prompt("Read it").and(M::step(1)),
            Reply::text("Done reading."),
        )
}

fn results(m: &Model, label: &str) -> String {
    m.by(label)
        .last()
        .map(|b| crate::model::results(b).join("\n"))
        .unwrap_or_default()
}

/// D126: what would ask in a tailbus request's turn goes to its sender as
/// a tailbus `ask` (`ask_send`, `reply_to` the request), and the sender's
/// answer decides it; with no answer within `remote.prompt_timeout` it's
/// refused, and the model is told why.
#[tokio::test(flavor = "multi_thread")]
async fn an_ask_goes_to_the_tailbus_sender_and_its_answer_decides() {
    let Some(py) = python() else {
        eprintln!("skipped: python3 is not installed (the fake tailbus needs it)");
        return;
    };
    for (answer, from, repos, expect) in [
        (Some(r#"{"reply": "once"}"#), None, false, "tailbus-secret"),
        (None, None, false, "answered within 3 seconds"),
        // Parallel: a request in a repository asks its own sender.
        (Some(r#"{"reply": "once"}"#), None, true, "tailbus-secret"),
        // Only the sender asked can answer.
        (
            Some(r#"{"reply": "once"}"#),
            Some("evil@near-mac"),
            false,
            "answered within 3 seconds",
        ),
    ] {
        let e = Env::new();
        let path = outside(&e, "tailbus-secret");
        let m = Model::start(reads(&path)).await;
        e.config(&m.url, json!({}));
        let mut vars: Vec<(&str, &str)> = answer
            .map(|a| ("FAKE_TAILBUS_ON_ASK", a))
            .into_iter()
            .collect();
        vars.extend(from.map(|f| ("FAKE_TAILBUS_ANSWER_FROM", f)));
        let f = fake(&e, py, &json!([request("01R1", "Read it")]), &vars);
        let mut a = Answers::new("worker");
        if repos {
            crate::need_git!();
            a.add_repository(agents::Repository::named_from(repo_in(&e, "code/alpha")));
        }
        let agent = run_agent(&e, a, json!({"prompt_timeout": "3s"}), &f);
        assert_eq!(f.answer(&agent, "01R1").await, "Done reading.");
        let r = results(&m, "done");
        assert!(r.contains(expect), "{answer:?}: {r}");
        if expect != "tailbus-secret" {
            assert!(!r.contains("tailbus-secret"), "{r}");
        }
        if from.is_some() {
            // The answer can come before the agent registers its ask or
            // after: the line is logged either way, and can land in the
            // log after the request's answer, so wait for it.
            agent
                .wait_for("ignored an answer to ask 01ASK1 from evil@near-mac")
                .await;
        }
        let asks = f.calls("ask_send");
        assert_eq!(asks.len(), 1, "{asks:?}");
        assert_eq!(asks[0]["reply_to"], "01R1");
        assert_eq!(asks[0]["ask"]["permission"]["action"], "external_directory");
        assert_eq!(
            asks[0]["ask"]["permission"]["offer"],
            json!(["once", "session", "reject"])
        );
        let (out, said) = agent.stop().await;
        assert_eq!(out.code, Some(0), "{}\n{said}", out.both());
    }
}

/// D126, #397, one request at a time: while one tailbus request's turn
/// runs, another waits; stopping the agent answers the running one that
/// it was shut down and the waiting one "not taken", each once.
#[tokio::test(flavor = "multi_thread")]
async fn stopping_answers_the_waiting_tailbus_requests() {
    let Some(py) = python() else {
        eprintln!("skipped: python3 is not installed (the fake tailbus needs it)");
        return;
    };
    let e = Env::new();
    let m = Model::start(Script::new().titled("Worker").always(
        "slow",
        M::prompt("Take your time"),
        Reply::text("…").then_stall(),
    ))
    .await;
    e.config(&m.url, json!({}));
    let f = fake(
        &e,
        py,
        &json!([
            request("01R1", "Take your time"),
            request("01R2", "Take your time too"),
        ]),
        &[],
    );
    let agent = run_agent(&e, Answers::new("worker"), json!({}), &f);
    let start = Instant::now();
    while m.by("slow").is_empty() {
        assert!(start.elapsed() < T, "never started:\n{}", agent.said());
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let (out, said) = agent.stop().await;
    assert_eq!(out.code, Some(0), "{}\n{said}", out.both());
    let first = f.answers("01R1");
    assert_eq!(first.len(), 1, "{first:?}");
    assert!(first[0].contains("shut down"), "{first:?}");
    assert_eq!(
        f.answers("01R2"),
        vec![telchar::core::relayed::CLOSED.to_string()],
        "{said}"
    );
    assert!(said.contains("answered tailbus request 01R2"), "{said}");
}

/// D126: "for this session" from one tailbus sender covers that sender's
/// later requests only: another sender is asked again.
#[tokio::test(flavor = "multi_thread")]
async fn a_session_answer_covers_only_that_sender() {
    let Some(py) = python() else {
        eprintln!("skipped: python3 is not installed (the fake tailbus needs it)");
        return;
    };
    let e = Env::new();
    let path = outside(&e, "tailbus-secret");
    let m = Model::start(reads(&path)).await;
    e.config(&m.url, json!({}));
    let mut other = request("01R2", "Read it");
    other["from"] = json!("other@far-mac");
    let f = fake(
        &e,
        py,
        &json!([
            request("01R1", "Read it"),
            other,
            request("01R3", "Read it")
        ]),
        &[("FAKE_TAILBUS_ON_ASK", r#"{"reply": "session"}"#)],
    );
    let agent = run_agent(
        &e,
        Answers::new("worker"),
        json!({"prompt_timeout": "30s"}),
        &f,
    );
    for id in ["01R1", "01R2", "01R3"] {
        assert_eq!(f.answer(&agent, id).await, "Done reading.");
    }
    let asked: Vec<Value> = f
        .calls("ask_send")
        .into_iter()
        .map(|a| a["reply_to"].clone())
        .collect();
    assert_eq!(asked, vec![json!("01R1"), json!("01R2")]);
    let (out, said) = agent.stop().await;
    assert_eq!(out.code, Some(0), "{}\n{said}", out.both());
}

/// #450, over tailbus, as over the local bus
/// (`agent_asks::a_session_grant_covers_the_identical_request_on_the_local_bus`,
/// the same command and script): a sender's "session" covers the
/// identical request for as long as the agent runs, as Claude Code's own
/// "don't ask again this session" does. The command is asked about once
/// in the first request, not again later in it nor in that sender's next
/// request; a different command from that sender is asked, and so is
/// another sender.
#[tokio::test(flavor = "multi_thread")]
async fn a_session_answer_covers_the_identical_request_over_tailbus() {
    use crate::agent_asks::{
        other_command, runs_twice, session_command, shell_allowed, RUN_OTHER, RUN_TWICE,
    };
    let Some(py) = python() else {
        eprintln!("skipped: python3 is not installed (the fake tailbus needs it)");
        return;
    };
    let e = Env::new();
    let command = session_command(&e);
    let m = Model::start(runs_twice(&command)).await;
    e.config(&m.url, shell_allowed());
    let mut other = request("01R4", RUN_TWICE);
    other["from"] = json!("other@far-mac");
    let f = fake(
        &e,
        py,
        &json!([
            request("01R1", RUN_TWICE),
            request("01R2", RUN_TWICE),
            request("01R3", RUN_OTHER),
            other
        ]),
        &[("FAKE_TAILBUS_ON_ASK", r#"{"reply": "session"}"#)],
    );
    let agent = run_agent(
        &e,
        Answers::new("worker"),
        json!({"prompt_timeout": "30s"}),
        &f,
    );
    for id in ["01R1", "01R2", "01R3", "01R4"] {
        assert_eq!(f.answer(&agent, id).await, "Built.");
    }
    let asked: Vec<(Value, Value)> = f
        .calls("ask_send")
        .iter()
        .map(|a| {
            assert_eq!(
                a["ask"]["permission"]["action"], "external_directory",
                "{a}"
            );
            (
                a["reply_to"].clone(),
                a["ask"]["permission"]["resource"].clone(),
            )
        })
        .collect();
    // Once for the command, once for the other one (the same sender), and
    // once for the other sender.
    assert_eq!(
        asked,
        vec![
            (json!("01R1"), json!(command)),
            (json!("01R3"), json!(other_command(&command))),
            (json!("01R4"), json!(command)),
        ]
    );
    let (out, said) = agent.stop().await;
    assert_eq!(out.code, Some(0), "{}\n{said}", out.both());
}

/// #454, over tailbus, as over the local bus
/// (`agent_asks::a_session_grant_never_covers_a_guarded_read_on_the_local_bus`,
/// the same files and script): a sender's "session" to a plain read keeps
/// what "always" would save (`read *`), yet a secret file's guard still
/// asks that sender about the secret, each time, though it answers
/// "session" too.
#[tokio::test(flavor = "multi_thread")]
async fn a_session_answer_never_covers_a_guarded_read_over_tailbus() {
    use crate::agent_asks::{plain_and_secret, reads_ask, reads_both, READ_PLAIN, READ_SECRET};
    let Some(py) = python() else {
        eprintln!("skipped: python3 is not installed (the fake tailbus needs it)");
        return;
    };
    let e = Env::new();
    let (plain, secret) = plain_and_secret(&e);
    let m = Model::start(reads_both(&plain, &secret)).await;
    e.config(&m.url, json!({}));
    let f = fake(
        &e,
        py,
        &json!([
            request("01R1", READ_PLAIN),
            request("01R2", READ_SECRET),
            request("01R3", READ_SECRET)
        ]),
        &[("FAKE_TAILBUS_ON_ASK", r#"{"reply": "session"}"#)],
    );
    // Every read asks, by the agent's own rules.
    let mut own = reads_ask();
    own["remote"] = json!({"prompt_timeout": "30s"});
    let agent = run_agent_own(&e, Answers::new("worker"), own, &f, Service::Named);
    for id in ["01R1", "01R2", "01R3"] {
        assert_eq!(f.answer(&agent, id).await, "Done.");
    }
    let asked: Vec<(Value, Value, bool)> = f
        .calls("ask_send")
        .iter()
        .map(|a| {
            let p = &a["ask"]["permission"];
            let secret = p["resource"].as_str().is_some_and(|r| r.ends_with(".env"));
            (a["reply_to"].clone(), p["action"].clone(), secret)
        })
        .collect();
    // The plain read's folder and the read itself; then the secret, in
    // each request that reads it.
    assert_eq!(
        asked,
        vec![
            (json!("01R1"), json!("external_directory"), false),
            (json!("01R1"), json!("read"), false),
            (json!("01R2"), json!("read"), true),
            (json!("01R3"), json!("read"), true),
        ],
        "{:?}",
        f.calls("ask_send")
    );
    let (out, said) = agent.stop().await;
    assert_eq!(out.code, Some(0), "{}\n{said}", out.both());
}

/// D126: the sender calling its request off while the agent asks it ends
/// the ask and the turn, and nothing answers the request; the agent
/// stopping while an ask waits (with no timeout) answers the request that
/// it was shut down, once.
#[tokio::test(flavor = "multi_thread")]
async fn a_cancel_or_a_stop_ends_an_open_ask() {
    let Some(py) = python() else {
        eprintln!("skipped: python3 is not installed (the fake tailbus needs it)");
        return;
    };
    // Called off by its sender while asked.
    {
        let e = Env::new();
        let path = outside(&e, "tailbus-secret");
        let m = Model::start(reads(&path)).await;
        e.config(&m.url, json!({}));
        let f = fake(
            &e,
            py,
            &json!([request("01R1", "Read it")]),
            &[("FAKE_TAILBUS_ON_ASK", "cancel")],
        );
        let agent = run_agent(&e, Answers::new("worker"), json!({"prompt_timeout": 0}), &f);
        agent
            .wait_for("stopped request 01R1: coord@far-mac called it off")
            .await;
        assert_eq!(f.calls("ask_send").len(), 1);
        let (out, said) = agent.stop().await;
        assert_eq!(out.code, Some(0), "{}\n{said}", out.both());
        assert!(f.answers("01R1").is_empty(), "{:?}", f.answers("01R1"));
    }
    // The agent stops while asked.
    {
        let e = Env::new();
        let path = outside(&e, "tailbus-secret");
        let m = Model::start(reads(&path)).await;
        e.config(&m.url, json!({}));
        let f = fake(&e, py, &json!([request("01R1", "Read it")]), &[]);
        let agent = run_agent(&e, Answers::new("worker"), json!({"prompt_timeout": 0}), &f);
        let start = Instant::now();
        while f.calls("ask_send").is_empty() {
            assert!(start.elapsed() < T, "never asked:\n{}", agent.said());
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let (out, said) = agent.stop().await;
        assert_eq!(out.code, Some(0), "{}\n{said}", out.both());
        let a = f.answers("01R1");
        assert_eq!(a.len(), 1, "{a:?}");
        assert!(a[0].contains("shut down"), "{a:?}");
    }
}

/// A message from a peer on another machine that isn't a request: `kind`,
/// on `reply_to` when given.
fn other(id: &str, kind: &str, reply_to: Option<&str>, ext: Value) -> Value {
    json!({"id": id, "kind": kind, "from": "coord@far-mac", "to": "worker@this-mac",
           "body": format!("a {kind}"), "reply_to": reply_to, "expects_reply": false,
           "ext": ext, "owner": null})
}

/// How many times the agent's log says `text`.
fn times(said: &str, text: &str) -> usize {
    said.matches(text).count()
}

/// #505: tailbus's handoff limit pauses the agent. Its log says so once,
/// however many waits repeat it, in Telchar's words for the machine's
/// user (that waiting messages are kept, the setting and its tailbus
/// version, the restart command), never tailbus's note to a model; the
/// dashboard's status says paused. When a wait comes back without the
/// pause, the log says it ended, once, the status is on again, and the
/// request that waited is served. The model is never told the setting.
#[tokio::test(flavor = "multi_thread")]
async fn a_pause_is_said_once_and_its_end_once() {
    let Some(py) = python() else {
        eprintln!("skipped: python3 is not installed (the fake tailbus needs it)");
        return;
    };
    let e = Env::new();
    let m = Model::start(Script::new().titled("Worker").always(
        "any",
        M::prompt("Look"),
        Reply::text("Looked."),
    ))
    .await;
    e.config(&m.url, json!({}));
    let pause = e.root.join("paused");
    std::fs::write(&pause, "").unwrap();
    let f = fake(
        &e,
        py,
        &json!([request("01R1", "Look around")]),
        &[("FAKE_TAILBUS_PAUSE_FILE", pause.to_str().unwrap())],
    );
    let agent = run_agent_env(
        &e,
        Answers::new("worker"),
        json!({ "remote": {} }),
        &f,
        Service::Named,
        &[("TELCHAR_TAILBUS_PAUSE_MS", "100")],
    );
    agent.wait_for("tailbus paused this agent's messages").await;
    // Several waits, each saying it's paused.
    let start = Instant::now();
    while f.calls("msg_wait").len() < 5 {
        assert!(start.elapsed() < T, "few waits:\n{}", agent.said());
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let start = Instant::now();
    while status(&e) != Some(agents::TailbusStatus::Paused) {
        assert!(start.elapsed() < T, "{:?}\n{}", status(&e), agent.said());
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let said = agent.said();
    assert_eq!(
        times(&said, "tailbus paused this agent's messages"),
        1,
        "{said}"
    );
    for part in [
        "Messages sent to it are kept by tailbus",
        r#"handoff_limit_exempt = ["worker"]"#,
        "tailbus 1.1.0 or later",
        "`tailbus service install`",
    ] {
        assert!(said.contains(part), "{part}: {said}");
    }
    assert!(!said.contains("Don't wait for replies"), "{said}");
    assert!(f.answers("01R1").is_empty(), "nothing taken while paused");

    std::fs::remove_file(&pause).unwrap();
    assert_eq!(f.answer(&agent, "01R1").await, "Looked.");
    agent
        .wait_for("tailbus hands this agent messages again")
        .await;
    assert_eq!(status(&e), Some(agents::TailbusStatus::On));
    // More waits without a pause say nothing more.
    let waits = f.calls("msg_wait").len();
    let start = Instant::now();
    while f.calls("msg_wait").len() < waits + 3 {
        assert!(start.elapsed() < T, "few waits:\n{}", agent.said());
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let (out, said) = agent.stop().await;
    assert_eq!(out.code, Some(0), "{}\n{said}", out.both());
    assert_eq!(
        times(&said, "tailbus paused this agent's messages"),
        1,
        "{said}"
    );
    assert_eq!(
        times(&said, "tailbus hands this agent messages again"),
        1,
        "{said}"
    );
    let seen =
        serde_json::to_string(&m.seen().iter().map(|s| &s.body).collect::<Vec<_>>()).unwrap();
    assert!(
        !seen.contains("handoff_limit"),
        "the model was told the setting"
    );
    // The request was marked handled by its answer, never by msg_ack.
    assert!(f.calls("msg_ack").is_empty(), "{:?}", f.calls("msg_ack"));
}

/// #505: everything a headless agent takes over tailbus is marked
/// handled there, so `tailbus status` counts nothing open for it: a
/// request by its answer; a notice and a response once their turns end; a
/// progress note, an answer to no ask of its, and a cancel of no request of
/// its as they're dealt with, each with `msg_ack`. A request is never
/// marked by `msg_ack` (its answer does it), and nothing is acked twice.
#[tokio::test(flavor = "multi_thread")]
async fn everything_taken_over_tailbus_is_marked_handled() {
    let Some(py) = python() else {
        eprintln!("skipped: python3 is not installed (the fake tailbus needs it)");
        return;
    };
    let e = Env::new();
    let m = Model::start(Script::new().titled("Worker").always(
        "any",
        M::tools(),
        Reply::text("Seen."),
    ))
    .await;
    e.config(&m.url, json!({}));
    let f = fake(
        &e,
        py,
        &json!([
            request("01R1", "Look around"),
            other("01N1", "notice", None, json!({})),
            other("01P1", "response", Some("01SENT9"), json!({})),
            other(
                "01G1",
                "progress",
                Some("01SENT9"),
                json!({"progress": true})
            ),
            other(
                "01A1",
                "answer",
                Some("01ASK9"),
                json!({"answer": {"reply": "once"}})
            ),
            other(
                "01C1",
                "cancel",
                Some("01NOPE"),
                json!({"cancel": "01NOPE"})
            ),
        ]),
        &[],
    );
    let agent = run_agent(&e, Answers::new("worker"), json!({}), &f);
    assert_eq!(f.answer(&agent, "01R1").await, "Seen.");
    let want = ["01A1", "01C1", "01G1", "01N1", "01P1"];
    let acked = || -> Vec<String> {
        let mut a: Vec<String> = f
            .calls("msg_ack")
            .iter()
            .map(|a| a["id"].as_str().unwrap_or("").to_string())
            .collect();
        a.sort();
        a
    };
    let start = Instant::now();
    while acked() != want {
        assert!(
            start.elapsed() < T,
            "acked {:?}, not {want:?}:\n{}",
            acked(),
            agent.said()
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let (out, said) = agent.stop().await;
    assert_eq!(out.code, Some(0), "{}\n{said}", out.both());
    assert_eq!(acked(), want, "once each, never the request");
    // Notices and responses get no reply.
    for id in ["01N1", "01P1", "01G1", "01A1", "01C1"] {
        assert!(f.answers(id).is_empty(), "{id}: {:?}", f.answers(id));
    }
}

/// The agent saved by [`run_agent`] started again, as its service would
/// after a restart, with the same fake (a new process of it, which hands
/// out its inbox again, as tailbus hands out again what a session that
/// ended didn't mark handled).
fn start_again(e: &Env, f: &Fake) -> Agent {
    let mut c = e.command(&["__agent", "worker"]);
    c.env("TAILBUS_BIN", &f.bin)
        .env("TAILBUS_AGENT", "someone-else")
        .env(agents::USER_TAILBUS_VAR, users_tailbus(e));
    start_command(e, "worker", c)
}

/// The `msg_ack`s for `id` so far.
fn acks_of(f: &Fake, id: &str) -> usize {
    f.calls("msg_ack").iter().filter(|a| a["id"] == id).count()
}

/// #505: a notice is marked handled only once its turn ends. Stopped in
/// the middle of its turn, the agent leaves it open on tailbus, so
/// started again it's handed the notice again, and marks it then.
#[tokio::test(flavor = "multi_thread")]
async fn a_notice_is_marked_handled_only_when_its_turn_ends() {
    let Some(py) = python() else {
        eprintln!("skipped: python3 is not installed (the fake tailbus needs it)");
        return;
    };
    let e = Env::new();
    let m = Model::start(
        Script::new()
            .titled("Worker")
            .then(
                "stall",
                M::prompt("a notice"),
                Reply::text("…").then_stall(),
            )
            .always("any", M::tools(), Reply::text("Seen.")),
    )
    .await;
    e.config(&m.url, json!({}));
    let f = fake(
        &e,
        py,
        &json!([other("01N1", "notice", None, json!({}))]),
        &[],
    );
    let agent = run_agent(&e, Answers::new("worker"), json!({}), &f);
    let start = Instant::now();
    while m.by("stall").is_empty() {
        assert!(
            start.elapsed() < T,
            "its turn never began:\n{}",
            agent.said()
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    // Its turn runs: not marked yet.
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(acks_of(&f, "01N1"), 0, "{:?}", f.calls("msg_ack"));
    let (out, said) = agent.stop().await;
    assert_eq!(out.code, Some(0), "{}\n{said}", out.both());
    assert_eq!(
        acks_of(&f, "01N1"),
        0,
        "stopped mid-turn: {:?}",
        f.calls("msg_ack")
    );

    let agent = start_again(&e, &f);
    let start = Instant::now();
    while acks_of(&f, "01N1") == 0 {
        assert!(start.elapsed() < T, "never marked:\n{}", agent.said());
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(!m.by("any").is_empty(), "its second turn ran");
    let (out, said) = agent.stop().await;
    assert_eq!(out.code, Some(0), "{}\n{said}", out.both());
    assert_eq!(acks_of(&f, "01N1"), 1);
}

/// #505: a tailbus that doesn't answer `msg_ack` never holds the agent up
/// for long: each ack (a notice's, once its turn ends; progress notes', as
/// they come) is given up after 10 seconds, and the ones still queued as
/// the agent stops get 10 seconds in all, not 10 each. The fake answers a
/// stalled call after 30 seconds, one call at a time.
#[tokio::test(flavor = "multi_thread")]
async fn a_stalled_ack_never_holds_up_stopping() {
    let Some(py) = python() else {
        eprintln!("skipped: python3 is not installed (the fake tailbus needs it)");
        return;
    };
    let e = Env::new();
    let m = Model::start(Script::new().titled("Worker").always(
        "any",
        M::tools(),
        Reply::text("Seen."),
    ))
    .await;
    e.config(&m.url, json!({}));
    let mut inbox = vec![other("01N1", "notice", None, json!({}))];
    inbox.extend((1..=3).map(|i| {
        other(
            &format!("01G{i}"),
            "progress",
            Some("01SENT9"),
            json!({"progress": true}),
        )
    }));
    let f = fake(&e, py, &json!(inbox), &[("FAKE_TAILBUS_STALL", "msg_ack")]);
    let agent = run_agent(&e, Answers::new("worker"), json!({}), &f);
    let start = Instant::now();
    while m.by("any").is_empty() || f.calls("msg_ack").is_empty() {
        assert!(start.elapsed() < T, "never acked:\n{}", agent.said());
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let stopping = Instant::now();
    let (out, said) = agent.stop().await;
    let took = stopping.elapsed();
    assert_eq!(out.code, Some(0), "{}\n{said}", out.both());
    // Bounded, about 20 seconds: the notice's ack, then the drain.
    // Unbounded, the notice's ack waits behind the progress notes' in the
    // fake, 30 seconds each: a minute or more.
    assert!(
        took < Duration::from_secs(45),
        "stopping took {took:?}:\n{said}"
    );
    assert!(said.contains("no answer in 10 seconds"), "{said}");
}

/// Wait until the agent's tailbus status is what `want` says.
async fn status_until(
    e: &Env,
    agent: &Agent,
    what: &str,
    want: impl Fn(&Option<agents::TailbusStatus>) -> bool,
) {
    let start = Instant::now();
    while !want(&status(e)) {
        assert!(
            start.elapsed() < T,
            "status never {what}: {:?}\n{}",
            status(e),
            agent.said()
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// Hand the fake `msgs` on a wait two seconds or more after its first:
/// written whole, then renamed.
fn later(e: &Env, msgs: Value) {
    let part = e.root.join("later.json.part");
    std::fs::write(&part, msgs.to_string()).unwrap();
    std::fs::rename(&part, e.root.join("later.json")).unwrap();
}

/// #511: while tailbus's daemon is away, waits fail. The agent says so
/// once, in its log and where the dashboard looks (not on tailbus, and
/// why), keeps trying, and when tailbus answers again says it's back on
/// and serves what comes, without a restart.
#[tokio::test(flavor = "multi_thread")]
async fn a_failing_wait_is_said_and_the_agent_takes_messages_again() {
    let Some(py) = python() else {
        eprintln!("skipped: python3 is not installed (the fake tailbus needs it)");
        return;
    };
    let e = Env::new();
    let m = Model::start(Script::new().titled("Worker").always(
        "any",
        M::prompt("Look"),
        Reply::text("Looked."),
    ))
    .await;
    e.config(&m.url, json!({}));
    let down = e.root.join("down");
    let later_file = e.root.join("later.json");
    let f = fake(
        &e,
        py,
        &json!([]),
        &[
            ("FAKE_TAILBUS_DOWN_FILE", down.to_str().unwrap()),
            ("FAKE_TAILBUS_LATER", later_file.to_str().unwrap()),
        ],
    );
    let agent = run_agent(&e, Answers::new("worker"), json!({ "remote": {} }), &f);
    agent.wait_for("on tailbus as worker").await;
    status_until(&e, &agent, "on", |s| *s == Some(agents::TailbusStatus::On)).await;
    std::fs::write(&down, "").unwrap();
    agent.wait_for("waiting for messages failed").await;
    status_until(&e, &agent, "off", |s| {
        matches!(s, Some(agents::TailbusStatus::Off { reason }) if reason.contains("daemon isn't running"))
    })
    .await;
    std::fs::remove_file(&down).unwrap();
    agent.wait_for("tailbus: taking messages again").await;
    status_until(&e, &agent, "on again", |s| {
        *s == Some(agents::TailbusStatus::On)
    })
    .await;
    later(&e, json!([request("01R1", "Look around")]));
    assert_eq!(f.answer(&agent, "01R1").await, "Looked.");
    let (out, said) = agent.stop().await;
    assert_eq!(out.code, Some(0), "{}\n{said}", out.both());
    assert_eq!(times(&said, "waiting for messages failed"), 1, "{said}");
    assert_eq!(times(&said, "taking messages again"), 1, "{said}");
    assert!(!said.contains(peer::TOO_OLD), "{said}");
}

/// #511: a tailbus that sends no message data is said to be too old
/// once, and the dashboard says the agent isn't on tailbus; nothing is
/// taken from it. Its server is started again at each check, so once
/// tailbus is updated the agent is on again and serves what waited.
#[tokio::test(flavor = "multi_thread")]
async fn an_old_tailbus_is_said_once_and_the_agent_comes_back_on() {
    let Some(py) = python() else {
        eprintln!("skipped: python3 is not installed (the fake tailbus needs it)");
        return;
    };
    let e = Env::new();
    let m = Model::start(Script::new().titled("Worker").always(
        "any",
        M::prompt("Look"),
        Reply::text("Looked."),
    ))
    .await;
    e.config(&m.url, json!({}));
    let old = e.root.join("old");
    std::fs::write(&old, "").unwrap();
    let f = fake(
        &e,
        py,
        &json!([request("01R1", "Look around")]),
        &[("FAKE_TAILBUS_OLD_FILE", old.to_str().unwrap())],
    );
    let agent = run_agent_env(
        &e,
        Answers::new("worker"),
        json!({ "remote": {} }),
        &f,
        Service::Named,
        &[(peer::RECHECK_VAR, "200")],
    );
    agent
        .wait_for("doesn't send messages Telchar can act on")
        .await;
    status_until(&e, &agent, "off", |s| {
        matches!(s, Some(agents::TailbusStatus::Off { reason }) if reason.contains("update tailbus"))
    })
    .await;
    // Asked again, each time in a new server, saying nothing more and
    // taking nothing: its tool list tells it's too old.
    let starts = || {
        f.entries()
            .iter()
            .filter(|e| e.get("started").is_some())
            .count()
    };
    let before = starts();
    let start = Instant::now();
    while starts() < before + 3 {
        assert!(start.elapsed() < T, "not asked again:\n{}", agent.said());
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(
        f.calls("msg_wait").is_empty(),
        "nothing taken while too old"
    );
    std::fs::remove_file(&old).unwrap();
    assert_eq!(f.answer(&agent, "01R1").await, "Looked.");
    status_until(&e, &agent, "on", |s| *s == Some(agents::TailbusStatus::On)).await;
    let (out, said) = agent.stop().await;
    assert_eq!(out.code, Some(0), "{}\n{said}", out.both());
    assert_eq!(times(&said, peer::TOO_OLD), 1, "{said}");
    assert_eq!(times(&said, "taking messages again"), 1, "{said}");
}
