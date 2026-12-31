//! An isolated world for one test: a temp folder holding a git project, a
//! home, the config and data folders and the session database, and a way
//! to run the real `telchar` binary inside it.
//!
//! The binary runs with a cleared environment (so no API keys or user
//! config leak in), `HOME`, `XDG_*`, `TELCHAR_CONFIG_DIR` and
//! `TELCHAR_DB` pointing into the temp folder, and in its own session
//! (`setsid`), so it has no controlling terminal and can never open
//! `/dev/tty` to ask the person running the tests.
//!
//! A test that fails while its world is alive (a wait that timed out, an
//! assertion) prints [`Env::report`] as the world goes: what its model
//! servers received and when, and what its session store holds (#498).

use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

pub const BIN: &str = env!("CARGO_BIN_EXE_telchar");

/// How long one binary run may take before the test fails.
pub const TIMEOUT: Duration = Duration::from_secs(60);

pub fn have(program: &str, arg: &str) -> bool {
    std::process::Command::new(program)
        .arg(arg)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

pub fn python() -> Option<&'static str> {
    ["python3", "python"]
        .into_iter()
        .find(|p| have(p, "--version"))
}

/// Return from the test (passing) when git is missing.
#[macro_export]
macro_rules! need_git {
    () => {
        if !$crate::harness::have("git", "--version") {
            eprintln!("skipped: git is not installed");
            return;
        }
    };
}

pub struct Out {
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

impl Out {
    pub fn ok(&self) -> &Self {
        assert_eq!(self.code, Some(0), "failed:\n{}", self.both());
        self
    }
    pub fn both(&self) -> String {
        format!("--- stdout\n{}\n--- stderr\n{}", self.stdout, self.stderr)
    }
    /// `--format json` lines.
    pub fn events(&self) -> Vec<Value> {
        self.stdout
            .lines()
            .filter_map(|l| serde_json::from_str(l).ok())
            .collect()
    }
    /// The streamed text of a `--format json` run.
    pub fn text(&self) -> String {
        self.events()
            .iter()
            .filter(|e| e["type"] == "text")
            .filter_map(|e| e["text"].as_str())
            .collect()
    }
    /// The final `done` event of a `--format json` run.
    pub fn done(&self) -> Value {
        self.events()
            .into_iter()
            .rfind(|e| e["type"] == "done")
            .unwrap_or_else(|| panic!("no done event:\n{}", self.both()))
    }
}

pub struct Env {
    _tmp: tempfile::TempDir,
    /// When the world was made: the report's times count from here.
    pub started: std::time::Instant,
    /// The same moment as a Unix time in milliseconds, for the store's.
    started_ms: i64,
    pub root: PathBuf,
    pub home: PathBuf,
    pub project: PathBuf,
    pub config_dir: PathBuf,
    pub data: PathBuf,
    pub db: PathBuf,
}

impl Env {
    /// A world with an empty project folder (a git repo with one commit
    /// when `git` is installed).
    pub fn new() -> Env {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let e = Env {
            started: std::time::Instant::now(),
            started_ms: unix_ms(),
            home: root.join("home"),
            project: root.join("project"),
            config_dir: root.join("config"),
            data: root.join("data"),
            db: root.join("data/sessions.db"),
            root,
            _tmp: tmp,
        };
        for d in [&e.home, &e.project, &e.config_dir, &e.data] {
            std::fs::create_dir_all(d).unwrap();
        }
        // Telchar's own data folder exists, as after a first run (the
        // rename tests remove it to stand for a fresh one).
        std::fs::create_dir_all(e.data.join("telchar")).unwrap();
        if have("git", "--version") {
            e.git(&["init", "-q", "-b", "main"]);
            e.write("README.md", "# demo\n");
            e.commit("initial");
        }
        e
    }

    /// Environment variables every process in this world gets.
    pub fn vars(&self) -> Vec<(String, String)> {
        let p = |p: &Path| p.display().to_string();
        vec![
            ("PATH".into(), std::env::var("PATH").unwrap_or_default()),
            ("HOME".into(), p(&self.home)),
            ("USER".into(), "tester".into()),
            ("SHELL".into(), "/bin/sh".into()),
            ("TERM".into(), "dumb".into()),
            ("NO_COLOR".into(), "1".into()),
            ("TMPDIR".into(), p(&self.root)),
            ("XDG_CONFIG_HOME".into(), p(&self.home.join(".config"))),
            ("XDG_DATA_HOME".into(), p(&self.data)),
            ("XDG_CACHE_HOME".into(), p(&self.home.join(".cache"))),
            ("XDG_STATE_HOME".into(), p(&self.home.join(".state"))),
            // Each world has its own local bus, gone soon after its last
            // session.
            ("TELCHAR_BUS_DIR".into(), p(&self.root.join("bus"))),
            ("TELCHAR_BUS_IDLE_MS".into(), "1500".into()),
            // Never a notification in the developer's Notification Center
            // (a phone-started session in a real host posts one).
            ("TELCHAR_NO_NOTIFY".into(), "1".into()),
            // And its own remote-access gateway folder, never the user's.
            ("TELCHAR_REMOTE_DIR".into(), p(&self.root.join("rm"))),
            // No notice about another Telchar on the machine's PATH (D85);
            // the split-install tests turn it back on with a PATH of
            // their own.
            ("TELCHAR_NO_SPLIT_CHECK".into(), "1".into()),
            // A copy (a selection, the export view) goes to this file, never
            // the real clipboard.
            (
                "TELCHAR_COPY_FILE".into(),
                p(&self.root.join("clipboard.txt")),
            ),
            // Tests answer a prompt as soon as it's drawn; the 300 ms key
            // guard has tests of its own.
            ("TELCHAR_PROMPT_GUARD_MS".into(), "0".into()),
            ("TELCHAR_ASK_HOLD_MS".into(), "0".into()),
            ("TELCHAR_CONFIG_DIR".into(), p(&self.config_dir)),
            ("TELCHAR_DB".into(), p(&self.db)),
            // No test reaches models.dev; the bundled catalog serves.
            ("TELCHAR_DISABLE_MODELS_FETCH".into(), "1".into()),
            ("GIT_CONFIG_NOSYSTEM".into(), "1".into()),
            ("GIT_AUTHOR_NAME".into(), "Tester".into()),
            ("GIT_AUTHOR_EMAIL".into(), "tester@example.com".into()),
            ("GIT_COMMITTER_NAME".into(), "Tester".into()),
            ("GIT_COMMITTER_EMAIL".into(), "tester@example.com".into()),
        ]
    }

    pub fn git(&self, args: &[&str]) -> String {
        self.git_in(&self.project, args)
    }

    pub fn git_in(&self, dir: &Path, args: &[&str]) -> String {
        let out = std::process::Command::new("git")
            .args(args)
            .current_dir(dir)
            .env_clear()
            .envs(self.vars())
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    pub fn commit(&self, message: &str) {
        self.git(&["add", "-A"]);
        self.git(&["commit", "-q", "--no-gpg-sign", "-m", message]);
    }

    pub fn path(&self, rel: &str) -> PathBuf {
        self.project.join(rel)
    }

    pub fn write(&self, rel: &str, text: &str) {
        let p = self.path(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }

    pub fn read(&self, rel: &str) -> String {
        std::fs::read_to_string(self.path(rel)).unwrap_or_else(|e| panic!("reading {rel}: {e}"))
    }

    /// The global config: the scripted model as `fake/m` (and `fake/other`),
    /// plus `extra` (its `permissions` append; other keys replace).
    pub fn config(&self, model: &str, extra: Value) {
        let mut cfg = json!({
            "model": "fake/m",
            "providers": {"fake": {
                "protocol": "openai-chat",
                "settings": {"baseURL": model, "apiKey": "test-key"},
                "models": {
                    "m": {"limit": {"context": 100000}, "cost": {"input": 1.0, "output": 2.0}},
                    "other": {"name": "Other", "limit": {"context": 100000}}
                }
            }},
            "permissions": []
        });
        for (k, v) in extra.as_object().unwrap() {
            if k == "permissions" {
                cfg[k]
                    .as_array_mut()
                    .unwrap()
                    .extend(v.as_array().unwrap().clone());
            } else {
                cfg[k] = v.clone();
            }
        }
        std::fs::write(
            self.config_dir.join("telchar.json"),
            serde_json::to_string_pretty(&cfg).unwrap(),
        )
        .unwrap();
    }

    /// The binary, ready to run in `dir` with this world's environment.
    pub fn command_in(&self, dir: &Path, args: &[&str]) -> tokio::process::Command {
        let mut c = tokio::process::Command::new(BIN);
        c.args(args)
            .current_dir(dir)
            .env_clear()
            .envs(self.vars())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        // Detach from the terminal running the tests.
        unsafe {
            c.pre_exec(|| {
                setsid();
                Ok(())
            });
        }
        c
    }

    pub fn command(&self, args: &[&str]) -> tokio::process::Command {
        self.command_in(&self.project, args)
    }

    /// Run the binary in the project and wait for it.
    pub async fn run(&self, args: &[&str]) -> Out {
        self.run_in(&self.project, args).await
    }

    pub async fn run_in(&self, dir: &Path, args: &[&str]) -> Out {
        let child = self.command_in(dir, args).spawn().unwrap();
        finish(child).await
    }

    /// Run the binary with `input` on stdin.
    pub async fn run_with_stdin(&self, args: &[&str], input: &str) -> Out {
        use tokio::io::AsyncWriteExt;
        let mut c = self.command(args);
        c.stdin(Stdio::piped());
        let mut child = c.spawn().unwrap();
        let mut stdin = child.stdin.take().unwrap();
        // A command that exits before reading its input (an unknown
        // command, exit 2) closes the pipe first: that's its result to
        // check, not a failure to write.
        match stdin.write_all(input.as_bytes()).await {
            Err(e) if e.kind() == std::io::ErrorKind::BrokenPipe => {}
            r => r.unwrap(),
        }
        drop(stdin);
        finish(child).await
    }

    pub fn store(&self) -> telchar::core::store::Store {
        telchar::core::store::Store::open(&self.db).unwrap()
    }

    /// A session's stored history as JSON messages.
    pub fn history(&self, id: &str) -> Vec<Value> {
        self.store()
            .history(id)
            .unwrap()
            .iter()
            .map(|m| serde_json::to_value(m).unwrap())
            .collect()
    }

    /// The record kinds in a session's log, in order.
    pub fn record_kinds(&self, id: &str) -> Vec<String> {
        self.store()
            .entries(id)
            .unwrap()
            .iter()
            .map(|e| {
                serde_json::to_value(&e.record).unwrap()["kind"]
                    .as_str()
                    .unwrap()
                    .to_string()
            })
            .collect()
    }
}

impl Drop for Env {
    /// A world whose test is failing prints [`Env::report`], so a wait
    /// that timed out on a CI runner says whether the model was asked at
    /// all and what Telchar recorded. A passing test pays nothing. Only a
    /// world dropped by the failing thread reports, not one moved into a
    /// spawned task.
    fn drop(&mut self) {
        if std::thread::panicking() {
            eprintln!("{}", self.report());
        }
    }
}

impl Env {
    /// What happened in this world, for a failing test's log: every
    /// request its model servers (those `telchar.json` names) received,
    /// with its time since the world was made, then each session in the
    /// store with its last records and any lease on it. Never an
    /// environment variable, a header or a key; long parts are cut short.
    /// Each read of a store another process holds waits at most a second.
    pub fn report(&self) -> String {
        let config =
            std::fs::read_to_string(self.config_dir.join("telchar.json")).unwrap_or_default();
        format!(
            "=== e2e report, times since the test's world was made ({:.2}s ago)\n\
             --- model requests:\n{}\
             --- sessions in the store:\n{}\
             === end of e2e report",
            self.started.elapsed().as_secs_f64(),
            crate::model::requests_report(&config, self.started),
            sessions_report(&self.db, self.started_ms),
        )
    }
}

fn unix_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// The most sessions, and records per session, [`sessions_report`] shows.
const REPORT_SESSIONS: usize = 6;
const REPORT_RECORDS: usize = 25;

/// The sessions in the store at `db`, read only, each with its leases and
/// its last records (time since `since_ms`, kind, and for a message its
/// role, part types and text cut short).
fn sessions_report(db: &Path, since_ms: i64) -> String {
    match read_sessions(db, since_ms) {
        Ok(text) => text,
        Err(e) => format!("  (could not read the store: {e})\n"),
    }
}

fn read_sessions(db: &Path, since_ms: i64) -> rusqlite::Result<String> {
    if !db.exists() {
        return Ok("  (no store: nothing was saved)\n".into());
    }
    let at = |ms: i64| format!("{:+8.2}s", ms.saturating_sub(since_ms) as f64 / 1000.0);
    let conn = rusqlite::Connection::open_with_flags(
        db,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    conn.busy_timeout(Duration::from_secs(1))?;
    let mut sessions = conn
        .prepare("SELECT id, directory, title, created, updated FROM session ORDER BY created")?;
    let sessions: Vec<(String, String, Option<String>, i64, i64)> = sessions
        .query_map([], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
        })?
        .collect::<rusqlite::Result<_>>()?;
    if sessions.is_empty() {
        return Ok("  (none)\n".into());
    }
    let mut out = String::new();
    let skip = sessions.len().saturating_sub(REPORT_SESSIONS);
    if skip > 0 {
        out.push_str(&format!("  ... {skip} older session(s) left out ...\n"));
    }
    for (id, dir, title, created, updated) in &sessions[skip..] {
        let folder = Path::new(dir)
            .file_name()
            .map(|f| f.to_string_lossy().into_owned())
            .unwrap_or_default();
        out.push_str(&format!(
            "  session {id} in {folder:?}, title {:?}, created {}, updated {}\n",
            title.as_deref().unwrap_or("-"),
            at(*created),
            at(*updated),
        ));
        // The lease table exists only once something took a lease.
        if let Ok(mut leases) =
            conn.prepare("SELECT holder, expires FROM session_lease WHERE session_id = ?1")
        {
            let leases = leases
                .query_map([id], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            for (holder, expires) in leases {
                out.push_str(&format!(
                    "    lease held by {:?}, expires {}\n",
                    crate::model::cut(&holder),
                    at(expires)
                ));
            }
        }
        let mut records = conn.prepare(
            "SELECT seq, created, body FROM record WHERE session_id = ?1 \
             ORDER BY seq DESC LIMIT ?2",
        )?;
        let mut records: Vec<(i64, i64, String)> = records
            .query_map(rusqlite::params![id, REPORT_RECORDS as i64 + 1], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })?
            .collect::<rusqlite::Result<_>>()?;
        if records.len() > REPORT_RECORDS {
            records.truncate(REPORT_RECORDS);
            out.push_str("    ... older records left out ...\n");
        }
        if records.is_empty() {
            out.push_str("    (no records)\n");
        }
        for (seq, created, body) in records.iter().rev() {
            out.push_str(&format!(
                "    {}  #{seq} {}\n",
                at(*created),
                record_line(body)
            ));
        }
    }
    Ok(out)
}

/// A stored record in a few words: its kind, and for a message its role,
/// its parts' types and its text cut short.
fn record_line(body: &str) -> String {
    let Ok(v) = serde_json::from_str::<Value>(body) else {
        return "(unreadable)".into();
    };
    let kind = v["kind"].as_str().unwrap_or("?").to_string();
    match kind.as_str() {
        "message" => {
            let m = &v["message"];
            let parts = m["parts"].as_array().cloned().unwrap_or_default();
            let types: Vec<&str> = parts.iter().filter_map(|p| p["type"].as_str()).collect();
            let text: String = parts
                .iter()
                .filter(|p| p["type"] == "text")
                .filter_map(|p| p["data"].as_str())
                .collect::<Vec<_>>()
                .join(" ");
            format!(
                "message {} [{}] {:?}",
                m["role"].as_str().unwrap_or("?"),
                types.join(", "),
                crate::model::cut(&text)
            )
        }
        "step" => format!("step {}", v["usage"]),
        "tool" => format!(
            "tool {} {}ms{}",
            v["name"].as_str().unwrap_or("?"),
            v["ms"],
            if v["error"] == true { " (failed)" } else { "" }
        ),
        _ => kind,
    }
}

extern "C" {
    fn setsid() -> i32;
}

pub async fn finish(child: tokio::process::Child) -> Out {
    let out = tokio::time::timeout(TIMEOUT, child.wait_with_output())
        .await
        .expect("telchar timed out")
        .unwrap();
    Out {
        code: out.status.code(),
        stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
    }
}

/// Texts of a stored message's parts of one type (`text`, `tool_call`, ...).
pub fn parts<'a>(m: &'a Value, kind: &str) -> Vec<&'a Value> {
    m["parts"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|p| p["type"] == kind)
        .map(|p| &p["data"])
        .collect()
}

/// The user-typed texts in a stored history (tool results are user-role too).
pub fn user_texts(history: &[Value]) -> Vec<String> {
    history
        .iter()
        .filter(|m| m["role"] == "user")
        .flat_map(|m| parts(m, "text"))
        .filter_map(|t| t.as_str().map(str::to_string))
        .collect()
}

/// Every tool result in a stored history.
pub fn tool_results(history: &[Value]) -> Vec<Value> {
    history
        .iter()
        .flat_map(|m| parts(m, "tool_result"))
        .cloned()
        .collect()
}
