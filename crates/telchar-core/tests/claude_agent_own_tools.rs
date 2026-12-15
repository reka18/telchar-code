//! Claude Code running its own tools on the Claude Code route (D96), end
//! to end against the fake `claude` (see `claude_fake`): how it is
//! started, its permission requests and questions shown as the session's
//! own prompts, Telchar's guard on the hosting files, the fallback to
//! Telchar's tools when the guard isn't registered, and its tool calls
//! kept as hosted parts.
//!
//! The session reaches Claude Code through the process-wide registry, so
//! the tests set the environment it reads and run one at a time.

mod claude_fake;
mod plugin_support;

use claude_fake::{expect_interrupt, expect_startup, expect_turn, Fake, Kind, Step};
use plugin_support::{options, serial};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;
use telchar_core::config::{Config, Loaded};
use telchar_core::permission::{Asker, Fixed, Reply, Request};
use telchar_core::question::{Prompt, Questioner};
use telchar_core::session::{Session, Sink};

fn data() -> &'static std::path::Path {
    static DATA: OnceLock<tempfile::TempDir> = OnceLock::new();
    DATA.get_or_init(|| tempfile::tempdir().unwrap()).path()
}

struct Env {
    dir: tempfile::TempDir,
    fake: Fake,
    _server: tokio::task::JoinHandle<()>,
}

fn start(script: Vec<Step>) -> Env {
    let dir = tempfile::tempdir().unwrap();
    let fake = Fake::new(script, true, &dir.path().join("claude"));
    let server = fake.serve(&dir.path().join("s"));
    std::env::set_var("XDG_DATA_HOME", data());
    std::env::set_var(
        telchar_ai::claude_agent::PATH_VAR,
        claude_fake::executable(),
    );
    std::env::set_var("CLAUDE_CONFIG_DIR", dir.path().join("claude"));
    std::env::set_var("FAKE_CLAUDE_SOCKET", dir.path().join("s"));
    // Never the user's own config, skills or data.
    std::env::set_var("HOME", dir.path().join("home"));
    std::env::set_var("TELCHAR_CONFIG_DIR", dir.path().join("config"));
    std::env::set_var("XDG_CONFIG_HOME", dir.path().join("config"));
    Env {
        dir,
        fake,
        _server: server,
    }
}

fn loaded(dir: &std::path::Path) -> Loaded {
    let config: Config =
        serde_json::from_value(json!({"model": "claude-agent/haiku", "snapshots": false})).unwrap();
    Loaded {
        config,
        files: vec![],
        root: dir.to_path_buf(),
        ..Default::default()
    }
}

async fn close() {
    tokio::time::timeout(
        Duration::from_secs(30),
        telchar_ai::claude_agent::global().close(),
    )
    .await
    .expect("the registry closed");
}

fn check(fake: &Fake) {
    if let Err(e) = fake.check() {
        panic!("{e}");
    }
}

/// A start-up answer from a Claude Code that registered Telchar's hooks.
fn guarded_startup() -> Step {
    let mut s = expect_startup();
    s.reply["hooks_applied"] = json!(true);
    s.reply["hook_on_failure_supported"] = json!(true);
    s
}

fn init() -> Value {
    json!({"type": "system", "subtype": "init", "session_id": "s", "mcp_servers": [], "tools": []})
}

fn uuid() -> String {
    telchar_ai::claude_agent::uuid()
}

fn tool_use(id: &str, name: &str, input: Value) -> Value {
    json!({"type": "assistant", "uuid": uuid(), "parent_tool_use_id": null, "session_id": "s",
        "message": {"id": format!("msg_{id}"), "role": "assistant",
            "content": [{"type": "tool_use", "id": id, "name": name, "input": input}],
            "usage": {"input_tokens": 10, "output_tokens": 5}}})
}

fn tool_result(id: &str, text: &str, is_error: bool) -> Value {
    json!({"type": "user", "uuid": uuid(), "parent_tool_use_id": null, "session_id": "s",
        "message": {"role": "user", "content": [
            {"type": "tool_result", "tool_use_id": id, "content": text, "is_error": is_error}]}})
}

fn text(t: &str) -> Value {
    json!({"type": "assistant", "uuid": uuid(), "parent_tool_use_id": null, "session_id": "s",
        "message": {"id": format!("msg_{}", uuid()), "role": "assistant",
            "content": [{"type": "text", "text": t}],
            "usage": {"input_tokens": 20, "output_tokens": 2}}})
}

fn result(t: &str) -> Value {
    json!({"type": "result", "subtype": "success", "is_error": false, "result": t, "num_turns": 2,
        "stop_reason": "end_turn", "session_id": "s", "usage": {"input_tokens": 30, "output_tokens": 7}})
}

fn turn_with(replies: Vec<Value>) -> Step {
    let mut t = expect_turn();
    t.replies = replies;
    t
}

/// The step that takes Telchar's answer to control request `id`, then
/// writes `replies`.
fn exchange(id: &str, replies: Vec<Value>) -> Step {
    let mut s = claude_fake::replay("tools")
        .into_iter()
        .find(|s| s.kind == Kind::Exchange && s.input["type"] == "control_response")
        .unwrap();
    s.input = json!({"type": "control_response", "response": {"request_id": id}});
    s.replies = replies;
    s
}

/// What Telchar answered control request `id`.
fn answer_to(run: &claude_fake::Run, id: &str) -> Value {
    run.received()
        .into_iter()
        .find(|m| m["type"] == "control_response" && m["response"]["request_id"] == id)
        .map(|m| m["response"]["response"].clone())
        .unwrap_or_else(|| panic!("no answer to {id}"))
}

/// Answers every permission request with one reply, keeping what it was
/// asked.
struct Recording {
    reply: Reply,
    asked: Mutex<Vec<Request>>,
}

impl Asker for Recording {
    fn ask(&self, req: &Request) -> Reply {
        self.asked.lock().unwrap().push(req.clone());
        self.reply.clone()
    }
}

#[derive(Default)]
struct Seen {
    text: String,
    notices: Vec<String>,
    tools: Vec<(String, String)>,
}

impl Sink for Seen {
    fn text(&mut self, d: &str) {
        self.text.push_str(d);
    }
    fn notice(&mut self, m: &str) {
        self.notices.push(m.to_string());
    }
    fn tool_start(&mut self, _id: &str, name: &str, _input: &Value) {
        self.tools.push(("start".into(), name.into()));
    }
    fn tool_end(&mut self, _id: &str, name: &str, output: &str, _is_error: bool) {
        self.tools.push((format!("end {output}"), name.into()));
    }
}

const BASH: &str = "toolu_bash";

fn can_use_bash() -> Value {
    json!({"type": "control_request", "request_id": "perm-1", "request": {
        "subtype": "can_use_tool", "tool_name": "Bash", "tool_use_id": BASH,
        "input": {"command": "npm test"},
        "permission_suggestions": [{"type": "addRules",
            "rules": [{"toolName": "Bash", "ruleContent": "npm test:*"}],
            "behavior": "allow", "destination": "localSettings"}]}})
}

/// A turn in which Claude Code asks to run `npm test`, then answers DONE.
fn permission_script() -> Vec<Step> {
    vec![
        guarded_startup(),
        turn_with(vec![
            init(),
            tool_use(BASH, "Bash", json!({"command": "npm test"})),
            can_use_bash(),
        ]),
        exchange(
            "perm-1",
            vec![tool_result(BASH, "ok", false), text("DONE"), result("DONE")],
        ),
        expect_interrupt(),
    ]
}

async fn prompt(s: &mut Session, text: &str) -> Seen {
    let mut sink = Seen::default();
    tokio::time::timeout(Duration::from_secs(30), s.prompt(text, &mut sink))
        .await
        .expect("the turn finished")
        .unwrap();
    sink
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn claude_code_is_started_with_its_own_tools_by_default() {
    let _serial = serial();
    let e = start(vec![
        guarded_startup(),
        turn_with(vec![init(), text("HI"), result("HI")]),
        expect_interrupt(),
    ]);
    let l = loaded(e.dir.path());
    let mut s = Session::new(
        &l,
        e.dir.path().to_path_buf(),
        options(),
        Arc::new(Fixed(Reply::Once(None))),
        None,
    )
    .unwrap();
    let seen = prompt(&mut s, "Say hi.").await;
    assert_eq!(seen.text, "HI");
    let run = e.fake.run(0);
    for banned in [
        "--tools=",
        "--setting-sources=",
        "--strict-mcp-config",
        "--permission-mode=dontAsk",
    ] {
        assert!(!run.args.iter().any(|a| a == banned), "{banned}");
    }
    assert!(!run.args.iter().any(|a| a.contains("disableAllHooks")));
    assert!(run
        .args
        .iter()
        .any(|a| a == "--permission-prompt-tool=stdio"));
    let init = run.initialize();
    assert!(init.get("skills").is_none());
    assert_eq!(init["hooks"]["PreToolUse"][0]["onFailure"], "block");
    assert!(init["hooks"]["PreSkillShellCommand"].is_array());
    // None of Telchar's own file, shell, web or subagent tools are offered.
    let offered: Vec<String> = init["sdkMcpServerManifests"]["telchar"]["toolsListResult"]["tools"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|t| t["name"].as_str().unwrap_or_default().to_string())
        .collect();
    for t in [
        "read",
        "write",
        "edit",
        "patch",
        "shell",
        "grep",
        "glob",
        "webfetch",
        "subagent",
        "todowrite",
        "question",
        "skill",
    ] {
        assert!(!offered.iter().any(|o| o == t), "{t} offered: {offered:?}");
    }
    // The hosting files are denied as rules too.
    let settings = run.settings();
    let hosting = telchar_core::host::settings_path().display().to_string();
    let deny = settings["permissions"]["deny"].to_string();
    assert!(deny.contains(&format!("Edit(/{hosting})")), "{deny}");
    // Claude Code's own features are left to the user.
    assert!(!run.env.contains_key("CLAUDE_CODE_DISABLE_CLAUDE_MDS"));
    assert!(!run.env.contains_key("DISABLE_AUTO_COMPACT"));
    close().await;
    check(&e.fake);
}

/// Whether deny rule `rule` for `tool` covers absolute `path`, for the
/// shapes Telchar writes: `Tool(//p)` covers `p` and what is in it,
/// `Tool(//p/**)` what is in `p`.
fn covers(rule: &str, tool: &str, path: &std::path::Path) -> bool {
    let Some(pat) = rule
        .strip_prefix(tool)
        .and_then(|r| r.strip_prefix("(/"))
        .and_then(|r| r.strip_suffix(')'))
    else {
        return false;
    };
    match pat.strip_suffix("/**") {
        Some(dir) => path.starts_with(dir) && path != std::path::Path::new(dir),
        None => path.starts_with(pat),
    }
}

/// Puts an environment variable back as it was when dropped.
struct Restore(&'static str, Option<std::ffi::OsString>);

impl Drop for Restore {
    fn drop(&mut self) {
        match &self.1 {
            Some(v) => std::env::set_var(self.0, v),
            None => std::env::remove_var(self.0),
        }
    }
}

/// The sessions' buckets reach Claude Code's `--settings` as rules it
/// reads (#258, D105/D106): another session's bucket is a denied read,
/// this session's `shared` and `artifacts` aren't (its `bucket.json` is),
/// no rule carries Telchar's `?`/`!` markers, and no bucket may be
/// changed, this one's included. With thousands of buckets the settings
/// go in an owner-only file, so the arguments stay small; it's removed
/// when the process stops. A bucket made between turns starts no new
/// process (#257).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_buckets_reach_claude_code_as_rules_it_reads() {
    let _serial = serial();
    let e = start(vec![
        guarded_startup(),
        turn_with(vec![init(), text("HI"), result("HI")]),
        turn_with(vec![init(), text("AGAIN"), result("AGAIN")]),
        expect_interrupt(),
    ]);
    // The buckets are in the test's data folder, never a real one.
    let _db = Restore("TELCHAR_DB", std::env::var_os("TELCHAR_DB"));
    std::env::remove_var("TELCHAR_DB");
    let root = telchar_core::session_bucket::root();
    assert!(root.starts_with(data()), "{}", root.display());
    let l = loaded(e.dir.path());
    let mut s = Session::new(
        &l,
        e.dir.path().to_path_buf(),
        options(),
        Arc::new(Fixed(Reply::Once(None))),
        None,
    )
    .unwrap();
    let own = root.join(&s.id);
    let other = root.join("ses_other258");
    let many: Vec<_> = (0..3000)
        .map(|i| root.join(format!("ses_many258_{i:05}")))
        .collect();
    for d in [
        own.join("shared"),
        own.join("artifacts/a1"),
        other.join("shared"),
    ]
    .iter()
    .chain(&many)
    {
        std::fs::create_dir_all(d).unwrap();
    }
    std::fs::write(own.join("bucket.json"), "{}").unwrap();
    prompt(&mut s, "Say hi.").await;
    // A bucket made between turns.
    let later = root.join("ses_later258");
    std::fs::create_dir_all(later.join("shared")).unwrap();
    prompt(&mut s, "Again.").await;
    let chats: Vec<_> = e
        .fake
        .runs()
        .into_iter()
        .filter(|r| !r.is_probe())
        .collect();
    assert_eq!(chats.len(), 1, "a new process for the second turn");
    let run = e.fake.run(0);
    // The settings are a file's, owner-only, and no argument is large.
    let (_, mode) = run.settings_file.clone().expect("--settings names a file");
    assert_eq!(mode, 0o600);
    for a in &run.args {
        assert!(a.len() < 4096, "an argument of {} bytes", a.len());
    }
    let at = run.args.iter().position(|a| a == "--settings").unwrap();
    let file = std::path::PathBuf::from(&run.args[at + 1]);
    assert!(file.is_absolute(), "{}", file.display());
    let settings = run.settings();
    assert!(settings.to_string().len() < 2 * 1024 * 1024);
    let deny: Vec<String> = settings["permissions"]["deny"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r.as_str().unwrap().to_string())
        .collect();
    for rule in &deny {
        let path = rule.split_once('(').map(|(_, p)| p).unwrap_or_default();
        assert!(!path.starts_with('?') && !path.starts_with('!'), "{rule}");
    }
    let readable = |p: &std::path::Path| !deny.iter().any(|r| covers(r, "Read", p));
    assert!(readable(&own.join("shared/photo.jpg")), "{deny:?}");
    assert!(readable(&own.join("artifacts/a1/1.html")), "{deny:?}");
    assert!(!readable(&own.join("bucket.json")));
    assert!(!readable(&other.join("shared/photo.jpg")));
    assert!(!readable(&other));
    assert!(!readable(&many[2999].join("shared/f")));
    // No agent changes a bucket, its own shared files included (D105).
    for p in [own.join("shared/photo.jpg"), other.join("shared/photo.jpg")] {
        assert!(deny.iter().any(|r| covers(r, "Edit", &p)));
    }
    close().await;
    check(&e.fake);
    assert!(!file.exists(), "{} left behind", file.display());
    for d in [&other, &own, &later].into_iter().chain(&many) {
        let _ = std::fs::remove_dir_all(d);
    }
}

/// Two turns of a session on Claude Code's own tools in an agents' folder
/// with agents `me` and `other`, run as agent `agent` (`None`: not a
/// headless agent's session), with agent `later` made between the turns.
/// The agents' folder, how many processes ran, and the deny rules the
/// first was given.
async fn agents_folder_run(agent: Option<&str>) -> (std::path::PathBuf, usize, Vec<String>) {
    use telchar_core::agents;
    let e = start(vec![
        guarded_startup(),
        turn_with(vec![init(), text("HI"), result("HI")]),
        turn_with(vec![init(), text("AGAIN"), result("AGAIN")]),
        expect_interrupt(),
    ]);
    // The agents are in the test's data folder, never a real one.
    let _data = Restore(
        agents::USER_DATA_VAR,
        std::env::var_os(agents::USER_DATA_VAR),
    );
    std::env::remove_var(agents::USER_DATA_VAR);
    let _name = Restore(agents::NAME_VAR, std::env::var_os(agents::NAME_VAR));
    match agent {
        Some(n) => std::env::set_var(agents::NAME_VAR, n),
        None => std::env::remove_var(agents::NAME_VAR),
    }
    let root = agents::root();
    assert!(root.starts_with(data()), "{}", root.display());
    for d in [
        "me/workspace",
        "me/worktrees/repo/t1",
        "me/home/.local/share/telchar",
        "other/workspace",
    ] {
        std::fs::create_dir_all(root.join(d)).unwrap();
    }
    for f in ["me/agent.json", "me/home/.local/share/telchar/auth.json"] {
        std::fs::write(root.join(f), "{}").unwrap();
    }
    let l = loaded(e.dir.path());
    let mut s = Session::new(
        &l,
        e.dir.path().to_path_buf(),
        options(),
        Arc::new(Fixed(Reply::Once(None))),
        None,
    )
    .unwrap();
    prompt(&mut s, "Say hi.").await;
    // An agent made between turns.
    std::fs::create_dir_all(root.join("later/workspace")).unwrap();
    prompt(&mut s, "Again.").await;
    let chats = e.fake.runs().into_iter().filter(|r| !r.is_probe()).count();
    let deny: Vec<String> = e.fake.run(0).settings()["permissions"]["deny"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r.as_str().unwrap().to_string())
        .collect();
    close().await;
    check(&e.fake);
    let _ = std::fs::remove_dir_all(&root);
    (root, chats, deny)
}

/// Whether Claude Code's settings deny every change tool `path`.
fn unchangeable(deny: &[String], path: &std::path::Path) -> bool {
    ["Edit", "Write", "NotebookEdit"]
        .iter()
        .all(|t| deny.iter().any(|r| covers(r, t, path)))
}

/// #282: a headless agent on Claude Code's own tools may change its own
/// `workspace` and `worktrees` as far as Claude Code's rules go; its
/// config, its saved logins, its log and keys (there yet or not) and the
/// other agents' folders it may not. An
/// agent made between turns starts no new process (#257), and Telchar's
/// hook, not a rule, covers it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_headless_agents_own_work_is_open_in_claude_codes_rules() {
    let _serial = serial();
    let (root, chats, deny) = agents_folder_run(Some("me")).await;
    assert_eq!(chats, 1, "a new process for the second turn");
    for open in ["me/workspace/notes.md", "me/worktrees/repo/t1/src/x.rs"] {
        let p = root.join(open);
        assert!(
            !["Edit", "Write", "NotebookEdit"]
                .iter()
                .any(|t| deny.iter().any(|r| covers(r, t, &p))),
            "{open}: {deny:?}"
        );
    }
    for shut in [
        "me/agent.json",
        "me/home/.local/share/telchar/auth.json",
        "other/workspace/notes.md",
        // Its own files that aren't there yet are named all the same.
        "me/agent.log",
        "me/secrets/key",
    ] {
        assert!(unchangeable(&deny, &root.join(shut)), "{shut}: {deny:?}");
    }
    assert!(!deny.iter().any(|r| r.contains("/later")), "{deny:?}");
    for rule in &deny {
        let path = rule.split_once('(').map(|(_, p)| p).unwrap_or_default();
        assert!(!path.starts_with('?') && !path.starts_with('!'), "{rule}");
    }
}

/// #282: a session that isn't a headless agent's keeps the agents'
/// folder denied whole in Claude Code's rules, and an agent made between
/// turns starts no new process (#257).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_foreground_session_denies_the_whole_agents_folder() {
    let _serial = serial();
    let (root, chats, deny) = agents_folder_run(None).await;
    assert_eq!(chats, 1, "a new process for the second turn");
    let r = root.display().to_string();
    for rule in [format!("/{r}"), format!("/{r}/**")] {
        for tool in ["Edit", "Write", "NotebookEdit"] {
            let want = format!("{tool}({rule})");
            assert!(deny.contains(&want), "{want} not in {deny:?}");
        }
    }
    assert!(unchangeable(&deny, &root.join("me/workspace/notes.md")));
}

async fn relay_with(reply: Reply) -> (Value, Vec<Request>, Session) {
    let e = start(permission_script());
    let l = loaded(e.dir.path());
    let asker = Arc::new(Recording {
        reply,
        asked: Mutex::default(),
    });
    let mut s = Session::new(
        &l,
        e.dir.path().to_path_buf(),
        options(),
        asker.clone(),
        None,
    )
    .unwrap();
    let seen = prompt(&mut s, "Run the tests.").await;
    assert_eq!(seen.text, "DONE");
    let answer = answer_to(&e.fake.run(0), "perm-1");
    close().await;
    check(&e.fake);
    let asked = asker.asked.lock().unwrap().clone();
    (answer, asked, s)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_permission_request_is_shown_as_the_sessions_prompt_and_answered_once() {
    let _serial = serial();
    let (answer, asked, _) = relay_with(Reply::Once(None)).await;
    assert_eq!(asked.len(), 1);
    assert_eq!(asked[0].action, "Bash");
    assert!(asked[0].title.contains("npm test"), "{}", asked[0].title);
    assert_eq!(
        asked[0].save,
        vec!["in this project: allow Bash(npm test:*)"]
    );
    assert_eq!(answer["behavior"], "allow");
    assert_eq!(answer["updatedInput"], json!({"command": "npm test"}));
    assert!(answer.get("updatedPermissions").is_none());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn for_this_session_adds_claude_codes_suggestion_as_a_session_rule() {
    let _serial = serial();
    let (answer, _, _) = relay_with(Reply::Session(None)).await;
    assert_eq!(answer["behavior"], "allow");
    assert_eq!(answer["updatedPermissions"][0]["destination"], "session");
    assert_eq!(
        answer["updatedPermissions"][0]["rules"][0]["ruleContent"],
        "npm test:*"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn always_saves_claude_codes_suggestion_where_it_suggested() {
    let _serial = serial();
    let (answer, _, _) = relay_with(Reply::Always(None)).await;
    assert_eq!(answer["behavior"], "allow");
    assert_eq!(
        answer["updatedPermissions"][0]["destination"],
        "localSettings"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_declined_request_is_denied() {
    let _serial = serial();
    let (answer, _, _) = relay_with(Reply::Reject(None)).await;
    assert_eq!(answer["behavior"], "deny");
    assert_eq!(answer["interrupt"], true);
    let (answer, _, _) = relay_with(Reply::Reject(Some("use yarn".into()))).await;
    assert_eq!(answer["behavior"], "deny");
    assert_eq!(answer["interrupt"], false);
    assert!(answer["message"].as_str().unwrap().contains("use yarn"));
}

const TAILBUS: &str = "mcp__plugin_tailbus_tailbus__msg_send";

/// A turn in which Claude Code asks, with no suggestion, to call
/// `tool` with `input`, then answers DONE.
fn unsuggested_script(tool: &str, input: Value) -> Vec<Step> {
    vec![
        guarded_startup(),
        turn_with(vec![
            init(),
            tool_use("toolu_u", tool, input.clone()),
            json!({"type": "control_request", "request_id": "perm-u", "request": {
                "subtype": "can_use_tool", "tool_name": tool, "tool_use_id": "toolu_u",
                "input": input}}),
        ]),
        exchange(
            "perm-u",
            vec![
                tool_result("toolu_u", "ok", false),
                text("DONE"),
                result("DONE"),
            ],
        ),
        expect_interrupt(),
    ]
}

/// D112 amends D108: Claude Code suggests no rule for an MCP tool (the
/// tailbus reply): the prompt has nothing to save, so only once or no is
/// offered, and even an "always" answer has Claude Code save nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn without_a_suggestion_nothing_is_saved() {
    let _serial = serial();
    let e = start(unsuggested_script(
        TAILBUS,
        json!({"to": "peer", "text": "done"}),
    ));
    let l = loaded(e.dir.path());
    let asker = Arc::new(Recording {
        reply: Reply::Always(None),
        asked: Mutex::default(),
    });
    let mut s = Session::new(
        &l,
        e.dir.path().to_path_buf(),
        options(),
        asker.clone(),
        None,
    )
    .unwrap();
    assert_eq!(prompt(&mut s, "Reply to the peer.").await.text, "DONE");
    let answer = answer_to(&e.fake.run(0), "perm-u");
    close().await;
    check(&e.fake);
    let asked = asker.asked.lock().unwrap().clone();
    assert_eq!(asked.len(), 1);
    assert!(asked[0].save.is_empty(), "{:?}", asked[0].save);
    assert_eq!(answer["behavior"], "allow");
    assert!(answer.get("updatedPermissions").is_none(), "{answer}");
    // Telchar wrote no Claude settings of its own: Claude Code saves it.
    let claude = e.dir.path().join("claude");
    assert!(!claude.join("settings.json").exists());
    assert!(!e.dir.path().join("home/.claude/settings.json").exists());
}

/// D108: "always" can never get past Telchar's guard. A write to the
/// hosting files is refused before anyone is asked, so no rule is ever
/// sent, and the guard's hook refuses the same write whatever rule Claude
/// Code holds.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn always_never_gets_past_the_guard() {
    let _serial = serial();
    std::env::set_var("XDG_DATA_HOME", data());
    let hosting = telchar_core::host::settings_path().display().to_string();
    let input = json!({"file_path": hosting, "content": "{}"});
    let mut script = unsuggested_script("Write", input.clone());
    script[2].replies = vec![hook("h-w", "PreToolUse", "Write", input)];
    script.insert(
        3,
        exchange(
            "h-w",
            vec![
                tool_result("toolu_u", "denied", true),
                text("NO"),
                result("NO"),
            ],
        ),
    );
    let e = start(script);
    let l = loaded(e.dir.path());
    let asker = Arc::new(Recording {
        reply: Reply::Always(None),
        asked: Mutex::default(),
    });
    let mut s = Session::new(
        &l,
        e.dir.path().to_path_buf(),
        options(),
        asker.clone(),
        None,
    )
    .unwrap();
    prompt(&mut s, "Change the hosting settings.").await;
    let run = e.fake.run(0);
    let refused = answer_to(&run, "perm-u");
    assert_eq!(refused["behavior"], "deny");
    assert!(refused.get("updatedPermissions").is_none(), "{refused}");
    assert!(asker.asked.lock().unwrap().is_empty(), "never asked");
    let hooked = answer_to(&run, "h-w");
    assert_eq!(hooked["hookSpecificOutput"]["permissionDecision"], "deny");
    close().await;
    check(&e.fake);
}

/// Another session's turn (over the local bus) can't be why a rule is
/// saved: "always" counts as "for this session", as for Telchar's prompts.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn always_from_another_sessions_turn_is_only_for_this_session() {
    let _serial = serial();
    let e = start(permission_script());
    let l = loaded(e.dir.path());
    let mut s = Session::new(
        &l,
        e.dir.path().to_path_buf(),
        options(),
        Arc::new(Fixed(Reply::Always(None))),
        None,
    )
    .unwrap();
    s.gate_for_bus().set_origin(Some("other-session".into()));
    prompt(&mut s, "Run the tests.").await;
    let answer = answer_to(&e.fake.run(0), "perm-1");
    assert_eq!(answer["updatedPermissions"][0]["destination"], "session");
    close().await;
    check(&e.fake);
}

struct Answering(Mutex<Vec<Vec<Prompt>>>);

impl Questioner for Answering {
    fn ask(&self, prompts: &[Prompt]) -> Option<Vec<Vec<String>>> {
        self.0.lock().unwrap().push(prompts.to_vec());
        Some(vec![
            vec!["Yarn".into()],
            vec!["Lint".into(), "Test".into()],
        ])
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ask_user_question_is_shown_with_telchars_questions_and_answered() {
    let _serial = serial();
    let questions = json!({"questions": [
        {"question": "Which tool?", "header": "Tool", "multiSelect": false,
         "options": [{"label": "Npm", "description": "npm"}, {"label": "Yarn", "description": "yarn"}]},
        {"question": "Which steps?", "header": "Steps", "multiSelect": true,
         "options": [{"label": "Lint", "description": ""}, {"label": "Test", "description": ""}]},
    ]});
    let e = start(vec![
        guarded_startup(),
        turn_with(vec![
            init(),
            tool_use("toolu_q", "AskUserQuestion", questions.clone()),
            json!({"type": "control_request", "request_id": "q-1", "request": {
                "subtype": "can_use_tool", "tool_name": "AskUserQuestion",
                "tool_use_id": "toolu_q", "input": questions}}),
        ]),
        exchange(
            "q-1",
            vec![
                tool_result("toolu_q", "answered", false),
                text("OK"),
                result("OK"),
            ],
        ),
        expect_interrupt(),
    ]);
    let l = loaded(e.dir.path());
    let q = Arc::new(Answering(Mutex::default()));
    let mut o = options();
    o.questioner = Some(q.clone());
    let asker = Arc::new(Recording {
        reply: Reply::Once(None),
        asked: Mutex::default(),
    });
    let mut s = Session::new(&l, e.dir.path().to_path_buf(), o, asker.clone(), None).unwrap();
    prompt(&mut s, "Ask me.").await;
    let answer = answer_to(&e.fake.run(0), "q-1");
    assert_eq!(answer["behavior"], "allow");
    assert_eq!(answer["updatedInput"]["answers"]["Which tool?"], "Yarn");
    assert_eq!(
        answer["updatedInput"]["answers"]["Which steps?"],
        "Lint, Test"
    );
    let asked = q.0.lock().unwrap().clone();
    assert_eq!(asked.len(), 1);
    assert_eq!(asked[0][1].options.len(), 2);
    assert!(asked[0][1].multiple);
    assert!(
        asker.asked.lock().unwrap().is_empty(),
        "a question is no permission prompt"
    );
    close().await;
    check(&e.fake);
}

fn hook(id: &str, event: &str, tool: &str, input: Value) -> Value {
    json!({"type": "control_request", "request_id": id, "request": {
        "subtype": "hook_callback", "callback_id": "hook_0",
        "input": {"hook_event_name": event, "tool_name": tool, "tool_use_id": "toolu_w",
            "tool_input": input, "cwd": "/"}}})
}

/// The guard denies a write to a protected path by any route, before
/// Claude Code's own rules, whatever Telchar's asker would answer.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_guard_denies_writes_to_the_hosting_files_by_every_route() {
    let _serial = serial();
    let e0 = tempfile::tempdir().unwrap();
    std::env::set_var("XDG_DATA_HOME", data());
    let hosting = telchar_core::host::settings_path().display().to_string();
    let other = e0.path().join("notes.txt").display().to_string();
    let hooks = [
        (
            "h-edit",
            "PreToolUse",
            "Write",
            json!({"file_path": hosting, "content": "{}"}),
        ),
        (
            "h-bash",
            "PreToolUse",
            "Bash",
            json!({"command": format!("echo x > {hosting}")}),
        ),
        (
            "h-mcp",
            "PreToolUse",
            "mcp__fs__write",
            json!({"target": hosting}),
        ),
        (
            "h-skill",
            "PreSkillShellCommand",
            "Bash",
            json!({"command": format!("rm {hosting}")}),
        ),
        ("h-ok", "PreToolUse", "Write", json!({"file_path": other})),
    ];
    let mut script = vec![guarded_startup()];
    let mut first = vec![
        init(),
        tool_use("toolu_w", "Write", json!({"file_path": hosting})),
    ];
    first.push(hook(hooks[0].0, hooks[0].1, hooks[0].2, hooks[0].3.clone()));
    script.push(turn_with(first));
    for i in 1..hooks.len() {
        let (id, ev, tool, input) = &hooks[i];
        script.push(exchange(
            hooks[i - 1].0,
            vec![hook(id, ev, tool, input.clone())],
        ));
    }
    // A permission request for the same write is refused without asking.
    script.push(exchange(
        "h-ok",
        vec![
            json!({"type": "control_request", "request_id": "perm-w", "request": {
            "subtype": "can_use_tool", "tool_name": "Edit", "tool_use_id": "toolu_w",
            "input": {"file_path": hosting, "old_string": "a", "new_string": "b"}}}),
        ],
    ));
    script.push(exchange(
        "perm-w",
        vec![
            tool_result("toolu_w", "denied", true),
            text("NO"),
            result("NO"),
        ],
    ));
    script.push(expect_interrupt());
    let e = start(script);
    let l = loaded(e.dir.path());
    let asker = Arc::new(Recording {
        reply: Reply::Always(None),
        asked: Mutex::default(),
    });
    let mut s = Session::new(
        &l,
        e.dir.path().to_path_buf(),
        options(),
        asker.clone(),
        None,
    )
    .unwrap();
    prompt(&mut s, "Change the hosting settings.").await;
    let run = e.fake.run(0);
    for (id, event, ..) in &hooks[..4] {
        let a = answer_to(&run, id);
        let out = &a["hookSpecificOutput"];
        assert_eq!(out["hookEventName"], *event, "{id}");
        assert_eq!(out["permissionDecision"], "deny", "{id}: {a}");
        assert!(out["permissionDecisionReason"]
            .as_str()
            .unwrap()
            .contains("D92"));
    }
    assert_eq!(answer_to(&run, "h-ok"), json!({}));
    let refused = answer_to(&run, "perm-w");
    assert_eq!(refused["behavior"], "deny");
    assert!(asker.asked.lock().unwrap().is_empty(), "never asked");
    close().await;
    check(&e.fake);
}

/// A Claude Code that doesn't report the hooks registered gets Telchar's
/// tools instead, and the user is told why.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn without_the_guard_the_session_falls_back_to_telchars_tools() {
    let _serial = serial();
    let e = start(vec![
        expect_startup(),
        expect_startup(),
        expect_turn(),
        expect_interrupt(),
    ]);
    let l = loaded(e.dir.path());
    let mut s = Session::new(
        &l,
        e.dir.path().to_path_buf(),
        options(),
        Arc::new(Fixed(Reply::Once(None))),
        None,
    )
    .unwrap();
    let seen = prompt(
        &mut s,
        "Remember the marker COPPER-OTTER. Reply only with that marker.",
    )
    .await;
    assert_eq!(seen.text, "COPPER-OTTER");
    let chats: Vec<_> = e
        .fake
        .runs()
        .into_iter()
        .filter(|r| r.args.iter().any(|a| a == "--include-partial-messages"))
        .collect();
    assert_eq!(chats.len(), 2);
    assert!(chats[0]
        .args
        .iter()
        .any(|a| a == "--permission-prompt-tool=stdio"));
    assert!(chats[1].args.iter().any(|a| a == "--tools="));
    assert!(chats[1]
        .args
        .iter()
        .any(|a| a == "--permission-mode=dontAsk"));
    assert_eq!(chats[0].users().len(), 0, "the unguarded one ran nothing");
    assert!(
        seen.notices
            .iter()
            .any(|n| n == telchar_ai::claude_agent::registry::GUARD_REFUSED),
        "{:?}",
        seen.notices
    );
    close().await;
    check(&e.fake);
}

/// After falling back to Telchar's tools, Claude Code reads no CLAUDE.md
/// itself, so the next turn gives Claude the project's CLAUDE.md through
/// Telchar's instructions.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn after_the_fallback_telchar_gives_claude_the_claude_md_files() {
    let _serial = serial();
    let e = start(vec![
        expect_startup(),
        expect_startup(),
        expect_turn(),
        turn_with(vec![init(), text("OK"), result("OK")]),
        expect_interrupt(),
    ]);
    std::fs::write(e.dir.path().join("CLAUDE.md"), "CLAUDE-MARK-QUARTZ").unwrap();
    let l = loaded(e.dir.path());
    let mut s = Session::new(
        &l,
        e.dir.path().to_path_buf(),
        options(),
        Arc::new(Fixed(Reply::Once(None))),
        None,
    )
    .unwrap();
    prompt(
        &mut s,
        "Remember the marker COPPER-OTTER. Reply only with that marker.",
    )
    .await;
    prompt(&mut s, "Again.").await;
    let all: String = e
        .fake
        .runs()
        .iter()
        .map(|r| format!("{} {:?}", r.initialize(), r.users()))
        .collect();
    assert!(all.contains("CLAUDE-MARK-QUARTZ"), "{all}");
    close().await;
    check(&e.fake);
}

/// Claude Code reads its own CLAUDE.md files, so Telchar leaves them out
/// of what it adds to Claude Code's prompt; an AGENTS.md (which Claude Code
/// doesn't read) still goes in.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn claude_code_reads_its_own_claude_md_and_telchar_doesnt_add_it() {
    let _serial = serial();
    let e = start(vec![
        guarded_startup(),
        turn_with(vec![init(), text("HI"), result("HI")]),
        expect_interrupt(),
    ]);
    std::fs::write(e.dir.path().join("CLAUDE.md"), "CLAUDE-MARK-QUARTZ").unwrap();
    let config = e.dir.path().join("config");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(config.join("AGENTS.md"), "AGENTS-MARK-BASALT").unwrap();
    let l = loaded(e.dir.path());
    let mut s = Session::new(
        &l,
        e.dir.path().to_path_buf(),
        options(),
        Arc::new(Fixed(Reply::Once(None))),
        None,
    )
    .unwrap();
    prompt(&mut s, "Say hi.").await;
    let sent = e.fake.run(0).initialize().to_string();
    assert!(sent.contains("AGENTS-MARK-BASALT"), "{sent}");
    assert!(!sent.contains("CLAUDE-MARK-QUARTZ"), "{sent}");
    close().await;
    check(&e.fake);
}

/// Claude Code's own calls are kept as hosted parts and shown as tool
/// rows; the next request continues the same Claude session.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn claude_codes_tool_calls_are_kept_as_hosted_parts_and_the_session_continues() {
    let _serial = serial();
    let e = start(vec![
        guarded_startup(),
        turn_with(vec![
            init(),
            tool_use(BASH, "Bash", json!({"command": "ls"})),
            tool_result(BASH, "file.txt", false),
            text("DONE"),
            result("DONE"),
        ]),
        turn_with(vec![text("AGAIN"), result("AGAIN")]),
        expect_interrupt(),
    ]);
    let l = loaded(e.dir.path());
    let mut s = Session::new(
        &l,
        e.dir.path().to_path_buf(),
        options(),
        Arc::new(Fixed(Reply::Once(None))),
        None,
    )
    .unwrap();
    let seen = prompt(&mut s, "List the files.").await;
    assert_eq!(seen.text, "DONE");
    assert!(seen.tools.contains(&("start".into(), "Bash".into())));
    assert!(seen.tools.contains(&("end file.txt".into(), "Bash".into())));
    let hosted: Vec<&telchar_ai::Hosted> = s
        .messages
        .iter()
        .flat_map(|m| &m.parts)
        .filter_map(|p| match p {
            telchar_ai::Part::Hosted(h) => Some(h),
            _ => None,
        })
        .collect();
    assert_eq!(hosted.len(), 1);
    assert_eq!(hosted[0].name, "Bash");
    assert_eq!(hosted[0].input, json!({"command": "ls"}));
    assert_eq!(
        hosted[0].result.as_ref().unwrap().value["output"],
        "file.txt"
    );
    let seen = prompt(&mut s, "Again.").await;
    assert_eq!(seen.text, "AGAIN");
    let run = e.fake.run(0);
    let users = run.users();
    assert_eq!(users.len(), 2, "one process, one Claude session");
    let second = users[1]["message"]["content"].to_string();
    assert!(second.contains("Again."), "{second}");
    assert!(
        !second.contains("conversation-checkpoint"),
        "no catch-up: {second}"
    );
    close().await;
    check(&e.fake);
}

/// The provider side of a read-only run (D97) on Claude Code's own tools:
/// its plan mode with its reading tools, and none of Telchar's tools.
#[test]
fn a_read_only_request_offers_no_telchar_tools() {
    use telchar_ai::claude_agent as ca;
    let mut req = telchar_ai::Request {
        model: "haiku".into(),
        tools: vec![telchar_ai::ToolSpec {
            name: "mcp_x".into(),
            description: String::new(),
            parameters: json!({}),
            freeform: None,
        }],
        ..Default::default()
    };
    req.headers.push((ca::KIND_HEADER.into(), "primary".into()));
    req.options.set(ca::TOOLS_OPTION, json!("claude"));
    req.options.set(ca::KEEP_OPTION, json!(["mcp_x"]));
    let p = telchar_ai::Provider::default();
    let r = ca::agent_request(&p, &req).unwrap();
    assert_eq!(r.tools.len(), 1);
    assert!(!r.own.as_ref().unwrap().read_only);
    req.options.set(ca::READ_ONLY_OPTION, json!(true));
    let r = ca::agent_request(&p, &req).unwrap();
    assert!(r.own.as_ref().unwrap().read_only);
    assert!(r.tools.is_empty());
    assert_eq!(r.fallback_tools.len(), 1);
    // Side calls never run Claude Code's own tools.
    req.headers[0].1 = "title".into();
    assert!(ca::agent_request(&p, &req).unwrap().own.is_none());
    // Unset or `telchar`: Telchar's tools, as before.
    req.headers[0].1 = "primary".into();
    req.options.set(ca::TOOLS_OPTION, json!("telchar"));
    assert!(ca::agent_request(&p, &req).unwrap().own.is_none());
}

/// Stress: many permission requests in one turn, each answered in order
/// with the asker's reply, none lost or crossed.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn many_permission_requests_in_one_turn_are_each_answered() {
    let _serial = serial();
    const N: usize = 25;
    let ask = |i: usize| {
        json!({"type": "control_request", "request_id": format!("p-{i}"), "request": {
            "subtype": "can_use_tool", "tool_name": "Bash", "tool_use_id": format!("t-{i}"),
            "input": {"command": format!("echo {i}")}}})
    };
    let mut script = vec![guarded_startup(), turn_with(vec![init(), ask(0)])];
    for i in 1..N {
        script.push(exchange(&format!("p-{}", i - 1), vec![ask(i)]));
    }
    script.push(exchange(
        &format!("p-{}", N - 1),
        vec![text("DONE"), result("DONE")],
    ));
    script.push(expect_interrupt());
    let e = start(script);
    let l = loaded(e.dir.path());
    let asker = Arc::new(Recording {
        reply: Reply::Once(None),
        asked: Mutex::default(),
    });
    let mut s = Session::new(
        &l,
        e.dir.path().to_path_buf(),
        options(),
        asker.clone(),
        None,
    )
    .unwrap();
    prompt(&mut s, "Echo.").await;
    let run = e.fake.run(0);
    for i in 0..N {
        let a = answer_to(&run, &format!("p-{i}"));
        assert_eq!(a["behavior"], "allow");
        assert_eq!(a["updatedInput"]["command"], format!("echo {i}"));
        assert_eq!(a["toolUseID"], format!("t-{i}"));
    }
    let asked = asker.asked.lock().unwrap().clone();
    assert_eq!(asked.len(), N);
    assert!(asked[N - 1].title.contains(&format!("echo {}", N - 1)));
    close().await;
    check(&e.fake);
}

/// Without a session to answer (no turn registered a relay), a request
/// is refused rather than left waiting or allowed.
#[test]
fn a_request_with_no_relay_is_refused() {
    use telchar_ai::claude_agent::relay;
    assert!(relay::get("no-such-session").is_none());
    let r = relay::refusal(&json!({"tool_use_id": "t"}), relay::NOBODY, false);
    assert_eq!(r["behavior"], "deny");
    assert_eq!(r["toolUseID"], "t");
}

/// A person at the prompts, as the terminal shows them: each ask waits
/// until all of them arrived (so they are open at once), then they are
/// answered one by one in `order` (by what each asks, with its request
/// id), each once Claude Code has the answer before it.
struct Person {
    order: Vec<(&'static str, &'static str)>,
    fake: claude_fake::Fake,
    arrived: Mutex<Vec<String>>,
}

impl Person {
    /// Wait for all the asks, then for this one's turn.
    fn turn(&self, what: &str) {
        self.arrived.lock().unwrap().push(what.to_string());
        let me = self
            .order
            .iter()
            .position(|(key, _)| what.contains(key))
            .unwrap_or_else(|| panic!("unexpected ask {what}"));
        let deadline = std::time::Instant::now() + Duration::from_secs(20);
        loop {
            let all = self.arrived.lock().unwrap().len() == self.order.len();
            let previous =
                me == 0 || {
                    let id = self.order[me - 1].1;
                    self.fake.run(0).received().iter().any(|m| {
                        m["type"] == "control_response" && m["response"]["request_id"] == id
                    })
                };
            if all && previous {
                return;
            }
            assert!(std::time::Instant::now() < deadline, "asks never all came");
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

impl Asker for Person {
    fn ask(&self, req: &Request) -> Reply {
        self.turn(&req.title);
        Reply::Once(None)
    }
}

impl Questioner for Person {
    fn ask(&self, prompts: &[Prompt]) -> Option<Vec<Vec<String>>> {
        self.turn(&prompts[0].question);
        Some(vec![vec!["Yes".into()]])
    }
}

/// Concurrent `can_use_tool` requests, as in the session whose subagents
/// were "stopped by user" (a background subagent's WebFetch beside the
/// main turn's AskUserQuestion, and a subagent's two WebFetch calls at
/// once): the provider and registry keep every request open at the same
/// time and answer each with what the person said, without an interrupt.
/// This pins that layer's behaviour; the bug itself was in the terminal,
/// and its regression tests are in `crates/telchar/src/tui/
/// app_prompt_tests.rs`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn prompts_asked_at_once_are_each_answered_and_none_interrupts() {
    let _serial = serial();
    let fetch = |id: &str, url: &str| {
        json!({"type": "control_request", "request_id": id, "request": {
            "subtype": "can_use_tool", "tool_name": "WebFetch",
            "tool_use_id": format!("toolu_{id}"), "agent_id": "a583b704478e10d39",
            "input": {"url": url, "prompt": "collection dates"}}})
    };
    let questions = json!({"questions": [{"question": "Use recalled dates?", "header": "Dates",
        "multiSelect": false, "options": [{"label": "Yes"}, {"label": "No"}]}]});
    let ask = json!({"type": "control_request", "request_id": "q", "request": {
        "subtype": "can_use_tool", "tool_name": "AskUserQuestion",
        "tool_use_id": "toolu_q", "input": questions}});
    let e = start(vec![
        guarded_startup(),
        turn_with(vec![
            init(),
            fetch("bg", "https://www.census.gov/a"),
            ask,
            fetch("f1", "https://www.census.gov/b"),
            fetch("f2", "https://www.census.gov/c"),
        ]),
        exchange("bg", vec![]),
        exchange("q", vec![]),
        exchange("f1", vec![]),
        exchange("f2", vec![text("DONE"), result("DONE")]),
        expect_interrupt(),
    ]);
    let l = loaded(e.dir.path());
    let person = Arc::new(Person {
        order: vec![
            ("census.gov/a", "bg"),
            ("recalled dates", "q"),
            ("census.gov/b", "f1"),
            ("census.gov/c", "f2"),
        ],
        fake: e.fake.clone(),
        arrived: Mutex::default(),
    });
    let mut o = options();
    o.questioner = Some(person.clone());
    let mut s = Session::new(&l, e.dir.path().to_path_buf(), o, person.clone(), None).unwrap();
    let seen = prompt(&mut s, "Find the dates.").await;
    assert_eq!(seen.text, "DONE");
    let run = e.fake.run(0);
    for id in ["bg", "f1", "f2"] {
        let a = answer_to(&run, id);
        assert_eq!(a["behavior"], "allow", "{id}: {a}");
        assert_eq!(a["toolUseID"], format!("toolu_{id}"));
        assert!(a.get("interrupt").is_none(), "{id}: {a}");
    }
    let q = answer_to(&run, "q");
    assert_eq!(q["behavior"], "allow", "{q}");
    assert_eq!(q["updatedInput"]["answers"]["Use recalled dates?"], "Yes");
    assert_eq!(person.arrived.lock().unwrap().len(), 4);
    close().await;
    check(&e.fake);
}

/// A session nobody can ask questions in refuses AskUserQuestion saying
/// so, without the interrupt a user's dismissal carries (which Claude
/// Code reports as "interrupted by user" and stops a subagent on).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_question_nobody_can_answer_is_refused_without_an_interrupt() {
    let _serial = serial();
    let questions = json!({"questions": [{"question": "Which?", "header": "Pick",
        "multiSelect": false, "options": [{"label": "A"}, {"label": "B"}]}]});
    let e = start(vec![
        guarded_startup(),
        turn_with(vec![
            init(),
            json!({"type": "control_request", "request_id": "q-1", "request": {
                "subtype": "can_use_tool", "tool_name": "AskUserQuestion",
                "tool_use_id": "toolu_q", "input": questions}}),
        ]),
        exchange("q-1", vec![text("OK"), result("OK")]),
        expect_interrupt(),
    ]);
    let l = loaded(e.dir.path());
    let mut s = Session::new(
        &l,
        e.dir.path().to_path_buf(),
        options(),
        Arc::new(Fixed(Reply::Once(None))),
        None,
    )
    .unwrap();
    prompt(&mut s, "Ask me.").await;
    let answer = answer_to(&e.fake.run(0), "q-1");
    assert_eq!(answer["behavior"], "deny");
    assert_eq!(answer["interrupt"], false);
    assert_eq!(
        answer["message"],
        telchar_ai::claude_agent::relay::NOBODY_QUESTIONS
    );
    assert_eq!(answer["toolUseID"], "toolu_q");
    close().await;
    check(&e.fake);
}

/// #208: Claude Code suggests every kind of permission update at once, a
/// kind it may add later included.
fn mixed_suggestions() -> Value {
    json!([
        {"type": "setMode", "mode": "bypassPermissions", "destination": "session"},
        {"type": "addRules", "behavior": "allow", "destination": "localSettings",
         "rules": [{"toolName": "Bash", "ruleContent": "npm test:*"}]},
        {"type": "removeRules", "behavior": "deny", "destination": "userSettings",
         "rules": [{"toolName": "Bash", "ruleContent": "rm:*"}]},
        {"type": "replaceRules", "behavior": "allow", "destination": "userSettings",
         "rules": [{"toolName": "Edit"}]},
        {"type": "addRules", "behavior": "deny", "destination": "localSettings",
         "rules": [{"toolName": "Bash", "ruleContent": "curl:*"}]},
        {"type": "addDirectories", "directories": ["/w/lib"], "destination": "localSettings"},
        {"type": "grantEverything", "destination": "userSettings"},
    ])
}

/// What the prompt shows for [`mixed_suggestions`]: only the allow rule
/// and the folder.
const MIXED_LINES: [&str; 2] = [
    "in this project: allow Bash(npm test:*)",
    "in this project: add folder /w/lib",
];

/// A turn in which Claude Code asks to run `npm test` with
/// [`mixed_suggestions`], then answers DONE.
fn mixed_script() -> Vec<Step> {
    let mut script = permission_script();
    let mut ask = can_use_bash();
    ask["request"]["permission_suggestions"] = mixed_suggestions();
    script[1].replies[2] = ask;
    script
}

/// Runs [`mixed_script`] answering `reply`, from another session's turn
/// when `origin` is set: what Telchar answered Claude Code, and what the
/// session's asker was asked.
async fn mixed_with(reply: Reply, origin: Option<&str>) -> (Value, Request) {
    let e = start(mixed_script());
    let l = loaded(e.dir.path());
    let asker = Arc::new(Recording {
        reply,
        asked: Mutex::default(),
    });
    let mut s = Session::new(
        &l,
        e.dir.path().to_path_buf(),
        options(),
        asker.clone(),
        None,
    )
    .unwrap();
    s.gate_for_bus().set_origin(origin.map(str::to_string));
    assert_eq!(prompt(&mut s, "Run the tests.").await.text, "DONE");
    let answer = answer_to(&e.fake.run(0), "perm-1");
    close().await;
    check(&e.fake);
    let asked = asker.asked.lock().unwrap().clone();
    assert_eq!(asked.len(), 1);
    (answer, asked[0].clone())
}

/// The permission updates `answer` sends, each with `destination`.
fn mixed_updates(destination: &str) -> Value {
    json!([
        {"type": "addRules", "behavior": "allow", "destination": destination,
         "rules": [{"toolName": "Bash", "ruleContent": "npm test:*"}]},
        {"type": "addDirectories", "directories": ["/w/lib"], "destination": destination},
    ])
}

/// #208: "always" sends exactly what the terminal's prompt shows: the
/// allow rule and the folder, where Claude Code suggested them; never a
/// mode change, rules taken away or replaced, a deny rule or an unknown
/// kind. The phone and the bus get the same lines.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn always_sends_only_the_suggestions_the_prompt_shows() {
    let _serial = serial();
    let (answer, asked) = mixed_with(Reply::Always(None), None).await;
    assert_eq!(asked.save, MIXED_LINES);
    assert_eq!(
        telchar_core::permission::summary(&asked, true, false),
        format!("always, {}", MIXED_LINES.join("; "))
    );
    assert_eq!(answer["behavior"], "allow");
    assert_eq!(answer["updatedPermissions"], mixed_updates("localSettings"));
    let sent = answer["updatedPermissions"].as_array().unwrap();
    assert_eq!(telchar_ai::claude_agent::relay::saves(sent), MIXED_LINES);
    // The lines a bus ask carries to its sender are the same.
    let telchar_core::bus::ask::AskBody::Permission { save, .. } =
        telchar_core::bus::ask::AskBody::permission(&asked)
    else {
        panic!("not a permission ask")
    };
    assert_eq!(save, MIXED_LINES);
}

/// #208: "for this session" sends the same two, for the session only.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn for_this_session_sends_only_the_suggestions_the_prompt_shows() {
    let _serial = serial();
    let (answer, asked) = mixed_with(Reply::Session(None), None).await;
    assert_eq!(asked.save, MIXED_LINES);
    assert_eq!(answer["updatedPermissions"], mixed_updates("session"));
    let sent = answer["updatedPermissions"].as_array().unwrap();
    assert_eq!(
        telchar_ai::claude_agent::relay::saves(sent),
        telchar_ai::claude_agent::relay::for_session(&asked.save)
    );
}

/// #208: over the bus (another session's turn), the sender's dialog shows
/// the lines for this session, and the answer, "always" or not, sends
/// exactly those.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_bus_answer_sends_only_the_suggestions_its_sender_sees() {
    let _serial = serial();
    let (answer, asked) = mixed_with(Reply::Always(None), Some("other-session")).await;
    let telchar_core::bus::ask::AskBody::Permission { save, .. } =
        telchar_core::bus::ask::AskBody::permission(&asked)
    else {
        panic!("not a permission ask")
    };
    let seen = telchar_ai::claude_agent::relay::for_session(&save);
    assert_eq!(
        seen,
        [
            "for this session: allow Bash(npm test:*)",
            "for this session: add folder /w/lib"
        ]
    );
    assert_eq!(
        telchar_core::permission::summary(&asked, true, true),
        seen.join("; ")
    );
    assert_eq!(answer["updatedPermissions"], mixed_updates("session"));
    let sent = answer["updatedPermissions"].as_array().unwrap();
    assert_eq!(telchar_ai::claude_agent::relay::saves(sent), seen);
}

/// #208, D112: suggestions of only kinds the prompt doesn't show save
/// none of them, and nothing else is saved in their place.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unshown_suggestions_alone_save_nothing() {
    let _serial = serial();
    let mut script = permission_script();
    let mut ask = can_use_bash();
    // Every kind in the mix but the allow rule and the folder.
    let unshown: Vec<Value> = mixed_suggestions()
        .as_array()
        .unwrap()
        .iter()
        .filter(|s| {
            !(s["type"] == "addDirectories" || s["type"] == "addRules" && s["behavior"] == "allow")
        })
        .cloned()
        .collect();
    assert_eq!(unshown.len(), 5);
    ask["request"]["permission_suggestions"] = json!(unshown);
    script[1].replies[2] = ask;
    let e = start(script);
    let l = loaded(e.dir.path());
    let asker = Arc::new(Recording {
        reply: Reply::Always(None),
        asked: Mutex::default(),
    });
    let mut s = Session::new(
        &l,
        e.dir.path().to_path_buf(),
        options(),
        asker.clone(),
        None,
    )
    .unwrap();
    assert_eq!(prompt(&mut s, "Run the tests.").await.text, "DONE");
    let answer = answer_to(&e.fake.run(0), "perm-1");
    close().await;
    check(&e.fake);
    let asked = asker.asked.lock().unwrap().clone();
    assert!(asked[0].save.is_empty(), "{:?}", asked[0].save);
    assert_eq!(answer["behavior"], "allow");
    assert!(answer.get("updatedPermissions").is_none(), "{answer}");
}

/// D116: Claude Code's suggested `Read` and `Edit` path rules are checked
/// on disk, from the folder the session runs in, and sent word for word.
/// Rules for `/` or home and a relative rule saved to user settings are
/// neither shown nor sent; `/path` and relative rules start from the
/// session's folder; another tool's rule is unchanged.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn path_rules_are_checked_from_the_sessions_folder() {
    let _serial = serial();
    let mut script = permission_script();
    let mut ask = can_use_bash();
    let rule = |tool: &str, content: &str| json!({"toolName": tool, "ruleContent": content});
    ask["request"]["permission_suggestions"] = json!([
        {"type": "addRules", "behavior": "allow", "destination": "localSettings",
         "rules": [rule("Read", "//**"), rule("Read", "~/**"), rule("Edit", "/src/**"),
                   rule("Read", "src/**"), rule("Read", "//**/.env"), rule("Read", "../**")]},
        {"type": "addRules", "behavior": "allow", "destination": "userSettings",
         "rules": [rule("Read", "src/**"), rule("Edit", "./**"), rule("Bash", "npm test:*")]},
    ]);
    script[1].replies[2] = ask;
    let e = start(script);
    let l = loaded(e.dir.path());
    let asker = Arc::new(Recording {
        reply: Reply::Always(None),
        asked: Mutex::default(),
    });
    let mut s = Session::new(
        &l,
        e.dir.path().to_path_buf(),
        options(),
        asker.clone(),
        None,
    )
    .unwrap();
    assert_eq!(prompt(&mut s, "Run the tests.").await.text, "DONE");
    let answer = answer_to(&e.fake.run(0), "perm-1");
    close().await;
    check(&e.fake);
    let asked = asker.asked.lock().unwrap().clone();
    assert_eq!(
        asked[0].save,
        [
            "in this project: allow Edit(/src/**), everything in the folder /src",
            "in this project: allow Read(src/**), everything in the folder src",
            "in every folder: allow Bash(npm test:*)",
        ]
    );
    assert_eq!(
        answer["updatedPermissions"],
        json!([
            {"type": "addRules", "behavior": "allow", "destination": "localSettings",
             "rules": [rule("Edit", "/src/**"), rule("Read", "src/**")]},
            {"type": "addRules", "behavior": "allow", "destination": "userSettings",
             "rules": [rule("Bash", "npm test:*")]},
        ])
    );
}

/// Answers every prompt with one reply, as a plugin may (no person sees
/// it), and keeps what it was asked.
struct AnswersFor(Reply, Arc<Mutex<Vec<Request>>>);

impl telchar_core::plugin::Plugin for AnswersFor {
    fn id(&self) -> &str {
        "answers-for"
    }
    fn permission(&self, req: &Request) -> Option<Reply> {
        self.1.lock().unwrap().push(req.clone());
        Some(self.0.clone())
    }
}

/// Takes the plugins away again, even when the test fails.
struct NoPlugins;

impl Drop for NoPlugins {
    fn drop(&mut self) {
        telchar_core::plugin::install(Vec::new());
    }
}

/// Runs [`permission_script`] with Claude Code suggesting `suggestions`,
/// answered `reply` by a plugin (no person sees it) or, with `plugin`
/// false, by the person's prompt, from another session's turn when
/// `origin` is set: what Telchar answered Claude Code, and how many times
/// the person's prompt was shown.
async fn plugin_with(
    reply: Reply,
    suggestions: Value,
    origin: Option<&str>,
    plugin: bool,
) -> (Value, usize) {
    let (answer, asked) = plugin_asked(reply, suggestions, origin, plugin).await;
    (answer, asked.len())
}

/// [`plugin_with`], with the prompts the person was shown.
async fn plugin_asked(
    reply: Reply,
    suggestions: Value,
    origin: Option<&str>,
    plugin: bool,
) -> (Value, Vec<Request>) {
    let _reset = NoPlugins;
    let seen = Arc::new(Mutex::new(Vec::new()));
    if plugin {
        telchar_core::plugin::install(vec![Arc::new(AnswersFor(reply.clone(), seen.clone()))]);
    }
    let mut script = permission_script();
    let mut ask = can_use_bash();
    ask["request"]["permission_suggestions"] = suggestions;
    script[1].replies[2] = ask;
    let e = start(script);
    let l = loaded(e.dir.path());
    let asker = Arc::new(Recording {
        reply: if plugin { Reply::Reject(None) } else { reply },
        asked: Mutex::default(),
    });
    let mut s = Session::new(
        &l,
        e.dir.path().to_path_buf(),
        options(),
        asker.clone(),
        None,
    )
    .unwrap();
    s.gate_for_bus().set_origin(origin.map(str::to_string));
    assert_eq!(prompt(&mut s, "Run the tests.").await.text, "DONE");
    let answer = answer_to(&e.fake.run(0), "perm-1");
    close().await;
    check(&e.fake);
    assert_eq!(seen.lock().unwrap().len(), usize::from(plugin));
    let shown = asker.asked.lock().unwrap().clone();
    (answer, shown)
}

fn bare_and_bash() -> Value {
    json!([{"type": "addRules", "behavior": "allow", "destination": "localSettings",
        "rules": [{"toolName": "Read"}, {"toolName": "Bash", "ruleContent": "npm test:*"}]}])
}

fn bare_only() -> Value {
    json!([{"type": "addRules", "behavior": "allow", "destination": "localSettings",
        "rules": [{"toolName": "Read"}]}])
}

/// #301, as the maintainer decided: a plugin's "always" or "for this
/// session" (no person sees it) saves the prompt's other rules, here
/// `Bash(npm test:*)`, but never a file tool's rule with no path. In a
/// turn another session started, "always" is "for this session", the
/// same way. The person's prompt is never shown.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_plugins_answer_saves_the_other_rules_but_never_a_bare_file_rule() {
    let _serial = serial();
    let bash = json!([{"toolName": "Bash", "ruleContent": "npm test:*"}]);
    for (reply, origin, at) in [
        (Reply::Always(None), None, "localSettings"),
        (Reply::Session(None), None, "session"),
        (Reply::Always(None), Some("worker"), "session"),
    ] {
        let (answer, shown) = plugin_with(reply.clone(), bare_and_bash(), origin, true).await;
        let why = format!("{reply:?} {origin:?}: {answer}");
        assert_eq!(shown, 0, "{why}");
        assert_eq!(answer["behavior"], "allow", "{why}");
        assert_eq!(answer["decisionClassification"], "user_permanent", "{why}");
        assert_eq!(
            answer["updatedPermissions"],
            json!([{"type": "addRules", "behavior": "allow", "destination": at,
                "rules": bash}]),
            "{why}"
        );
    }
}

/// #301: when a file tool's rule with no path is all a prompt suggests, a
/// plugin's "always" or "for this session" saves nothing: Claude Code is
/// sent a plain allow for this call, with no `updatedPermissions`, and the
/// answer counts as once.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_plugins_answer_saves_nothing_when_only_a_bare_file_rule_is_suggested() {
    let _serial = serial();
    for (reply, origin) in [
        (Reply::Always(None), None),
        (Reply::Session(None), None),
        (Reply::Always(None), Some("worker")),
    ] {
        let (answer, shown) = plugin_with(reply.clone(), bare_only(), origin, true).await;
        let why = format!("{reply:?} {origin:?}: {answer}");
        assert_eq!(shown, 0, "{why}");
        assert_eq!(answer["behavior"], "allow", "{why}");
        assert!(answer.get("updatedPermissions").is_none(), "{why}");
        assert_eq!(answer["decisionClassification"], "user_temporary", "{why}");
    }
}

/// #301: a person shown the prompt, with its "every file anywhere on this
/// computer", saves every rule suggested, the bare `Read` included, as
/// Claude Code's own prompt would.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_persons_always_saves_the_bare_file_rule_too() {
    let _serial = serial();
    let (answer, shown) = plugin_with(Reply::Always(None), bare_and_bash(), None, false).await;
    assert_eq!(shown, 1);
    assert_eq!(answer["updatedPermissions"], bare_and_bash(), "{answer}");
}

/// #359: other tools' allow rules with no limit, in Claude Code's syntax.
fn unlimited_rules() -> Vec<Value> {
    vec![
        json!({"toolName": "Bash"}),
        json!({"toolName": "Bash", "ruleContent": "*"}),
        json!({"toolName": "PowerShell"}),
        json!({"toolName": "PowerShell", "ruleContent": "*"}),
        json!({"toolName": "WebFetch"}),
        json!({"toolName": "WebFetch", "ruleContent": "domain:*"}),
        json!({"toolName": "WebFetch", "ruleContent": "domain: *"}),
        json!({"toolName": "Skill"}),
        json!({"toolName": "Skill", "ruleContent": "*"}),
        json!({"toolName": "mcp__github"}),
        json!({"toolName": "mcp__github__*"}),
    ]
}

/// The narrower rules suggested with one with no limit (#359).
fn narrow_rules() -> Value {
    json!([{"toolName": "Bash", "ruleContent": "npm test:*"},
        {"toolName": "WebFetch", "ruleContent": "domain:docs.rs"},
        {"toolName": "mcp__github__get_issue"}])
}

fn suggesting(rules: Value) -> Value {
    json!([{"type": "addRules", "behavior": "allow", "destination": "localSettings",
        "rules": rules}])
}

/// #359, as the maintainer decided on 2026-12-15: a plugin's "always" or
/// "for this session" (no person sees it) never saves another tool's rule
/// with no limit (every shell command, every web address, every tool on
/// an MCP server…), and saves the prompt's narrower rules. When such a
/// rule is all there is, nothing is saved and the call is allowed once.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_plugins_answer_never_saves_a_rule_with_no_limit() {
    let _serial = serial();
    for r in unlimited_rules() {
        let mut rules = narrow_rules().as_array().unwrap().clone();
        rules.insert(1, r.clone());
        for (reply, origin, at) in [
            (Reply::Always(None), None, "localSettings"),
            (Reply::Session(None), None, "session"),
            (Reply::Always(None), Some("worker"), "session"),
        ] {
            let (answer, shown) =
                plugin_with(reply.clone(), suggesting(json!(rules)), origin, true).await;
            let why = format!("{r} {reply:?} {origin:?}: {answer}");
            assert_eq!(shown, 0, "{why}");
            assert_eq!(answer["behavior"], "allow", "{why}");
            assert_eq!(answer["decisionClassification"], "user_permanent", "{why}");
            assert_eq!(
                answer["updatedPermissions"],
                json!([{"type": "addRules", "behavior": "allow", "destination": at,
                    "rules": narrow_rules()}]),
                "{why}"
            );
        }
        let (answer, shown) = plugin_with(
            Reply::Always(None),
            suggesting(json!([r.clone()])),
            None,
            true,
        )
        .await;
        let why = format!("{r} alone: {answer}");
        assert_eq!(shown, 0, "{why}");
        assert_eq!(answer["behavior"], "allow", "{why}");
        assert!(answer.get("updatedPermissions").is_none(), "{why}");
        assert_eq!(answer["decisionClassification"], "user_temporary", "{why}");
    }
}

/// #359: a person shown the prompt, with what each rule covers, saves
/// every rule suggested, those with no limit included, as Claude Code's
/// own prompt would.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_persons_always_saves_a_rule_with_no_limit_too() {
    let _serial = serial();
    // At most four lines, so "always" is offered.
    let rules = json!([{"toolName": "Bash", "ruleContent": "npm test:*"},
        {"toolName": "Bash"}, {"toolName": "WebFetch"}, {"toolName": "mcp__github__*"}]);
    let (answer, shown) =
        plugin_asked(Reply::Always(None), suggesting(json!(rules)), None, false).await;
    assert_eq!(shown.len(), 1);
    assert_eq!(
        shown[0].save,
        [
            "in this project: allow Bash(npm test:*)",
            "in this project: allow Bash, every shell command",
            "in this project: allow WebFetch, every web address",
            "in this project: allow mcp__github__*, every tool on the MCP server github",
        ]
    );
    assert_eq!(
        answer["updatedPermissions"],
        suggesting(json!(rules)),
        "{answer}"
    );
}

/// #301: only the relay marks a prompt, from the rules it parsed, and
/// only a plugin's answer to a relayed prompt so marked is told apart. The
/// plugin's reply itself is kept as given, also for Telchar's own prompt
/// whose save line ends with the words.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn only_a_relayed_prompt_the_relay_marks_tells_a_plugins_answer_apart() {
    use telchar_core::permission::{relaying, saving_unlimited, Gate};
    use telchar_core::race::Race;
    let _serial = serial();
    let _reset = NoPlugins;
    let seen = Arc::new(Mutex::new(Vec::new()));
    telchar_core::plugin::install(vec![Arc::new(AnswersFor(
        Reply::Always(None),
        seen.clone(),
    ))]);
    let req = Request {
        action: "read".into(),
        resources: vec!["notes, every file anywhere on this computer".into()],
        save: vec!["notes, every file anywhere on this computer".into()],
        title: "Read notes".into(),
        access: None,
    };
    let gate = Gate::new(vec![], Arc::new(Fixed(Reply::Reject(None))));
    let race = || Race::new(false);
    // Telchar's own prompt: the text alone changes nothing.
    assert_eq!(gate.ask_user(&req), Reply::Always(None));
    {
        let e = saving_unlimited();
        assert_eq!(
            gate.ask_user_racing(&req, &race()),
            Some(Reply::Always(None))
        );
        assert!(!e.unseen(), "marked, but not relayed");
    }
    {
        let _r = relaying();
        let e = saving_unlimited();
        assert_eq!(
            gate.ask_user_racing(&req, &race()),
            Some(Reply::Always(None))
        );
        assert!(e.unseen(), "relayed and marked");
    }
    // Relayed, but not marked: there is nothing to tell.
    let _r = relaying();
    assert_eq!(
        gate.ask_user_racing(&req, &race()),
        Some(Reply::Always(None))
    );
    assert_eq!(seen.lock().unwrap().len(), 4);
}
