//! Leaving the UI, and upgrading from it (D93).
//!
//! - **Reserved words:** `exit` or `upgrade` typed alone at the prompt (any
//!   case, spaces around ignored) is `/exit` or `/upgrade`; with anything
//!   else it's a message like any other.
//! - **Leaving asks only when something would be cut off:** a turn running
//!   (and the subagents in it), background commands or Claude Code's
//!   background agents (D109), in any tab. Otherwise it quits at once.
//!   Going ahead stops the agents, each noted "Stopped: Telchar closed the
//!   session".
//! - **Leaving the session for another in the same tab** (tabs off: `/new`,
//!   picking another session, `/fork`) asks as closing a tab does while
//!   the session's background commands or agents run (D109, Q3, #219):
//!   going ahead stops them, each agent noted "Stopped: Telchar closed the
//!   session"; Stay keeps the session. With tabs on, each opens a tab of
//!   its own and the session goes on.
//! - **`/upgrade`** checks for a newer release, then closes the UI, runs
//!   the upgrade the way this copy was installed (its own replacement from
//!   a release, `brew upgrade`, or `cargo install`), and starts the new
//!   Telchar on the same session. A copy built from source, or one a
//!   system package manager owns, says how to upgrade it and stays.

use super::bridge::Ev;
use super::Runner;
use crate::upgrade::{Detected, Method};
use telchar_ai::claude_agent::registry::CLOSED_SESSION;
use telchar_core::question::{Choice, Prompt};

/// The UI command a reserved word stands for, when `text` is one alone.
pub(super) fn reserved(text: &str) -> Option<&'static str> {
    let t = text.trim();
    if t.eq_ignore_ascii_case("exit") {
        Some("exit")
    } else if t.eq_ignore_ascii_case("upgrade") {
        Some("upgrade")
    } else {
        None
    }
}

/// What leaving would cut off, in words: `turns` tabs with a turn
/// running, `commands` background commands and `agents` of Claude Code's
/// background agents (D109).
pub(super) fn cut_off(turns: usize, commands: usize, agents: usize) -> Option<String> {
    let turn = match turns {
        0 => None,
        1 => Some("a turn is running".to_string()),
        n => Some(format!("turns are running in {n} tabs")),
    };
    let cmd = match commands {
        0 => None,
        1 => Some("1 background command is running".to_string()),
        n => Some(format!("{n} background commands are running")),
    };
    let agent = match agents {
        0 => None,
        1 => Some("1 background agent is running".to_string()),
        n => Some(format!("{n} background agents are running")),
    };
    joined([turn, cmd, agent].into_iter().flatten().collect())
}

/// What closing a tab would stop, in words (D109, Q3): its turn, its
/// background commands and its background agents, `1 background agent is
/// running in it.`
pub(super) fn in_tab(turn: usize, commands: usize, agents: usize) -> Option<String> {
    let mut parts = Vec::new();
    if turn > 0 {
        parts.push("a turn".to_string());
    }
    let plural = |n: usize, what: &str| format!("{n} {what}{}", if n == 1 { "" } else { "s" });
    if commands > 0 {
        parts.push(plural(commands, "background command"));
    }
    if agents > 0 {
        parts.push(plural(agents, "background agent"));
    }
    let single = parts.len() == 1 && (turn > 0 || commands + agents == 1);
    let list = joined(parts)?;
    Some(format!(
        "{list} {} running in it.",
        if single { "is" } else { "are" }
    ))
}

/// What closing a tab asks (D109, Q3, as the maintainer confirmed): only
/// when background commands or agents would stop, naming a running turn
/// too; a turn alone closes without asking, as before.
pub(super) fn close_tab_question(turn: usize, commands: usize, agents: usize) -> Option<String> {
    if commands + agents == 0 {
        return None;
    }
    Some(format!(
        "Close this tab? {}",
        in_tab(turn, commands, agents)?
    ))
}

/// What leaving the shown session for another in the same tab asks
/// (D109, Q3, #219), in closing a tab's words: only when its background
/// commands or agents would stop. (A turn running refuses the change
/// before it gets here.)
pub(super) fn leave_session_question(commands: usize, agents: usize) -> Option<String> {
    if commands + agents == 0 {
        return None;
    }
    Some(format!(
        "Leave this session? {}",
        in_tab(0, commands, agents)?
    ))
}

/// Where the shown session is left for in the same tab, with tabs off
/// (#219), held while the terminal asks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Away {
    /// `/new`: a new session, with this draft in its input (the MCP
    /// view's investigation).
    New(Option<String>),
    /// `/sessions` or the session menu: session `id`.
    Open(String),
    /// `/fork`: a fork of the session, before message `id` (empty: all of
    /// it).
    Fork(String),
}

/// The answer that goes ahead with leaving for `away`, and what it says.
pub(super) fn away_choice(away: &Away) -> (&'static str, &'static str) {
    match away {
        Away::New(_) => ("New", "Stop them and start a new session"),
        Away::Open(_) => ("Open", "Stop them and open it"),
        Away::Fork(_) => ("Fork", "Stop them and fork"),
    }
}

/// `a`, `a and b`, `a, b and c`, capitalized.
fn joined(parts: Vec<String>) -> Option<String> {
    let s = match parts.as_slice() {
        [] => return None,
        [a] => a.clone(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    };
    Some(capital(&s))
}

fn capital(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().chain(c).collect(),
        None => String::new(),
    }
}

/// What `/upgrade` does for this copy: the method, or why it can't.
/// `apt`: dpkg lists this copy as the `telchar` package's, so apt's
/// command is named.
pub(super) fn plan(detected: &Detected, apt: bool) -> Result<Method, &'static str> {
    match detected {
        Detected::System if apt => Err(
            "apt installed this Telchar: upgrade it with `sudo apt update && sudo apt install --only-upgrade telchar`.",
        ),
        Detected::Method(m) => Ok(*m),
        Detected::Source => Err(
            "This Telchar was built from a source checkout: pull and rebuild it to upgrade.",
        ),
        Detected::System => Err(
            "A system package manager installed this Telchar: upgrade it with that package manager.",
        ),
        Detected::Unknown => Err("Telchar couldn't tell how it was installed, so it can't upgrade itself here. See `telchar upgrade --help`."),
    }
}

/// The program and arguments that upgrade a copy installed with `method`,
/// when it's a package manager's job.
pub(crate) fn manager_command(method: Method) -> Option<(&'static str, Vec<&'static str>)> {
    match method {
        Method::Binary => None,
        Method::Brew => Some(("brew", vec!["upgrade", "reka18/tap/telchar"])),
        Method::Cargo => Some((
            "cargo",
            vec![
                "install",
                "--locked",
                "--git",
                "https://github.com/reka18/telchar-code",
                "telchar",
            ],
        )),
    }
}

/// The arguments that start the upgraded Telchar again on `session`.
pub(crate) fn resume_args(session: Option<&str>, any_folder: bool, auto: bool) -> Vec<String> {
    let mut a = Vec::new();
    if let Some(s) = session.filter(|s| !s.is_empty()) {
        a.push("--session".to_string());
        a.push(s.to_string());
    }
    if any_folder {
        a.push("--any-folder".to_string());
    }
    if auto {
        a.push("--auto".to_string());
    }
    a
}

/// What to leave for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Leave {
    Quit,
    Upgrade(Method),
}

impl Runner {
    /// Background commands running in every tab.
    pub(super) fn commands_running(&self) -> usize {
        self.jobs.running_jobs().len() + self.tab_jobs_running()
    }

    /// Leave for `why`: at once when nothing would be cut off, else after
    /// the user confirms in a question.
    pub(super) fn leave(&mut self, why: Leave) {
        let turns = self
            .tab_states()
            .iter()
            .filter(|(_, _, busy)| *busy)
            .count();
        let Some(what) = cut_off(turns, self.commands_running(), self.agents_running()) else {
            self.leave_now(why);
            return;
        };
        let (question, go) = match why {
            Leave::Quit => (format!("{what}. Quit anyway?"), "Quit"),
            Leave::Upgrade(_) => (
                format!("{what}. Upgrade anyway? Telchar closes, upgrades and comes back to this session."),
                "Upgrade",
            ),
        };
        let prompts = vec![Prompt {
            question,
            header: "Leave".into(),
            options: vec![
                Choice {
                    label: go.into(),
                    description: "Stop them and go".into(),
                },
                Choice {
                    label: "Stay".into(),
                    description: "Keep working".into(),
                },
            ],
            multiple: false,
        }];
        let tx = self.tx.clone();
        tokio::spawn(async move {
            let (otx, orx) = tokio::sync::oneshot::channel();
            if tx.send(Ev::Question(prompts, otx)).is_err() {
                return;
            }
            let go = orx
                .await
                .ok()
                .flatten()
                .and_then(|a| a.into_iter().next())
                .is_some_and(|a| a.first().is_some_and(|l| l == "Quit" || l == "Upgrade"));
            if go {
                let _ = tx.send(Ev::Leave(why));
            }
        });
    }

    /// Before leaving the shown session for `away` in this tab (tabs off):
    /// ask while its background commands or agents run, as closing a tab
    /// does (true: asked, and `away` waits for the answer). With nothing
    /// running it goes ahead (false).
    pub(super) fn ask_leave_session(&mut self, away: Away) -> bool {
        let commands = self.jobs.running_jobs().len();
        let agents = self.app.agents.len();
        let Some(question) = leave_session_question(commands, agents) else {
            return false;
        };
        let (go, says) = away_choice(&away);
        let prompts = super::agents_host::yes_no("Leave session", question, go, says);
        let from = self.session_id.clone();
        self.confirm(prompts, go, Ev::LeaveSession { from, away });
        true
    }

    /// Leaving session `from` for `away` was agreed: its background agents
    /// stop, each noted why, and the tab moves on (its background commands
    /// stop as it does). Asked about another session, or a turn began
    /// meanwhile (an agent's report, say): nothing stops and nothing
    /// changes.
    pub(super) fn leave_session_confirmed(
        &mut self,
        from: String,
        away: Away,
    ) -> anyhow::Result<()> {
        if !super::agents_host::still_applies(&from, &self.session_id, self.app.busy) {
            self.idle_or_say();
            return Ok(());
        }
        telchar_core::claude_agents::note_all(&from, CLOSED_SESSION);
        tokio::spawn(async move {
            telchar_core::claude_agents::stop_all(&from, CLOSED_SESSION).await;
        });
        self.leave_session_now(away)
    }

    /// Leave the shown session for `away`, without asking.
    pub(super) fn leave_session_now(&mut self, away: Away) -> anyhow::Result<()> {
        match away {
            Away::New(draft) => self.new_session_now(draft),
            Away::Open(id) => self.open_session_now(id),
            Away::Fork(id) => self.fork_now(id),
        }
    }

    /// Leave now: quit, or close for the upgrade.
    pub(super) fn leave_now(&mut self, why: Leave) {
        match why {
            Leave::Quit => self.app.quit = true,
            Leave::Upgrade(m) => {
                self.relaunch = Some(super::browse_host::Relaunch {
                    cwd: self.cwd.clone(),
                    resume: (!self.session_id.is_empty()).then(|| self.session_id.clone()),
                    upgrade: Some(m),
                });
                self.app.quit = true;
            }
        }
    }

    /// `/upgrade`: when this copy can upgrade itself, look for a newer
    /// release first, so nothing closes for nothing.
    pub(super) fn upgrade_command(&mut self) {
        let (_, detected) = crate::upgrade::this_copy();
        let apt = detected == Detected::System && crate::upgrade::apt_installed_here();
        let method = match plan(&detected, apt) {
            Ok(m) => m,
            Err(why) => {
                self.app.notice(why);
                return;
            }
        };
        self.app.notice("Looking for a newer Telchar…");
        let tx = self.tx.clone();
        tokio::spawn(async move {
            let current = env!("CARGO_PKG_VERSION");
            let mut g = crate::upgrade::Github::new(current);
            use crate::upgrade::Updater;
            let r = g.latest().await.map_err(|e| format!("{e:#}"));
            let _ = tx.send(Ev::UpgradeChecked(method, r));
        });
    }

    /// The release check for `/upgrade` came back.
    pub(super) fn upgrade_checked(&mut self, method: Method, latest: Result<String, String>) {
        let current = env!("CARGO_PKG_VERSION");
        match latest {
            Err(e) => self
                .app
                .notice(format!("Couldn't check for a newer Telchar: {e}")),
            Ok(v) if !crate::upgrade::is_older(current, v.trim_start_matches('v')) => {
                self.app.notice(format!(
                    "Telchar {current} is the latest release; nothing to upgrade."
                ))
            }
            Ok(_) => self.leave(Leave::Upgrade(method)),
        }
    }
}

/// Run the upgrade with the UI closed, in the plain terminal, then start
/// the upgraded Telchar on the session (`resume_args`). Never returns when
/// that start works; otherwise the caller carries on in this process.
pub(crate) async fn upgrade_and_resume(method: Method, args: Vec<String>) {
    let current = env!("CARGO_PKG_VERSION");
    let ok = match manager_command(method) {
        None => {
            let mut g = crate::upgrade::Github::new(current);
            crate::upgrade::command(
                &mut g,
                current,
                None,
                Some(method),
                false,
                &mut std::io::stdout(),
            )
            .await
            .map_err(|e| eprintln!("\x1b[31merror:\x1b[0m {e:#}"))
            .is_ok()
        }
        Some((prog, a)) => {
            println!("Running: {prog} {}", a.join(" "));
            match std::process::Command::new(prog).args(&a).status() {
                Ok(s) if s.success() => true,
                Ok(s) => {
                    eprintln!("{prog} ended with {s}");
                    false
                }
                Err(e) => {
                    eprintln!("Couldn't run {prog}: {e}");
                    false
                }
            }
        }
    };
    if !ok {
        println!("\nThe upgrade didn't finish. Press Enter to go back to your session.");
        let mut line = String::new();
        let _ = std::io::stdin().read_line(&mut line);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        let program = relaunch_program();
        let err = std::process::Command::new(&program).args(&args).exec();
        eprintln!("Couldn't start {}: {err}", program.display());
    }
}

/// The Telchar to start after an upgrade: the one the user ran (a
/// Homebrew link points at the new version), found on `PATH` when it was
/// run by name; else this executable.
fn relaunch_program() -> std::path::PathBuf {
    let current = std::env::current_exe().unwrap_or_else(|_| "telchar".into());
    let Some(arg0) = std::env::args_os().next() else {
        return current;
    };
    let p = std::path::PathBuf::from(&arg0);
    if p.components().count() > 1 {
        return p;
    }
    std::env::var_os("PATH")
        .and_then(|path| {
            std::env::split_paths(&path)
                .map(|d| d.join(&p))
                .find(|c| c.is_file())
        })
        .unwrap_or(current)
}

#[cfg(test)]
#[path = "leave_tests.rs"]
mod tests;
