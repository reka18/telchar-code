//! Claude Code's background agents as every front end shows them (D109,
//! stage 3): the running ones of a session, stopping one or all of them
//! with the reason recorded, the terminal's agreement to restart Claude
//! Code for a change that needs a new process (Q6), and the rows the
//! process holding a session keeps in the session database so `telchar
//! session list` can say what runs.
//!
//! What runs is read from the global registry's task table
//! ([`telchar_ai::claude_agent::Registry`]); a session on another provider
//! has none.

use crate::store::{AgentRow, Holder, Store};
use std::sync::Arc;
use telchar_ai::claude_agent::registry::AgentStop;
use telchar_ai::claude_agent::tasks::Task;

/// The running background agents and workflows of session `id`, oldest
/// first.
pub fn running(id: &str) -> Vec<Task> {
    if id.is_empty() {
        return Vec::new();
    }
    telchar_ai::claude_agent::global().agents(id)
}

/// Every task session `id`'s Claude Code process ran (ended ones too,
/// while it lives), oldest first: what the transcript's cards read.
pub fn tasks(id: &str) -> Vec<Task> {
    if id.is_empty() {
        return Vec::new();
    }
    telchar_ai::claude_agent::global().tasks(id)
}

/// A signal bumped whenever what session `id`'s Claude Code runs changes,
/// across processes.
pub fn changes(id: &str) -> tokio::sync::watch::Receiver<u64> {
    telchar_ai::claude_agent::global().wake(id)
}

/// Whether session `id`'s Claude Code may still report to it: a
/// background agent or workflow runs, or the turn Claude Code starts with
/// one's report runs or is expected. A history change then needs a new
/// process that would stop or cut them (#212).
pub fn settling(id: &str) -> bool {
    !id.is_empty() && telchar_ai::claude_agent::global().settling(id)
}

/// Stop background agent `task` of session `id`, recording `why`.
pub async fn stop(id: &str, task: &str, why: &str) -> Result<AgentStop, String> {
    telchar_ai::claude_agent::global()
        .stop_agent(id, task, why)
        .await
}

/// Stop every background agent of session `id`, recording `why`: how many.
pub async fn stop_all(id: &str, why: &str) -> usize {
    telchar_ai::claude_agent::global()
        .stop_agents(id, why)
        .await
}

/// Record `why` on each of session `id`'s running background agents, for
/// a process about to stop with them (quitting the UI).
pub fn note_all(id: &str, why: &str) {
    if !id.is_empty() {
        telchar_ai::claude_agent::global().note_agents(id, why);
    }
}

/// The terminal's user agreed to restart session `id`'s Claude Code for a
/// change that needs a new process (Q6): its agents stop, and the change
/// applies at the next request.
pub async fn allow_restart(id: &str) -> usize {
    telchar_ai::claude_agent::global().allow_restart(id).await
}

/// [`allow_restart`] for a caller that can't wait: the next request
/// restarts at once, and the agents are stopped on a task of their own.
pub fn allow_restart_now(id: &str) {
    if id.is_empty() {
        return;
    }
    telchar_ai::claude_agent::global().permit_restart(id);
    if let Ok(rt) = tokio::runtime::Handle::try_current() {
        let id = id.to_string();
        rt.spawn(async move {
            telchar_ai::claude_agent::global()
                .stop_agents(&id, telchar_ai::claude_agent::registry::STOPPED_RESTART)
                .await;
        });
    }
}

/// The permission mode session `id`'s Claude Code says it is in (D113),
/// when a process runs and said: Claude Code's name for it, read into
/// Telchar's [`crate::permission_mode::Mode`] (`None` for a name it
/// doesn't know).
pub fn permission_mode(id: &str) -> Option<crate::permission_mode::Mode> {
    if id.is_empty() {
        return None;
    }
    telchar_ai::claude_agent::global()
        .permission_mode(id)
        .and_then(|m| crate::permission_mode::Mode::from_claude(&m))
}

/// Switch session `id`'s running Claude Code to `mode` now (D113): the mode
/// now in effect, or Claude Code's words for why it refused (the mode then
/// unchanged). `None` when no process runs, or for a mode Telchar never
/// sets: the next process starts in the session's mode.
pub async fn set_permission_mode(
    id: &str,
    mode: crate::permission_mode::Mode,
) -> Option<Result<crate::permission_mode::Mode, String>> {
    if id.is_empty() || !mode.settable() {
        return None;
    }
    let r = telchar_ai::claude_agent::global()
        .set_permission_mode(id, mode.claude())
        .await?;
    Some(match r {
        Ok(m) => Ok(crate::permission_mode::Mode::from_claude(&m).unwrap_or(mode)),
        Err(e) => Err(telchar_ai::claude_agent::registry::mode_refused(
            mode.claude(),
            &e,
        )),
    })
}

/// `1 background agent`, `2 background agents`.
pub fn count_words(n: usize) -> String {
    format!("{n} background agent{}", if n == 1 { "" } else { "s" })
}

/// When process `pid` started, on a platform clock (`None` when it can't
/// be read: then only whether it exists counts).
pub fn start_time(pid: u32) -> Option<i64> {
    #[cfg(target_os = "macos")]
    {
        let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
        let size = std::mem::size_of::<libc::proc_bsdinfo>() as libc::c_int;
        // SAFETY: the buffer is a zeroed `proc_bsdinfo` of `size` bytes.
        let r = unsafe {
            libc::proc_pidinfo(
                pid as libc::c_int,
                libc::PROC_PIDTBSDINFO,
                0,
                &mut info as *mut _ as *mut libc::c_void,
                size,
            )
        };
        (r == size).then(|| info.pbi_start_tvsec as i64 * 1_000_000 + info.pbi_start_tvusec as i64)
    }
    #[cfg(target_os = "linux")]
    {
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        // After the command, which may hold spaces and parentheses.
        let rest = &stat[stat.rfind(')')? + 1..];
        // Field 22 (starttime); `rest` starts at field 3.
        rest.split_whitespace().nth(19)?.parse().ok()
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = pid;
        None
    }
}

/// Whether process `pid` exists.
fn exists(pid: u32) -> bool {
    if pid == 0 || pid > i32::MAX as u32 {
        return false;
    }
    #[cfg(unix)]
    {
        // SAFETY: signal 0 only checks for the process.
        let r = unsafe { libc::kill(pid as i32, 0) };
        r == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
    }
    #[cfg(not(unix))]
    {
        true
    }
}

/// This process, as the rows it records name it.
pub fn this_holder() -> Holder {
    let pid = std::process::id();
    Holder {
        pid,
        start: start_time(pid).unwrap_or(0),
    }
}

/// Whether the process that recorded rows as `h` still runs: its pid
/// exists and, when its start time was known, started then.
pub fn holder_alive(h: Holder) -> bool {
    if !exists(h.pid) {
        return false;
    }
    h.start == 0 || start_time(h.pid).is_none_or(|s| s == h.start)
}

/// The background agents running in every session, as their holders
/// recorded them; rows of a holder that's gone are left out and cleared.
pub fn recorded(db: &Store) -> Vec<AgentRow> {
    db.agents(&holder_alive).unwrap_or_default()
}

/// Keeps session `id`'s rows in the database in step with what its Claude
/// Code runs, for as long as it's held; dropping it clears them.
///
/// Every write runs on a blocking thread under one lock, and checks under
/// it whether the recorder was dropped: so a write already under way when
/// it's dropped either lands before the clear or not at all, and never
/// puts rows back after it.
pub struct Recorder {
    id: String,
    task: tokio::task::JoinHandle<()>,
    db: Arc<Store>,
    holder: Holder,
    writes: Arc<Writes>,
}

/// What the recorder's writes share: the lock they take, and whether it
/// was dropped.
#[derive(Default)]
struct Writes {
    lock: std::sync::Mutex<()>,
    closed: std::sync::atomic::AtomicBool,
}

/// How many times dropping a recorder tries to clear its rows.
const CLEAR_TRIES: usize = 3;

impl Recorder {
    /// Start recording session `id`'s agents in `db` (needs a tokio
    /// runtime; `None` without one).
    pub fn start(id: &str, db: Arc<Store>) -> Option<Recorder> {
        if id.is_empty() {
            return None;
        }
        Recorder::start_in(id, db, telchar_ai::claude_agent::global().clone())
    }

    /// [`Recorder::start`] reading `registry` (tests run their own).
    pub fn start_in(
        id: &str,
        db: Arc<Store>,
        registry: telchar_ai::claude_agent::Registry,
    ) -> Option<Recorder> {
        let rt = tokio::runtime::Handle::try_current().ok()?;
        let holder = this_holder();
        let writes = Arc::new(Writes::default());
        let (sid, store, w) = (id.to_string(), db.clone(), writes.clone());
        let task = rt.spawn(async move {
            let mut changed = registry.wake(&sid);
            let mut last: Option<Vec<(String, String, i64)>> = None;
            loop {
                changed.mark_unchanged();
                let now: Vec<(String, String, i64)> = registry
                    .agents(&sid)
                    .into_iter()
                    .map(|t| (t.id, t.description, t.started as i64))
                    .collect();
                if last.as_ref() != Some(&now) {
                    let (s, d, rows, w) = (sid.clone(), store.clone(), now.clone(), w.clone());
                    let _ = tokio::task::spawn_blocking(move || {
                        let _g = w.lock.lock().unwrap_or_else(|e| e.into_inner());
                        if !w.closed.load(std::sync::atomic::Ordering::SeqCst) {
                            let _ = d.set_agents(&s, holder, &rows);
                        }
                    })
                    .await;
                    last = Some(now);
                }
                if changed.changed().await.is_err() {
                    return;
                }
            }
        });
        Some(Recorder {
            id: id.to_string(),
            task,
            db,
            holder,
            writes,
        })
    }

    /// The session it records.
    pub fn session(&self) -> &str {
        &self.id
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        self.task.abort();
        // The session is let go: nothing runs for it from here. Cleared
        // after any write under way, on a blocking thread when there's a
        // runtime (Drop can run on an async worker).
        self.writes
            .closed
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let (id, db, holder, w) = (
            self.id.clone(),
            self.db.clone(),
            self.holder,
            self.writes.clone(),
        );
        let clear = move || {
            let _g = w.lock.lock().unwrap_or_else(|e| e.into_inner());
            for i in 0..CLEAR_TRIES {
                if db.set_agents(&id, holder, &[]).is_ok() {
                    return;
                }
                if i + 1 < CLEAR_TRIES {
                    std::thread::sleep(std::time::Duration::from_millis(50));
                }
            }
        };
        match tokio::runtime::Handle::try_current() {
            Ok(rt) => {
                rt.spawn_blocking(clear);
            }
            Err(_) => clear(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().unwrap();
        let db = Store::open(&dir.path().join("t.db")).unwrap();
        (dir, db)
    }

    fn rows(n: usize) -> Vec<(String, String, i64)> {
        (0..n)
            .map(|i| (format!("a{i}"), format!("Agent {i}"), 1000 + i as i64))
            .collect()
    }

    #[test]
    fn this_process_is_alive_and_a_reused_pid_is_not() {
        let me = this_holder();
        assert!(holder_alive(me));
        if me.start != 0 {
            assert!(!holder_alive(Holder {
                pid: me.pid,
                start: me.start + 1
            }));
        }
        assert!(!holder_alive(Holder { pid: 0, start: 0 }));
        assert!(!holder_alive(Holder {
            pid: u32::MAX,
            start: 0
        }));
    }

    #[test]
    fn a_holders_rows_are_replaced_and_cleared() {
        let (_d, db) = store();
        let me = this_holder();
        db.set_agents("ses_a", me, &rows(2)).unwrap();
        db.set_agents("ses_b", me, &rows(1)).unwrap();
        let all = recorded(&db);
        assert_eq!(all.len(), 3);
        assert_eq!(all.iter().filter(|r| r.session_id == "ses_a").count(), 2);
        db.set_agents("ses_a", me, &rows(1)).unwrap();
        assert_eq!(recorded(&db).len(), 2);
        db.set_agents("ses_a", me, &[]).unwrap();
        let all = recorded(&db);
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].session_id, "ses_b");
    }

    /// A crashed holder's rows aren't counted, and are cleared when read;
    /// another live holder's stay.
    #[test]
    fn a_gone_holders_rows_are_left_out_and_cleared() {
        let (_d, db) = store();
        let gone = Holder {
            pid: u32::MAX - 7,
            start: 42,
        };
        db.set_agents("ses_a", gone, &rows(3)).unwrap();
        db.set_agents("ses_a", this_holder(), &rows(1)).unwrap();
        let all = recorded(&db);
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].holder, this_holder());
        // Cleared: even an `alive` that says yes now finds none of them.
        assert_eq!(db.agents(&|_| true).unwrap().len(), 1);
    }

    /// No table yet reads as none (an old database, never written).
    #[test]
    fn a_database_without_the_table_has_none() {
        let (_d, db) = store();
        assert!(recorded(&db).is_empty());
    }

    /// Bounded: a holder records at most `MAX_AGENT_ROWS` per session.
    #[test]
    fn rows_are_bounded_per_session() {
        let (_d, db) = store();
        db.set_agents(
            "ses_a",
            this_holder(),
            &rows(crate::store::MAX_AGENT_ROWS + 40),
        )
        .unwrap();
        assert_eq!(recorded(&db).len(), crate::store::MAX_AGENT_ROWS);
    }

    #[test]
    fn counts_in_words() {
        assert_eq!(count_words(1), "1 background agent");
        assert_eq!(count_words(3), "3 background agents");
    }
}
