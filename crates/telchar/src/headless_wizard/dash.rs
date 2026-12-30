//! The `telchar headless` dashboard (D101): the agents on this machine,
//! each with whether it runs, its model, where it works (its default
//! repository and how many more, D110, with a warning for one that's gone
//! or no longer passes the checks), how it signs, and how many of its
//! requests run and wait (`2 running · 1 queued`, from its peer entry on
//! the local bus). Enter changes one
//! (the wizard, with its answers), `r` changes its repositories (the
//! wizard's repositories screen, then the review), `n` makes one, `s`
//! starts or stops one, `t` puts it on tailbus too, once the user says
//! yes to who may then send it work (#426), or takes it off (D126: its
//! answers and service file rewritten, the service restarted when it
//! runs), `l` shows its log, `u` removes one (its service;
//! its folder too only when the user says so, pruning every listed
//! repository's worktrees), `R` refreshes.
//!
//! What it does to the system goes through [`Sys`]; [`Agents`] is the real
//! one, over an agents' folder, a service folder and a service manager
//! [`Runner`], so tests use temporary folders and a runner that records.

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ratatui::Frame;
use std::path::PathBuf;
use telchar_core::agent_service::{self, Places, Runner};
use telchar_core::agents::{self, Layout, Signing, UserDirs};

/// An agent as the dashboard shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentRow {
    pub name: String,
    pub installed: bool,
    pub running: bool,
    /// `provider/model#effort`, or Telchar's default.
    pub model: String,
    /// Where it works: its default repository and how many more
    /// (`repo-a +2`), or `workspace`.
    pub folder: String,
    /// Its repositories that are gone (`repo-c missing`) or no longer pass
    /// the checks: it still runs, and refuses requests for them.
    pub warnings: Vec<String>,
    /// "unsigned, you sign", or its key's fingerprint.
    pub signing: String,
    /// Its requests running and waiting now, as its peer entry on the
    /// local bus says (D110): a count without its limit.
    pub requests: (u32, u32),
    /// Also on tailbus (D126).
    pub tailbus: bool,
    /// Whether a running agent on tailbus got on it, as it said (#426):
    /// `None` until it says.
    pub tailbus_status: Option<agents::TailbusStatus>,
    /// What last went wrong, as the agent said (#451): a request whose
    /// turn failed (a model its provider refuses, say), or why it stopped.
    pub failure: Option<agents::Failure>,
    /// Why its answers couldn't be read.
    pub error: Option<String>,
}

/// What the dashboard does to the system.
pub trait Sys {
    fn rows(&self) -> Vec<AgentRow>;
    /// Start it (installing its service when it has none).
    fn start(&mut self, name: &str) -> Result<(), String>;
    fn stop(&mut self, name: &str) -> Result<(), String>;
    /// Its log's tail.
    fn log(&self, name: &str) -> String;
    /// Remove its service, and its folder when `folder`.
    fn remove(&mut self, name: &str, folder: bool) -> Result<(), String>;
    /// Put it on tailbus too, or take it off (D126): its answers saved,
    /// its service file rewritten, and the service restarted when it
    /// runs. `Err` says why not: tailbus isn't running here, or a live
    /// tailbus session holds its name. Put on, what to do about tailbus's
    /// handoff limit, unless it's exempt already
    /// ([`telchar_core::tailbus_peer::Here::exempt_advice`], #505).
    fn set_tailbus(&mut self, name: &str, on: bool) -> Result<Option<String>, String>;
}

/// The agents in `root`, with their services in `places`.
pub struct Agents<'a> {
    pub root: PathBuf,
    pub places: Places,
    pub runner: &'a dyn Runner,
    pub user_dirs: UserDirs,
    /// The home folders a repository may not be (or be above).
    pub homes: Vec<PathBuf>,
    /// The running agents' requests (running, queued) by name: from the
    /// local bus ([`bus_requests`]), or a test's.
    pub requests: fn() -> std::collections::HashMap<String, (u32, u32)>,
    /// tailbus on this machine (D126): [`telchar_core::tailbus_peer::here`],
    /// or a test's.
    pub tailbus: fn() -> Option<telchar_core::tailbus_peer::Here>,
}

/// The headless agents' requests running and waiting, by name, from their
/// peer entries on the local bus (D110): looked at as an observer, never
/// starting a broker; nothing when none runs.
pub fn bus_requests() -> std::collections::HashMap<String, (u32, u32)> {
    use telchar_core::bus::{self, client, protocol};
    let look = async {
        let b = bus::Bus::join(
            protocol::Member {
                role: protocol::Role::Observer,
                session: client::transient_id("observer"),
                name: None,
                title: None,
                project: String::new(),
                agent: String::new(),
                model: String::new(),
                pid: std::process::id(),
                busy: false,
                accepts: false,
                kind: None,
                repositories: Vec::new(),
                running: 0,
                queued: 0,
            },
            client::Options {
                start: false,
                reconnect: false,
                ..Default::default()
            },
        );
        if !matches!(
            // Looked at every two seconds: a broker that's there answers
            // at once.
            b.ready(std::time::Duration::from_millis(200)).await,
            bus::Joined::On(_)
        ) {
            return Default::default();
        }
        b.peers()
            .await
            .unwrap_or_default()
            .into_iter()
            .filter(|p| p.kind == Some(bus::SessionKind::Headless))
            .map(|p| (p.name, (p.running, p.queued)))
            .collect()
    };
    match tokio::runtime::Handle::try_current() {
        Ok(h) => tokio::task::block_in_place(|| h.block_on(look)),
        Err(_) => Default::default(),
    }
}

/// A running agent's requests as its row shows them, in Claude Code's
/// agent view states (https://code.claude.com/docs/en/agent-view):
/// `working · 2 running · 1 queued`, or `idle` when none run.
pub fn requests_shown((running, queued): (u32, u32)) -> String {
    if running == 0 && queued == 0 {
        return "idle".into();
    }
    let mut parts = vec!["working".to_string()];
    if running > 0 {
        parts.push(format!("{running} running"));
    }
    if queued > 0 {
        parts.push(format!("{queued} queued"));
    }
    parts.join(" · ")
}

/// The most of an agent's reason for not being on tailbus its row shows;
/// its log has all of it.
pub const REASON_CHARS: usize = 200;

/// An agent on tailbus as its row shows it (#426): whether a running one
/// got on, as it said, and why not, or that tailbus paused it (#505); a
/// stopped one joins when it starts.
pub fn tailbus_shown(r: &AgentRow) -> String {
    match (&r.tailbus_status, r.running) {
        (_, false) => "tailbus when it runs".into(),
        (None, true) => "joining tailbus…".into(),
        (Some(agents::TailbusStatus::On), true) => "on tailbus".into(),
        // Its log says what ends it, with the setting (#505).
        (Some(agents::TailbusStatus::Paused), true) => {
            "on tailbus, paused by tailbus's handoff limit (l: its log says what ends it)".into()
        }
        (Some(agents::TailbusStatus::Off { reason }), true) => {
            let one_line = reason.replace(['\n', '\t'], " ");
            let mut shown: String = one_line.chars().take(REASON_CHARS).collect();
            if one_line.chars().count() > REASON_CHARS {
                shown.push('…');
            }
            format!("not on tailbus: {}", crate::render::safe(&shown))
        }
    }
}

/// What last went wrong for an agent, as its row shows it (#451): on one
/// line, cut short (its log has all of it).
pub fn failure_shown(f: &agents::Failure) -> String {
    let (what, reason) = match f {
        agents::Failure::Request { reason } => ("a request failed", reason),
        agents::Failure::Stopped { reason } => ("it stopped", reason),
    };
    let one_line = reason.replace(['\n', '\t', '\r'], " ");
    let mut shown: String = one_line.chars().take(REASON_CHARS).collect();
    if one_line.chars().count() > REASON_CHARS {
        shown.push('…');
    }
    format!("{what}: {} (l shows its log)", crate::render::safe(&shown))
}

/// Where agent `a` works, as its row shows it: its default repository and
/// how many more, or `workspace`.
pub fn works_in(a: &agents::Answers) -> String {
    match a.default_repo() {
        Some(d) if a.repositories.len() > 1 => {
            format!("{} +{}", d.name, a.repositories.len() - 1)
        }
        Some(d) => d.name.clone(),
        None => "workspace".into(),
    }
}

/// The lines of an agent's log the dashboard shows.
pub const LOG_LINES: usize = 2000;

impl Sys for Agents<'_> {
    fn rows(&self) -> Vec<AgentRow> {
        let mut rows: Vec<AgentRow> = agents::list(&self.root)
            .into_iter()
            .map(|name| {
                let st = agent_service::status(&self.places, &name, self.runner);
                let mut row = AgentRow {
                    name: name.clone(),
                    installed: st.installed,
                    running: st.running,
                    model: String::new(),
                    folder: String::new(),
                    warnings: Vec::new(),
                    signing: String::new(),
                    requests: (0, 0),
                    tailbus: false,
                    tailbus_status: None,
                    failure: Layout::new(&self.root, &name)
                        .ok()
                        .and_then(|l| agents::read_failure(&l.last_failure())),
                    error: None,
                };
                match agents::load(&self.root, &name) {
                    Ok(a) => {
                        row.model = a.model_spec().unwrap_or_else(|| "Telchar's default".into());
                        row.folder = works_in(&a);
                        row.tailbus = a.tailbus;
                        // What it said when it started; a stopped one's
                        // is old news.
                        if a.tailbus && st.running {
                            row.tailbus_status = Layout::new(&self.root, &name)
                                .ok()
                                .and_then(|l| agents::read_tailbus_status(&l.tailbus_status()));
                        }
                        row.warnings = a
                            .repositories
                            .iter()
                            .filter_map(|r| agents::repository_problem(r, &self.root, &self.homes))
                            .collect();
                        row.signing = match &a.signing {
                            Signing::User { .. } => "unsigned, you sign".into(),
                            Signing::Agent { subkey } => subkey.clone(),
                        };
                    }
                    Err(e) => row.error = Some(e),
                }
                row
            })
            .collect();
        // How many requests run and wait: asked of the bus only when an
        // agent runs.
        if rows.iter().any(|r| r.running) {
            let loads = (self.requests)();
            for r in rows.iter_mut().filter(|r| r.running) {
                r.requests = loads.get(&r.name).copied().unwrap_or_default();
            }
        }
        rows
    }

    fn start(&mut self, name: &str) -> Result<(), String> {
        // It says again whether it got on tailbus (#426), and what goes
        // wrong (#451).
        if let Ok(l) = Layout::new(&self.root, name) {
            agents::clear_tailbus_status(&l.tailbus_status());
            agents::clear_failure(&l.last_failure());
        }
        if self.places.file(name).is_file() {
            return agent_service::start(&self.places, name, self.runner);
        }
        let a = agents::load(&self.root, name)?;
        let layout = Layout::new(&self.root, name)?;
        let spec = agent_service::Spec::for_agent(&a, &layout, self.user_dirs.clone())?;
        agent_service::install(&self.places, &spec, self.runner).map(|_| ())
    }

    fn stop(&mut self, name: &str) -> Result<(), String> {
        agent_service::stop(&self.places, name, self.runner)
    }

    fn log(&self, name: &str) -> String {
        match Layout::new(&self.root, name) {
            Ok(l) => super::save::log_tail(&l.log(), LOG_LINES),
            Err(e) => e,
        }
    }

    fn set_tailbus(&mut self, name: &str, on: bool) -> Result<Option<String>, String> {
        let layout = Layout::new(&self.root, name)?;
        let mut a = agents::load(&self.root, name)?;
        if a.tailbus == on {
            return Ok(None);
        }
        let mut advice = None;
        if on {
            let here = (self.tailbus)().ok_or(
                "tailbus isn't running here: start its daemon (tailbus service), then try again",
            )?;
            if here.taken(name) {
                return Err(format!(
                    "{} is taken: a live tailbus session on this machine holds that name",
                    here.address(name)
                ));
            }
            advice = here.exempt_advice(name);
        }
        a.tailbus = on;
        agents::save_answers(&layout, &a)?;
        // It says again whether it got on (#426), and what goes wrong
        // once it restarts (#451).
        agents::clear_tailbus_status(&layout.tailbus_status());
        agents::clear_failure(&layout.last_failure());
        let st = agent_service::status(&self.places, name, self.runner);
        if st.installed {
            let spec = agent_service::Spec::for_agent(&a, &layout, self.user_dirs.clone())?;
            agent_service::rewrite(&self.places, &spec, self.runner, st.running)?;
        }
        Ok(advice)
    }

    fn remove(&mut self, name: &str, folder: bool) -> Result<(), String> {
        let layout = Layout::new(&self.root, name)?;
        agent_service::uninstall(&self.places, name, self.runner)?;
        // A wizard's draft of its answers goes with it (#404).
        super::draft::remove(&self.root, name);
        if !folder {
            return Ok(());
        }
        let dir = layout.dir();
        let m = std::fs::symlink_metadata(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        if !m.is_dir() {
            return Err(format!(
                "{} isn't a folder; Telchar leaves it alone",
                dir.display()
            ));
        }
        let repos: Vec<PathBuf> = agents::load(&self.root, name)
            .map(|a| a.repositories.into_iter().map(|r| r.path).collect())
            .unwrap_or_default();
        std::fs::remove_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        // Its worktrees went with its folder: each repository forgets them.
        for r in repos {
            let _ = telchar_core::git::command(&r)
                .args(["worktree", "prune"])
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status();
        }
        Ok(())
    }
}

/// What the keys go to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Mode {
    Normal,
    /// Asking whether to remove this agent.
    Remove(String),
    /// Asking whether to put this agent on tailbus (#426).
    TailbusOn(String),
    /// Its log, scrolled up this many lines from the end.
    Log {
        name: String,
        text: String,
        scroll: usize,
    },
}

/// What the terminal loop should do after a key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    None,
    Quit,
    /// The wizard for a new agent.
    New,
    /// The wizard for this agent.
    Edit(String),
    /// The wizard's repositories screen for this agent, then its review.
    Repos(String),
    /// Put this agent on tailbus (`true`) or take it off
    /// ([`Dash::tailbus`]), once "Checking tailbus…" is shown.
    Tailbus(String, bool),
}

pub struct Dash {
    pub rows: Vec<AgentRow>,
    pub cursor: usize,
    pub mode: Mode,
    pub note: String,
    /// The log view's height, for paging.
    pub page: usize,
}

impl Dash {
    pub fn new(sys: &dyn Sys) -> Dash {
        Dash {
            rows: sys.rows(),
            cursor: 0,
            mode: Mode::Normal,
            note: String::new(),
            page: 20,
        }
    }

    pub fn refresh(&mut self, sys: &dyn Sys) {
        self.rows = sys.rows();
        self.cursor = self.cursor.min(self.rows.len().saturating_sub(1));
        if let Mode::Log { name, text, .. } = &mut self.mode {
            *text = sys.log(name);
        }
    }

    /// The agent `name`'s row, chosen.
    pub fn select(&mut self, name: &str) {
        if let Some(i) = self.rows.iter().position(|r| r.name == name) {
            self.cursor = i;
        }
    }

    fn current(&self) -> Option<&AgentRow> {
        self.rows.get(self.cursor)
    }

    pub fn key(&mut self, k: KeyEvent, sys: &mut dyn Sys) -> Action {
        if k.modifiers.contains(KeyModifiers::CONTROL) && k.code == KeyCode::Char('c') {
            return Action::Quit;
        }
        match std::mem::replace(&mut self.mode, Mode::Normal) {
            Mode::Normal => self.normal(k, sys),
            Mode::Remove(name) => {
                self.removing(name, k, sys);
                Action::None
            }
            Mode::TailbusOn(name) => self.tailbus_on(name, k),
            Mode::Log { name, text, scroll } => {
                self.log_key(name, text, scroll, k, sys);
                Action::None
            }
        }
    }

    fn normal(&mut self, k: KeyEvent, sys: &mut dyn Sys) -> Action {
        use KeyCode::*;
        match k.code {
            Char('q') | Esc => return Action::Quit,
            Up | Char('k') => self.cursor = self.cursor.saturating_sub(1),
            Down | Char('j') => {
                self.cursor = (self.cursor + 1).min(self.rows.len().saturating_sub(1))
            }
            Char('n') => return Action::New,
            Char('R') => {
                self.refresh(sys);
                self.note.clear();
            }
            Enter | Char('r') => {
                if let Some(r) = self.current() {
                    if let Some(e) = &r.error {
                        self.note = format!("{} can't be changed: {e}", r.name);
                    } else if k.code == Enter {
                        return Action::Edit(r.name.clone());
                    } else {
                        return Action::Repos(r.name.clone());
                    }
                }
            }
            Char('s') => {
                if let Some(r) = self.current().cloned() {
                    self.note = if r.running {
                        match sys.stop(&r.name) {
                            // Claude Code's background agents can't outlive
                            // the service's process (D109).
                            Ok(()) => format!(
                                "Stopped {}, and any background agents it was running.",
                                r.name
                            ),
                            Err(e) => format!("Couldn't stop {}: {e}", r.name),
                        }
                    } else {
                        match sys.start(&r.name) {
                            Ok(()) => format!("Started {}.", r.name),
                            Err(e) => format!("Couldn't start {}: {e}", r.name),
                        }
                    };
                    self.refresh(sys);
                }
            }
            Char('t') => {
                if let Some(r) = self.current().cloned() {
                    if let Some(e) = &r.error {
                        self.note = format!("{} can't be changed: {e}", r.name);
                    } else if !r.tailbus {
                        // On widens who may send it work: asked first,
                        // no by default (#426).
                        self.note.clear();
                        self.mode = Mode::TailbusOn(r.name);
                    } else {
                        // Off needs no asking. Looking for tailbus takes a
                        // moment: the loop says so first, then calls
                        // [`Dash::tailbus`].
                        self.note = "Checking tailbus…".into();
                        return Action::Tailbus(r.name, false);
                    }
                }
            }
            Char('l') => {
                if let Some(r) = self.current() {
                    self.mode = Mode::Log {
                        name: r.name.clone(),
                        text: sys.log(&r.name),
                        scroll: 0,
                    };
                }
            }
            Char('u') => {
                if let Some(r) = self.current() {
                    self.mode = Mode::Remove(r.name.clone());
                }
            }
            _ => {}
        }
        Action::None
    }

    /// The answer to "Put NAME on tailbus?": `y` goes on, anything else
    /// (`n`, Esc, Enter) leaves it off.
    fn tailbus_on(&mut self, name: String, k: KeyEvent) -> Action {
        match k.code {
            KeyCode::Char('y') | KeyCode::Char('Y') => {
                self.note = "Checking tailbus…".into();
                Action::Tailbus(name, true)
            }
            KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc | KeyCode::Enter => {
                self.note = format!("{name} stays off tailbus.");
                Action::None
            }
            _ => {
                self.mode = Mode::TailbusOn(name);
                Action::None
            }
        }
    }

    /// Put agent `name` on tailbus too (`on`), or take it off (D126), and
    /// say how it went: what was asked for, whatever its row says by now.
    pub fn tailbus(&mut self, name: &str, on: bool, sys: &mut dyn Sys) {
        let Some(r) = self.rows.iter().find(|r| r.name == name).cloned() else {
            return;
        };
        self.note = match sys.set_tailbus(&r.name, on) {
            // Whether it got on, it says when it starts: its row shows it
            // (#426). Then what to do about tailbus's handoff limit (#505).
            Ok(advice) if on => format!(
                "{} joins tailbus too{}: its row shows whether it got on.{}",
                r.name,
                if r.running {
                    ", restarted"
                } else {
                    " when it starts"
                },
                advice.map(|a| format!(" {a}")).unwrap_or_default()
            ),
            Ok(_) => format!(
                "{} is off tailbus{}: the local bus only.",
                r.name,
                if r.running { ", restarted" } else { "" }
            ),
            Err(e) => format!("Couldn't change {}: {e}", r.name),
        };
        self.refresh(sys);
    }

    fn removing(&mut self, name: String, k: KeyEvent, sys: &mut dyn Sys) {
        let folder = match k.code {
            KeyCode::Char('y') | KeyCode::Char('Y') => false,
            KeyCode::Char('d') | KeyCode::Char('D') => true,
            KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc | KeyCode::Enter => {
                self.note = format!("{name} wasn't removed.");
                return;
            }
            _ => {
                self.mode = Mode::Remove(name);
                return;
            }
        };
        self.note = match sys.remove(&name, folder) {
            Ok(()) if folder => format!("Removed {name}, its service and its folder."),
            Ok(()) => format!(
                "Removed {name}'s service; its folder is kept (telchar headless {name} sets it up again)."
            ),
            Err(e) => format!("Couldn't remove {name}: {e}"),
        };
        self.refresh(sys);
    }

    fn log_key(
        &mut self,
        name: String,
        text: String,
        mut scroll: usize,
        k: KeyEvent,
        sys: &dyn Sys,
    ) {
        let total = text.lines().count();
        let max = total.saturating_sub(self.page);
        match k.code {
            KeyCode::Esc | KeyCode::Char('q') => return,
            KeyCode::Up | KeyCode::Char('k') => scroll = (scroll + 1).min(max),
            KeyCode::Down | KeyCode::Char('j') => scroll = scroll.saturating_sub(1),
            KeyCode::PageUp => scroll = (scroll + self.page).min(max),
            KeyCode::PageDown => scroll = scroll.saturating_sub(self.page),
            KeyCode::Home | KeyCode::Char('g') => scroll = max,
            KeyCode::End | KeyCode::Char('G') => scroll = 0,
            KeyCode::Char('r') => {
                let text = sys.log(&name);
                self.mode = Mode::Log { name, text, scroll };
                return;
            }
            _ => {}
        }
        self.mode = Mode::Log { name, text, scroll };
    }

    /// The log lines shown, for `height` rows.
    pub fn log_window(text: &str, scroll: usize, height: usize) -> Vec<String> {
        let all: Vec<&str> = text.lines().collect();
        let end = all.len().saturating_sub(scroll);
        let start = end.saturating_sub(height);
        all[start..end].iter().map(|s| s.to_string()).collect()
    }

    pub fn lines(&self, height: usize) -> Vec<Line<'static>> {
        let bold = Style::default().add_modifier(Modifier::BOLD);
        let dim = Style::default().add_modifier(Modifier::DIM);
        let rev = Style::default().add_modifier(Modifier::REVERSED);
        let mut out: Vec<Line<'static>> = Vec::new();
        if let Mode::Log { name, text, scroll } = &self.mode {
            out.push(Line::from(vec![
                Span::styled(format!("{name}'s log"), bold),
                Span::styled("  (agent.log)", dim),
            ]));
            let h = height.saturating_sub(3).max(1);
            let shown = Dash::log_window(text, *scroll, h);
            if shown.is_empty() {
                out.push(Line::styled("(empty)".to_string(), dim));
            }
            for l in shown {
                out.push(Line::from(crate::render::safe(&l)));
            }
            out.push(Line::styled(
                "↑↓ PgUp PgDn scroll  g top  G end  r reload  Esc back".to_string(),
                dim,
            ));
            return out;
        }
        out.push(Line::from(vec![
            Span::styled("Telchar headless", bold),
            Span::styled("  the headless agents on this machine", dim),
        ]));
        out.push(Line::from(""));
        if self.rows.is_empty() {
            out.push(Line::from("No agents yet: n makes one."));
        } else {
            out.push(Line::styled(
                format!(
                    "  {:<20}{:<10}{:<36}{:<34}{}",
                    "NAME", "STATE", "MODEL", "WORKS IN", "SIGNING"
                ),
                dim,
            ));
        }
        for (i, r) in self.rows.iter().enumerate() {
            let state = match (r.installed, r.running) {
                (_, true) => "running",
                (true, false) => "stopped",
                (false, false) => "no service",
            };
            let mut s = match &r.error {
                Some(e) => format!("  {:<20}{state:<10}{e}", r.name),
                None => format!(
                    "  {:<20}{state:<10}{:<36}{:<34}{}",
                    r.name, r.model, r.folder, r.signing
                ),
            };
            if r.running && r.error.is_none() {
                s.push_str(&format!("  {}", requests_shown(r.requests)));
            }
            if r.tailbus {
                s.push_str(&format!("  · {}", tailbus_shown(r)));
            }
            if !r.warnings.is_empty() {
                s.push_str(&format!("  ! {}", r.warnings.join("; ")));
            }
            if let Some(f) = &r.failure {
                s.push_str(&format!("  ! {}", failure_shown(f)));
            }
            out.push(if i == self.cursor && self.mode == Mode::Normal {
                Line::styled(s, rev)
            } else {
                Line::from(s)
            });
        }
        out.push(Line::from(""));
        if !self.note.is_empty() {
            out.push(Line::from(self.note.clone()));
        }
        match &self.mode {
            Mode::TailbusOn(name) => out.push(Line::styled(
                format!(
                    "Put {name} on tailbus too? Then {}  y: yes  n: no (the default)",
                    super::wizard::TAILBUS_RISK
                ),
                bold,
            )),
            Mode::Remove(name) => out.push(Line::styled(
                format!(
                    "Remove {name}? y: remove its service, keep its folder  d: remove its folder too (its keys, sessions and worktrees)  n: no"
                ),
                bold,
            )),
            _ => out.push(Line::styled(
                "↑↓ move  Enter change  r repositories  n new  s start/stop  t tailbus on/off  l log  u remove  R refresh  q quit".to_string(),
                dim,
            )),
        }
        out
    }

    pub fn draw(&self, f: &mut Frame) {
        let area = f.area();
        let p = Paragraph::new(self.lines(area.height as usize))
            .wrap(ratatui::widgets::Wrap { trim: false });
        f.render_widget(p, area);
    }
}

#[cfg(test)]
#[path = "dash_tests.rs"]
pub(crate) mod tests;
