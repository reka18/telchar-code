//! One running `claude`, spoken to over its stream-json control protocol,
//! the protocol the Claude Agent SDK speaks to it.
//!
//! The process gets its own process group, so killing it also kills what
//! it started, and it is killed when dropped. Its output is read line by
//! line, each line bounded; its error output is drained and only its tail
//! kept. At most [`MAX_PROCESSES`] run at once in all, and a registry
//! caps its own further (see [`super::Pool`]): the slot a process holds is
//! given back only once its child has been reaped.

use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::sync::{mpsc, oneshot, watch, OwnedSemaphorePermit, Semaphore};

use super::relay::Cancel;

/// The most `claude` processes Telchar runs at once.
pub const MAX_PROCESSES: usize = 32;

/// The longest output line read (a tool result with images can be large).
const LINE_LIMIT: usize = 64 * 1024 * 1024;

/// A key a handler's answer may carry: messages written to `claude` right
/// after the answer, never as part of it (a comment given with an
/// approval, sent as a user message after the call, D112). Only Telchar's
/// handlers set it; it is taken off before the answer is written.
pub(crate) const FOLLOW_UP: &str = "telchar_follow_up";

/// How much of the error output is kept for messages.
const STDERR_TAIL: usize = 4096;

static SLOTS: std::sync::LazyLock<Arc<Semaphore>> =
    std::sync::LazyLock::new(|| Arc::new(Semaphore::new(MAX_PROCESSES)));

/// Answers the control requests `claude` sends (hook callbacks, the tool
/// server's MCP messages, its permission prompts). `cancel` fires when
/// `claude` withdraws the request (`control_cancel_request`, #203): its
/// answer is then never sent, whatever the handler returns.
pub(crate) trait Handler: Send + Sync {
    fn handle(
        &self,
        request: Value,
        cancel: Cancel,
    ) -> futures_util::future::BoxFuture<'static, Option<Result<Value, String>>>;
}

/// The control requests `claude` sent that are not answered yet, by id.
type Open = Arc<Mutex<HashMap<String, Cancel>>>;

/// A control request's id as a key (Claude Code's are strings).
fn request_key(id: &Value) -> String {
    match id {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

pub(crate) struct Spawn {
    pub executable: PathBuf,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub cwd: Option<PathBuf>,
}

type Controls = Arc<Mutex<HashMap<String, oneshot::Sender<Result<Value, String>>>>>;

/// How the process ended: its exit code (`None` when killed by a signal).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Exit {
    pub code: Option<i32>,
    pub stderr: String,
}

impl Exit {
    /// The error a turn that was still running ends with.
    pub fn error(&self) -> Option<String> {
        match self.code {
            Some(0) => None,
            Some(c) => {
                let tail = self.stderr.trim();
                Some(if tail.is_empty() {
                    format!("Claude Code process exited with code {c}")
                } else {
                    format!("Claude Code process exited with code {c}: {tail}")
                })
            }
            None => Some("Claude Code process was terminated by a signal".into()),
        }
    }
}

pub(crate) struct Process {
    stdin: Arc<tokio::sync::Mutex<Option<tokio::process::ChildStdin>>>,
    controls: Controls,
    messages: tokio::sync::Mutex<mpsc::UnboundedReceiver<Value>>,
    exit: watch::Receiver<Option<Exit>>,
    kill: Mutex<Option<oneshot::Sender<()>>>,
    pid: Option<u32>,
}

/// Held while a process runs; dropped once its child was reaped.
pub(crate) type Guard = Box<dyn Send + Sync>;

fn random_id() -> String {
    super::uuid().replace('-', "")[..12].to_string()
}

async fn write_line(
    stdin: &tokio::sync::Mutex<Option<tokio::process::ChildStdin>>,
    msg: &Value,
) -> Result<(), String> {
    let mut guard = stdin.lock().await;
    let Some(w) = guard.as_mut() else {
        return Err("Claude Code session has stopped".into());
    };
    let mut line = serde_json::to_vec(msg).map_err(|e| e.to_string())?;
    line.push(b'\n');
    w.write_all(&line).await.map_err(|e| e.to_string())?;
    w.flush().await.map_err(|e| e.to_string())
}

impl Process {
    pub fn start(
        spawn: Spawn,
        handler: Arc<dyn Handler>,
        guard: Option<Guard>,
    ) -> Result<Process, String> {
        let slot: OwnedSemaphorePermit = SLOTS.clone().try_acquire_owned().map_err(|_| {
            format!("Telchar is already running {MAX_PROCESSES} Claude Code processes")
        })?;
        let mut cmd = tokio::process::Command::new(&spawn.executable);
        cmd.args(&spawn.args)
            .env_clear()
            .envs(&spawn.env)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true);
        if let Some(cwd) = &spawn.cwd {
            cmd.current_dir(cwd);
        }
        #[cfg(unix)]
        cmd.process_group(0);
        let mut child = cmd.spawn().map_err(|e| {
            format!(
                "could not start Claude Code ({}): {e}",
                spawn.executable.display()
            )
        })?;
        let pid = child.id();
        #[cfg(unix)]
        let pgid = pid.map(|p| p as i32);
        let stdin = Arc::new(tokio::sync::Mutex::new(child.stdin.take()));
        let stdout = child.stdout.take().ok_or("Claude Code has no output")?;
        let stderr = child.stderr.take();
        let controls: Controls = Arc::default();
        let (tx, rx) = mpsc::unbounded_channel();
        let (exit_tx, exit_rx) = watch::channel(None);
        let (kill_tx, kill_rx) = oneshot::channel::<()>();
        let tail = Arc::new(Mutex::new(String::new()));

        if let Some(mut err) = stderr {
            let tail = tail.clone();
            tokio::spawn(async move {
                let mut buf = vec![0u8; 8192];
                while let Ok(n) = err.read(&mut buf).await {
                    if n == 0 {
                        break;
                    }
                    let mut t = tail.lock().unwrap();
                    t.push_str(&String::from_utf8_lossy(&buf[..n]));
                    if t.len() > STDERR_TAIL {
                        let cut = t.len() - STDERR_TAIL;
                        let cut = (cut..t.len()).find(|i| t.is_char_boundary(*i)).unwrap_or(0);
                        t.drain(..cut);
                    }
                }
            });
        }

        // The child: waits for its exit, or kills its group when asked.
        let (status_tx, status_rx) = oneshot::channel();
        tokio::spawn(async move {
            let mut owned = Owned {
                child,
                #[cfg(unix)]
                pgid,
            };
            let status = tokio::select! {
                s = owned.child.wait() => s.ok(),
                _ = kill_rx => {
                    owned.kill_group();
                    owned.child.wait().await.ok()
                }
            };
            // Reaped: the slots go back before anyone hears of the exit.
            drop(guard);
            drop(slot);
            let _ = status_tx.send(status.and_then(|s| s.code()));
        });

        // The reader: dispatches every output line.
        {
            let controls = controls.clone();
            let stdin = stdin.clone();
            let open: Open = Arc::default();
            tokio::spawn(async move {
                let mut reader = BufReader::new(stdout);
                let mut line = Vec::new();
                loop {
                    line.clear();
                    let read = (&mut reader)
                        .take(LINE_LIMIT as u64 + 1)
                        .read_until(b'\n', &mut line)
                        .await;
                    match read {
                        Ok(0) | Err(_) => break,
                        Ok(_) if line.len() > LINE_LIMIT && !line.ends_with(b"\n") => break,
                        Ok(_) => {}
                    }
                    let Ok(msg) = serde_json::from_slice::<Value>(&line) else {
                        continue;
                    };
                    match msg["type"].as_str() {
                        Some("control_response") => {
                            let r = &msg["response"];
                            let id = r["request_id"].as_str().unwrap_or_default();
                            let waiting = controls.lock().unwrap().remove(id);
                            if let Some(w) = waiting {
                                let _ = w.send(if r["subtype"] == "success" {
                                    Ok(r["response"].clone())
                                } else {
                                    Err(r["error"]
                                        .as_str()
                                        .unwrap_or("control request failed")
                                        .into())
                                });
                            }
                        }
                        Some("control_request") => {
                            let id = msg["request_id"].clone();
                            let key = request_key(&id);
                            let cancel = Cancel::default();
                            open.lock().unwrap().insert(key.clone(), cancel.clone());
                            let answer = handler.handle(msg["request"].clone(), cancel.clone());
                            let stdin = stdin.clone();
                            let open = open.clone();
                            tokio::spawn(async move {
                                let result = answer.await;
                                // Whoever takes it off the list first, this
                                // answer or `claude`'s cancel, decides: a
                                // request it withdrew is never answered.
                                let taken = {
                                    let mut o = open.lock().unwrap();
                                    match o.get(&key) {
                                        Some(c) if c.same(&cancel) => {
                                            o.remove(&key);
                                            true
                                        }
                                        _ => false,
                                    }
                                };
                                if !taken || cancel.is_cancelled() {
                                    return;
                                }
                                let Some(result) = result else {
                                    return;
                                };
                                let mut after = Vec::new();
                                let response = match result {
                                    Ok(mut r) => {
                                        if let Some(Value::Array(m)) =
                                            r.as_object_mut().and_then(|o| o.remove(FOLLOW_UP))
                                        {
                                            after = m;
                                        }
                                        json!({"subtype": "success", "request_id": id, "response": r})
                                    }
                                    Err(e) => {
                                        json!({"subtype": "error", "request_id": id, "error": e})
                                    }
                                };
                                // Taken, but `claude` can't read it any more
                                // (its input closed as it exited): whoever
                                // answered is told nothing was (#245). The
                                // list's lock isn't held while writing.
                                let wrote = write_line(
                                    &stdin,
                                    &json!({"type": "control_response", "response": response}),
                                )
                                .await;
                                if wrote.is_err() {
                                    cancel.lose();
                                    return;
                                }
                                for m in after {
                                    let _ = write_line(&stdin, &m).await;
                                }
                            });
                        }
                        // `claude` withdrew a request it sent (a prompt
                        // answered in its own UI, an aborted call): whoever
                        // shows it closes it, and it is never answered. An
                        // id that is not open (answered already, unknown)
                        // changes nothing. It wins even over an answer its
                        // asker settled but that isn't sent yet (#238):
                        // that asker is told it was withdrawn, and taking
                        // it off the list here, under the list's lock,
                        // keeps the answer from being sent.
                        Some("control_cancel_request") => {
                            let key = request_key(&msg["request_id"]);
                            let withdrawn = open.lock().unwrap().remove(&key);
                            if let Some(c) = withdrawn {
                                c.cancel();
                            }
                        }
                        Some("keep_alive") => {}
                        _ => {
                            let _ = tx.send(msg);
                        }
                    }
                }
                drop(tx);
                let code = status_rx.await.ok().flatten();
                let stderr = tail.lock().unwrap().clone();
                let exit = Exit { code, stderr };
                let error = exit
                    .error()
                    .unwrap_or_else(|| "Claude Code session has stopped".into());
                for (_, w) in controls.lock().unwrap().drain() {
                    let _ = w.send(Err(error.clone()));
                }
                // Nobody is left to answer: the prompts it asked close
                // wherever they show, as if it withdrew them.
                let unanswered: Vec<Cancel> =
                    open.lock().unwrap().drain().map(|(_, c)| c).collect();
                for c in unanswered {
                    c.cancel();
                }
                let _ = exit_tx.send(Some(exit));
            });
        }

        Ok(Process {
            stdin,
            controls,
            messages: tokio::sync::Mutex::new(rx),
            exit: exit_rx,
            kill: Mutex::new(Some(kill_tx)),
            pid,
        })
    }

    /// The child's process id.
    pub fn pid(&self) -> Option<u32> {
        self.pid
    }

    /// Send a message (a user message).
    pub async fn send(&self, msg: &Value) -> Result<(), String> {
        write_line(&self.stdin, msg).await
    }

    /// Send a control request and wait for its answer.
    pub async fn request(&self, request: Value) -> Result<Value, String> {
        let id = random_id();
        let (tx, rx) = oneshot::channel();
        if let Some(e) = self.exit.borrow().as_ref() {
            return Err(e
                .error()
                .unwrap_or_else(|| "Claude Code session has stopped".into()));
        }
        self.controls.lock().unwrap().insert(id.clone(), tx);
        let msg = json!({"request_id": id, "type": "control_request", "request": request});
        if let Err(e) = self.send(&msg).await {
            self.controls.lock().unwrap().remove(&id);
            return Err(e);
        }
        rx.await
            .unwrap_or_else(|_| Err("Claude Code session has stopped".into()))
    }

    /// The next message, or `None` once the output ended.
    pub async fn recv(&self) -> Option<Value> {
        self.messages.lock().await.recv().await
    }

    /// Close the input, which asks `claude` to finish and exit.
    pub async fn close_input(&self) {
        self.stdin.lock().await.take();
    }

    /// Kill the process group.
    pub fn kill(&self) {
        if let Some(k) = self.kill.lock().unwrap().take() {
            let _ = k.send(());
        }
    }

    /// Wait until the process exited and its output was read.
    pub async fn exited(&self) -> Exit {
        let mut rx = self.exit.clone();
        loop {
            if let Some(e) = rx.borrow().clone() {
                return e;
            }
            if rx.changed().await.is_err() {
                return Exit {
                    code: None,
                    stderr: String::new(),
                };
            }
        }
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        self.kill();
    }
}

/// The child, whose process group is killed if it is dropped still
/// running (the runtime shutting down).
struct Owned {
    child: tokio::process::Child,
    #[cfg(unix)]
    pgid: Option<i32>,
}

impl Owned {
    /// Kill the group, while the child has not been reaped (so its group
    /// id cannot have been reused).
    fn kill_group(&mut self) {
        if !matches!(self.child.try_wait(), Ok(None)) {
            return;
        }
        #[cfg(unix)]
        if let Some(p) = self.pgid {
            // SAFETY: signalling the group this unreaped child leads.
            unsafe { libc::killpg(p, libc::SIGKILL) };
        }
        let _ = self.child.start_kill();
    }
}

impl Drop for Owned {
    fn drop(&mut self) {
        self.kill_group();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    const DEADLINE: Duration = Duration::from_secs(30);

    /// Answers every control request "allow", and says on `lost` when an
    /// answer is lost on its way.
    struct Allow(mpsc::UnboundedSender<()>);

    impl Handler for Allow {
        fn handle(
            &self,
            _request: Value,
            cancel: Cancel,
        ) -> futures_util::future::BoxFuture<'static, Option<Result<Value, String>>> {
            let lost = self.0.clone();
            cancel.on_lost(move || {
                let _ = lost.send(());
            });
            Box::pin(async { Some(Ok(json!({"behavior": "allow"}))) })
        }
    }

    /// A fake `claude`: `/bin/sh` running `script`, nothing else.
    fn fake(script: &str) -> Spawn {
        Spawn {
            executable: "/bin/sh".into(),
            args: vec!["-c".into(), script.into()],
            env: BTreeMap::new(),
            cwd: None,
        }
    }

    const ASK: &str =
        r#"{"type":"control_request","request_id":"r1","request":{"subtype":"can_use_tool"}}"#;

    // #245: a prompt's answer taken to be sent, but `claude`'s input has
    // closed (it is exiting) so writing it fails: whoever answered is
    // told it was lost. One written fine is not.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_answer_that_cant_be_written_is_lost() {
        // Its input closed before it asks; its output stays open.
        let (tx, mut lost) = mpsc::unbounded_channel();
        let p = Process::start(
            fake(&format!(
                "exec 0<&-; printf '%s\\n' '{ASK}'; exec /bin/sleep 30"
            )),
            Arc::new(Allow(tx)),
            None,
        )
        .unwrap();
        tokio::time::timeout(DEADLINE, lost.recv())
            .await
            .expect("told it was lost")
            .unwrap();
        p.kill();
        p.exited().await;

        // Its input open: the answer is read back, and nothing is lost.
        let (tx, mut lost) = mpsc::unbounded_channel();
        let p = Process::start(
            fake(&format!(
                "printf '%s\\n' '{ASK}'; read -r line; printf '%s\\n' '{{\"type\":\"echo\"}}'; exec /bin/sleep 30"
            )),
            Arc::new(Allow(tx)),
            None,
        )
        .unwrap();
        let echo = tokio::time::timeout(DEADLINE, p.recv()).await.unwrap();
        assert_eq!(echo.unwrap()["type"], "echo");
        assert!(lost.try_recv().is_err(), "written, not lost");
        p.kill();
        p.exited().await;
    }
}
