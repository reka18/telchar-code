//! `telchar --headless --name NAME` (D91, D101): one long-lived session
//! with no terminal and no UI, on the local bus under `NAME`. `telchar
//! headless` sets it up and its service runs it. It never joins tailbus:
//! `TAILBUS_AGENT` is taken out of its environment at startup, so neither
//! it nor anything it starts sees it, and tailbus's MCP client isn't
//! started. (A tailbus MCP server configured by hand is left alone.)
//!
//! - It stops (exit 1) if a running session already holds the name,
//!   saying which.
//! - It continues the newest session that ran under the name, unless
//!   `--session` picks one, so its context carries over a restart.
//! - It's on the local bus whatever `"bus"` or `TELCHAR_BUS` say: that's
//!   the only way to reach it.
//! - It serves only the user's foreground sessions on this machine
//!   (D101): interactive ones, and background ones the phone host runs. A
//!   request from anything else (another headless agent, a `telchar run`,
//!   a session that doesn't say what it is) is refused with the reason,
//!   and never starts a turn.
//! - Each request is answered. An agent with no repositories runs them one
//!   at a time; one with repositories (D110, stage 3) runs up to its
//!   limit at once (`parallel`, default 4), each in its own task,
//!   worktree, session and asks, and the rest wait their turn in the order
//!   they came, each sender told its place. Its peer entry says `working`
//!   while anything runs (`idle` otherwise), with how many run and wait
//!   (`2 running`, `1 queued`), as Claude Code's agent view does.
//! - A `telchar headless` agent with repositories (D110) lists them on
//!   its peer entry, and serves each request in a git worktree of the one
//!   the request names in `repo` (its default when none), made by Telchar
//!   under `worktrees/<repo>/<task>` before the turn and removed after it
//!   when it's left clean. The repository is checked first: one the agent
//!   doesn't list, or that changed since it was added, is refused with
//!   the list, before any turn or worktree. A progress note tells the
//!   sender where it runs; the turn writes only that worktree and the
//!   repository's `.git`, each checked again at every command, and runs
//!   in the repository's own session.
//! - What would ask (a permission, a question) asks the session whose
//!   request it's serving, over the local bus, and waits for its user's
//!   answer ([`telchar_core::bus::ask`]): until it comes, the sender
//!   cancels or leaves the bus, the agent stops, or `remote.prompt_timeout`
//!   passes, refusing on anything but an answer. With `auto` (a `telchar
//!   headless` agent's asks setting) a permission no rule denies is
//!   approved instead, with no checks; questions still go to the sender.
//!   With `auto-mode` (`--permission-mode auto`, D113) auto mode's
//!   classifier decides instead: a block isn't run and the turn carries
//!   on, and once auto mode pauses after too many blocks the sender is
//!   asked. In a turn no request started, what would ask is refused.
//! - A request its sender calls off (`cancel`) is dropped if it's still
//!   waiting, or its turn stops where it is (nothing it did is undone, and
//!   nothing is answered), withdrawing an open ask. Other requests go on.
//! - It prints one line per message to stderr (the service's log), and
//!   exits on SIGTERM or Ctrl-C, answering every request it was serving
//!   (its worktree kept or removed as usual) within a minute; one still
//!   waiting stays in the bus's mailbox and runs when it's back.

use anyhow::Result;
use std::path::PathBuf;
use std::sync::Arc;
use telchar_core::agent_requests;
use telchar_core::bus::{self, client, Kind as BusKind, SessionKind};
use telchar_core::config;
use telchar_core::permission::{Fixed, Reply, Request};
use telchar_core::relayed;
use telchar_core::session::{Options, Session, Sink};

/// The session meta key a headless session's name is kept under. Its
/// value is the name D91 took from tailbus, so an agent keeps its session
/// when it moves to `--name` with the same name.
pub(crate) const META: &str = agent_requests::AGENT_META;

/// What a request in progress is told when the agent shuts down.
const SHUTTING_DOWN: &str =
    "The agent was shut down before it finished this request. Send it again once it's back.";

/// What a permission that would ask is answered with: nobody is there.
const REFUSAL: &str = "This is a headless agent: nobody here can approve this request, so it's refused. Do without it, or say in your answer what you couldn't do.";

/// `telchar --headless`'s options.
pub(crate) struct Opts {
    /// The agent's name on the local bus (`--name`, a valid bus name).
    pub name: String,
    pub session: Option<String>,
    pub model: Option<String>,
    pub agent: Option<String>,
    pub any_folder: bool,
    /// Approve every permission request no rule denies, instead of asking
    /// (a `telchar headless` agent whose asks are `auto`): no checks.
    pub auto: bool,
    /// Auto mode (D113, `--permission-mode auto`, an agent whose asks are
    /// `auto-mode`): a classifier model decides what the rules would ask;
    /// a block isn't run and the turn carries on; once auto mode pauses
    /// after too many blocks, the sender is asked, as any ask is.
    pub auto_mode: bool,
    /// `XDG_STATE_HOME` for a broker it starts: a `telchar headless`
    /// agent's `HOME` is its own, and the mailbox stays the user's.
    pub state_home: Option<PathBuf>,
    /// A `telchar headless` agent's repositories (D110), when it has any:
    /// each request then works in a worktree of the one it names.
    pub repos: Option<RepoAgent>,
}

/// A `telchar headless` agent with repositories (D110), as `telchar
/// __agent` runs it.
pub(crate) struct RepoAgent {
    /// Its saved answers: the list, the default.
    pub answers: telchar_core::agents::Answers,
    /// The agents' folder (the user's).
    pub root: PathBuf,
    /// The user's home folders, found before `HOME` became the agent's: a
    /// listed folder may not be one, or above one.
    pub homes: Vec<PathBuf>,
}

impl RepoAgent {
    /// The home folders a repository is checked against: the user's, and
    /// this process's.
    fn homes(&self) -> Vec<PathBuf> {
        let mut out = self.homes.clone();
        for h in telchar_core::folder::homes() {
            if !out.contains(&h) {
                out.push(h);
            }
        }
        out
    }

    /// The user's home, to show paths with `~`.
    fn home(&self) -> Option<&std::path::Path> {
        self.homes.first().map(PathBuf::as_path)
    }
}

/// What a request from anything but a foreground session gets.
pub(crate) fn refusal(name: &str, from: &str, kind: Option<SessionKind>) -> String {
    format!(
        "Refused: the headless agent {name} answers only your foreground Telchar sessions on this machine (interactive, or background sessions the phone started), and {from} is {}.",
        match kind {
            Some(k) => format!("a {} session", k.as_str()),
            None => "not a session that says it's a foreground one".to_string(),
        }
    )
}

/// Whether a request from a sender of `kind` is served (D101): the
/// user's foreground sessions, interactive or phone-started background
/// ones (the maintainer, 2026-12-04).
pub(crate) fn serves(kind: Option<SessionKind>) -> bool {
    matches!(
        kind,
        Some(SessionKind::Interactive | SessionKind::Background)
    )
}

/// Take `TAILBUS_AGENT` out of this process's environment when it runs
/// `--headless`, so no tool, MCP server or child it starts sees it (D101).
/// Call it before any other thread starts: changing the environment races
/// with threads reading it.
pub(crate) fn drop_tailbus_agent() {
    if headless_args(std::env::args_os().skip(1)) {
        std::env::remove_var(telchar_core::tailbus_peer::AGENT_ENV);
    }
}

/// Whether `args` (without the program) run `--headless`: the flag before
/// any `--`.
fn headless_args(args: impl Iterator<Item = std::ffi::OsString>) -> bool {
    args.take_while(|a| a != "--").any(|a| a == "--headless")
}

/// What the log says when auto mode was asked for and isn't available.
pub(crate) fn auto_mode_refused(why: &str) -> String {
    format!("not in auto mode, so what would ask goes to the sender: {why}")
}

/// A turn's output: nothing is shown, but auto mode's blocks and pauses
/// go to the log (D113).
struct Quiet;

impl Sink for Quiet {
    fn text(&mut self, _delta: &str) {}
    fn auto_notice(&mut self, n: &telchar_core::auto_mode::Notice) {
        log(&n.text);
    }
}

fn log(line: impl AsRef<str>) {
    eprintln!("telchar: {}", crate::render::safe(line.as_ref()));
}

/// How a session of the agent is opened: the same settings for its one
/// session, or (with repositories) each request's.
struct Opener {
    name: String,
    agent: Option<String>,
    model: Option<String>,
    auto: bool,
    auto_mode: bool,
    asks: Arc<bus::ask::Asks>,
    mcp: Arc<telchar_core::mcp::Mcp>,
}

impl Opener {
    /// The session in `cwd` with `loaded`'s config, continuing `resume`
    /// (or taking `id` when it's stored), titled `title`, asking with
    /// `asks` (the agent's, or a request's own).
    fn open(
        &self,
        asks: &Arc<bus::ask::Asks>,
        loaded: &config::Loaded,
        cwd: PathBuf,
        resume: Option<String>,
        id: Option<String>,
        title: String,
    ) -> Result<Session> {
        let mut s = Session::new(
            loaded,
            cwd,
            Options {
                agent: self.agent.clone(),
                model: self.model.clone(),
                resume,
                title: Some(title),
                parent: None,
                id,
                questioner: Some(asks.clone()),
                mcp: Some(self.mcp.clone()),
            },
            if self.auto {
                Arc::new(Fixed(Reply::Once(None)))
            } else {
                asks.clone()
            },
            Some(crate::cli::open_store()?),
        )?;
        // Auto mode (D113): without a classifier model it stays in Build,
        // asking the sender, and the log says why.
        if self.auto_mode {
            if let Err(why) = s.set_permission_mode(Some(telchar_core::permission_mode::Mode::Auto))
            {
                log(auto_mode_refused(&why));
            }
        }
        // Never on tailbus, whatever `TAILBUS_AGENT` says (D101).
        s.set_tailbus_server(None);
        // Nobody attends it: a missing Claude Code says where to set it up.
        s.set_unattended(true);
        // A grant for the session that a secret's guard covers is kept
        // for no one (see `bus::ask`).
        let gate = s.gate_for_bus();
        asks.set_guarded(Box::new(move |a, r| gate.guarded(a, r)));
        Ok(s)
    }

    fn title(&self) -> String {
        format!("{} (headless)", self.name)
    }
}

/// Run headless in `cwd` until SIGTERM or Ctrl-C.
pub(crate) async fn run(cwd: PathBuf, opts: Opts) -> Result<()> {
    // A headless agent never approves a signing: not even its own work's
    // (D101).
    telchar_core::sign_work::set_headless_process();
    crate::cli::folder_check(&cwd, opts.any_folder)?;
    let loaded = config::load(&cwd)?;
    let name = opts.name;
    let store = crate::cli::open_store()?;
    let repos = opts.repos.filter(|r| !r.answers.repositories.is_empty());
    // An agent with repositories is on the bus as one session id across
    // restarts, so messages waiting for it are delivered (D110): the one
    // kept for it, else the session it ran as before it had repositories.
    // Its requests run in sessions of their repositories.
    let (resume, fixed) = match (opts.session, &repos) {
        (Some(id), _) => (Some(id), None),
        (None, None) => (store.latest_with_meta(META, &name)?, None),
        (None, Some(_)) => (
            None,
            store
                .meta_owner(agent_requests::BUS_META, &name)?
                .or(store.latest_with_meta(META, &name)?),
        ),
    };
    let mcp = crate::cli::connect_mcp(&loaded, false).await;
    let asks = bus::ask::Asks::new(bus::ask::ask_timeout(), REFUSAL);
    let opener = Opener {
        name: name.clone(),
        agent: opts.agent.clone(),
        model: opts.model.clone(),
        auto: opts.auto,
        auto_mode: opts.auto_mode,
        asks: asks.clone(),
        mcp: mcp.clone(),
    };
    let continuing = resume.is_some() || fixed.is_some();
    let mut s = opener.open(&asks, &loaded, cwd.clone(), resume, fixed, opener.title())?;
    store.set_meta(&s.id, META, Some(&name))?;
    if repos.is_some() {
        store.set_meta(&s.id, agent_requests::BUS_META, Some(&name))?;
    }

    // A running session that holds the name keeps it: an agent nobody can
    // reach by its name is no use, so it stops, saying who has it. (Looked
    // at first: an agent continuing its own session, still running in
    // another process, would be refused the session, not the name.)
    if let Some(holder) = holder_of(&name).await {
        return Err(anyhow::anyhow!(name_taken(&name, Some(&holder), &store)));
    }

    // The local bus, under its name: always, as it's how it's reached.
    // Sessions reach it by this name (`bus_send` to it).
    let mut member = client::session_member(
        &s.id,
        s.title.as_deref(),
        &cwd.display().to_string(),
        &s.agent.id,
        &s.model_spec,
        true,
    );
    member.name = Some(name.clone());
    member.kind = Some(SessionKind::Headless);
    // Its repositories, for senders to name (D110).
    if let Some(r) = &repos {
        member.repositories = agent_requests::peer_repos(&r.answers);
    }
    let b = bus::Bus::join(
        member,
        client::Options {
            state_home: opts.state_home.clone(),
            ..Default::default()
        },
    );
    // One that took the name since gets it, and the bus gives this one
    // another: stop the same way.
    if let bus::Joined::On(got) = b.ready(std::time::Duration::from_secs(10)).await {
        if got != name {
            let holder = b
                .peers()
                .await
                .ok()
                .and_then(|p| p.into_iter().find(|p| p.name == name));
            drop(b);
            return Err(anyhow::anyhow!(name_taken(&name, holder.as_ref(), &store)));
        }
    }
    let local_rx = b.incoming();
    asks.set_bus(b.clone());
    s.set_bus(Some(b.clone()));
    let local = Some(b);
    log(format!(
        "{} as {name} in {} (session {}, model {})",
        if continuing { "continuing" } else { "started" },
        cwd.display(),
        s.id,
        s.model_spec
    ));
    if let Some(r) = &repos {
        log(format!(
            "repositories: {}",
            r.answers
                .repositories
                .iter()
                .map(|e| format!("{} {}", e.name, e.path.display()))
                .collect::<Vec<_>>()
                .join(", ")
        ));
        log(format!("runs up to {} requests at once", r.answers.limit()));
        // Locks an earlier run of this agent left on its worktrees, as
        // Claude Code sweeps its exited sessions' (D110).
        let git = telchar_core::sign_work::Git::new();
        for line in agent_requests::sweep_locks(&git, &name, &r.answers.repositories) {
            log(line);
        }
    }

    let mut stop = Shutdown::new()?;
    asks.set_stop(stop.rx.clone(), SHUTTING_DOWN);
    // Cancels are taken as they come, whatever is running; the rest wait
    // their turn here.
    let cancels = asks.cancels();
    if let Some(r) = repos {
        // Requests at once, up to the agent's limit (D110, stage 3).
        let (cancel_tx, cancel_rx) = tokio::sync::mpsc::unbounded_channel();
        let work_rx =
            local_rx.map(|rx| forward_cancels(rx, cancels.clone(), local.clone(), Some(cancel_tx)));
        let sh = Arc::new(Shared {
            name,
            b: local,
            repos: r,
            opener,
            store,
            sessions: Arc::default(),
        });
        serve_parallel(sh, s, loaded, cwd, work_rx, cancel_rx, stop).await?;
    } else {
        // One at a time in its workspace, which keeps no two apart.
        let mut work_rx =
            local_rx.map(|rx| forward_cancels(rx, cancels.clone(), local.clone(), None));
        let ctx = Ctx {
            asks: &asks,
            b: local.as_ref(),
        };
        // Messages that start turns wait here for the limit on turns from
        // other agents (D125), which the session counts as each starts.
        let mut held = Held::default();
        loop {
            let limit = s.relayed_limit();
            held.purge(local.as_ref(), &cancels).await;
            let Some(Waiting { m, .. }) = held.next(&limit) else {
                tokio::select! {
                    m = recv(&mut work_rx) => match m {
                        // A message that needs no turn is dealt with now;
                        // a request is screened as it comes, and one that
                        // is taken waits its turn in `held`.
                        Some(m) => {
                            let gate = s.gate_for_bus();
                            let screen = |m: &bus::Message| screen(&name, &gate, None, m);
                            if let Some(m) = held.arrive(local.as_ref(), &cancels, 0, m, &screen).await {
                                let _ = serve_bus(&mut s, &ctx, m, &mut stop).await;
                            }
                        }
                        None => work_rx = None,
                    },
                    _ = held.room(&limit) => {}
                    _ = stop.wait() => break,
                }
                continue;
            };
            if m.kind == BusKind::Request && cancels.is_cancelled(&m.id) {
                dropped(local.as_ref(), &cancels, &m).await;
                continue;
            }
            // One at a time: working while it runs.
            let request = m.kind == BusKind::Request;
            if request {
                tell_counts(local.as_ref(), 1, 0).await;
            }
            let served = serve_bus(&mut s, &ctx, m, &mut stop).await;
            if request {
                tell_counts(local.as_ref(), 0, 0).await;
            }
            match served {
                Served::Done => {}
                Served::Stopping => break,
                Served::CalledOff => {
                    // The turn stopped part way: its work stays as it is;
                    // the session is read again from the store, as the UI
                    // does after an interrupt. Its count of turns from
                    // other agents goes on.
                    let id = s.id.clone();
                    drop(s);
                    s = opener.open(&asks, &loaded, cwd.clone(), Some(id), None, opener.title())?;
                    s.set_bus(local.clone());
                    s.set_relayed_limit(limit);
                }
            }
        }
        held.leave();
    }
    log("stopped");
    telchar_core::store::checkpoint(
        &telchar_core::store::default_path(),
        telchar_core::store::CHECKPOINT_WAIT,
    );
    Ok(())
}

/// Messages from other agents that start turns (requests and
/// responses), waiting in order for the limit on those turns (D125): at
/// most [`relayed::limit::MAX_WAITING`] at once, counting those waiting
/// elsewhere. A request is screened as it comes ([`screen`]), so one that
/// would be refused anyway is refused then, and never waits nor takes a
/// place.
#[derive(Default)]
struct Held {
    q: std::collections::VecDeque<Waiting>,
    /// The log said they wait, since none last did.
    said: bool,
}

/// A message waiting in [`Held`].
struct Waiting {
    m: bus::Message,
    /// Where a request runs, as [`screen`] found it when it came.
    target: Option<agent_requests::Target>,
    /// It waited for room: what was checked when it came is checked again
    /// as it starts.
    waited: bool,
}

/// What [`Held::arrive`] screens a request with: its target, or the
/// refusal to answer ([`screen`]).
type Screen<'a> =
    &'a dyn Fn(&bus::Message) -> std::result::Result<Option<agent_requests::Target>, String>;

impl Held {
    /// A message from another session. Returned when it needs no turn, for
    /// the caller to deal with now; otherwise it waits here, or is dealt
    /// with at once: a request its sender called off is dropped; one
    /// `screen` refuses, or one too far along its chain or with too many
    /// waiting (`elsewhere` besides these), is answered at once; a
    /// response too far along is logged. None of those run or wait. A
    /// response to a request the agent sent waits however many do
    /// (#397).
    async fn arrive(
        &mut self,
        b: Option<&bus::Bus>,
        cancels: &bus::ask::Cancels,
        elsewhere: usize,
        m: bus::Message,
        screen: Screen<'_>,
    ) -> Option<bus::Message> {
        if !matches!(m.kind, BusKind::Request | BusKind::Response) {
            return Some(m);
        }
        self.purge(b, cancels).await;
        if m.kind == BusKind::Request && cancels.is_cancelled(&m.id) {
            dropped(b, cancels, &m).await;
            return None;
        }
        if self.q.iter().any(|w| w.m.id == m.id) {
            return None;
        }
        // A response to a request this agent sent is never turned away by
        // the cap: the broker sends one only to the session that asked,
        // once (#397). It still waits its turn under the rate.
        let own = m.kind == BusKind::Response
            && relayed::own_response(&bus::Transport, None, m.reply_to.as_deref());
        let refusal = relayed::refuse_arrival(
            &m.from_name,
            m.kind.as_str(),
            Some(m.hop),
            self.q.len() + elsewhere,
            own,
        );
        let target = match (&refusal, m.kind) {
            (None, BusKind::Request) => match screen(&m) {
                Ok(t) => t,
                Err(text) => {
                    refuse(b, cancels, &m, &text).await;
                    return None;
                }
            },
            _ => None,
        };
        match refusal {
            Some((why, line)) => {
                if m.kind == BusKind::Request {
                    log(line);
                    refuse(b, cancels, &m, &why).await;
                } else {
                    log(format!("{line}: {}", m.body.lines().next().unwrap_or("")));
                    if let Some(b) = b {
                        let _ = b.ack(&m.id).await;
                    }
                }
            }
            None => self.q.push_back(Waiting {
                m,
                target,
                waited: false,
            }),
        }
        None
    }

    /// Drop the requests waiting here that their senders called off, and
    /// the replies the agent's model read meanwhile with `bus_wait` or
    /// `bus_inbox` (#407): each gives its place back.
    async fn purge(&mut self, b: Option<&bus::Bus>, cancels: &bus::ask::Cancels) {
        self.q.retain(|w| {
            let read = taken(b, &w.m);
            if read {
                log(read_already(&w.m));
            }
            !read
        });
        let (gone, kept): (Vec<Waiting>, Vec<Waiting>) = std::mem::take(&mut self.q)
            .into_iter()
            .partition(|w| w.m.kind == BusKind::Request && cancels.is_cancelled(&w.m.id));
        self.q = kept.into();
        for w in gone {
            dropped(b, cancels, &w.m).await;
        }
    }

    /// The next message whose turn may start now, by `limit`. The log
    /// says, once, when they wait for it.
    fn next(&mut self, limit: &relayed::Limit) -> Option<Waiting> {
        if self.q.is_empty() {
            self.said = false;
            return None;
        }
        match limit.wait() {
            None => self.q.pop_front(),
            Some(wait) => {
                for w in &mut self.q {
                    w.waited = true;
                }
                if !self.said {
                    self.said = true;
                    log(relayed::limit::waiting_line(self.q.len(), wait));
                }
                None
            }
        }
    }

    /// Done when `limit` has room for the next message waiting; never
    /// when none waits.
    async fn room(&self, limit: &relayed::Limit) {
        match limit.wait() {
            Some(wait) if !self.q.is_empty() => tokio::time::sleep(wait).await,
            _ => std::future::pending().await,
        }
    }

    /// The agent stops: what waits stays in the bus's mailbox, for when
    /// it's back.
    fn leave(&self) {
        for w in &self.q {
            log(format!(
                "left waiting {} {} from {} for when the agent is back",
                w.m.kind.as_str(),
                w.m.id,
                w.m.from_name
            ));
        }
    }
}

/// Whether the agent's model already read reply `m` with `bus_wait` or
/// `bus_inbox` (#407): it's handled, and starts no turn. A request never
/// is.
fn taken(b: Option<&bus::Bus>, m: &bus::Message) -> bool {
    m.kind != BusKind::Request && b.is_some_and(|b| b.taken(&m.id))
}

/// The live session other than `own` that sent the request reply `m`
/// answers, and reads its replies itself (#410), if any.
fn claimed_elsewhere(b: Option<&bus::Bus>, m: &bus::Message, own: &str) -> Option<String> {
    let by = b?.claimant(m.reply_to.as_deref()?)?;
    (by != own).then_some(by)
}

/// The log's line for a reply [`taken`] skips.
fn read_already(m: &bus::Message) -> String {
    format!(
        "{} {} from {} was read with bus_wait or bus_inbox: no turn of its own",
        m.kind.as_str(),
        m.id,
        m.from_name
    )
}

/// A request its sender called off before it started: marked handled and
/// forgotten, not answered (the cancel answered it).
async fn dropped(b: Option<&bus::Bus>, cancels: &bus::ask::Cancels, m: &bus::Message) {
    log(format!(
        "dropped request {} from {}: its sender called it off",
        m.id, m.from_name
    ));
    if let Some(b) = b {
        let _ = b.ack(&m.id).await;
    }
    cancels.forget(&m.id);
}

/// What serving a message one at a time needs besides the session.
struct Ctx<'a> {
    asks: &'a bus::ask::Asks,
    b: Option<&'a bus::Bus>,
}

/// What every request of an agent with repositories shares while several
/// run at once (D110, stage 3).
struct Shared {
    name: String,
    b: Option<bus::Bus>,
    repos: RepoAgent,
    opener: Opener,
    store: telchar_core::store::Store,
    /// The sessions requests (and the agent's own turns) run in now: a
    /// request continues a session not among them.
    sessions: Arc<std::sync::Mutex<std::collections::HashSet<String>>>,
}

/// A session taken by a running request, freed when this drops.
struct Claimed {
    sessions: Arc<std::sync::Mutex<std::collections::HashSet<String>>>,
    id: String,
}

impl Claimed {
    /// Take session `id`, unless something runs in it already.
    fn take(
        sessions: &Arc<std::sync::Mutex<std::collections::HashSet<String>>>,
        id: &str,
    ) -> Option<Claimed> {
        let mut in_use = sessions.lock().unwrap_or_else(|e| e.into_inner());
        in_use.insert(id.to_string()).then(|| Claimed {
            sessions: sessions.clone(),
            id: id.to_string(),
        })
    }
}

impl Claimed {
    /// Pick a session with `pick`, told the ones in use, and take it, all
    /// under one lock: `Err` when what it picked is in use after all, so
    /// two never share one.
    fn choose<T>(
        sessions: &Arc<std::sync::Mutex<std::collections::HashSet<String>>>,
        pick: impl FnOnce(&[String]) -> Result<T>,
        id_of: impl Fn(&T) -> String,
    ) -> Result<(T, Claimed)> {
        let mut in_use = sessions.lock().unwrap_or_else(|e| e.into_inner());
        let busy: Vec<String> = in_use.iter().cloned().collect();
        let got = pick(&busy)?;
        let id = id_of(&got);
        if !in_use.insert(id.clone()) {
            return Err(anyhow::anyhow!("session {id} is in use by another request"));
        }
        Ok((
            got,
            Claimed {
                sessions: sessions.clone(),
                id,
            },
        ))
    }
}

impl Drop for Claimed {
    fn drop(&mut self) {
        self.sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.id);
    }
}

/// A request waiting for, or holding, a place.
struct Job {
    m: bus::Message,
    target: agent_requests::Target,
    /// It waited in the queue: its repository is checked again when it
    /// starts.
    waited: bool,
}

/// What a task of [`serve_parallel`] was doing.
enum Running {
    /// Serving this request (kept to answer it if its task fails).
    Request(Box<bus::Message>),
    /// A turn of the agent's own session, for a message that isn't a
    /// request.
    Own,
}

/// How a task of [`serve_parallel`] ended.
enum Done {
    Request(Served),
    /// The agent's own session, given back.
    Own(Box<Session>, Served),
}

/// What a request is answered when its task fails before it answers.
const TASK_FAILED: &str =
    "The agent failed while serving this request, so it wasn't finished. Send it again.";

/// How long a stopping agent waits for its running requests to answer and
/// tidy up, as Claude Code's supervisor gives its sessions about a minute
/// (https://code.claude.com/docs/en/agent-view). The service files give
/// longer before a hard kill
/// ([`telchar_core::agent_service::STOP_TIMEOUT_SECS`]).
pub(crate) const STOP_WAIT: std::time::Duration = std::time::Duration::from_secs(60);

/// Serve an agent with repositories: requests run at once, each in its own
/// task, worktree and session, up to the agent's limit; the rest wait in
/// the order they came, each told its place; a cancel takes a waiting one
/// out of the line or stops a running one, and nothing else. Messages that
/// aren't requests run in the agent's own session `s`, one at a time.
/// When the agent stops, nothing more starts: waiting requests stay in the
/// bus's mailbox for when it's back, and the running ones answer and tidy
/// up their worktrees before it exits.
async fn serve_parallel(
    sh: Arc<Shared>,
    s: Session,
    loaded: config::Loaded,
    cwd: PathBuf,
    mut work_rx: Option<tokio::sync::mpsc::UnboundedReceiver<bus::Message>>,
    mut cancel_rx: tokio::sync::mpsc::UnboundedReceiver<String>,
    mut stop: Shutdown,
) -> Result<()> {
    use crate::headless_queue::{queued_note, Arrived, Queue};
    let cancels = sh.opener.asks.cancels();
    let mut q: Queue<Job> = Queue::new(sh.repos.answers.limit() as usize);
    let mut tasks: tokio::task::JoinSet<Done> = tokio::task::JoinSet::new();
    let mut ids: std::collections::HashMap<tokio::task::Id, Running> = Default::default();
    // Whether to take a request is the agent's session's rules, read
    // while its own turns run too.
    // Its own origin, so screening a request never resets the origin of
    // an own turn running meanwhile.
    let receive_gate = s.gate_for_bus().with_own_origin();
    let own_id = s.id.clone();
    let mut own: Option<Session> = Some(s);
    let mut own_waiting: std::collections::VecDeque<bus::Message> = Default::default();
    // Replies to requests a request's session sent, left for that session
    // to read while it runs (#410); one it didn't read runs in the agent's
    // own session once it's done, as any reply does.
    let mut parked: Vec<bus::Message> = Vec::new();
    // Requests and responses wait here for the limit on turns from other
    // agents (D125), for the agent as a whole, once screened: a request
    // counts as it leaves the wait (it runs in a session of its own), a
    // reply as its turn starts in the agent's own session.
    let limit = telchar_core::relayed::Limit::default();
    let mut held = Held::default();
    let screen_repo = |m: &bus::Message| screen(&sh.name, &receive_gate, Some(&sh.repos), m);
    publish(&sh, &q).await;
    loop {
        held.purge(sh.b.as_ref(), &cancels).await;
        // Replies a session's model read meanwhile are handled (#407),
        // and a parked one whose session is done runs as any reply does.
        let read = |m: &bus::Message| {
            let t = taken(sh.b.as_ref(), m);
            if t {
                log(read_already(m));
            }
            !t
        };
        own_waiting.retain(read);
        parked.retain(read);
        let (go, stay): (Vec<_>, Vec<_>) = std::mem::take(&mut parked)
            .into_iter()
            .partition(|m| claimed_elsewhere(sh.b.as_ref(), m, &own_id).is_none());
        parked = stay;
        own_waiting.extend(go);
        while let Some(Waiting { m, target, waited }) = held.next(&limit) {
            if m.kind != BusKind::Request {
                if let Some(by) = claimed_elsewhere(sh.b.as_ref(), &m, &own_id) {
                    log(format!(
                        "{} {} from {} is for session {by}, which sent its request",
                        m.kind.as_str(),
                        m.id,
                        m.from_name
                    ));
                    parked.push(m);
                } else {
                    own_waiting.push_back(m);
                }
                continue;
            }
            limit.start();
            if cancels.is_cancelled(&m.id) {
                dropped(sh.b.as_ref(), &cancels, &m).await;
                continue;
            }
            if q.is_running(&m.id) || q.is_waiting(&m.id) {
                continue;
            }
            // Screened as it came; one that waited for room is checked
            // again as it starts.
            let Some(target) = target else { continue };
            let (id, from) = (m.id.clone(), m.from_name.clone());
            let hop = m.hop;
            let job = Job { m, target, waited };
            match q.arrive(&id, job) {
                Arrived::Start(job) => spawn_request(&mut tasks, &mut ids, &sh, job, &stop),
                Arrived::Queued { place } => {
                    log(format!(
                        "queued request {id} from {from}: {} running, {} in line",
                        q.running(),
                        place
                    ));
                    if let Some(b) = &sh.b {
                        let note = queued_note(&sh.name, q.running(), place);
                        let _ = b.send("", BusKind::Progress, &note, Some(&id), hop).await;
                    }
                }
            }
            publish(&sh, &q).await;
        }
        // The agent's own turns, one at a time, when its session is free
        // (a request may run in it: the default repository's, adopted).
        // Under the limit on turns from other agents (D125).
        let own_wait = (own.is_some() && !own_waiting.is_empty())
            .then(|| limit.wait())
            .flatten();
        if own.is_some() && !own_waiting.is_empty() && own_wait.is_none() {
            if let Some(claim) = Claimed::take(&sh.sessions, &own_id) {
                let m = own_waiting.pop_front().expect("not empty");
                // Its turn starts now: counted now (D125).
                limit.start();
                let mut s = own.take().expect("is some");
                let (sh2, mut stop2) = (sh.clone(), stop.clone());
                let h = tasks.spawn(async move {
                    let _claim = claim;
                    log(format!(
                        "local {} {} from {}",
                        m.kind.as_str(),
                        m.id,
                        m.from_name
                    ));
                    let ended =
                        run_turn(&mut s, &sh2.opener.asks, sh2.b.as_ref(), &m, &mut stop2).await;
                    Done::Own(
                        Box::new(s),
                        match ended {
                            Ended::Stopping => Served::Stopping,
                            _ => Served::Done,
                        },
                    )
                });
                ids.insert(h.id(), Running::Own);
            }
        }
        tokio::select! {
            m = recv(&mut work_rx) => match m {
                None => work_rx = None,
                Some(m) => match m.kind {
                    BusKind::Request => {
                        if cancels.is_cancelled(&m.id) {
                            log(format!("dropped request {} from {}: its sender called it off", m.id, m.from_name));
                            if let Some(b) = &sh.b {
                                let _ = b.ack(&m.id).await;
                            }
                            cancels.forget(&m.id);
                            continue;
                        }
                        if q.is_running(&m.id) || q.is_waiting(&m.id) {
                            continue;
                        }
                        held.arrive(sh.b.as_ref(), &cancels, q.queued() + own_waiting.len(), m, &screen_repo).await;
                    }
                    BusKind::Ask | BusKind::Answer | BusKind::Progress | BusKind::Cancel => {
                        quick(sh.b.as_ref(), &m).await;
                    }
                    BusKind::Response => {
                        held.arrive(sh.b.as_ref(), &cancels, q.queued() + own_waiting.len(), m, &screen_repo).await;
                    }
                },
            },
            _ = held.room(&limit) => {}
            _ = tokio::time::sleep(own_wait.unwrap_or_default()), if own_wait.is_some() => {}
            Some(id) = cancel_rx.recv() => {
                // One waiting for room gives its place back.
                held.purge(sh.b.as_ref(), &cancels).await;
                if let Some(job) = q.cancel(&id) {
                    log(format!(
                        "dropped queued request {id} from {}: its sender called it off",
                        job.m.from_name
                    ));
                    if let Some(b) = &sh.b {
                        let _ = b.ack(&id).await;
                    }
                    cancels.forget(&id);
                    publish(&sh, &q).await;
                }
            },
            Some(done) = tasks.join_next_with_id(), if !tasks.is_empty() => {
                let (tid, done) = match done {
                    Ok((tid, d)) => (tid, Some(d)),
                    Err(e) => {
                        log(format!("a request's task failed: {e}"));
                        (e.id(), None)
                    }
                };
                let mut stopping = false;
                match (ids.remove(&tid), done) {
                    (Some(Running::Request(m)), done) => {
                        if done.is_none() {
                            // It panicked or was aborted before answering.
                            refuse(sh.b.as_ref(), &cancels, &m, TASK_FAILED).await;
                        }
                        stopping = matches!(done, Some(Done::Request(Served::Stopping)))
                            || stop.stopping();
                        if stopping {
                            // Stopping: its place goes to nobody, and those
                            // waiting are answered below, none started.
                            q.release(&m.id);
                        } else {
                            for (_, mut job) in q.finish(&m.id) {
                                // It waited: checked again as it starts.
                                job.waited = true;
                                spawn_request(&mut tasks, &mut ids, &sh, job, &stop);
                            }
                        }
                        publish(&sh, &q).await;
                    }
                    (Some(Running::Own), Some(Done::Own(s, served))) => {
                        stopping = matches!(served, Served::Stopping);
                        own = Some(*s);
                    }
                    (Some(Running::Own), _) => {
                        // Its task failed: the session is read again.
                        match sh.opener.open(
                            &sh.opener.asks,
                            &loaded,
                            cwd.clone(),
                            Some(own_id.clone()),
                            None,
                            sh.opener.title(),
                        ) {
                            Ok(mut s) => {
                                s.set_bus(sh.b.clone());
                                own = Some(s);
                            }
                            Err(e) => log(format!("couldn't open the agent's session again: {e:#}")),
                        }
                    }
                    (None, _) => {}
                }
                if stopping {
                    break;
                }
            },
            _ = stop.wait() => break,
        }
    }

    // Stopping. Requests still waiting never started: they're left in the
    // bus's mailbox, not answered nor marked handled, so they're delivered
    // and run when the agent is back, as Claude Code keeps undelivered
    // messages for a session until its process starts again
    // (https://code.claude.com/docs/en/agent-view).
    for (id, job) in q.drain() {
        log(format!(
            "left queued request {id} from {} for when the agent is back",
            job.m.from_name
        ));
    }
    held.leave();
    // The running ones see the stop themselves: each answers its sender
    // and tidies its worktree.
    let requests = ids
        .values()
        .filter(|r| matches!(r, Running::Request(_)))
        .count();
    if requests > 0 {
        log(format!(
            "stopping {requests} running request{}",
            if requests == 1 { "" } else { "s" }
        ));
    }
    let deadline = tokio::time::sleep(STOP_WAIT);
    tokio::pin!(deadline);
    loop {
        tokio::select! {
            r = tasks.join_next() => if r.is_none() { break },
            _ = &mut deadline => {
                log(format!("{} request(s) didn't stop in time", tasks.len()));
                tasks.abort_all();
                break;
            }
        }
    }
    Ok(())
}

/// Start `job`'s request in a task of its own.
fn spawn_request(
    tasks: &mut tokio::task::JoinSet<Done>,
    ids: &mut std::collections::HashMap<tokio::task::Id, Running>,
    sh: &Arc<Shared>,
    job: Job,
    stop: &Shutdown,
) {
    let m = Box::new(job.m.clone());
    let (sh2, stop2) = (sh.clone(), stop.clone());
    let h = tasks.spawn(async move { Done::Request(serve_in_repo(sh2, job, stop2).await) });
    ids.insert(h.id(), Running::Request(m));
}

/// Tell the bus how many requests run and wait: a count without the limit
/// on the agent's peer entry.
async fn publish(sh: &Shared, q: &crate::headless_queue::Queue<Job>) {
    tell_counts(sh.b.as_ref(), q.running() as u32, q.queued() as u32).await;
}

/// Put `running` and `queued` on the agent's peer entry, and say it's
/// working while anything runs (idle otherwise), as Claude Code's agent
/// view shows a session's state, with no label for the limit
/// (https://code.claude.com/docs/en/agent-view).
async fn tell_counts(b: Option<&bus::Bus>, running: u32, queued: u32) {
    if let Some(b) = b {
        let _ = b
            .update(client::Change {
                running: Some(running),
                queued: Some(queued),
                busy: Some(running > 0),
                ..Default::default()
            })
            .await;
    }
}

/// The running session called `name` on the local bus, if a broker runs
/// and one is.
async fn holder_of(name: &str) -> Option<telchar_core::bus::protocol::Peer> {
    let b = bus::Bus::join(
        telchar_core::bus::protocol::Member {
            role: telchar_core::bus::protocol::Role::Observer,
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
        b.ready(std::time::Duration::from_secs(2)).await,
        bus::Joined::On(_)
    ) {
        return None;
    }
    b.peers().await.ok()?.into_iter().find(|p| p.name == name)
}

/// Why the agent can't run as `name`: `holder`, a running session (a
/// headless agent if its session ran under a name), has it.
fn name_taken(
    name: &str,
    holder: Option<&telchar_core::bus::protocol::Peer>,
    store: &telchar_core::store::Store,
) -> String {
    let who = match holder {
        Some(p) => {
            let kind = match store.meta(&p.session, META).ok().flatten() {
                Some(_) => "headless agent",
                None => "session",
            };
            let project = if p.project.is_empty() {
                String::new()
            } else {
                format!(", in {}", p.project)
            };
            format!("a running {kind} (session {}{project})", p.session)
        }
        None => "another running session".to_string(),
    };
    format!(
        "the name {name} on the local bus is taken by {who}: stop it, or give this agent another --name"
    )
}

/// Pass on the bus's messages but cancels, which mark their requests
/// called off as they come (acknowledged), so a turn serving one stops
/// and one still waiting is dropped; with `called_off`, each cancelled
/// request's id goes there too, so a queue can take it out of the line.
fn forward_cancels(
    mut rx: tokio::sync::mpsc::UnboundedReceiver<bus::Message>,
    cancels: Arc<bus::ask::Cancels>,
    b: Option<bus::Bus>,
    called_off: Option<tokio::sync::mpsc::UnboundedSender<String>>,
) -> tokio::sync::mpsc::UnboundedReceiver<bus::Message> {
    let (tx, out) = tokio::sync::mpsc::unbounded_channel();
    tokio::spawn(async move {
        while let Some(m) = rx.recv().await {
            if m.kind == BusKind::Cancel {
                if let Some(r) = &m.reply_to {
                    log(format!("{} called off request {r}", m.from_name));
                    cancels.cancel(r);
                    if let Some(c) = &called_off {
                        let _ = c.send(r.clone());
                    }
                }
                if let Some(b) = &b {
                    let _ = b.ack(&m.id).await;
                }
                continue;
            }
            if tx.send(m).is_err() {
                break;
            }
        }
    });
    out
}

/// How serving a message ended.
enum Served {
    Done,
    /// The agent is shutting down.
    Stopping,
    /// Its sender called the request off part way.
    CalledOff,
}

/// The next local bus message, or never when there's no bus.
async fn recv(
    rx: &mut Option<tokio::sync::mpsc::UnboundedReceiver<bus::Message>>,
) -> Option<bus::Message> {
    match rx {
        Some(rx) => rx.recv().await,
        None => std::future::pending().await,
    }
}

/// Answer request `m` with `text` (a refusal: no turn ran) and mark it
/// handled.
async fn answer_with(b: Option<&bus::Bus>, m: &bus::Message, text: &str) {
    if let Some(b) = b {
        // Below the chain's limit, so the asking session takes it (D125).
        let _ = b
            .send(
                "",
                BusKind::Response,
                text,
                Some(&m.id),
                relayed::answer_hop(m.hop),
            )
            .await;
        let _ = b.ack(&m.id).await;
    }
}

/// Refuse request `m` with `text`, unless its sender called it off
/// already: then nothing is answered (the cancel answered it), and it's
/// only marked handled and forgotten.
async fn refuse(b: Option<&bus::Bus>, cancels: &bus::ask::Cancels, m: &bus::Message, text: &str) {
    if cancels.is_cancelled(&m.id) {
        if let Some(b) = b {
            let _ = b.ack(&m.id).await;
        }
    } else {
        answer_with(b, m, text).await;
    }
    cancels.forget(&m.id);
}

/// Deal with a message that needs no turn: an ask (nobody here can answer
/// it), an answer to an ask no longer waited on, a progress note. False
/// for anything else.
async fn quick(b: Option<&bus::Bus>, m: &bus::Message) -> bool {
    match m.kind {
        // An ask from a session this agent sent a request: nobody here
        // can answer it.
        BusKind::Ask => {
            if let Some(b) = b {
                bus::ask::decline(b, m, "a headless agent has nobody to ask").await;
            }
            true
        }
        // An answer to an ask it stopped waiting for.
        BusKind::Answer => {
            if let Some(b) = b {
                let _ = b.ack(&m.id).await;
            }
            true
        }
        BusKind::Progress => {
            log(format!(
                "progress from {}: {}",
                m.from_name,
                m.body.lines().next().unwrap_or("")
            ));
            true
        }
        // Cancels are taken before they get here.
        BusKind::Cancel => true,
        BusKind::Request | BusKind::Response => false,
    }
}

/// The checks a request passes before it runs or waits: it's from a
/// foreground session (D101), its repository is one of the agent's
/// (D110: `Some` target; an agent with no repositories takes none), and
/// the agent's rules take it from its sender (`bus_receive`). `Err` with
/// the refusal to answer.
fn screen(
    name: &str,
    gate: &telchar_core::permission::Gate,
    repos: Option<&RepoAgent>,
    m: &bus::Message,
) -> std::result::Result<Option<agent_requests::Target>, String> {
    // Only the user's foreground sessions on this machine (D101).
    if !serves(m.from_kind) {
        log(format!(
            "refused a request from {} ({})",
            m.from_name,
            m.from_kind.map_or("unknown", SessionKind::as_str)
        ));
        return Err(refusal(name, &m.from_name, m.from_kind));
    }
    // Which repository, before anything else runs (D110).
    let target = match repos {
        Some(r) => match repo_target(r, m) {
            Ok(t) => Some(t),
            Err(text) => {
                log(format!(
                    "refused request {} from {}: {text}",
                    m.id, m.from_name
                ));
                return Err(text);
            }
        },
        None if m.repo.is_some() || m.task.is_some() => {
            log(format!(
                "refused request {} from {}: it named a repository",
                m.id, m.from_name
            ));
            return Err(format!(
                "Refused: {name} works in its own workspace and takes no repository or task."
            ));
        }
        None => None,
    };
    let req = Request {
        action: "bus_receive".into(),
        resources: vec![m.from_name.clone()],
        save: vec![m.from_name.clone()],
        title: format!("Take a request from {}", m.from_name),
        access: None,
    };
    gate.set_origin(Some(m.from_name.clone()));
    let allowed = tokio::task::block_in_place(|| gate.assert_receive(&req));
    gate.set_origin(None);
    if let Err(e) = allowed {
        log(format!("refused a local request from {}: {e}", m.from_name));
        return Err("Refused by the receiving session.".into());
    }
    Ok(target)
}

/// Run a local bus message's turn, for an agent with no repositories.
async fn serve_bus(s: &mut Session, ctx: &Ctx<'_>, m: bus::Message, stop: &mut Shutdown) -> Served {
    let b = ctx.b;
    if quick(b, &m).await {
        return Served::Done;
    }
    // A request was screened as it came ([`Held::arrive`]).
    log(format!(
        "local {} {} from {}",
        m.kind.as_str(),
        m.id,
        m.from_name
    ));
    match run_turn(s, ctx.asks, b, &m, stop).await {
        Ended::Done(()) => Served::Done,
        Ended::CalledOff => Served::CalledOff,
        Ended::Stopping => Served::Stopping,
    }
}

/// The repository request `m` names, checked (D110); `Err` with the
/// refusal to answer.
fn repo_target(r: &RepoAgent, m: &bus::Message) -> Result<agent_requests::Target, String> {
    let t = agent_requests::resolve(&r.answers, m.repo.as_deref(), &r.root, &r.homes())
        .map_err(|why| agent_requests::refusal(&r.answers, &why))?;
    if let Some(task) = &m.task {
        agent_requests::check_task(task)
            .map_err(|why| agent_requests::refusal(&r.answers, &why))?;
    }
    Ok(t)
}

/// Serve `job`'s request in a worktree of its repository (D110): made
/// before the turn, the sender told where, the turn run in a session of
/// that repository no other request runs in now, with asks of its own
/// that go to its own sender, and only the worktree and the repository's
/// `.git` to write; the worktree removed afterwards when it's clean.
async fn serve_in_repo(sh: Arc<Shared>, job: Job, mut stop: Shutdown) -> Served {
    let Job { m, target, waited } = job;
    let (name, b, r) = (sh.name.as_str(), sh.b.as_ref(), &sh.repos);
    let cancels = sh.opener.asks.cancels();
    // The agent is stopping: it never starts (no worktree, no note), and
    // stays in the mailbox for when the agent is back.
    if stop.stopping() {
        log(format!(
            "left queued request {} from {} for when the agent is back",
            m.id, m.from_name
        ));
        return Served::Stopping;
    }
    // One that waited is checked again: its repository may have changed
    // meanwhile.
    let t = if waited {
        match repo_target(r, &m) {
            Ok(t) => t,
            Err(text) => {
                log(format!(
                    "refused request {} from {}: {text}",
                    m.id, m.from_name
                ));
                refuse(b, &cancels, &m, &text).await;
                return Served::Done;
            }
        }
    } else {
        target
    };
    let layout = match telchar_core::agents::Layout::new(&r.root, name) {
        Ok(l) => l,
        Err(e) => {
            refuse(b, &cancels, &m, &agent_requests::refusal(&r.answers, &e)).await;
            return Served::Done;
        }
    };
    let git = telchar_core::sign_work::Git::new();
    let wt = match tokio::task::block_in_place(|| {
        agent_requests::open_worktree(&git, &layout, &t, m.task.as_deref(), &m.body)
    }) {
        Ok(w) => w,
        Err(why) => {
            log(format!(
                "refused request {} from {}: {why}",
                m.id, m.from_name
            ));
            refuse(b, &cancels, &m, &agent_requests::refusal(&r.answers, &why)).await;
            return Served::Done;
        }
    };
    // Whatever happens now, a clean worktree is removed at the end.
    let finish = |wt: agent_requests::Worktree| {
        let (dir, branch) = (wt.dir.clone(), wt.branch.clone());
        match tokio::task::block_in_place(|| agent_requests::finish_worktree(&git, &t.repo, wt)) {
            Ok(true) => log(format!(
                "removed the clean worktree {} and its branch {branch}",
                dir.display()
            )),
            Ok(false) => {}
            Err(e) => log(format!("couldn't tidy {}: {e}", dir.display())),
        }
    };
    let write = match agent_requests::write_folders(&t.repo, &wt) {
        Ok(w) => w,
        Err(why) => {
            finish(wt);
            refuse(b, &cancels, &m, &agent_requests::refusal(&r.answers, &why)).await;
            return Served::Done;
        }
    };
    log(format!(
        "local request {} from {} in {} ({}), worktree {} on {}",
        m.id,
        m.from_name,
        t.repo.name,
        t.repo.path.display(),
        wt.dir.display(),
        wt.branch
    ));
    if let Some(b) = b {
        let note = agent_requests::progress_note(&r.answers, &t, &wt, r.home());
        let _ = b
            .send("", BusKind::Progress, &note, Some(&m.id), m.hop)
            .await;
    }
    // Its own asks: what would ask goes to this request's sender, whatever
    // else runs.
    let asks = sh.opener.asks.child();
    // The repository's session no other request runs in now: its own
    // config (the agent's, with the repository's per-repo copies, which
    // match the worktree), and the request's write folders, checked again
    // at each command.
    let opened = (|| -> Result<(Session, Claimed)> {
        let mut loaded = config::load(&wt.start)?;
        loaded.config.sandbox.checked = write;
        let default = r.answers.default_repository.as_deref() == Some(t.repo.name.as_str());
        // Chosen and taken at once, so two requests starting together
        // (or a request and the agent's own turn) never get the same one.
        let (s, claim) = Claimed::choose(
            &sh.sessions,
            |busy| {
                let found = agent_requests::session_for(
                    &sh.store,
                    name,
                    &t.repo.name,
                    &wt.task,
                    default,
                    busy,
                )?;
                if let Some((id, true)) = &found {
                    log(format!("session {id} is now {}'s", t.repo.name));
                }
                sh.opener.open(
                    &asks,
                    &loaded,
                    wt.start.clone(),
                    found.map(|(id, _)| id),
                    None,
                    format!("{} · {}", sh.opener.title(), t.repo.name),
                )
            },
            |s| s.id.clone(),
        )?;
        sh.store.set_meta(&s.id, META, Some(name))?;
        sh.store
            .set_meta(&s.id, agent_requests::REPO_META, Some(&t.repo.name))?;
        sh.store.set_meta(
            &s.id,
            agent_requests::WORKTREE_META,
            Some(&format!("{}/{}", t.repo.name, wt.task)),
        )?;
        Ok((s, claim))
    })();
    let (mut s, claim) = match opened {
        Ok(s) => s,
        Err(e) => {
            log(format!("{} failed: {e:#}", m.id));
            finish(wt);
            refuse(
                b,
                &cancels,
                &m,
                &format!("The agent couldn't start this request: {e:#}"),
            )
            .await;
            return Served::Done;
        }
    };
    log(format!("request {} runs in session {}", m.id, s.id));
    s.set_bus(b.cloned());
    s.set_bus_place(Some(agent_requests::place_line(&t, &wt)));
    // A turn stopped at the step limit says to follow up in this
    // worktree, naming its repository unless it's the default (D117).
    let not_default = r.answers.default_repository.as_deref() != Some(t.repo.name.as_str());
    s.set_bus_follow_up(
        Some(wt.task.clone()),
        not_default.then(|| t.repo.name.clone()),
    );
    let ended = run_turn(&mut s, &asks, b, &m, &mut stop).await;
    drop(s);
    drop(claim);
    finish(wt);
    match ended {
        Ended::Done(()) | Ended::CalledOff => Served::Done,
        Ended::Stopping => Served::Stopping,
    }
}

/// Run request (or other message) `m`'s turn in `s`, answering it, until
/// it ends, its sender calls it off, or the agent stops. `asks` are the
/// ones `s` asks with: they go to `m`'s sender while it runs.
async fn run_turn(
    s: &mut Session,
    asks: &bus::ask::Asks,
    b: Option<&bus::Bus>,
    m: &bus::Message,
    stop: &mut Shutdown,
) -> Ended<()> {
    // A reply the model read meanwhile is handled: no turn (#407).
    if taken(b, m) {
        log(read_already(m));
        return Ended::Done(());
    }
    let mut sink = Quiet;
    asks.begin(m);
    let cancels = asks.cancels();
    let called_off = async {
        if m.kind == BusKind::Request {
            cancels.wait(&m.id).await
        } else {
            std::future::pending().await
        }
    };
    let ended = tokio::select! {
        biased;
        _ = stop.wait() => Ended::Stopping,
        _ = called_off => Ended::CalledOff,
        r = s.prompt_from_bus(m, &mut sink) => Ended::Done(r),
    };
    asks.end();
    match ended {
        Ended::Done(r) => {
            if let Err(e) = r {
                let e = crate::claude_setup::without_terminal(e);
                log(format!("{} failed: {e:#}", m.id));
            }
            if let Some(b) = b {
                let _ = b.ack(&m.id).await;
            }
            cancels.forget(&m.id);
            Ended::Done(())
        }
        // Nothing is answered: the cancel answered it.
        Ended::CalledOff => {
            log(format!(
                "stopped request {}: {} called it off",
                m.id, m.from_name
            ));
            if let Some(b) = b {
                let _ = b.ack(&m.id).await;
            }
            cancels.forget(&m.id);
            Ended::CalledOff
        }
        Ended::Stopping => {
            if m.kind == BusKind::Request {
                answer_with(b, m, SHUTTING_DOWN).await;
            }
            Ended::Stopping
        }
    }
}

/// How a turn ended.
enum Ended<T> {
    Done(T),
    Stopping,
    CalledOff,
}

/// SIGTERM (a service manager stopping it) or Ctrl-C, watched by a task.
/// Clones watch the same signal.
#[derive(Clone)]
struct Shutdown {
    rx: tokio::sync::watch::Receiver<bool>,
}

impl Shutdown {
    fn new() -> Result<Shutdown> {
        #[cfg(unix)]
        let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
        let (tx, rx) = tokio::sync::watch::channel(false);
        tokio::spawn(async move {
            #[cfg(unix)]
            tokio::select! {
                _ = term.recv() => {}
                _ = tokio::signal::ctrl_c() => {}
            }
            #[cfg(not(unix))]
            let _ = tokio::signal::ctrl_c().await;
            let _ = tx.send(true);
        });
        Ok(Shutdown { rx })
    }

    /// Whether the agent is stopping already.
    fn stopping(&self) -> bool {
        *self.rx.borrow()
    }

    async fn wait(&mut self) {
        let _ = self.rx.wait_for(|stop| *stop).await;
    }
}

#[cfg(test)]
mod tests {
    use super::{headless_args, refusal, serves};

    fn message(id: &str, kind: super::BusKind, hop: u32) -> super::bus::Message {
        super::bus::Message {
            id: id.into(),
            kind,
            from: "ses_a".into(),
            from_name: "a".into(),
            to: "ses_me".into(),
            to_name: "me".into(),
            reply_to: None,
            body: "go".into(),
            sent: 0,
            hop,
            project: String::new(),
            via: None,
            from_kind: None,
            repo: None,
            task: None,
        }
    }

    /// A clock a test moves by hand, and a limit reading it.
    fn hand_limit() -> (
        super::relayed::Limit,
        std::sync::Arc<std::sync::Mutex<std::time::Instant>>,
    ) {
        let now = std::sync::Arc::new(std::sync::Mutex::new(std::time::Instant::now()));
        let n = now.clone();
        let limit =
            super::relayed::Limit::with_clock(std::sync::Arc::new(move || *n.lock().unwrap()));
        (limit, now)
    }

    /// Screening that takes every request, with no repository.
    fn take_all(_: &super::bus::Message) -> Result<Option<super::agent_requests::Target>, String> {
        Ok(None)
    }

    /// The ids waiting.
    fn waiting(held: &super::Held) -> Vec<String> {
        held.q.iter().map(|w| w.m.id.clone()).collect()
    }

    /// D125: messages that start turns wait for the limit on turns from
    /// other agents, in order, at most 50 counting those waiting elsewhere,
    /// and start as the window passes; one too far along its chain never
    /// waits; one that needs no turn is handed straight back.
    #[tokio::test]
    async fn messages_wait_for_the_limit_at_most_fifty_and_drain_with_time() {
        use super::relayed::limit::{MAX_TURNS, MAX_WAITING, WINDOW};
        use super::BusKind;
        let (limit, now) = hand_limit();
        let cancels = super::bus::ask::Cancels::default();
        let mut held = super::Held::default();
        for _ in 0..MAX_TURNS {
            limit.start();
        }
        let progress = message("p", BusKind::Progress, 0);
        assert_eq!(
            held.arrive(None, &cancels, 0, progress.clone(), &take_all)
                .await,
            Some(progress)
        );
        assert_eq!(
            held.arrive(
                None,
                &cancels,
                0,
                message("far", BusKind::Request, 4),
                &take_all
            )
            .await,
            None
        );
        assert!(held.q.is_empty(), "too far along its chain: it never waits");
        for i in 0..MAX_WAITING - 1 {
            let kind = if i % 2 == 0 {
                BusKind::Request
            } else {
                BusKind::Response
            };
            held.arrive(
                None,
                &cancels,
                0,
                message(&format!("m{i}"), kind, 1),
                &take_all,
            )
            .await;
        }
        assert_eq!(held.q.len(), MAX_WAITING - 1);
        // One waiting elsewhere (the agent's own line) fills it.
        held.arrive(
            None,
            &cancels,
            1,
            message("over", BusKind::Request, 1),
            &take_all,
        )
        .await;
        assert_eq!(
            held.q.len(),
            MAX_WAITING - 1,
            "the 51st waiting isn't taken"
        );
        held.arrive(
            None,
            &cancels,
            0,
            message("last", BusKind::Request, 1),
            &take_all,
        )
        .await;
        assert_eq!(held.q.len(), MAX_WAITING);
        held.arrive(
            None,
            &cancels,
            0,
            message("past", BusKind::Response, 1),
            &take_all,
        )
        .await;
        assert_eq!(held.q.len(), MAX_WAITING);
        // Neither past the line waits.
        assert!(!waiting(&held).iter().any(|id| id == "past" || id == "over"));
        // No room: nothing starts until the window passes.
        assert!(held.next(&limit).is_none());
        *now.lock().unwrap() += WINDOW / 2;
        assert!(held.next(&limit).is_none());
        *now.lock().unwrap() += WINDOW / 2;
        let mut started = Vec::new();
        while let Some(w) = held.next(&limit) {
            assert!(w.waited, "it waited for room: checked again as it starts");
            limit.start();
            started.push(w.m.id);
        }
        assert_eq!(
            started.len(),
            MAX_TURNS,
            "30 start, then the rest wait again"
        );
        assert_eq!(started[0], "m0");
        assert_eq!(held.q.len(), MAX_WAITING - MAX_TURNS);
        *now.lock().unwrap() += WINDOW;
        while let Some(w) = held.next(&limit) {
            limit.start();
            started.push(w.m.id);
        }
        assert_eq!(started.len(), MAX_WAITING);
        assert_eq!(started.last().map(String::as_str), Some("last"));
    }

    /// #397: a response to a request the agent sent, arriving with 50
    /// waiting, still waits and starts its turn, after those before it;
    /// one with no `reply_to` (which the broker never sends) doesn't skip
    /// the cap, nor does a request or a notice-like progress note.
    #[tokio::test]
    async fn a_response_to_our_request_waits_past_the_cap_and_starts_in_order() {
        use super::relayed::limit::{MAX_TURNS, MAX_WAITING, WINDOW};
        use super::BusKind;
        let (limit, now) = hand_limit();
        for _ in 0..MAX_TURNS {
            limit.start();
        }
        let cancels = super::bus::ask::Cancels::default();
        let mut held = super::Held::default();
        for i in 0..MAX_WAITING {
            held.arrive(
                None,
                &cancels,
                0,
                message(&format!("r{i}"), BusKind::Request, 0),
                &take_all,
            )
            .await;
        }
        assert_eq!(held.q.len(), MAX_WAITING);
        // Not the agent's own: turned away.
        for (id, kind) in [("forged", BusKind::Response), ("req", BusKind::Request)] {
            held.arrive(None, &cancels, 0, message(id, kind, 0), &take_all)
                .await;
        }
        assert_eq!(held.q.len(), MAX_WAITING);
        let mut answer = message("answer", BusKind::Response, 1);
        answer.reply_to = Some("our_request".into());
        held.arrive(None, &cancels, 0, answer, &take_all).await;
        assert_eq!(held.q.len(), MAX_WAITING + 1, "it waits past the cap");
        assert_eq!(waiting(&held).last().map(String::as_str), Some("answer"));
        // It waits its turn under the rate, then starts after those before it.
        assert!(held.next(&limit).is_none());
        let mut started = Vec::new();
        for _ in 0..3 {
            *now.lock().unwrap() += WINDOW;
            while let Some(w) = held.next(&limit) {
                limit.start();
                started.push(w.m.id);
            }
        }
        assert_eq!(started.len(), MAX_WAITING + 1);
        assert_eq!(started.last().map(String::as_str), Some("answer"));
    }

    /// D125: a request screening would refuse (its sender, its
    /// repository, `bus_receive`) is refused as it comes: it never waits
    /// behind the rate nor takes a place. A cancelled request waiting
    /// gives its place back.
    #[tokio::test]
    async fn a_request_is_screened_as_it_comes_and_a_cancel_frees_its_place() {
        use super::relayed::limit::{MAX_TURNS, MAX_WAITING};
        use super::BusKind;
        let (limit, _now) = hand_limit();
        for _ in 0..MAX_TURNS {
            limit.start();
        }
        let cancels = super::bus::ask::Cancels::default();
        let mut held = super::Held::default();
        let refuse_all =
            |_: &super::bus::Message| -> Result<Option<super::agent_requests::Target>, String> {
                Err("Refused by the receiving session.".into())
            };
        for i in 0..MAX_WAITING + 5 {
            held.arrive(
                None,
                &cancels,
                0,
                message(&format!("r{i}"), BusKind::Request, 0),
                &refuse_all,
            )
            .await;
        }
        assert!(held.q.is_empty(), "refused on arrival: none waits");
        // A response isn't screened: it waits.
        held.arrive(
            None,
            &cancels,
            0,
            message("resp", BusKind::Response, 0),
            &refuse_all,
        )
        .await;
        assert_eq!(waiting(&held), vec!["resp"]);
        // Fill the line, cancel one: its place is free again.
        for i in 1..MAX_WAITING {
            held.arrive(
                None,
                &cancels,
                0,
                message(&format!("w{i}"), BusKind::Request, 0),
                &take_all,
            )
            .await;
        }
        assert_eq!(held.q.len(), MAX_WAITING);
        held.arrive(
            None,
            &cancels,
            0,
            message("late", BusKind::Request, 0),
            &take_all,
        )
        .await;
        assert!(!waiting(&held).contains(&"late".to_string()));
        cancels.cancel("w3");
        held.arrive(
            None,
            &cancels,
            0,
            message("late2", BusKind::Request, 0),
            &take_all,
        )
        .await;
        let ids = waiting(&held);
        assert!(!ids.contains(&"w3".to_string()), "the cancelled one left");
        assert_eq!(ids.last().map(String::as_str), Some("late2"));
        assert_eq!(ids.len(), MAX_WAITING);
        assert!(!cancels.is_cancelled("w3"), "forgotten once dealt with");
    }

    /// D125: `Held::room` is done when the limit has room for what waits,
    /// and never when nothing waits. Paused time: nothing sleeps.
    #[tokio::test(start_paused = true)]
    async fn room_comes_when_the_window_passes() {
        use super::relayed::limit::{MAX_TURNS, WINDOW};
        use std::time::Duration;
        let at = std::time::Instant::now();
        let limit = super::relayed::Limit::with_clock(std::sync::Arc::new(move || at));
        let cancels = super::bus::ask::Cancels::default();
        let mut held = super::Held::default();
        for _ in 0..MAX_TURNS {
            limit.start();
        }
        // Nothing waits: never done.
        assert!(tokio::time::timeout(WINDOW * 2, held.room(&limit))
            .await
            .is_err());
        held.arrive(
            None,
            &cancels,
            0,
            message("m", super::BusKind::Request, 0),
            &take_all,
        )
        .await;
        // Something waits: done once the window has passed, not before.
        assert!(
            tokio::time::timeout(WINDOW - Duration::from_secs(1), held.room(&limit))
                .await
                .is_err()
        );
        assert!(
            tokio::time::timeout(WINDOW + Duration::from_secs(1), held.room(&limit))
                .await
                .is_ok()
        );
    }
    use telchar_core::bus::SessionKind;

    /// A request's session and the agent's own turn never get the same
    /// session: whichever takes it first holds it until it drops.
    #[test]
    fn a_request_and_an_own_turn_never_share_a_session() {
        use super::Claimed;
        let sessions = std::sync::Arc::default();
        let own = Claimed::take(&sessions, "ses_own").unwrap();
        // Taken: a second own turn waits, and a request is told it's busy.
        assert!(Claimed::take(&sessions, "ses_own").is_none());
        let (id, req) = Claimed::choose(
            &sessions,
            |busy| {
                assert_eq!(busy, ["ses_own".to_string()]);
                Ok("ses_other".to_string())
            },
            |s| s.clone(),
        )
        .unwrap();
        assert_eq!(id, "ses_other");
        // One that picks a session in use anyway is refused.
        let e = Claimed::choose(&sessions, |_| Ok("ses_own".to_string()), |s| s.clone())
            .err()
            .unwrap();
        assert!(e.to_string().contains("in use"), "{e}");
        // The request's session is out of an own turn's reach too.
        assert!(Claimed::take(&sessions, "ses_other").is_none());
        drop(own);
        assert!(Claimed::take(&sessions, "ses_own").is_some());
        drop(req);
        assert!(sessions.lock().unwrap().is_empty());
    }

    /// The service manager gives a stopping agent longer than the minute
    /// it gives its running requests.
    #[test]
    fn the_service_waits_longer_than_the_agent() {
        assert_eq!(super::STOP_WAIT.as_secs(), 60);
        assert!(
            u64::from(telchar_core::agent_service::STOP_TIMEOUT_SECS) > super::STOP_WAIT.as_secs()
        );
    }

    #[test]
    fn only_foreground_senders_are_served() {
        assert!(serves(Some(SessionKind::Interactive)));
        assert!(serves(Some(SessionKind::Background)));
        for k in [Some(SessionKind::Headless), Some(SessionKind::Run), None] {
            assert!(!serves(k), "{k:?}");
        }
    }

    #[test]
    fn the_refusal_says_why() {
        let r = refusal("worker", "other-agent", Some(SessionKind::Headless));
        assert!(r.contains("only your foreground Telchar sessions"), "{r}");
        assert!(r.contains("other-agent is a headless session"), "{r}");
        let r = refusal("worker", "relay", None);
        assert!(
            r.contains("not a session that says it's a foreground one"),
            "{r}"
        );
    }

    fn args(a: &[&str]) -> bool {
        headless_args(a.iter().map(std::ffi::OsString::from))
    }

    #[test]
    fn only_a_headless_run_drops_tailbus_agent() {
        assert!(args(&["--headless", "--name", "a"]));
        assert!(args(&["--name", "a", "--headless"]));
        assert!(!args(&[]));
        assert!(!args(&["run", "hi"]));
        assert!(!args(&["--headless-x"]));
        assert!(!args(&["run", "--", "--headless"]));
    }
}
