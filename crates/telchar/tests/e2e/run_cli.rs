//! `telchar run` and the session subcommands: a multi-step fix, config
//! permission rules, continuing, undo/redo, export/import and stats.

use crate::harness::{parts, tool_results, user_texts, Env};
use crate::model::{self, Model, Reply, Script, M};
use crate::need_git;
use serde_json::{json, Value};

const BUGGY: &str = "echo $(($1 - $2))\n";
const FIXED: &str = "echo $(($1 + $2))\n";
const TEST: &str = "out=$(sh add.sh 2 3)\nif [ \"$out\" = 5 ]; then echo PASS; else echo \"FAIL: got $out\"; exit 1; fi\n";

/// read → edit → run the test → answer.
fn fix_script() -> Script {
    let fix = M::tools().and(M::prompt("fix add.sh"));
    Script::new()
        .titled("Fix add.sh")
        .then(
            "read",
            fix.clone().and(M::step(0)),
            Reply::call("read", json!({"path": "add.sh"})),
        )
        .then(
            "edit",
            fix.clone().and(M::step(1)),
            Reply::text("The operator is wrong.")
                .and_call(
                    "edit",
                    json!({"path": "add.sh", "oldString": "$1 - $2", "newString": "$1 + $2"}),
                )
                .finish("tool_calls"),
        )
        .then(
            "test",
            fix.clone().and(M::step(2)),
            Reply::call(
                "shell",
                json!({"command": "sh test.sh", "description": "Run the test"}),
            ),
        )
        .then(
            "answer",
            fix.and(M::step(3)).and(M::last("PASS")),
            Reply::text("Fixed: add.sh now adds, and test.sh passes."),
        )
}

fn project(e: &Env) {
    e.write("add.sh", BUGGY);
    e.write("test.sh", TEST);
    e.commit("add calculator");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_fix_from_read_to_answer_then_undo_redo_continue_export_and_stats() {
    need_git!();
    let e = Env::new();
    project(&e);
    let m = Model::start(fix_script().then(
        "recap",
        M::tools().and(M::prompt("what did you change")),
        Reply::text("I changed - to + in add.sh."),
    ))
    .await;
    e.config(&m.url, json!({}));

    let out = e.run(&["run", "--format", "json", "fix add.sh"]).await;
    out.ok();
    assert_eq!(e.read("add.sh"), FIXED);

    // What the front end showed.
    let ev = out.events();
    let calls: Vec<&str> = ev
        .iter()
        .filter(|e| e["type"] == "tool_call")
        .map(|e| e["name"].as_str().unwrap())
        .collect();
    assert_eq!(calls, ["read", "edit", "shell"]);
    let results: Vec<&Value> = ev.iter().filter(|e| e["type"] == "tool_result").collect();
    assert!(
        results.iter().all(|r| r["is_error"] == false),
        "{results:?}"
    );
    assert!(results[2]["output"].as_str().unwrap().contains("PASS"));
    assert_eq!(
        out.text(),
        "The operator is wrong.Fixed: add.sh now adds, and test.sh passes."
    );
    let done = out.done();
    assert_eq!(done["error"], Value::Null);
    assert_eq!(done["title"], "Fix add.sh");
    // Four steps and the title call.
    assert_eq!(done["usage"]["input"], 500);
    assert_eq!(done["usage"]["output"], 50);
    let sid = done["session"].as_str().unwrap().to_string();

    // What the model was sent.
    let steps = m.steps();
    assert_eq!(steps.len(), 4);
    let first = &steps[0];
    assert_eq!(model::prompt(first), "fix add.sh");
    assert!(model::system(first).contains(&e.project.display().to_string()));
    for t in ["read", "edit", "write", "shell", "glob", "grep"] {
        assert!(model::tools(first).contains(&t.to_string()), "{t} offered");
    }
    let read = &model::results(&steps[1])[0];
    assert!(read.contains("echo $(($1 - $2))"), "{read}");
    let last = steps.last().unwrap();
    assert_eq!(model::results(last).len(), 3);
    // Only the user's prompt is a user message: no engine nudges.
    let users: Vec<String> = model::messages(last)
        .iter()
        .filter(|m| m["role"] == "user" && !model::is_date(m))
        .map(model::content)
        .collect();
    assert_eq!(users, ["fix add.sh"]);

    // What the store holds.
    let db = e.store();
    let info = db.get(&sid).unwrap().unwrap();
    assert_eq!(info.directory, e.project.display().to_string());
    assert_eq!(info.title.as_deref(), Some("Fix add.sh"));
    assert_eq!((info.usage.input, info.usage.output), (500, 50));
    let h = e.history(&sid);
    assert_eq!(user_texts(&h), ["fix add.sh"]);
    assert_eq!(tool_results(&h).len(), 3);
    let kinds = e.record_kinds(&sid);
    // Four steps, then the title call's.
    assert_eq!(kinds.iter().filter(|k| *k == "step").count(), 5);
    assert_eq!(kinds.iter().filter(|k| *k == "tool").count(), 3);
    // The instruction baseline, then the turn's snapshot.
    assert_eq!(
        kinds[..2],
        ["instructions".to_string(), "snapshot".to_string()]
    );
    // The fake model is on loopback, a local server: the title call waits
    // for the first step's response and is counted (after that step's tool
    // ran) just before the second step, never beside a step.
    assert_eq!(kinds.last().map(String::as_str), Some("turn_end"));
    let steps_at: Vec<usize> = (0..kinds.len()).filter(|&i| kinds[i] == "step").collect();
    assert_eq!(
        kinds[steps_at[0]..steps_at[1]],
        ["step", "message", "tool", "message"].map(String::from),
        "{kinds:?}"
    );
    assert_eq!(kinds[steps_at[1] + 1], "step", "{kinds:?}");

    // diff → undo → redo.
    let diff = e.run(&["session", "diff"]).await;
    diff.ok();
    assert!(
        diff.stdout.contains("+echo $(($1 + $2))"),
        "{}",
        diff.both()
    );
    // The same turn by its prompt (`session messages` lists it), and a
    // range that names something other than a prompt is refused.
    let listed = e.run(&["session", "messages"]).await;
    listed.ok();
    let seq_of = |role: &str| -> String {
        listed
            .stdout
            .lines()
            .find(|l| l.split_whitespace().nth(1) == Some(role))
            .and_then(|l| l.split_whitespace().next())
            .unwrap()
            .to_string()
    };
    let (prompt, reply) = (seq_of("user"), seq_of("assistant"));
    let ranged = e.run(&["session", "diff", "--from", &prompt]).await;
    ranged.ok();
    assert!(
        ranged.stdout.contains("+echo $(($1 + $2))"),
        "{}",
        ranged.both()
    );
    let refused = e.run(&["session", "diff", "--from", &reply]).await;
    assert_ne!(refused.code, Some(0), "{}", refused.both());
    assert!(
        refused.both().contains("is not a prompt"),
        "{}",
        refused.both()
    );
    let unknown = e.run(&["session", "diff", "--from", "999999"]).await;
    assert_ne!(unknown.code, Some(0), "{}", unknown.both());
    assert!(
        unknown.both().contains("no message 999999"),
        "{}",
        unknown.both()
    );
    let undo = e.run(&["session", "undo"]).await;
    undo.ok();
    assert!(
        undo.stdout.contains("restored 1 file(s)") && undo.stdout.contains("reverted  add.sh"),
        "{}",
        undo.both()
    );
    assert_eq!(e.read("add.sh"), BUGGY);
    assert!(e.history(&sid).is_empty(), "the undone turn is hidden");
    let redo = e.run(&["session", "redo", &sid]).await;
    redo.ok();
    assert!(redo.stdout.contains("reapplied add.sh"), "{}", redo.both());
    assert_eq!(e.read("add.sh"), FIXED);
    assert_eq!(user_texts(&e.history(&sid)), ["fix add.sh"]);

    // Continue the same session: the model sees the whole first turn.
    let more = e
        .run(&["run", "-c", "--format", "json", "what did you change?"])
        .await;
    more.ok();
    assert_eq!(more.done()["session"], sid.as_str());
    assert_eq!(more.text(), "I changed - to + in add.sh.");
    let recap = &m.by("recap")[0];
    let roles: Vec<&str> = model::messages(recap)
        .iter()
        .filter(|m| !model::is_date(m))
        .map(|m| m["role"].as_str().unwrap())
        .collect();
    assert_eq!(
        roles,
        [
            "system",
            "user",
            "assistant",
            "tool",
            "assistant",
            "tool",
            "assistant",
            "tool",
            "assistant",
            "user"
        ]
    );
    assert_eq!(
        user_texts(&e.history(&sid)),
        ["fix add.sh", "what did you change?"]
    );
    let listed = e.run(&["session", "list", "--json"]).await;
    listed.ok();
    let list: Value = serde_json::from_str(&listed.stdout).unwrap();
    assert_eq!(list.as_array().unwrap().len(), 1);
    assert_eq!(list[0]["id"], sid.as_str());

    // Export, then import into a fresh world.
    let exported = e.run(&["session", "export", &sid]).await;
    exported.ok();
    let ex: Value = serde_json::from_str(&exported.stdout).unwrap();
    assert_eq!(ex["info"]["id"], sid.as_str());
    let other = Env::new();
    let imported = other
        .run_with_stdin(&["session", "import", "-"], &exported.stdout)
        .await;
    imported.ok();
    assert!(imported.stdout.contains(&format!("Imported {sid}")));
    assert_eq!(other.history(&sid), e.history(&sid));
    let again = other.run(&["session", "export", &sid]).await;
    let ex2: Value = serde_json::from_str(&again.stdout).unwrap();
    assert_eq!(ex2["entries"], ex["entries"]);

    // Stats over both runs.
    let stats = e.run(&["stats", "--all", "--json"]).await;
    stats.ok();
    let s: Value = serde_json::from_str(&stats.stdout).unwrap();
    assert_stats(&s);
    m.assert_done();
}

/// The numbers `stats --json` reports after the fix (four steps, three
/// tools, the title call) and the recap (one step), priced at $1/$2 per
/// million tokens.
fn assert_stats(s: &Value) {
    assert_eq!(
        (&s["sessions"], &s["subagents"], &s["prompts"], &s["steps"]),
        (&json!(1), &json!(0), &json!(2), &json!(6)),
        "{s:#}"
    );
    assert_eq!(
        (&s["tokens"]["input"], &s["tokens"]["output"]),
        (&json!(600), &json!(60))
    );
    assert!(
        (s["cost"].as_f64().unwrap() - 0.00072).abs() < 1e-9,
        "{s:#}"
    );
    assert_eq!(s["models"][0]["model"], "fake/m");
    assert_eq!(s["models"][0]["steps"], 6);
    let mut tools: Vec<(String, u64, u64)> = s["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| {
            (
                t["name"].as_str().unwrap().to_string(),
                t["calls"].as_u64().unwrap(),
                t["failed"].as_u64().unwrap(),
            )
        })
        .collect();
    tools.sort();
    assert_eq!(
        tools,
        [
            ("edit".into(), 1, 0),
            ("read".into(), 1, 0),
            ("shell".into(), 1, 0)
        ]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn config_permission_rules_allow_deny_and_ask() {
    need_git!();
    let e = Env::new();
    e.write("build/out.txt", "artifact\n");
    let clean = M::tools().and(M::prompt("clean up"));
    let m = Model::start(
        Script::new()
            .titled("Clean up")
            .then(
                "compound",
                clean.clone().and(M::step(0)),
                Reply::call(
                    "shell",
                    json!({"command": "touch made.txt && rm -rf build", "description": "clean"}),
                ),
            )
            .then(
                "ask",
                clean.clone().and(M::step(1)),
                Reply::call(
                    "shell",
                    json!({"command": "touch asked.txt", "description": "mark"}),
                ),
            )
            .then(
                "write-denied",
                clean.clone().and(M::step(2)),
                Reply::call("write", json!({"path": "secret/key.txt", "content": "k"})),
            )
            .then(
                "done",
                clean.clone().and(M::step(3)),
                Reply::text("Cleaned what I was allowed to."),
            )
            .then(
                "ask-no-tty",
                M::tools().and(M::prompt("mark again")).and(M::step(0)),
                Reply::call(
                    "shell",
                    json!({"command": "touch again.txt", "description": "mark"}),
                ),
            )
            .then(
                "explain",
                M::tools().and(M::prompt("mark again")).and(M::step(1)),
                Reply::text("I need approval: re-run with --auto."),
            ),
    )
    .await;
    e.config(
        &m.url,
        json!({"permissions": [
            {"action": "shell", "resource": "rm *", "effect": "deny"},
            {"action": "shell", "resource": "touch asked.txt", "effect": "ask"},
            {"action": "shell", "resource": "touch again.txt", "effect": "ask"},
            {"action": "edit", "resource": "secret/*", "effect": "deny"}
        ]}),
    );

    let out = e
        .run(&["run", "--auto", "--format", "json", "clean up"])
        .await;
    out.ok();
    let results: Vec<Value> = out
        .events()
        .into_iter()
        .filter(|e| e["type"] == "tool_result")
        .collect();
    assert_eq!(results.len(), 3);
    // The whole compound command is refused when one part is denied.
    assert_eq!(results[0]["is_error"], true);
    assert!(
        results[0]["output"]
            .as_str()
            .unwrap()
            .contains("rm -rf build"),
        "{results:?}"
    );
    assert!(e.path("build/out.txt").exists());
    assert!(!e.path("made.txt").exists(), "no part of it ran");
    // `ask` with --auto: approved.
    assert_eq!(results[1]["is_error"], false, "{results:?}");
    assert!(e.path("asked.txt").exists());
    // A denied path for write.
    assert_eq!(results[2]["is_error"], true);
    assert!(!e.path("secret/key.txt").exists());
    assert_eq!(out.text(), "Cleaned what I was allowed to.");
    // The model saw the refusals as tool errors and went on.
    let last = &m.by("done")[0];
    let seen = model::results(last);
    assert!(seen[0].contains("Permission denied"), "{seen:?}");
    assert!(seen[2].contains("Permission denied"), "{seen:?}");

    // `ask` without --auto and without a terminal: nothing runs, and the
    // model is told why (a rejection with feedback, so the turn goes on).
    let out = e.run(&["run", "--format", "json", "mark again"]).await;
    out.ok();
    assert!(!e.path("again.txt").exists());
    let ev = out.events();
    let result = ev.iter().find(|e| e["type"] == "tool_result").unwrap();
    assert_eq!(result["is_error"], true);
    assert!(
        result["output"]
            .as_str()
            .unwrap()
            .contains("carry on without it"),
        "{}",
        out.both()
    );
    assert!(model::results(&m.by("explain")[0])[0].contains("No one can approve this request here"));
    assert_eq!(out.text(), "I need approval: re-run with --auto.");
    m.assert_done();
    let sid = out.done()["session"].as_str().unwrap().to_string();
    let h = e.history(&sid);
    let r = &tool_results(&h)[0];
    assert_eq!(r["is_error"], true);
    assert_eq!(parts(&h[0], "text")[0], "mark again");
}

// OpenCode: mini.test.ts, "merges non-interactive argument and stdin input".
#[tokio::test(flavor = "multi_thread")]
async fn piped_stdin_attached_files_and_titles() {
    let e = Env::new();
    e.write("notes.txt", "remember the milk\n");
    let m = Model::start(
        Script::new().titled("Notes").then(
            "answer",
            M::tools()
                .and(M::prompt("summarize"))
                .and(M::prompt("from stdin"))
                .and(M::prompt("remember the milk")),
            Reply::text("Milk."),
        ),
    )
    .await;
    e.config(&m.url, json!({}));
    let out = e
        .run_with_stdin(
            &["run", "--title", "Mine", "-f", "notes.txt", "summarize"],
            "from stdin\n",
        )
        .await;
    out.ok();
    assert_eq!(out.stdout.trim(), "Milk.");
    assert!(out.stderr.contains("Build · fake/m"), "{}", out.both());
    m.assert_done();
    assert!(m.by("title").is_empty(), "--title skips the title request");
    let list = e.store().list(None, false).unwrap();
    assert_eq!(list[0].title.as_deref(), Some("Mine"));
}

#[tokio::test(flavor = "multi_thread")]
async fn unknown_commands_and_missing_sessions_fail_cleanly() {
    let e = Env::new();
    let m = Model::start(Script::new()).await;
    e.config(&m.url, json!({}));
    let out = e.run(&["run", "/nope"]).await;
    assert_eq!(out.code, Some(1));
    assert!(
        out.stderr.contains("unknown command /nope"),
        "{}",
        out.both()
    );
    let out = e.run(&["run", "-c", "hello"]).await;
    assert_eq!(out.code, Some(1));
    assert!(
        out.stderr.contains("no session to continue"),
        "{}",
        out.both()
    );
    assert!(m.seen().is_empty());
}

/// Regression: processes opening a new session database at the same moment
/// (the UI and its automation scheduler on first run) failed with
/// "database is locked", and the UI then ran without saving its session.
/// `session import` creates the database (`session list` used to, but a
/// command that only reads no longer does). #365: a process that found no
/// database and created the file after another had saved its session in
/// it truncated the file, losing the session while every process exited 0.
#[tokio::test(flavor = "multi_thread")]
async fn processes_opening_a_new_database_together_all_succeed() {
    for _ in 0..6 {
        let e = Env::new();
        let files: Vec<String> = (0..6)
            .map(|n| {
                let info = json!({"id": format!("ses_{n}"), "directory": e.project.display().to_string(),
                    "title": null, "agent": "build", "model": "fake/m", "parent_id": null,
                    "created": n, "updated": n,
                    "usage": {"input": 0, "output": 0, "cache_read": 0, "cache_write": 0, "reasoning": 0}});
                let f = e.root.join(format!("export{n}.json"));
                std::fs::write(&f, json!({"info": info, "entries": []}).to_string()).unwrap();
                f.display().to_string()
            })
            .collect();
        assert!(!e.db.exists());
        let runs: Vec<_> = files
            .iter()
            .map(|f| e.command(&["session", "import", f]).spawn().unwrap())
            .collect();
        // Every process's status and stderr, so a failure says what each
        // one reported (#365: all six exited 0, yet two sessions were lost).
        let mut report = String::new();
        let mut failed = false;
        for (n, r) in runs.into_iter().enumerate() {
            let out = r.wait_with_output().await.unwrap();
            failed |= !out.status.success();
            report.push_str(&format!(
                "process {n}: {}\n{}\n",
                out.status,
                String::from_utf8_lossy(&out.stderr).trim()
            ));
        }
        assert!(!failed, "{report}");
        let mut ids: Vec<String> = e
            .store()
            .list(None, false)
            .unwrap()
            .into_iter()
            .map(|i| i.id)
            .collect();
        ids.sort();
        assert_eq!(
            ids,
            (0..6).map(|n| format!("ses_{n}")).collect::<Vec<_>>(),
            "{report}"
        );
    }
}

/// As OpenCode's `run`: the prompt's background commands are waited for,
/// and the model is resumed with each result before the run exits.
/// OpenCode: run/noninteractive.test.ts, "waits for a background shell and
/// streams the reply it wakes".
#[tokio::test(flavor = "multi_thread")]
async fn run_waits_for_background_commands_and_resumes_the_model() {
    let e = Env::new();
    let ask = M::tools().and(M::prompt("build it"));
    let notified = M::last("<shell id=\"shell_1\"");
    let m = Model::start(
        Script::new()
            .titled("Build")
            .then(
                "start",
                ask.clone().and(M::step(0)),
                Reply::call(
                    "shell",
                    json!({"command": "sleep 1; echo built-ok", "description": "build", "background": true}),
                ),
            )
            .then(
                "answer",
                ask.clone().and(M::step(1)).and(notified.clone().not()),
                Reply::text("The build is running."),
            )
            .always(
                "resumed",
                M::tools().and(notified),
                Reply::text(" It finished."),
            ),
    )
    .await;
    e.config(&m.url, json!({}));
    let out = e
        .run(&["run", "--auto", "--format", "json", "build it"])
        .await;
    out.ok();
    assert_eq!(
        out.text(),
        "The build is running. It finished.",
        "{}",
        out.both()
    );
    let resumed = &m.by("resumed")[0];
    let last = model::messages(resumed).last().cloned().unwrap();
    assert!(model::content(&last).contains("built-ok"), "{last}");
}

/// Fixed: Ctrl-C on a run waiting for a background server left the server
/// running (it is in its own process group, which never got the signal).
/// Now the run stops it and exits; before the fix the turn itself never
/// ended while the command ran, in `run` and in the TUI and server.
/// OpenCode: run/noninteractive.test.ts, "cancelling while waiting on
/// background work stops the Session and this prompt's jobs" (adapted: no
/// subagent jobs, which run inside the turn here).
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn interrupting_a_run_stops_its_background_server() {
    let e = Env::new();
    let pid_file = e.path("server.pid");
    let command = format!("sleep 60 & echo $! > '{}'; wait", pid_file.display());
    let m = Model::start(
        Script::new()
            .titled("Bg")
            .then(
                "start",
                M::tools()
                    .and(M::prompt("start the server"))
                    .and(M::step(0)),
                Reply::call(
                    "shell",
                    json!({"command": command, "description": "server", "background": true}),
                ),
            )
            .always(
                "said",
                M::tools()
                    .and(M::prompt("start the server"))
                    .and(M::step(0).not()),
                Reply::text("The server is running in the background."),
            ),
    )
    .await;
    e.config(&m.url, json!({}));
    let child = e
        .command(&["run", "--auto", "start the server"])
        .spawn()
        .unwrap();
    let mut server = String::new();
    for _ in 0..300 {
        server = std::fs::read_to_string(&pid_file)
            .unwrap_or_default()
            .trim()
            .to_string();
        if !server.is_empty() && !m.by("said").is_empty() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(!server.is_empty(), "the server never started");
    // Let the run settle into waiting.
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    let alive = |pid: &str| {
        std::process::Command::new("/bin/kill")
            .args(["-0", pid])
            .stderr(std::process::Stdio::null())
            .status()
            .unwrap()
            .success()
    };
    assert!(
        alive(&server),
        "the run should still be waiting on the server"
    );
    let pid = child.id().unwrap().to_string();
    std::process::Command::new("/bin/kill")
        .args(["-INT", &pid])
        .status()
        .unwrap();
    let t = std::time::Instant::now();
    let out = tokio::time::timeout(std::time::Duration::from_secs(15), child.wait_with_output())
        .await
        .expect("the run did not exit after Ctrl-C")
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    let gone = !alive(&server);
    let _ = std::process::Command::new("/bin/kill")
        .args(["-9", &server])
        .status();
    assert!(t.elapsed() < std::time::Duration::from_secs(10), "{stderr}");
    assert_ne!(out.status.code(), Some(0), "{stderr}");
    assert!(
        stderr.contains("waiting for 1 background command: shell_1"),
        "{stderr}"
    );
    assert!(stderr.contains("interrupted"), "{stderr}");
    assert!(gone, "the server {server} outlived the run:\n{stderr}");
}

/// #482 (review of #486): Ctrl-C while `telchar run` waits on auto mode's
/// classifier ends the wait at once and the run exits. Before, the check
/// held the turn's thread for its whole timeout (and then its second
/// attempt), so the first Ctrl-C did nothing for up to a minute.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn interrupting_a_run_ends_a_waiting_auto_mode_check() {
    let e = Env::new();
    let m = Model::start(
        Script::new()
            .titled("Auto")
            .always(
                "classifier",
                M::system("permission check of Telchar's auto mode"),
                Reply::text("").then_stall(),
            )
            .always(
                "touch",
                M::tools().and(M::prompt("touch it")).and(M::step(0)),
                Reply::call(
                    "shell",
                    json!({"command": "touch made.txt", "description": "Touch"}),
                ),
            )
            .always(
                "said",
                M::tools().and(M::prompt("touch it")).and(M::step(0).not()),
                Reply::text("Done."),
            ),
    )
    .await;
    e.config(&m.url, json!({"autoMode": {"model": "fake/m"}}));
    let child = e
        .command(&["run", "--permission-mode", "auto", "touch it"])
        .spawn()
        .unwrap();
    for _ in 0..300 {
        if !m.by("classifier").is_empty() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(!m.by("classifier").is_empty(), "the check never started");
    // Let the check settle into waiting.
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    let pid = child.id().unwrap().to_string();
    std::process::Command::new("/bin/kill")
        .args(["-INT", &pid])
        .status()
        .unwrap();
    let t = std::time::Instant::now();
    let out = tokio::time::timeout(std::time::Duration::from_secs(20), child.wait_with_output())
        .await
        .expect("the run did not exit after one Ctrl-C")
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(
        t.elapsed() < std::time::Duration::from_secs(5),
        "{:?} {stderr}",
        t.elapsed()
    );
    assert_ne!(out.status.code(), Some(0), "{stderr}");
    assert!(stderr.contains("interrupted"), "{stderr}");
    assert!(!stderr.contains("interrupted again"), "{stderr}");
    assert!(!e.path("made.txt").exists(), "nothing ran");
    assert_eq!(m.by("classifier").len(), 1, "never asked again");
}

/// A GPT-5 model edits with `patch` instead of `edit` and `write`: the
/// call applies a multi-file patch, the store keeps one change per file,
/// and undo puts every file back.
#[tokio::test(flavor = "multi_thread")]
async fn gpt_5_patches_files_and_undo_restores_them() {
    need_git!();
    let e = Env::new();
    e.write("add.sh", BUGGY);
    e.write("old.txt", "obsolete\n");
    e.commit("start");
    let patch = "*** Begin Patch\n*** Update File: add.sh\n@@\n-echo $(($1 - $2))\n+echo $(($1 + $2))\n*** Add File: notes/fix.md\n+Fixed the operator.\n*** Delete File: old.txt\n*** End Patch";
    let go = M::tools().and(M::prompt("fix it"));
    let m = Model::start(
        Script::new()
            .titled("Fix")
            .then(
                "patch",
                go.clone().and(M::step(0)),
                Reply::call("patch", json!({"patchText": patch})),
            )
            .then("answer", go.and(M::step(1)), Reply::text("Patched.")),
    )
    .await;
    e.config(
        &m.url,
        json!({
            "model": "fake/gpt-5",
            "providers": {"fake": {
                "protocol": "openai-chat",
                "settings": {"baseURL": m.url, "apiKey": "test-key"},
                "models": {"gpt-5": {"limit": {"context": 100000}}}
            }}
        }),
    );
    let out = e.run(&["run", "--format", "json", "fix it"]).await;
    out.ok();
    let offered = model::tools(&m.steps()[0]);
    assert!(offered.contains(&"patch".to_string()), "{offered:?}");
    for t in ["edit", "write"] {
        assert!(!offered.contains(&t.to_string()), "{t} not offered");
    }
    let results = model::results(&m.steps()[1]);
    assert_eq!(
        results[0],
        "Success. Updated the following files:\nM add.sh\nA notes/fix.md\nD old.txt"
    );
    assert_eq!(e.read("add.sh"), FIXED);
    assert_eq!(e.read("notes/fix.md"), "Fixed the operator.\n");
    assert!(!e.path("old.txt").exists());
    let sid = out.done()["session"].as_str().unwrap().to_string();
    let kinds = e.record_kinds(&sid);
    assert_eq!(kinds.iter().filter(|k| *k == "change").count(), 3);

    let undo = e.run(&["session", "undo"]).await;
    undo.ok();
    assert_eq!(e.read("add.sh"), BUGGY);
    assert_eq!(e.read("old.txt"), "obsolete\n");
    assert!(!e.path("notes/fix.md").exists(), "{}", undo.both());
}

/// D100 (#153): with no terminal, a refused call says to carry on without it
/// (not to re-run with --auto); the third identical refusal tells the model
/// to stop trying it, and a fourth ends the turn.
#[tokio::test(flavor = "multi_thread")]
async fn the_same_refused_call_is_stopped_then_ends_the_turn() {
    need_git!();
    let e = Env::new();
    project(&e);
    let go = M::tools().and(M::prompt("mark it"));
    let touch = || {
        Reply::call(
            "shell",
            json!({"command": "touch marked.txt", "description": "mark"}),
        )
    };
    let mut script = Script::new().titled("Mark");
    for i in 0..5 {
        script = script.then(&format!("try{i}"), go.clone().and(M::step(i)), touch());
    }
    let m = Model::start(script.then("never", go.and(M::step(5)), Reply::text("Gave up."))).await;
    e.config(
        &m.url,
        json!({"permissions": [
            {"action": "shell", "resource": "touch marked.txt", "effect": "ask"}
        ]}),
    );
    let out = e.run(&["run", "--format", "json", "mark it"]).await;
    out.ok();
    assert!(!e.path("marked.txt").exists());
    let results: Vec<String> = out
        .events()
        .into_iter()
        .filter(|e| e["type"] == "tool_result")
        .map(|e| e["output"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(
        results.len(),
        4,
        "the fourth refusal ends the turn: {}",
        out.both()
    );
    // The fourth isn't run at all (the loop guard), and still counts.
    for r in &results[..3] {
        assert!(r.contains("carry on without it"), "{r}");
    }
    for r in &results {
        assert!(!r.contains("Re-run with --auto"), "{r}");
    }
    assert!(!results[1].contains("refused 3 times"), "{}", results[1]);
    assert!(results[2].contains("refused 3 times"), "{}", results[2]);
    assert!(results[3].contains("the turn ends here"), "{}", results[3]);
    assert!(m.by("try4").is_empty(), "no request after the turn ended");
    assert!(
        out.both()
            .contains("the same refused tool call was tried again"),
        "{}",
        out.both()
    );
}

/// Different calls are counted apart: three refusals of one and one of
/// another end nothing.
#[tokio::test(flavor = "multi_thread")]
async fn different_refused_calls_are_counted_apart() {
    need_git!();
    let e = Env::new();
    project(&e);
    let go = M::tools().and(M::prompt("mark them"));
    let call = |f: &str| {
        Reply::call(
            "shell",
            json!({"command": format!("touch {f}"), "description": "mark"}),
        )
    };
    let m = Model::start(
        Script::new()
            .titled("Mark")
            .then("a1", go.clone().and(M::step(0)), call("a"))
            .then("b1", go.clone().and(M::step(1)), call("b"))
            .then("a2", go.clone().and(M::step(2)), call("a"))
            .then("b2", go.clone().and(M::step(3)), call("b"))
            .then(
                "done",
                go.and(M::step(4)),
                Reply::text("Couldn't mark them."),
            ),
    )
    .await;
    e.config(
        &m.url,
        json!({"permissions": [{"action": "shell", "resource": "touch *", "effect": "ask"}]}),
    );
    let out = e.run(&["run", "--format", "json", "mark them"]).await;
    out.ok();
    assert_eq!(out.text(), "Couldn't mark them.");
    assert!(!out.both().contains("refused 3 times"), "{}", out.both());
}

/// `--read-only` (D97): with config allowing everything and `--auto`
/// approving every ask, the model still can't write, edit or run a
/// command that changes anything; reading and read-only git still work.
#[tokio::test(flavor = "multi_thread")]
async fn read_only_refuses_writes_whatever_config_and_auto_say() {
    need_git!();
    let e = Env::new();
    project(&e);
    let go = M::tools().and(M::prompt("look around"));
    let m = Model::start(
        Script::new()
            .titled("Look")
            .then(
                "write",
                go.clone().and(M::step(0)),
                Reply::call("write", json!({"path": "made.txt", "content": "x"})),
            )
            .then(
                "edit",
                go.clone().and(M::step(1)),
                Reply::call(
                    "edit",
                    json!({"path": "add.sh", "oldString": "$1 - $2", "newString": "$1 + $2"}),
                ),
            )
            .then(
                "touch",
                go.clone().and(M::step(2)),
                Reply::call(
                    "shell",
                    json!({"command": "touch touched.txt", "description": "mark"}),
                ),
            )
            .then(
                "redirect",
                go.clone().and(M::step(3)),
                Reply::call(
                    "shell",
                    json!({"command": "git log --oneline > log.txt", "description": "log"}),
                ),
            )
            .then(
                "log",
                go.clone().and(M::step(4)),
                Reply::call(
                    "shell",
                    json!({"command": "git log --oneline", "description": "log"}),
                ),
            )
            .then(
                "read",
                go.clone().and(M::step(5)),
                Reply::call("read", json!({"path": "add.sh"})),
            )
            .then("done", go.and(M::step(6)), Reply::text("Looked.")),
    )
    .await;
    e.config(
        &m.url,
        json!({"permissions": [{"action": "*", "resource": "*", "effect": "allow"}]}),
    );

    let out = e
        .run(&[
            "run",
            "--read-only",
            "--auto",
            "--format",
            "json",
            "look around",
        ])
        .await;
    out.ok();
    let results: Vec<Value> = out
        .events()
        .into_iter()
        .filter(|e| e["type"] == "tool_result")
        .collect();
    assert_eq!(results.len(), 6, "{}", out.both());
    for (i, what) in ["write", "edit", "touch", "redirect"].iter().enumerate() {
        assert_eq!(results[i]["is_error"], true, "{what} refused: {results:?}");
    }
    assert!(!e.path("made.txt").exists());
    assert!(!e.path("touched.txt").exists());
    assert!(!e.path("log.txt").exists());
    assert_eq!(e.read("add.sh"), BUGGY);
    assert_eq!(results[4]["is_error"], false, "{results:?}");
    assert!(results[4]["output"]
        .as_str()
        .unwrap()
        .contains("add calculator"));
    assert_eq!(results[5]["is_error"], false, "{results:?}");
    assert_eq!(out.text(), "Looked.");

    // Only the reading tools are offered.
    let first = &m.steps()[0];
    let offered = model::tools(first);
    for t in ["read", "grep", "glob", "shell"] {
        assert!(offered.contains(&t.to_string()), "{t} offered: {offered:?}");
    }
    for t in ["write", "edit", "patch", "subagent"] {
        assert!(!offered.contains(&t.to_string()), "{t} hidden: {offered:?}");
    }
    // The shell refusal says why.
    let seen = model::results(&m.by("log")[0]);
    assert!(seen.iter().any(|s| s.contains("read-only")), "{seen:?}");

    // Without the flag the same config lets it write.
    let m2 = Model::start(
        Script::new()
            .titled("Write")
            .then(
                "write",
                M::tools().and(M::prompt("write it")).and(M::step(0)),
                Reply::call("write", json!({"path": "made.txt", "content": "x"})),
            )
            .then(
                "done",
                M::tools().and(M::prompt("write it")).and(M::step(1)),
                Reply::text("Wrote."),
            ),
    )
    .await;
    e.config(
        &m2.url,
        json!({"permissions": [{"action": "*", "resource": "*", "effect": "allow"}]}),
    );
    e.run(&["run", "--format", "json", "write it"]).await.ok();
    assert!(e.path("made.txt").exists());
}

/// #252, D111: undo in a folder that isn't a repository and holds other
/// checkouts (one with no commit): no git output ever, only the files
/// Telchar's tools changed come back, a shell command's file stays, the
/// checkouts are untouched, and undo and redo work from later processes.
#[tokio::test(flavor = "multi_thread")]
async fn undo_in_a_folder_of_checkouts_with_no_git_restores_only_the_tools_files() {
    let e = Env::new();
    let _ = std::fs::remove_dir_all(e.path(".git"));
    let _ = std::fs::remove_file(e.path("README.md"));
    let git = |dir: &std::path::Path, args: &[&str]| {
        telchar_core::git::fixture()
            .arg("-C")
            .arg(dir)
            .args([
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(args)
            .output()
            .is_ok_and(|o| o.status.success())
    };
    let have_git = git(&e.project, &["--version"]);
    for (repo, commit) in [
        ("checkouts/a", true),
        ("checkouts/empty", false),
        ("deep/er/b", false),
    ] {
        e.write(&format!("{repo}/x"), "x\n");
        if have_git {
            assert!(git(&e.path(repo), &["init", "-q"]));
            if commit {
                assert!(git(&e.path(repo), &["add", "x"]));
                assert!(git(&e.path(repo), &["commit", "-qm", "x"]));
            }
        }
    }
    e.write("checkouts/gitfile/.git", "gitdir: /nowhere\n");
    e.write("edited.txt", "before\n");
    let go = M::tools().and(M::prompt("change things"));
    let m = Model::start(
        Script::new()
            .titled("Change things")
            .then(
                "write",
                go.clone().and(M::step(0)),
                Reply::call("write", json!({"path": "made.txt", "content": "made\n"})),
            )
            .then(
                "edit",
                go.clone().and(M::step(1)),
                Reply::call(
                    "edit",
                    json!({"path": "edited.txt", "oldString": "before", "newString": "after"}),
                ),
            )
            .then(
                "shell",
                go.clone().and(M::step(2)),
                Reply::call(
                    "shell",
                    json!({"command": "echo shell > shell.txt", "description": "write a file"}),
                ),
            )
            .then("answer", go.and(M::step(3)), Reply::text("Changed.")),
    )
    .await;
    e.config(&m.url, json!({}));
    let out = e
        .run(&["run", "--any-folder", "--format", "json", "change things"])
        .await;
    out.ok();
    for noise in ["snapshot", "hint:", "fatal", "embedded git repository"] {
        assert!(!out.both().contains(noise), "{noise}: {}", out.both());
    }
    assert_eq!(e.read("made.txt"), "made\n");
    assert_eq!(e.read("edited.txt"), "after\n");
    assert_eq!(e.read("shell.txt"), "shell\n");

    let diff = e.run(&["session", "diff"]).await;
    diff.ok();
    assert!(diff.stdout.contains("+++ b/made.txt"), "{}", diff.both());
    assert!(diff.stdout.contains("-before\n+after"), "{}", diff.both());
    assert!(!diff.stdout.contains("shell.txt"), "{}", diff.both());

    let undo = e.run(&["session", "undo"]).await;
    undo.ok();
    assert!(
        undo.stdout.contains("restored 2 file(s)"),
        "{}",
        undo.both()
    );
    assert!(!e.path("made.txt").exists());
    assert_eq!(e.read("edited.txt"), "before\n");
    assert_eq!(
        e.read("shell.txt"),
        "shell\n",
        "a shell command's file stays"
    );
    assert_eq!(e.read("checkouts/a/x"), "x\n");
    assert_eq!(e.read("checkouts/gitfile/.git"), "gitdir: /nowhere\n");
    assert!(!e.path(".git").exists(), "no repository was made");
    for noise in ["hint:", "fatal", "No files were restored"] {
        assert!(!undo.both().contains(noise), "{}", undo.both());
    }

    let redo = e.run(&["session", "redo"]).await;
    redo.ok();
    assert_eq!(e.read("made.txt"), "made\n");
    assert_eq!(e.read("edited.txt"), "after\n");
    assert!(
        e.data.join("telchar/file-history").is_dir(),
        "copies under the data folder"
    );
}
