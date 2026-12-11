//! Claude Code's background agents in the terminal UI (D109, stage 3).
//!
//! - **Shown:** each tab's running agents are read before every redraw
//!   (the status line, the tab strip, the subagent panel), and the cards
//!   of the `Agent` calls that started them follow their task events.
//! - **Stopped one at a time:** the panel's ctrl+d asks, then stops the
//!   agent with Claude Code's `stop_task`, noted in the transcript; the
//!   turn goes on.
//! - **Asked about before leaving (Q3):** quitting, `/upgrade`, closing
//!   a tab and, with tabs off, leaving the session for another in the same
//!   tab (`/new`, another session picked, `/fork`, #219) say how many
//!   agents would stop (see `leave.rs` and `tabs_host.rs`); going ahead
//!   stops each with the reason recorded.
//! - **Asked about before a restart (Q6):** a change that needs a new
//!   Claude Code process (switching agent, opening the session in another
//!   folder, and an undo or redo, which change the history Claude saw,
//!   #212; `/compact` and a prompt past the ceiling only where Telchar
//!   compacts: on Claude Code's own tools Claude Code compacts in place,
//!   unless it would start from Telchar's history, D119)
//!   asks while agents run; going ahead stops them
//!   first, and saying no cancels the change. Telchar restarting in
//!   another folder asks about every tab's background commands too, and
//!   stops them with it (#219). Other front ends (and
//!   changes made from a phone) wait for the agents instead (the registry
//!   keeps the process, or holds the request, until they end).

use super::bridge::Ev;
use super::Runner;
use std::path::PathBuf;
use std::time::Duration;
use telchar_ai::claude_agent::registry::{AgentStop, CLOSED_SESSION, STOPPED_HERE};
use telchar_core::claude_agents::{self, count_words};
use telchar_core::question::{Choice, Prompt};

/// How often the UI redraws while background agents run, for their
/// elapsed times and for an end between turns.
pub(super) const AGENT_POLL: Duration = Duration::from_secs(1);

/// How long quitting waits for Claude Code to take the agents' stops.
const EXIT_STOP_WAIT: Duration = Duration::from_secs(3);

/// A change that needs a new Claude Code process (Q6), held while the
/// terminal asks.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Restart {
    /// Switch to this agent (its system prompt differs).
    Agent(String),
    /// Start again in `dir`, continuing `resume` (a worktree move, or
    /// another folder opened): Telchar closes, and every tab's agents
    /// with it.
    Relaunch {
        dir: PathBuf,
        resume: Option<String>,
    },
    /// Change session `session`'s history (#212): the next request needs a
    /// new Claude session, so a new process.
    History { change: History, session: String },
    /// Send a typed prompt that compacts the session before anything is
    /// sent, which needs a new process too (#212).
    Prompt(Box<HeldPrompt>),
}

/// A typed prompt held while the terminal asks (#212): it's back in the
/// input meanwhile, so Stay leaves it there to send later.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct HeldPrompt {
    pub session: String,
    pub shown: String,
    pub text: String,
    pub media: Vec<telchar_ai::Media>,
    pub attachments: Vec<super::attach::Pending>,
}

/// Whether a history change (or a prompt that compacts first) asks in the
/// terminal (#212): with `agents` background agents running, or none but
/// a report's turn still to come (`reporting`), which the restart would
/// cut short; never when the change would do nothing (`possible`).
pub(crate) fn history_asks(agents: usize, reporting: bool, possible: bool) -> bool {
    possible && (agents > 0 || reporting)
}

/// Whether `/compact` needs a new Claude Code process (#212): Telchar's
/// compaction does, Claude Code's own (on its own tools, `claude`) compacts
/// in place (D119).
pub(crate) fn compact_restarts(claude: bool) -> bool {
    !claude
}

/// Whether `/compact` on `session` may need to ask about background
/// agents: where Telchar compacts ([`Session::claude_compacts`] false).
pub(crate) fn compact_possible(session: Option<&telchar_core::session::Session>) -> bool {
    compact_restarts(session.is_some_and(|s| s.claude_compacts()))
}

/// Whether a finished `/compact` changed the history phones show: not
/// when it went to Claude Code (`in_claude`) and Claude Code still holds
/// the session (`claude_compacts`, D119), as Claude Code compacted its own
/// context then; Telchar's summary, the fallback when Claude Code hadn't
/// seen the history, did.
pub(crate) fn compact_rewrote(in_claude: bool, claude_compacts: bool) -> bool {
    !(in_claude && claude_compacts)
}

/// Whether an agreed change still goes ahead when the answer comes: the
/// session asked about is still shown, and no turn began meanwhile.
pub(crate) fn still_applies(asked: &str, shown: &str, busy: bool) -> bool {
    asked == shown && !busy
}

/// A change of the history Claude saw, made in the terminal (#212).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum History {
    Undo,
    Redo,
    Compact,
}

/// What switching from agent `current` to `target` does in the terminal
/// (Q6), with `held` the agent Claude Code still runs while a change
/// waits for the session's `agents` background agents.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Switch {
    /// Nothing to restart (no agents, or the same agent): switch.
    Apply,
    /// Back to the agent the held process runs: switch, with no restart
    /// and nothing to ask (the held change is taken back).
    Back,
    /// A restart that stops the agents: ask first.
    Ask,
}

pub(crate) fn switch(current: &str, target: &str, held: Option<&str>, agents: usize) -> Switch {
    if held == Some(target) {
        Switch::Back
    } else if target == current || agents == 0 {
        Switch::Apply
    } else {
        Switch::Ask
    }
}

/// What the terminal asks before `what` restarts Claude Code with `n`
/// background agents running (Q6).
pub(crate) fn restart_question(n: usize, what: &Restart) -> String {
    let go = match what {
        Restart::Agent(_) => "Switch anyway?",
        Restart::Relaunch {
            resume: Some(_), ..
        } => "Move anyway?",
        Restart::Relaunch { resume: None, .. } => "Open it anyway?",
        Restart::History {
            change: History::Undo,
            ..
        } => "Undo anyway?",
        Restart::History {
            change: History::Redo,
            ..
        } => "Redo anyway?",
        Restart::History {
            change: History::Compact,
            ..
        } => "Compact anyway?",
        Restart::Prompt(_) => "Send anyway?",
    };
    // A prompt asks only when Telchar would compact first: on Claude
    // Code's own tools, only while Claude Code would start from Telchar's
    // history (D119).
    let restarts = if matches!(what, Restart::Prompt(_)) {
        "This compacts and restarts Claude Code"
    } else {
        "This restarts Claude Code"
    };
    // None running: a finished agent's report is still to come.
    if n == 0 {
        return format!(
            "{restarts}, which cuts short its report on a finished background agent. {go}"
        );
    }
    format!("{restarts}, which stops {}. {go}", count_words(n))
}

/// What the terminal asks before Telchar restarts in another folder
/// (`what`, a [`Restart::Relaunch`]) with `n` background agents and
/// `commands` background commands running in its tabs (Q6; commands too,
/// the maintainer's decision for #219). Without commands, as
/// [`restart_question`].
pub(crate) fn relaunch_question(n: usize, commands: usize, what: &Restart) -> String {
    if commands == 0 {
        return restart_question(n, what);
    }
    let go = match what {
        Restart::Relaunch {
            resume: Some(_), ..
        } => "Move anyway?",
        _ => "Open it anyway?",
    };
    let cmds = format!(
        "{commands} background command{}",
        if commands == 1 { "" } else { "s" }
    );
    if n == 0 {
        return format!("This restarts Telchar, which stops {cmds}. {go}");
    }
    format!(
        "This restarts Telchar and Claude Code, which stops {} and {cmds}. {go}",
        count_words(n)
    )
}

/// The history change a slash command makes, if it makes one (#212).
pub(crate) fn history_slash(name: &str) -> Option<History> {
    match name {
        "undo" => Some(History::Undo),
        "redo" => Some(History::Redo),
        "compact" => Some(History::Compact),
        _ => None,
    }
}

/// The answer that goes ahead with a history change, and what it says.
fn history_choice(change: History) -> (&'static str, &'static str) {
    match change {
        History::Undo => ("Undo", "Stop them and undo"),
        History::Redo => ("Redo", "Stop them and redo"),
        History::Compact => ("Compact", "Stop them and compact"),
    }
}

/// The panel's ctrl+d question for background agent `description`.
pub(crate) fn stop_question(description: &str) -> String {
    let name = super::view::display_safe(&description.replace(['\n', '\r'], " "));
    format!(
        "Stop background agent \"{name}\"? The turn goes on; the agent's work so far is reported."
    )
}

/// What the transcript says once a stop was asked for.
pub(crate) fn stopped_notice(description: &str, how: &Result<AgentStop, String>) -> String {
    let name = super::view::display_safe(&description.replace(['\n', '\r'], " "));
    match how {
        Ok(AgentStop::Stopped) => format!("Stopped background agent \"{name}\""),
        Ok(AgentStop::Ended) | Ok(AgentStop::Unknown) => {
            format!("Background agent \"{name}\" had already ended")
        }
        Err(e) => format!("Couldn't stop background agent \"{name}\": {e}"),
    }
}

/// Ask `prompts` on `tx`: `go` sends `then`; any other answer (or none)
/// sends `otherwise`, if given.
pub(super) async fn confirm_with(
    tx: tokio::sync::mpsc::UnboundedSender<Ev>,
    prompts: Vec<Prompt>,
    go: &'static str,
    then: Ev,
    otherwise: Option<Ev>,
) {
    let (otx, orx) = tokio::sync::oneshot::channel();
    if tx.send(Ev::Question(prompts, otx)).is_err() {
        return;
    }
    let yes = orx
        .await
        .ok()
        .flatten()
        .and_then(|a| a.into_iter().next())
        .is_some_and(|a| a.first().is_some_and(|l| l == go));
    if yes {
        let _ = tx.send(then);
    } else if let Some(o) = otherwise {
        let _ = tx.send(o);
    }
}

/// The question for leaving, with the answer that goes ahead first.
pub(crate) fn yes_no(header: &str, question: String, go: &str, go_says: &str) -> Vec<Prompt> {
    vec![Prompt {
        question,
        header: header.into(),
        options: vec![
            Choice {
                label: go.into(),
                description: go_says.into(),
            },
            Choice {
                label: "Stay".into(),
                description: "Keep them running".into(),
            },
        ],
        multiple: false,
    }]
}

impl Runner {
    /// Read the shown tab's background agents for the next frame, and
    /// bring its cards up to date when they changed (or the transcript
    /// was rebuilt). Called for each tab before every redraw.
    pub(super) fn watch_agents(&mut self) {
        let id = self.session_id.clone();
        let agents = claude_agents::running(&id);
        let changed = agents != self.app.agents;
        self.app.agents = agents;
        let now = now_ms();
        self.app.clock_ms = now;
        if changed || self.app.cards_stale() {
            let tasks = claude_agents::tasks(&id);
            self.app.apply_tasks(&tasks, now);
        }
        if changed {
            self.app.resync_panel();
        }
        // The agents ended: a held change applies at the next request.
        if self.app.agents.is_empty() && self.held_agent.as_ref().is_some_and(|(s, _)| *s == id) {
            self.held_agent = None;
        }
    }

    /// A plan Claude Code asked was approved and its turn is over (D112):
    /// go on in agent `to` (Build), but only from Plan, so an agent you
    /// chose meanwhile stays. With background agents running, the change
    /// waits for them silently, as a phone's agent change does (D109): no
    /// dialog at the end of the turn.
    pub(super) fn plan_approved(&mut self, to: &str) {
        let before = self.current_agent();
        if before != "plan" || telchar_core::agent::resolve(&self.loaded.config, to).is_none() {
            return;
        }
        if let Err(e) = self.apply_agent(to) {
            self.app.error(format!("{e:#}"));
            return;
        }
        if !self.app.agents.is_empty()
            && !self
                .held_agent
                .as_ref()
                .is_some_and(|(s, _)| *s == self.session_id)
        {
            self.held_agent = Some((self.session_id.clone(), before));
        }
    }

    /// A first press of a quit key (D109): say a second one quits, and
    /// what quitting stops in every tab.
    pub(super) fn quit_armed(&mut self) {
        self.app.quit_hint = Some(super::quit::hint(
            &self.app.quit_key,
            self.agents_running(),
            self.commands_running(),
        ));
    }

    /// Background agents running in every tab.
    pub(super) fn agents_running(&self) -> usize {
        self.app.agents.len() + self.tab_agents_running()
    }

    /// Ask `prompts`; when the first answer is `go`, send `then`.
    pub(super) fn confirm(&self, prompts: Vec<Prompt>, go: &'static str, then: Ev) {
        tokio::spawn(confirm_with(self.tx.clone(), prompts, go, then, None));
    }

    /// The panel's ctrl+d on a background agent: ask, then stop it.
    pub(super) fn ask_stop_agent(&mut self, id: String, description: String) {
        let prompts = vec![Prompt {
            question: stop_question(&description),
            header: "Background agent".into(),
            options: vec![
                Choice {
                    label: "Stop".into(),
                    description: "Stop this agent".into(),
                },
                Choice {
                    label: "Keep".into(),
                    description: "Let it run".into(),
                },
            ],
            multiple: false,
        }];
        let session = self.session_id.clone();
        self.confirm(
            prompts,
            "Stop",
            Ev::StopAgent {
                session,
                id,
                description,
            },
        );
    }

    /// Stop background agent `id` of `session` (confirmed), and say so in
    /// the transcript.
    pub(super) fn stop_agent(&mut self, session: String, id: String, description: String) {
        let tx = self.tx.clone();
        tokio::spawn(async move {
            let how = claude_agents::stop(&session, &id, STOPPED_HERE).await;
            let _ = tx.send(Ev::Notice(stopped_notice(&description, &how)));
        });
    }

    /// Before `what` restarts Claude Code: ask when background agents run
    /// (true: asked, and `what` waits for the answer). Without agents, or
    /// off Claude Code, it goes ahead (false).
    pub(super) fn ask_restart(&mut self, what: Restart) -> bool {
        let history = matches!(what, Restart::History { .. } | Restart::Prompt(_));
        let n = match &what {
            Restart::Agent(_) | Restart::History { .. } | Restart::Prompt(_) => {
                self.app.agents.len()
            }
            Restart::Relaunch { .. } => self.agents_running(),
        };
        // A history change also cuts a report's turn still to come (#212).
        let reporting = history && claude_agents::settling(&self.session_id);
        // Telchar restarting elsewhere stops every tab's background
        // commands too (#219).
        let commands = match &what {
            Restart::Relaunch { .. } => self.commands_running(),
            _ => 0,
        };
        if !history_asks(n + commands, history && reporting, true) {
            return false;
        }
        let (go, says) = match &what {
            Restart::Agent(_) => ("Switch", "Stop them and switch"),
            Restart::Relaunch { .. } => ("Go", "Stop them and go"),
            Restart::History { change, .. } => history_choice(*change),
            Restart::Prompt(_) => ("Send", "Stop them, compact and send"),
        };
        let question = match &what {
            Restart::Relaunch { .. } => relaunch_question(n, commands, &what),
            _ => restart_question(n, &what),
        };
        let prompts = yes_no("Background agents", question, go, says);
        // Stay on an agent switch: the mode it would have taken goes too
        // (D113), so no later switch picks it up.
        let stay = matches!(what, Restart::Agent(_)).then_some(Ev::SwitchStayed);
        tokio::spawn(confirm_with(
            self.tx.clone(),
            prompts,
            go,
            Ev::Restart(Box::new(what)),
            stay,
        ));
        true
    }

    /// The restart was agreed: stop the agents (the next request restarts
    /// Claude Code at once), then make the change.
    pub(super) fn restart_now(&mut self, what: Restart) {
        match what {
            Restart::Agent(agent) => {
                self.held_agent = None;
                claude_agents::allow_restart_now(&self.session_id);
                if let Err(e) = self.apply_agent(&agent) {
                    self.app.error(format!("{e:#}"));
                }
            }
            Restart::Relaunch { dir, resume } => {
                // Every tab closes: their agents stop as on quitting.
                self.relaunch_confirmed(dir, resume);
            }
            Restart::History { change, session } => {
                // Asked about another session, or a turn began meanwhile:
                // nothing is stopped, and nothing changes.
                if !still_applies(&session, &self.session_id, self.app.busy) {
                    self.idle_or_say();
                    return;
                }
                claude_agents::allow_restart_now(&self.session_id);
                let r = match change {
                    History::Undo => self.undo_redo_said(true),
                    History::Redo => self.undo_redo_said(false),
                    History::Compact => {
                        self.compact_now();
                        Ok(())
                    }
                };
                if let Err(e) = r {
                    self.app.error(format!("{e:#}"));
                }
            }
            Restart::Prompt(held) => {
                if !still_applies(&held.session, &self.session_id, self.app.busy) {
                    self.idle_or_say();
                    return;
                }
                claude_agents::allow_restart_now(&self.session_id);
                // It waited in the input: it goes now, from there.
                if self.app.input.text() == held.shown {
                    self.app.input.set(String::new());
                    self.app.attachments.clear();
                }
                let HeldPrompt {
                    shown, text, media, ..
                } = *held;
                self.submit(shown, text, media);
            }
        }
    }

    /// A typed prompt: when it would compact the session before anything
    /// is sent while background agents run, ask first (#212), the prompt
    /// back in the input meanwhile; otherwise send it.
    pub(super) fn submit_typed(
        &mut self,
        shown: String,
        text: String,
        media: Vec<telchar_ai::Media>,
        attachments: Vec<super::attach::Pending>,
    ) {
        let compacts = !self.app.busy
            && self
                .session
                .as_ref()
                .is_some_and(|s| s.compacts_before(&text));
        if compacts {
            let held = HeldPrompt {
                session: self.session_id.clone(),
                shown: shown.clone(),
                text: text.clone(),
                media: media.clone(),
                attachments: attachments.clone(),
            };
            if self.ask_restart(Restart::Prompt(Box::new(held))) {
                self.app.input.set(shown);
                self.app.attachments = attachments;
                return;
            }
        }
        self.submit(shown, text, media);
    }

    /// `/undo`, `/redo` or `/compact` in the terminal: asked about first
    /// while background agents run or a report's turn is still to come
    /// (#212), never when an undo or redo would do nothing; otherwise made
    /// at once. `/compact` on Claude Code's own tools is Claude Code's own,
    /// which compacts in place without a restart (D119): it never asks,
    /// unless Claude Code would start from Telchar's history, which
    /// Telchar then compacts.
    pub(super) fn history_command(&mut self, change: History) -> anyhow::Result<()> {
        let possible = match change {
            History::Undo => self.history_possible(true),
            History::Redo => self.history_possible(false),
            History::Compact => compact_possible(self.session.as_ref()),
        };
        if possible && self.ask_history(change) {
            return Ok(());
        }
        match change {
            History::Undo => self.undo_redo_said(true),
            History::Redo => self.undo_redo_said(false),
            History::Compact => {
                self.compact_now();
                Ok(())
            }
        }
    }

    /// Before `change` alters the shown session's history: ask when its
    /// background agents run (true: asked, and the change waits for the
    /// answer), as the change needs a new Claude Code process (#212).
    pub(super) fn ask_history(&mut self, change: History) -> bool {
        self.ask_restart(Restart::History {
            change,
            session: self.session_id.clone(),
        })
    }

    /// The sessions of every tab with background agents running.
    fn agent_sessions(&self) -> Vec<String> {
        let mut out: Vec<String> = self
            .tab_states()
            .into_iter()
            .map(|(id, ..)| id)
            .chain(std::iter::once(self.session_id.clone()))
            .filter(|id| !claude_agents::running(id).is_empty())
            .collect();
        out.sort();
        out.dedup();
        out
    }

    /// Telchar is closing (quit, `/upgrade`, another folder): every tab's
    /// background agents stop, each noted "Stopped: Telchar closed the
    /// session" first, waiting a little for Claude Code to take the stops.
    pub(super) async fn stop_agents_on_exit(&mut self) {
        let sessions = self.agent_sessions();
        if sessions.is_empty() {
            return;
        }
        for id in &sessions {
            claude_agents::note_all(id, CLOSED_SESSION);
        }
        let stops = futures_util::future::join_all(
            sessions
                .iter()
                .map(|id| claude_agents::stop_all(id, CLOSED_SESSION)),
        );
        let _ = tokio::time::timeout(EXIT_STOP_WAIT, stops).await;
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Q6 in the terminal: a switch asks only when it would restart
    /// Claude Code under running agents; back to the agent a held process
    /// still runs (a device's switch waiting for the agents) asks nothing.
    #[test]
    fn a_switch_asks_only_when_it_restarts_under_agents() {
        assert_eq!(switch("build", "plan", None, 2), Switch::Ask);
        assert_eq!(switch("build", "plan", None, 0), Switch::Apply);
        assert_eq!(switch("build", "build", None, 2), Switch::Apply);
        // A device switched build → plan while agents ran: Claude Code
        // still runs build.
        assert_eq!(switch("plan", "build", Some("build"), 2), Switch::Back);
        assert_eq!(switch("plan", "explore", Some("build"), 2), Switch::Ask);
        assert_eq!(switch("plan", "plan", Some("build"), 2), Switch::Apply);
    }

    #[test]
    fn the_restart_question_counts_and_names_the_change() {
        assert_eq!(
            restart_question(2, &Restart::Agent("plan".into())),
            "This restarts Claude Code, which stops 2 background agents. Switch anyway?"
        );
        assert_eq!(
            restart_question(
                1,
                &Restart::Relaunch {
                    dir: "/w".into(),
                    resume: Some("ses_1".into())
                }
            ),
            "This restarts Claude Code, which stops 1 background agent. Move anyway?"
        );
        assert!(restart_question(
            3,
            &Restart::Relaunch {
                dir: "/w".into(),
                resume: None
            }
        )
        .ends_with("Open it anyway?"));
    }

    /// #219, the maintainer's decision: Telchar restarting in another
    /// folder counts the background commands it stops too, and says so
    /// only when some run; with agents alone the words are Q6's.
    #[test]
    fn a_restart_elsewhere_counts_commands_too() {
        let open = Restart::Relaunch {
            dir: "/w".into(),
            resume: None,
        };
        let moved = Restart::Relaunch {
            dir: "/w".into(),
            resume: Some("ses_1".into()),
        };
        assert_eq!(
            relaunch_question(0, 1, &open),
            "This restarts Telchar, which stops 1 background command. Open it anyway?"
        );
        assert_eq!(
            relaunch_question(2, 3, &moved),
            "This restarts Telchar and Claude Code, which stops 2 background agents and 3 background commands. Move anyway?"
        );
        for n in 1..3 {
            assert_eq!(relaunch_question(n, 0, &open), restart_question(n, &open));
            assert_eq!(relaunch_question(n, 0, &moved), restart_question(n, &moved));
        }
        // Asked whenever either runs; with neither, it goes ahead.
        for n in 0..3 {
            for c in 0..3 {
                assert_eq!(history_asks(n + c, false, true), n + c > 0);
            }
        }
    }

    /// #212: an undo, a redo and `/compact` ask in the agent switch's
    /// words, and the answer that goes ahead names the change.
    #[test]
    fn a_history_change_asks_like_a_switch() {
        let q = |change, n| {
            restart_question(
                n,
                &Restart::History {
                    change,
                    session: "ses_1".into(),
                },
            )
        };
        assert_eq!(
            q(History::Undo, 2),
            "This restarts Claude Code, which stops 2 background agents. Undo anyway?"
        );
        assert_eq!(
            q(History::Redo, 1),
            "This restarts Claude Code, which stops 1 background agent. Redo anyway?"
        );
        assert_eq!(
            q(History::Compact, 3),
            "This restarts Claude Code, which stops 3 background agents. Compact anyway?"
        );
        assert_eq!(
            history_choice(History::Undo),
            ("Undo", "Stop them and undo")
        );
        assert_eq!(history_choice(History::Redo).0, "Redo");
        assert_eq!(
            history_choice(History::Compact),
            ("Compact", "Stop them and compact")
        );
        // The question's first answer goes ahead; the other cancels.
        let (go, says) = history_choice(History::Undo);
        let p = yes_no("Background agents", q(History::Undo, 1), go, says);
        assert_eq!(p[0].options[0].label, "Undo");
        assert_eq!(p[0].options[1].label, "Stay");
    }

    /// #212 in the terminal: `/undo`, `/redo` and `/compact` are the
    /// history changes the slash commands route through the question;
    /// they ask with agents running or a report's turn to come, never for
    /// nothing; an answer applies only to the session still shown, with
    /// no turn begun meanwhile (else nothing stops and nothing changes).
    /// D119: `/compact` on Claude Code's own tools is Claude Code's own,
    /// which compacts in place: it needs no new process, so it never asks
    /// about background agents; Telchar's compaction still does.
    #[test]
    fn compact_on_claude_codes_own_tools_never_asks() {
        assert!(!compact_restarts(true));
        assert!(compact_restarts(false));
        assert!(!history_asks(2, true, compact_restarts(true)));
        assert!(history_asks(2, false, compact_restarts(false)));
        // As `history_command` asks it, of a session on each route (no
        // history yet: nothing for Claude Code to start from).
        let dir = tempfile::tempdir().unwrap();
        let on = |tools: Option<&str>| {
            let mut provider = serde_json::json!({"models": {"haiku": {}}});
            if let Some(t) = tools {
                provider["settings"] = serde_json::json!({"tools": t});
            }
            let config: telchar_core::config::Config = serde_json::from_value(serde_json::json!({
                "model": "claude-agent/haiku", "snapshots": false,
                "providers": {"claude-agent": provider},
            }))
            .unwrap();
            let loaded = telchar_core::config::Loaded {
                config,
                files: vec![],
                root: dir.path().to_path_buf(),
                ..Default::default()
            };
            telchar_core::session::Session::new(
                &loaded,
                dir.path().to_path_buf(),
                telchar_core::session::Options {
                    agent: None,
                    model: None,
                    resume: None,
                    title: Some("t".into()),
                    parent: None,
                    id: None,
                    questioner: None,
                    mcp: None,
                },
                std::sync::Arc::new(telchar_core::permission::Fixed(
                    telchar_core::permission::Reply::Once(None),
                )),
                None,
            )
            .unwrap()
        };
        assert!(!compact_possible(Some(&on(None))), "Claude Code's tools");
        assert!(compact_possible(Some(&on(Some("telchar")))), "Telchar's");
        assert!(compact_possible(None));
    }

    /// D119: phones reload after `/compact` only when the history changed:
    /// not after Claude Code compacted its own context, but after
    /// Telchar's summary (its route, or the fallback when Claude Code
    /// hadn't seen the history).
    #[test]
    fn phones_reload_only_when_compact_rewrote_the_history() {
        assert!(!compact_rewrote(true, true));
        assert!(compact_rewrote(true, false), "the fallback");
        assert!(compact_rewrote(false, false));
    }

    #[test]
    fn a_history_change_asks_only_when_it_would_stop_something() {
        assert_eq!(history_slash("undo"), Some(History::Undo));
        assert_eq!(history_slash("redo"), Some(History::Redo));
        assert_eq!(history_slash("compact"), Some(History::Compact));
        assert_eq!(history_slash("fork"), None);
        assert!(history_asks(2, false, true));
        assert!(history_asks(0, true, true), "a report's turn to come");
        assert!(!history_asks(0, false, true), "nothing to stop: applied");
        assert!(
            !history_asks(3, true, false),
            "nothing to undo: no question"
        );
        assert!(still_applies("ses_1", "ses_1", false));
        assert!(!still_applies("ses_1", "ses_2", false), "another tab");
        assert!(!still_applies("ses_1", "ses_1", true), "a turn began");
    }

    /// The question for a report's turn still to come, and for a typed
    /// prompt that compacts first (the maintainer, 2026-12-07).
    #[test]
    fn a_report_and_a_compacting_prompt_are_asked_about() {
        let undo = Restart::History {
            change: History::Undo,
            session: "ses_1".into(),
        };
        assert_eq!(
            restart_question(0, &undo),
            "This restarts Claude Code, which cuts short its report on a finished background agent. Undo anyway?"
        );
        let prompt = Restart::Prompt(Box::new(HeldPrompt {
            session: "ses_1".into(),
            shown: "go on".into(),
            text: "go on".into(),
            media: vec![],
            attachments: vec![],
        }));
        assert_eq!(
            restart_question(2, &prompt),
            "This compacts and restarts Claude Code, which stops 2 background agents. Send anyway?"
        );
    }

    /// An agent's description, which Claude Code's model wrote, can't
    /// break the question or the notice: controls are shown escaped and
    /// newlines become spaces.
    #[test]
    fn a_hostile_description_stays_on_one_line() {
        let evil = "Review\n\x1b[2Jthe\rparser";
        for s in [
            stop_question(evil),
            stopped_notice(evil, &Ok(AgentStop::Stopped)),
            stopped_notice(evil, &Ok(AgentStop::Ended)),
            stopped_notice(evil, &Err("gone".into())),
        ] {
            assert!(
                !s.contains('\n') && !s.contains('\r') && !s.contains('\x1b'),
                "{s:?}"
            );
        }
        assert_eq!(
            stopped_notice("Lint", &Ok(AgentStop::Stopped)),
            "Stopped background agent \"Lint\""
        );
        assert!(stopped_notice("Lint", &Err("no process".into())).contains("no process"));
    }
}
