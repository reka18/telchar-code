//! `telchar --headless --name NAME` (D91, D101): one long-lived session
//! with no terminal and no UI, on the local bus under `NAME`. `telchar
//! headless` sets it up and its service runs it. A `telchar headless`
//! agent whose answers say so is on tailbus too, as `NAME@machine` (D126):
//! its service sets `TAILBUS_AGENT=NAME`, and it runs tailbus's MCP server
//! as a foreground session does. Otherwise it never joins tailbus:
//! `TAILBUS_AGENT` is taken out of its environment at startup, so neither
//! it nor anything it starts sees it, and tailbus's MCP client isn't
//! started. (A tailbus MCP server configured by hand is left alone.)
//!
//! - On tailbus (D126), it takes requests from any peer on the tailnet,
//!   each naming one of its repositories in its first lines (`repo:` and
//!   `task:`, [`telchar_core::tailbus_peer::named`]), checked as a local
//!   bus request's are; the `tailbus_receive` rule still applies. They
//!   wait with the local bus's for the limit on turns from other agents
//!   (D125, uncounted hops), are always answered, and its asks go to the
//!   tailbus sender as a tailbus `ask` ([`telchar_core::tailbus_asks`]).
//!   When it stops, tailbus requests still waiting are answered "not
//!   taken" (#397).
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
//!   when it's left clean. The repository is checked first, once the
//!   receive rules took the sender ([`Screening`], #439): one the agent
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
use std::path::{Path, PathBuf};
use std::sync::Arc;
use telchar_core::agent_requests;
use telchar_core::bus::{self, client, Kind as BusKind, SessionKind};
use telchar_core::config;
use telchar_core::permission::{Fixed, Reply, Request};
use telchar_core::relayed;
use telchar_core::session::{Options, Session, Sink};
use telchar_core::tailbus_peer as peer;

use crate::headless_msg::{Asking, Carry, Msg, Tailbus};

/// The session meta key a headless session's name is kept under. Its
/// value is the name D91 took from tailbus, so an agent keeps its session
/// when it moves to `--name` with the same name.
pub(crate) const META: &str = agent_requests::AGENT_META;

/// The context key a tailbus request's place is given under (D110,
/// D126): its repository, worktree and branch.
const PLACE_CONTEXT: &str = "telchar-request-place";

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
    /// A `telchar headless` agent that's on tailbus too (D126): it joins
    /// under `TAILBUS_AGENT`, which its service sets to its name.
    pub tailbus: bool,
    /// The user's tailbus folder, `TAILBUS_HOME` for the tailbus MCP
    /// server it starts (#426): the agent's own `HOME` would put the
    /// daemon's socket inside the agent's home.
    pub tailbus_home: Option<PathBuf>,
    /// Where it says whether it got on tailbus, for the dashboard (#426,
    /// [`telchar_core::agents::TailbusStatus`]).
    pub tailbus_status: Option<PathBuf>,
    /// Where it says why its last request failed, for the dashboard
    /// (#451, [`telchar_core::agents::Failure`]).
    pub last_failure: Option<PathBuf>,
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

/// The name the agent joins tailbus under (D126): `TAILBUS_AGENT`, which
/// its service and `telchar __agent` set to its own name. Anything else
/// (unset, turned off, another name) keeps it off tailbus: `Err` says why.
fn tailbus_name(name: &str) -> Result<String, String> {
    match peer::agent(Some(true)) {
        Ok(Some(n)) if n == name => Ok(n),
        Ok(Some(n)) => Err(format!(
            "{} is {n}, not the agent's name {name}",
            peer::AGENT_ENV
        )),
        Ok(None) => Err(format!(
            "{} isn't set, or {}=0 turns it off",
            peer::AGENT_ENV,
            peer::OFF_ENV
        )),
        Err(e) => Err(e),
    }
}

/// Say "not on tailbus" and why: in the log, and where the dashboard
/// looks (#426).
fn not_on_tailbus(status: Option<&Path>, why: &str) {
    log(format!("not on tailbus: {why}"));
    said_tailbus(
        status,
        &telchar_core::agents::TailbusStatus::Off {
            reason: why.to_string(),
        },
    );
}

/// Write the agent's status on tailbus at `status` (#426), when it has
/// one; a failure is logged, never fatal.
pub(crate) fn said_tailbus(status: Option<&Path>, st: &telchar_core::agents::TailbusStatus) {
    if let Some(p) = status {
        if let Err(e) = telchar_core::agents::write_tailbus_status(p, st) {
            log(format!("couldn't note whether it's on tailbus: {e}"));
        }
    }
}

/// Whether tailbus answers a call from the agent (`msg_inbox`, which takes
/// nothing): `Err` with what it said when it refuses.
async fn tailbus_answers(mcp: &telchar_core::mcp::Mcp, server: &str) -> Result<(), String> {
    let c = mcp
        .client(server)
        .ok_or_else(|| "its MCP server isn't running".to_string())?;
    let r = c
        .call_raw("msg_inbox", serde_json::json!({}))
        .await
        .map_err(|e| format!("{e:#}"))?;
    let (text, is_error) = telchar_core::mcp::result_text(&r);
    if is_error {
        return Err(text.trim().to_string());
    }
    Ok(())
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
#[derive(Default)]
struct Quiet {
    /// This request's wait was logged (D130): one line per request.
    waited: bool,
}

impl Sink for Quiet {
    fn text(&mut self, _delta: &str) {}
    fn waiting(&mut self, note: Option<&str>) {
        if let Some(n) = note.filter(|_| !self.waited) {
            self.waited = true;
            log(n);
        }
    }
    fn step_end(&mut self, _: &telchar_ai::FinishReason, _: &telchar_ai::Usage) {
        self.waited = false;
    }
    fn retry(&mut self, _: u32, _: &str, _: std::time::Duration) {
        self.waited = false;
    }
    fn auto_notice(&mut self, n: &telchar_core::auto_mode::Notice) {
        for line in log_lines(n) {
            log(line);
        }
    }
    /// A call the classifier allowed gets a line of its own (#471), so
    /// the log says who allowed it; rules and the fast path log nothing.
    fn auto_allowed(&mut self, line: &str) {
        log(line);
    }
}

/// The log's lines for auto mode's notice `n`: its text, then why a
/// check had no usable answer, when it had none (#457).
fn log_lines(n: &telchar_core::auto_mode::Notice) -> Vec<String> {
    let mut out = vec![n.text.clone()];
    if let Some(why) = &n.why {
        out.push(telchar_core::auto_mode::why_line(why));
    }
    out
}

pub(crate) fn log(line: impl AsRef<str>) {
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
    asks: Asking,
    mcp: Arc<telchar_core::mcp::Mcp>,
    /// The agent on tailbus (D126): what its sessions share.
    tailbus: Option<Tailbus>,
}

impl Opener {
    /// The session in `cwd` with `loaded`'s config, continuing `resume`
    /// (or taking `id` when it's stored), titled `title`, asking with
    /// `asks` (the agent's, or a request's own).
    fn open(
        &self,
        asks: &Asking,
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
                questioner: Some(asks.router()),
                mcp: Some(self.mcp.clone()),
            },
            if self.auto {
                Arc::new(Fixed(Reply::Once(None)))
            } else {
                asks.router()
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
        // On tailbus only when the agent is (D126), whatever
        // `TAILBUS_AGENT` says (D101); its sessions share what was
        // answered and what they wait on.
        match &self.tailbus {
            Some(t) => {
                s.set_tailbus_server(Some(t.server.clone()));
                s.set_answers(t.answered.clone());
                s.set_relayed_awaited(t.awaited.clone());
            }
            None => s.set_tailbus_server(None),
        }
        // Nobody attends it: a missing Claude Code says where to set it up.
        s.set_unattended(true);
        // A grant for the session that a secret's guard covers is kept
        // for no one (see `bus::ask`).
        asks.set_guarded(&s.gate_for_bus());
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
    let mut loaded = config::load(&cwd)?;
    // The user's own tailbus server, when its config runs one, finds the
    // daemon in the user's tailbus folder too, not in the agent's home
    // (#426); the one Telchar adds is given it in `peer::join`.
    if let Some(h) = &opts.tailbus_home {
        peer::give_home(&mut loaded.config.mcp.servers, h);
    }
    let loaded = loaded;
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
    let bus_asks = bus::ask::Asks::new(bus::ask::ask_timeout(), REFUSAL);
    // On tailbus too (D126): under its own name, through tailbus's MCP
    // server (the user's own, when the agent's config runs one).
    // What it said last time is gone: it's starting again (#426).
    let tb_status = opts.tailbus_status.as_deref();
    if let Some(p) = tb_status {
        telchar_core::agents::clear_tailbus_status(p);
    }
    // What went wrong before is old news too (#451).
    if let Some(p) = opts.last_failure.as_deref() {
        telchar_core::agents::clear_failure(p);
    }
    let tb_name = if opts.tailbus {
        match tailbus_name(&name) {
            Ok(n) => Some(n),
            Err(why) => {
                not_on_tailbus(tb_status, &why);
                None
            }
        }
    } else {
        None
    };
    let tailbus = tb_name.as_ref().map(|_| {
        let server = peer::user_server(&loaded.config.mcp.servers)
            .unwrap_or_else(|| peer::SERVER.to_string());
        let answered = relayed::Answered::default();
        let asks = telchar_core::tailbus_asks::Asks::new(
            mcp.clone(),
            &server,
            bus::ask::ask_timeout(),
            REFUSAL,
            bus_asks.cancels(),
            answered.clone(),
        );
        asks.set_log(std::sync::Arc::new(|l: String| log(l)));
        Tailbus {
            mcp: mcp.clone(),
            asks,
            server,
            answered,
            awaited: relayed::Awaited::default(),
        }
    });
    let asks = Asking {
        bus: bus_asks.clone(),
        tb: tailbus.as_ref().map(|t| t.asks.clone()),
    };
    let mut opener = Opener {
        name: name.clone(),
        agent: opts.agent.clone(),
        model: opts.model.clone(),
        auto: opts.auto,
        auto_mode: opts.auto_mode,
        asks: asks.clone(),
        mcp: mcp.clone(),
        tailbus: tailbus.clone(),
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
    bus_asks.set_bus(b.clone());
    s.set_bus(Some(b.clone()));
    let local = Some(b);
    // Then tailbus (D126): a failure leaves it on the local bus only.
    let mut tailbus_rx = None;
    if let (Some(n), Some(t)) = (&tb_name, &tailbus) {
        match peer::join(
            &mcp,
            &loaded.config.mcp.servers,
            n,
            &s.tailbus_billing(),
            &s.model_spec,
            opts.tailbus_home.as_deref(),
        )
        .await
        {
            Ok(()) => {
                log(format!("joining tailbus as {n}…"));
                // Pending until tailbus answers a call as this agent: one
                // it refuses (another holds the name, say) is said, and it
                // stays on the local bus only.
                match tailbus_answers(&mcp, &t.server).await {
                    Ok(()) => {
                        let (wtx, wrx) = tokio::sync::mpsc::unbounded_channel();
                        tokio::spawn(peer::wait_loop(mcp.clone(), t.server.clone(), wtx));
                        tailbus_rx = Some(wrx);
                        log(format!(
                            "on tailbus as {n}: any peer on the tailnet can send it requests, and their senders answer its asks"
                        ));
                        said_tailbus(tb_status, &telchar_core::agents::TailbusStatus::On);
                    }
                    Err(e) => {
                        not_on_tailbus(tb_status, &format!("tailbus refused {n}: {e}"));
                        opener.tailbus = None;
                        s.set_tailbus_server(None);
                    }
                }
            }
            Err(e) => {
                not_on_tailbus(tb_status, &e);
                opener.tailbus = None;
                s.set_tailbus_server(None);
            }
        }
    }
    let carry = Carry {
        b: local.clone(),
        tb: opener.tailbus.clone(),
        failures: opts.last_failure.clone(),
    };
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
    bus_asks.set_stop(stop.rx.clone(), SHUTTING_DOWN);
    if let Some(t) = &asks.tb {
        t.set_stop(stop.rx.clone(), SHUTTING_DOWN);
    }
    // Cancels are taken as they come, whatever is running; the rest wait
    // their turn here, from both transports in one line.
    let cancels = asks.cancels();
    let (work_tx, work_rx) = tokio::sync::mpsc::unbounded_channel();
    let parallel = repos.is_some();
    let (cancel_tx, cancel_rx) = tokio::sync::mpsc::unbounded_channel();
    let called_off = parallel.then_some(cancel_tx);
    if let Some(rx) = local_rx {
        forward_cancels(
            rx,
            cancels.clone(),
            local.clone(),
            called_off.clone(),
            work_tx.clone(),
        );
    }
    let route = match (tailbus_rx, &opener.tailbus) {
        (Some(rx), Some(t)) => Some(crate::headless_msg::route_tailbus(
            rx,
            t.clone(),
            cancels.clone(),
            called_off,
            work_tx.clone(),
            crate::headless_msg::PauseNote {
                name: name.clone(),
                status: opts.tailbus_status.clone(),
            },
        )),
        _ => None,
    };
    drop(work_tx);
    let mut work_rx = Some(work_rx);
    if let Some(r) = repos {
        // Requests at once, up to the agent's limit (D110, stage 3).
        let sh = Arc::new(Shared {
            name,
            c: carry,
            repos: r,
            opener,
            store,
            sessions: Arc::default(),
            receive: s.gate_for_bus().with_own_origin(),
        });
        let intake = Intake {
            work: work_rx,
            called_off: cancel_rx,
            route,
        };
        serve_parallel(sh, s, loaded, cwd, intake, stop).await?;
    } else {
        // One at a time in its workspace, which keeps no two apart.
        drop(cancel_rx);
        let ctx = Ctx {
            asks: &asks,
            c: &carry,
        };
        // Messages that start turns wait here for the limit on turns from
        // other agents (D125), which the session counts as each starts.
        let mut held = Held::default();
        loop {
            let limit = s.relayed_limit();
            held.purge(&carry, &cancels).await;
            let Some(Waiting { m, waited, .. }) = held.next(&limit) else {
                tokio::select! {
                    m = recv(&mut work_rx) => match m {
                        // A message that needs no turn is dealt with now;
                        // a request is screened as it comes, and one that
                        // is taken waits its turn in `held`.
                        Some(m) => {
                            let gate = s.gate_for_bus();
                            let screen = Screening { name: &name, gate: &gate, repos: None };
                            if let Some(m) = held.arrive(&carry, &cancels, 0, m, &screen).await {
                                let _ = serve(&mut s, &ctx, m, &mut stop).await;
                            }
                        }
                        None => work_rx = None,
                    },
                    _ = held.room(&limit) => {}
                    _ = stop.wait() => break,
                }
                continue;
            };
            if m.is_request() && m.cancelled(&cancels) {
                dropped(&carry, &cancels, &m).await;
                continue;
            }
            // One that waited for room is checked again as it starts: the
            // receive rules may refuse its sender now (#478).
            if m.is_request() && waited {
                if let Err(text) = starts(&name, &s.gate_for_bus(), None, &m) {
                    refuse(&carry, &cancels, &m, &text).await;
                    continue;
                }
            }
            // One at a time: working while it runs.
            let request = m.is_request();
            if request {
                tell_counts(local.as_ref(), 1, 0).await;
            }
            let served = serve(&mut s, &ctx, m, &mut stop).await;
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
        let unread = unread(route, &mut work_rx).await;
        held.leave(&carry, unread).await;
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
/// elsewhere. A request is screened as it comes ([`Screening`]), so one that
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
    m: Msg,
    /// Where a request runs, as [`Screening`] found it when it came.
    target: Option<agent_requests::Target>,
    /// It waited for room: what was checked when it came is checked again
    /// as it starts.
    waited: bool,
}

/// What [`Held::arrive`] screens a request with, in two steps it runs
/// either side of the limits on waiting ([`Screening`]).
trait Screen {
    /// Whether the agent takes a request from its sender at all: `Err`
    /// with the refusal ([`admit`]).
    fn admit(&self, m: &Msg) -> std::result::Result<(), String>;
    /// Where a request from a sender it takes runs: `Err` with the
    /// refusal ([`place`]).
    fn place(&self, m: &Msg) -> std::result::Result<Option<agent_requests::Target>, String>;
}

impl Held {
    /// A message from another session. Returned when it needs no turn, for
    /// the caller to deal with now; otherwise it waits here, or is dealt
    /// with at once: a request its sender called off is dropped; a
    /// request is checked in this order and answered at once by the first
    /// check that refuses it: its sender (`screen.admit`, #439), then the
    /// limits (too far along its chain, or too many waiting, `elsewhere`
    /// besides these), then where it runs (`screen.place`); a response
    /// too far along is logged. None of those run or wait. A response to
    /// a request the agent sent waits however many do (#397).
    async fn arrive(
        &mut self,
        c: &Carry,
        cancels: &relayed::Cancels,
        elsewhere: usize,
        m: Msg,
        screen: &dyn Screen,
    ) -> Option<Msg> {
        if !m.starts_turn() {
            return Some(m);
        }
        self.purge(c, cancels).await;
        if m.is_request() && m.cancelled(cancels) {
            dropped(c, cancels, &m).await;
            return None;
        }
        if self.q.iter().any(|w| w.m.id() == m.id()) {
            return None;
        }
        // Its sender first, so one the receive rules refuse gets only
        // that refusal, never one that says how full the line is, how far
        // along its chain the request came, or what it named (#439).
        if m.is_request() {
            if let Err(text) = screen.admit(&m) {
                refuse(c, cancels, &m, &text).await;
                return None;
            }
        }
        // A response to a request this agent sent is never turned away by
        // the cap (#397): on the bus, the broker sends one only to the
        // session that asked, once; on tailbus, one naming a request its
        // sessions sent, once. It still waits its turn under the rate.
        if let Some((why, line)) = c.arrival(&m, self.q.len() + elsewhere) {
            if m.is_request() {
                log(line);
                refuse(c, cancels, &m, &why).await;
            } else {
                log(format!("{line}: {}", m.first_line()));
                c.ack(&m).await;
            }
            return None;
        }
        // Then where it runs: one past the limits costs no repository
        // check.
        let target = if m.is_request() {
            match screen.place(&m) {
                Ok(t) => t,
                Err(text) => {
                    refuse(c, cancels, &m, &text).await;
                    return None;
                }
            }
        } else {
            None
        };
        self.q.push_back(Waiting {
            m,
            target,
            waited: false,
        });
        None
    }

    /// Drop the requests waiting here that their senders called off, and
    /// the replies the agent's model read meanwhile with `bus_wait` or
    /// `bus_inbox` (#407): each gives its place back.
    async fn purge(&mut self, c: &Carry, cancels: &relayed::Cancels) {
        self.q.retain(|w| {
            let read = c.taken(&w.m);
            if read {
                log(read_already(&w.m));
            }
            !read
        });
        let (gone, kept): (Vec<Waiting>, Vec<Waiting>) = std::mem::take(&mut self.q)
            .into_iter()
            .partition(|w| w.m.is_request() && w.m.cancelled(cancels));
        self.q = kept.into();
        for w in gone {
            dropped(c, cancels, &w.m).await;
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

    /// The agent stops: what waits on the local bus stays in its
    /// mailbox, for when it's back; tailbus requests waiting here, and
    /// those delivered and not read yet (`unread`), are answered "not
    /// taken" (#397, D126).
    async fn leave(&mut self, c: &Carry, unread: Vec<Msg>) {
        let mut waiting: Vec<Msg> = std::mem::take(&mut self.q)
            .into_iter()
            .map(|w| w.m)
            .collect();
        waiting.extend(unread);
        closing(c, waiting).await;
    }
}

/// The agent stops: of `waiting`, what came over the local bus stays in
/// its mailbox, for when it's back; a tailbus request is answered "not
/// taken" (#397, D126), and anything else from tailbus is dropped.
async fn closing(c: &Carry, waiting: Vec<Msg>) {
    for m in &waiting {
        match m {
            Msg::Bus(_) => log(format!(
                "left waiting {} {} from {} for when the agent is back",
                m.kind(),
                m.id(),
                m.from()
            )),
            Msg::Tailbus(_) if m.is_request() => log(format!(
                "answered tailbus request {} from {}: not taken, the agent stopped",
                m.id(),
                m.from()
            )),
            Msg::Tailbus(_) => {}
        }
    }
    c.answer_closed(waiting).await;
}

/// What waits in `rx`, not read yet, as the agent stops: what tailbus
/// delivered and `route` hasn't passed on yet included.
async fn unread(
    route: Option<crate::headless_msg::TailbusRoute>,
    rx: &mut Option<tokio::sync::mpsc::UnboundedReceiver<Msg>>,
) -> Vec<Msg> {
    if let Some(r) = route {
        r.drain().await;
    }
    let mut out = Vec::new();
    if let Some(rx) = rx {
        while let Ok(m) = rx.try_recv() {
            out.push(m);
        }
    }
    out
}

/// The log's line for a reply the model read already.
fn read_already(m: &Msg) -> String {
    format!(
        "{} {} from {} was read with bus_wait or bus_inbox: no turn of its own",
        m.kind(),
        m.id(),
        m.from()
    )
}

/// A request its sender called off before it started: marked handled and
/// forgotten, not answered (the cancel answered it).
async fn dropped(c: &Carry, cancels: &relayed::Cancels, m: &Msg) {
    log(format!(
        "dropped request {} from {}: its sender called it off",
        m.id(),
        m.from()
    ));
    c.ack(m).await;
    cancels.forget(m.carrier(), m.id());
}

/// What serving a message one at a time needs besides the session.
struct Ctx<'a> {
    asks: &'a Asking,
    c: &'a Carry,
}

/// What every request of an agent with repositories shares while several
/// run at once (D110, stage 3).
struct Shared {
    name: String,
    c: Carry,
    repos: RepoAgent,
    opener: Opener,
    store: telchar_core::store::Store,
    /// The sessions requests (and the agent's own turns) run in now: a
    /// request continues a session not among them.
    sessions: Arc<std::sync::Mutex<std::collections::HashSet<String>>>,
    /// Whether to take a request: the agent's session's rules, read while
    /// its own turns run too, with an origin of its own, so screening a
    /// request never resets the origin of an own turn running meanwhile.
    receive: telchar_core::permission::Gate,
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
    m: Msg,
    target: agent_requests::Target,
    /// It waited in the queue: its repository is checked again when it
    /// starts.
    waited: bool,
}

/// What a task of [`serve_parallel`] was doing.
enum Running {
    /// Serving this request (kept to answer it if its task fails).
    Request(Box<Msg>),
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
    intake: Intake,
    mut stop: Shutdown,
) -> Result<()> {
    let Intake {
        work: mut work_rx,
        called_off: mut cancel_rx,
        route,
    } = intake;
    use crate::headless_queue::{queued_note, Arrived, Queue};
    let cancels = sh.opener.asks.cancels();
    let mut q: Queue<Job> = Queue::new(sh.repos.answers.limit() as usize);
    let mut tasks: tokio::task::JoinSet<Done> = tokio::task::JoinSet::new();
    let mut ids: std::collections::HashMap<tokio::task::Id, Running> = Default::default();
    let own_id = s.id.clone();
    let mut own: Option<Session> = Some(s);
    let mut own_waiting: std::collections::VecDeque<Msg> = Default::default();
    // Replies to requests a request's session sent, left for that session
    // to read while it runs (#410); one it didn't read runs in the agent's
    // own session once it's done, as any reply does.
    let mut parked: Vec<Msg> = Vec::new();
    // Requests and responses wait here for the limit on turns from other
    // agents (D125), for the agent as a whole, once screened: a request
    // counts as it leaves the wait (it runs in a session of its own), a
    // reply as its turn starts in the agent's own session.
    let limit = telchar_core::relayed::Limit::default();
    let mut held = Held::default();
    let screen_repo = Screening {
        name: &sh.name,
        gate: &sh.receive,
        repos: Some(&sh.repos),
    };
    publish(&sh, &q).await;
    loop {
        held.purge(&sh.c, &cancels).await;
        // Replies a session's model read meanwhile are handled (#407),
        // and a parked one whose session is done runs as any reply does.
        let read = |m: &Msg| {
            let t = sh.c.taken(m);
            if t {
                log(read_already(m));
            }
            !t
        };
        own_waiting.retain(read);
        parked.retain(read);
        let (go, stay): (Vec<_>, Vec<_>) = std::mem::take(&mut parked)
            .into_iter()
            .partition(|m| sh.c.claimed_elsewhere(m, &own_id, &sh.sessions).is_none());
        parked = stay;
        own_waiting.extend(go);
        while let Some(Waiting { m, target, waited }) = held.next(&limit) {
            if !m.is_request() {
                if let Some(by) = sh.c.claimed_elsewhere(&m, &own_id, &sh.sessions) {
                    log(format!(
                        "{} {} from {} is for session {by}, which sent its request",
                        m.kind(),
                        m.id(),
                        m.from()
                    ));
                    parked.push(m);
                } else {
                    own_waiting.push_back(m);
                }
                continue;
            }
            limit.start();
            if m.cancelled(&cancels) {
                dropped(&sh.c, &cancels, &m).await;
                continue;
            }
            if q.is_running(m.id()) || q.is_waiting(m.id()) {
                continue;
            }
            // Screened as it came; one that waited for room is checked
            // again as it starts.
            let Some(target) = target else { continue };
            let (id, from) = (m.id().to_string(), m.from().to_string());
            let note_on = m.clone();
            let job = Job { m, target, waited };
            match q.arrive(&id, job) {
                Arrived::Start(job) => spawn_request(&mut tasks, &mut ids, &sh, job, &stop),
                Arrived::Queued { place } => {
                    log(format!(
                        "queued request {id} from {from}: {} running, {} in line",
                        q.running(),
                        place
                    ));
                    let note = queued_note(&sh.name, q.running(), place);
                    sh.c.progress(&note_on, &note).await;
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
                        "{} {} {} from {}",
                        m.via(),
                        m.kind(),
                        m.id(),
                        m.from()
                    ));
                    let ended = run_turn(&mut s, &sh2.opener.asks, &sh2.c, &m, &mut stop2).await;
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
                Some(m) => {
                    if m.is_request() {
                        if m.cancelled(&cancels) {
                            dropped(&sh.c, &cancels, &m).await;
                            continue;
                        }
                        if q.is_running(m.id()) || q.is_waiting(m.id()) {
                            continue;
                        }
                    }
                    if let Some(m) = held.arrive(&sh.c, &cancels, q.queued() + own_waiting.len(), m, &screen_repo).await {
                        quick(&sh.c, &m).await;
                    }
                }
            },
            _ = held.room(&limit) => {}
            _ = tokio::time::sleep(own_wait.unwrap_or_default()), if own_wait.is_some() => {}
            Some((via, id)) = cancel_rx.recv() => {
                // One waiting for room gives its place back.
                held.purge(&sh.c, &cancels).await;
                // Only the request that came over the cancel's transport.
                if let Some(job) = q.cancel_if(&id, |j: &Job| j.m.carrier().name() == via) {
                    log(format!(
                        "dropped queued request {id} from {}: its sender called it off",
                        job.m.from()
                    ));
                    sh.c.ack(&job.m).await;
                    cancels.forget(job.m.carrier(), &id);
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
                            refuse(&sh.c, &cancels, &m, TASK_FAILED).await;
                        }
                        stopping = matches!(done, Some(Done::Request(Served::Stopping)))
                            || stop.stopping();
                        if stopping {
                            // Stopping: its place goes to nobody, and those
                            // waiting are answered below, none started.
                            q.release(m.id());
                        } else {
                            for (_, mut job) in q.finish(m.id()) {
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
                                s.set_bus(sh.c.b.clone());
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

    // Stopping. Requests still waiting never started: the local bus's are
    // left in its mailbox, not answered nor marked handled, so they're
    // delivered and run when the agent is back, as Claude Code keeps
    // undelivered messages for a session until its process starts again
    // (https://code.claude.com/docs/en/agent-view); tailbus keeps nothing
    // for it, so a tailbus request is answered "not taken" (#397, D126).
    let mut left: Vec<Msg> = Vec::new();
    for (id, job) in q.drain() {
        match job.m {
            Msg::Bus(_) => log(format!(
                "left queued request {id} from {} for when the agent is back",
                job.m.from()
            )),
            m => left.push(m),
        }
    }
    left.extend(own_waiting);
    left.extend(parked);
    left.extend(unread(route, &mut work_rx).await);
    held.leave(&sh.c, left).await;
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

/// What a parallel agent takes in: messages from both transports, the
/// requests called off, and tailbus's router to drain as it stops.
struct Intake {
    work: Option<tokio::sync::mpsc::UnboundedReceiver<Msg>>,
    called_off: tokio::sync::mpsc::UnboundedReceiver<crate::headless_msg::CalledOff>,
    route: Option<crate::headless_msg::TailbusRoute>,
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
    tell_counts(sh.c.b.as_ref(), q.running() as u32, q.queued() as u32).await;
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
/// The rest go to `work`, the line tailbus's messages join (D126).
fn forward_cancels(
    mut rx: tokio::sync::mpsc::UnboundedReceiver<bus::Message>,
    cancels: Arc<relayed::Cancels>,
    b: Option<bus::Bus>,
    called_off: Option<tokio::sync::mpsc::UnboundedSender<crate::headless_msg::CalledOff>>,
    work: tokio::sync::mpsc::UnboundedSender<Msg>,
) {
    tokio::spawn(async move {
        while let Some(m) = rx.recv().await {
            if m.kind == BusKind::Cancel {
                if let Some(r) = &m.reply_to {
                    log(format!("{} called off request {r}", m.from_name));
                    cancels.cancel(&bus::Transport, r);
                    if let Some(c) = &called_off {
                        let _ = c.send((relayed::Transport::name(&bus::Transport), r.clone()));
                    }
                }
                if let Some(b) = &b {
                    let _ = b.ack(&m.id).await;
                }
                continue;
            }
            if work.send(Msg::Bus(m)).is_err() {
                break;
            }
        }
    });
}

/// How serving a message ended.
enum Served {
    Done,
    /// The agent is shutting down.
    Stopping,
    /// Its sender called the request off part way.
    CalledOff,
}

/// The next message from either transport, or never when there's none.
async fn recv(rx: &mut Option<tokio::sync::mpsc::UnboundedReceiver<Msg>>) -> Option<Msg> {
    match rx {
        Some(rx) => rx.recv().await,
        None => std::future::pending().await,
    }
}

/// Refuse request `m` with `text`, unless its sender called it off
/// already: then nothing is answered (the cancel answered it), and it's
/// only marked handled and forgotten.
async fn refuse(c: &Carry, cancels: &relayed::Cancels, m: &Msg, text: &str) {
    if m.cancelled(cancels) {
        c.ack(m).await;
    } else {
        #[cfg(test)]
        tests::REFUSED.with(|r| r.borrow_mut().push((m.id().to_string(), text.to_string())));
        c.answer(m, text).await;
    }
    cancels.forget(m.carrier(), m.id());
}

/// Deal with a message that needs no turn: an ask (nobody here can answer
/// it), an answer to an ask no longer waited on, a progress note. False
/// for anything else. tailbus's are dealt with as they come
/// ([`crate::headless_msg::route_tailbus`]).
async fn quick(c: &Carry, m: &Msg) -> bool {
    let Msg::Bus(m) = m else {
        return !m.starts_turn();
    };
    let b = c.bus();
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

/// The checks a request passes before it runs or waits, in this order
/// ([`Held::arrive`] runs the limits on waiting between 2 and 3):
///
/// 1. on the local bus it's from a foreground session (D101; on tailbus
///    any peer may send, D126);
/// 2. the agent's rules take it from its sender (`bus_receive`, or
///    `tailbus_receive` by its address), whatever the request says: a
///    sender they refuse gets only "Refused by the receiving session.",
///    never a refusal that names the agent's repositories or says how its
///    request named one (#439). A rule that asks is answered here too (in
///    a headless agent nobody can answer it, so it refuses, unless the
///    agent's asks are `auto`): naming refusals depend on which
///    repositories the agent has, so an answer given before the ask, or
///    the ask skipped for a request that names one wrongly, would tell a
///    sender not yet allowed what the rules are there to keep from it;
/// 3. its repository is one of the agent's (D110: `Some` target; an agent
///    with no repositories takes none), named readably in the first
///    lines on tailbus (#436, #437).
///
/// Steps 1 and 2 are [`admit`], step 3 [`place`].
struct Screening<'a> {
    name: &'a str,
    gate: &'a telchar_core::permission::Gate,
    repos: Option<&'a RepoAgent>,
}

impl Screen for Screening<'_> {
    fn admit(&self, m: &Msg) -> std::result::Result<(), String> {
        admit(self.name, self.gate, m)
    }

    fn place(&self, m: &Msg) -> std::result::Result<Option<agent_requests::Target>, String> {
        place(self.name, self.repos, m)
    }
}

/// The refusal of a sender the agent's receive rules refuse ([`admit`]):
/// the same whatever its request says (#439).
const NOT_RECEIVED: &str = "Refused by the receiving session.";

/// Whether the agent takes a request from `m`'s sender at all, by who it
/// is alone ([`Screening`]'s steps 1 and 2). `Err` with the refusal.
fn admit(
    name: &str,
    gate: &telchar_core::permission::Gate,
    m: &Msg,
) -> std::result::Result<(), String> {
    // Only the user's foreground sessions on this machine (D101).
    if let Msg::Bus(b) = m {
        if !serves(b.from_kind) {
            log(format!(
                "refused a request from {} ({})",
                b.from_name,
                b.from_kind.map_or("unknown", SessionKind::as_str)
            ));
            return Err(refusal(name, &b.from_name, b.from_kind));
        }
    }
    let (action, title) = match m {
        Msg::Bus(_) => ("bus_receive", format!("Take a request from {}", m.from())),
        Msg::Tailbus(_) => (
            "tailbus_receive",
            format!("Take a request from {}: {}", m.from(), m.first_line()),
        ),
    };
    let req = Request {
        action: action.into(),
        resources: vec![m.from().to_string()],
        save: telchar_core::permission::literal_saves(&[m.from().to_string()]),
        title,
        access: None,
    };
    gate.set_origin(Some(m.from().to_string()));
    let allowed = tokio::task::block_in_place(|| gate.assert_receive(&req));
    gate.set_origin(None);
    if let Err(e) = allowed {
        log(format!(
            "refused a {} request from {}: {e}",
            m.via(),
            m.from()
        ));
        return Err(NOT_RECEIVED.into());
    }
    Ok(())
}

/// A request that waited, checked again as it starts (#478), in the order
/// it was checked as it came (#439): its sender by the agent's receive
/// rules ([`admit`]), so one they refuse now gets only "Refused by the
/// receiving session.", then, for an agent with repositories, the
/// repository it named (`Some` target), which may have changed meanwhile.
/// What else [`place`] checked is the request's own text, which can't
/// change. `Err` with the refusal.
fn starts(
    name: &str,
    gate: &telchar_core::permission::Gate,
    repos: Option<&RepoAgent>,
    m: &Msg,
) -> std::result::Result<Option<agent_requests::Target>, String> {
    admit(name, gate, m)?;
    let Some(r) = repos else { return Ok(None) };
    repo_target(r, m).map(Some).inspect_err(|text| {
        log(format!(
            "refused request {} from {}: {text}",
            m.id(),
            m.from()
        ))
    })
}

/// Where a request from a sender [`admit`] took runs ([`Screening`]'s step
/// 3): the repository it names, checked, or `None` for an agent with no
/// repositories. `Err` with the refusal, which may name the agent's
/// repositories: only a sender the rules allow ever gets it.
fn place(
    name: &str,
    repos: Option<&RepoAgent>,
    m: &Msg,
) -> std::result::Result<Option<agent_requests::Target>, String> {
    // A tailbus request names its repository in its first lines (D126):
    // one that can't be read is refused, never taken as the default.
    if let Err(why) = m.named() {
        log(format!(
            "refused request {} from {}: {why}",
            m.id(),
            m.from()
        ));
        return Err(format!(
            "Refused: {why}. Name a repository on the first line as `repo: NAME` (and a worktree as `task: NAME`), or leave both out for {name}'s default."
        ));
    }
    // A `repo:` or `task:` line below the first lines names nothing: one
    // there was meant, so it's refused before any worktree, not run in
    // the default repository (#436).
    if let Some(text) = late_name_refusal(name, repos, m) {
        log(format!(
            "refused request {} from {}: a repo or task line after its first lines",
            m.id(),
            m.from()
        ));
        return Err(text);
    }
    // Which repository, before anything else runs (D110).
    match repos {
        Some(r) => match repo_target(r, m) {
            Ok(t) => Ok(Some(t)),
            Err(text) => {
                log(format!(
                    "refused request {} from {}: {text}",
                    m.id(),
                    m.from()
                ));
                Err(text)
            }
        },
        None if m.repo().is_some() || m.task().is_some() => {
            log(format!(
                "refused request {} from {}: it named a repository",
                m.id(),
                m.from()
            ));
            Err(format!(
                "Refused: {name} works in its own workspace and takes no repository or task."
            ))
        }
        None => Ok(None),
    }
}

/// Run a message's turn, for an agent with no repositories.
async fn serve(s: &mut Session, ctx: &Ctx<'_>, m: Msg, stop: &mut Shutdown) -> Served {
    if quick(ctx.c, &m).await {
        return Served::Done;
    }
    // A request was screened as it came ([`Held::arrive`]).
    log(format!(
        "{} {} {} from {}",
        m.via(),
        m.kind(),
        m.id(),
        m.from()
    ));
    match run_turn(s, ctx.asks, ctx.c, &m, stop).await {
        Ended::Done(()) => Served::Done,
        Ended::CalledOff => Served::CalledOff,
        Ended::Stopping => Served::Stopping,
    }
}

/// The refusal of a tailbus request that names no repository in its first
/// lines but has a `repo:` or `task:` line further down
/// ([`peer::late_name_line`], #436). With repositories: `Refused:`, the
/// reason and the agent's repositories, as for one it doesn't have, then
/// an example of the right form; with none, the refusal of a request that
/// names one at the top. `None` when it isn't one (a local bus request
/// names its repository in a field, so its body is only the request).
fn late_name_refusal(name: &str, repos: Option<&RepoAgent>, m: &Msg) -> Option<String> {
    let Msg::Tailbus(t) = m else {
        return None;
    };
    if t.kind != peer::Kind::Request {
        return None;
    }
    let named = m.named().ok()?;
    if named.repo.is_some() {
        return None;
    }
    let line = peer::late_name_line(&named.rest)?;
    let Some(r) = repos else {
        return Some(format!(
            "Refused: {name} works in its own workspace and takes no repository or task."
        ));
    };
    let why = format!(
        "`repo:` and `task:` must be the first lines of the request, and {:?} comes after other text",
        peer::clipped(&line, 80)
    );
    let example = r
        .answers
        .default_repository
        .clone()
        .or_else(|| r.answers.repositories.first().map(|x| x.name.clone()))
        .unwrap_or_else(|| "NAME".into());
    Some(format!(
        "{} To name one, {}, for example:\n\nrepo: {example}\nFix the date test.",
        agent_requests::refusal(&r.answers, &why),
        peer::HOW_TO_NAME,
    ))
}

/// The repository request `m` names, checked (D110); `Err` with the
/// refusal to answer.
fn repo_target(r: &RepoAgent, m: &Msg) -> Result<agent_requests::Target, String> {
    let t = agent_requests::resolve(&r.answers, m.repo().as_deref(), &r.root, &r.homes())
        .map_err(|why| agent_requests::refusal(&r.answers, &why))?;
    if let Some(task) = &m.task() {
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
    let (name, c, r) = (sh.name.as_str(), &sh.c, &sh.repos);
    let cancels = sh.opener.asks.cancels();
    // The agent is stopping: it never starts (no worktree, no note), and
    // stays in the mailbox for when the agent is back.
    if stop.stopping() {
        match &m {
            Msg::Bus(_) => log(format!(
                "left queued request {} from {} for when the agent is back",
                m.id(),
                m.from()
            )),
            Msg::Tailbus(_) => closing(c, vec![m.clone()]).await,
        }
        return Served::Stopping;
    }
    // One that waited is checked again as it starts (#478): its sender by
    // the receive rules, then its repository, either may have changed
    // meanwhile. Its own origin: requests start side by side.
    let t = if waited {
        match starts(name, &sh.receive.with_own_origin(), Some(r), &m) {
            Ok(Some(t)) => t,
            Ok(None) => target,
            Err(text) => {
                refuse(c, &cancels, &m, &text).await;
                return Served::Done;
            }
        }
    } else {
        target
    };
    let layout = match telchar_core::agents::Layout::new(&r.root, name) {
        Ok(l) => l,
        Err(e) => {
            refuse(c, &cancels, &m, &agent_requests::refusal(&r.answers, &e)).await;
            return Served::Done;
        }
    };
    let git = telchar_core::sign_work::Git::new();
    let wt = match tokio::task::block_in_place(|| {
        agent_requests::open_worktree(&git, &layout, &t, m.task().as_deref(), &m.request_text())
    }) {
        Ok(w) => w,
        Err(why) => {
            log(format!(
                "refused request {} from {}: {why}",
                m.id(),
                m.from()
            ));
            refuse(c, &cancels, &m, &agent_requests::refusal(&r.answers, &why)).await;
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
            refuse(c, &cancels, &m, &agent_requests::refusal(&r.answers, &why)).await;
            return Served::Done;
        }
    };
    log(format!(
        "{} request {} from {} in {} ({}), worktree {} on {}",
        m.via(),
        m.id(),
        m.from(),
        t.repo.name,
        t.repo.path.display(),
        wt.dir.display(),
        wt.branch
    ));
    let note =
        agent_requests::progress_note(&r.answers, &t, &wt, r.home(), matches!(m, Msg::Tailbus(_)));
    c.progress(&m, &note).await;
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
            log(format!("{} failed: {e:#}", m.id()));
            c.failed(&format!("{} from {}: {e:#}", m.id(), m.from()));
            finish(wt);
            refuse(
                c,
                &cancels,
                &m,
                &format!("The agent couldn't start this request: {e:#}"),
            )
            .await;
            return Served::Done;
        }
    };
    log(format!("request {} runs in session {}", m.id(), s.id));
    s.set_bus(c.b.clone());
    s.set_bus_place(Some(agent_requests::place_line(&t, &wt)));
    // A turn stopped at the step limit says to follow up in this
    // worktree, naming its repository unless it's the default (D117).
    let not_default = r.answers.default_repository.as_deref() != Some(t.repo.name.as_str());
    s.set_bus_follow_up(
        Some(wt.task.clone()),
        not_default.then(|| t.repo.name.clone()),
    );
    // A tailbus frame has no place line (D110): the request's place is
    // context on its session instead, in Telchar's words, outside the
    // sender's message, and taken off after its turn.
    let placed = matches!(m, Msg::Tailbus(_))
        && sh
            .store
            .put_context(
                &s.id,
                PLACE_CONTEXT,
                &serde_json::Value::String(agent_requests::place_line(&t, &wt)),
            )
            .map_err(|e| log(format!("couldn't give {} its place: {e:#}", m.id())))
            .is_ok();
    let ended = run_turn(&mut s, &asks, c, &m, &mut stop).await;
    if placed {
        let _ = sh.store.remove_context(&s.id, PLACE_CONTEXT);
    }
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
/// ones `s` asks with: they go to `m`'s sender while it runs, over the
/// transport it came by.
async fn run_turn(
    s: &mut Session,
    asks: &Asking,
    c: &Carry,
    m: &Msg,
    stop: &mut Shutdown,
) -> Ended<()> {
    // A reply the model read meanwhile is handled: no turn (#407).
    if c.taken(m) {
        log(read_already(m));
        return Ended::Done(());
    }
    let started = std::time::SystemTime::now();
    let mut sink = Quiet::default();
    asks.begin(m);
    let cancels = asks.cancels();
    let called_off = async {
        if m.is_request() {
            cancels.wait(m.carrier(), m.id()).await
        } else {
            std::future::pending().await
        }
    };
    // An auto mode check waiting on its model blocks this task's thread,
    // so neither branch below is polled until it ends: a task of its own
    // ends that wait at once when the agent stops or the request is
    // called off (#482).
    let watch = {
        let mut stopping = Shutdown {
            rx: stop.rx.clone(),
        };
        let (cancels, carrier, id) = (cancels.clone(), m.carrier(), m.id().to_string());
        let request = m.is_request();
        let session = s.id.clone();
        tokio::spawn(async move {
            let called_off = async {
                if request {
                    cancels.wait(carrier, &id).await
                } else {
                    std::future::pending().await
                }
            };
            tokio::select! {
                _ = stopping.wait() => {}
                _ = called_off => {}
            }
            telchar_core::auto_mode::stop_checks(&session);
        })
    };
    let ended = tokio::select! {
        biased;
        _ = stop.wait() => Ended::Stopping,
        _ = called_off => Ended::CalledOff,
        r = async {
            match m {
                Msg::Bus(b) => s.prompt_from_bus(b, &mut sink).await,
                Msg::Tailbus(t) => s.prompt_from_tailbus(t, &mut sink).await,
            }
        } => Ended::Done(r),
    };
    watch.abort();
    asks.end();
    match ended {
        Ended::Done(r) => {
            match r {
                Err(e) => {
                    let e = crate::claude_setup::without_terminal(e);
                    log(format!("{} failed: {e:#}", m.id()));
                    // Its sender was answered why (the session's
                    // `request_failed`); the dashboard says so too (#451).
                    c.failed(&format!("{} from {}: {e:#}", m.id(), m.from()));
                }
                Ok(()) => c.went_well(started),
            }
            c.ack(m).await;
            cancels.forget(m.carrier(), m.id());
            Ended::Done(())
        }
        // Nothing is answered: the cancel answered it (tailbus refuses an
        // answer to a cancelled request).
        Ended::CalledOff => {
            log(format!(
                "stopped request {}: {} called it off",
                m.id(),
                m.from()
            ));
            if let Msg::Tailbus(t) = m {
                s.mark_tailbus_answered(&t.id);
            }
            c.ack(m).await;
            cancels.forget(m.carrier(), m.id());
            Ended::CalledOff
        }
        Ended::Stopping => {
            if m.is_request() {
                c.answer(m, SHUTTING_DOWN).await;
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

    fn message(id: &str, kind: super::BusKind, hop: u32) -> super::Msg {
        super::Msg::Bus(super::bus::Message {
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
        })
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

    thread_local! {
        /// What [`super::refuse`] answered on this thread, by request id.
        pub(super) static REFUSED: std::cell::RefCell<Vec<(String, String)>> =
            Default::default();
    }

    /// The refusals answered on this thread since the last call.
    fn refused() -> Vec<(String, String)> {
        REFUSED.with(|r| std::mem::take(&mut *r.borrow_mut()))
    }

    /// Both of [`super::Screening`]'s steps, as [`super::Held::arrive`]
    /// runs them when the limits pass.
    fn screen(
        name: &str,
        gate: &telchar_core::permission::Gate,
        repos: Option<&super::RepoAgent>,
        m: &super::Msg,
    ) -> Result<Option<super::agent_requests::Target>, String> {
        let s = super::Screening { name, gate, repos };
        super::Screen::admit(&s, m)?;
        super::Screen::place(&s, m)
    }

    /// Screening that takes every request, with no repository.
    struct TakeAll;

    impl super::Screen for TakeAll {
        fn admit(&self, _: &super::Msg) -> Result<(), String> {
            Ok(())
        }

        fn place(&self, _: &super::Msg) -> Result<Option<super::agent_requests::Target>, String> {
            Ok(None)
        }
    }

    /// The ids waiting.
    fn waiting(held: &super::Held) -> Vec<String> {
        held.q.iter().map(|w| w.m.id().to_string()).collect()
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
        let cancels = super::relayed::Cancels::default();
        let mut held = super::Held::default();
        for _ in 0..MAX_TURNS {
            limit.start();
        }
        let progress = message("p", BusKind::Progress, 0);
        assert_eq!(
            held.arrive(
                &super::Carry::default(),
                &cancels,
                0,
                progress.clone(),
                &TakeAll
            )
            .await,
            Some(progress)
        );
        assert_eq!(
            held.arrive(
                &super::Carry::default(),
                &cancels,
                0,
                message("far", BusKind::Request, 4),
                &TakeAll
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
                &super::Carry::default(),
                &cancels,
                0,
                message(&format!("m{i}"), kind, 1),
                &TakeAll,
            )
            .await;
        }
        assert_eq!(held.q.len(), MAX_WAITING - 1);
        // One waiting elsewhere (the agent's own line) fills it.
        held.arrive(
            &super::Carry::default(),
            &cancels,
            1,
            message("over", BusKind::Request, 1),
            &TakeAll,
        )
        .await;
        assert_eq!(
            held.q.len(),
            MAX_WAITING - 1,
            "the 51st waiting isn't taken"
        );
        held.arrive(
            &super::Carry::default(),
            &cancels,
            0,
            message("last", BusKind::Request, 1),
            &TakeAll,
        )
        .await;
        assert_eq!(held.q.len(), MAX_WAITING);
        held.arrive(
            &super::Carry::default(),
            &cancels,
            0,
            message("past", BusKind::Response, 1),
            &TakeAll,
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
            started.push(w.m.id().to_string());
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
            started.push(w.m.id().to_string());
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
        let cancels = super::relayed::Cancels::default();
        let mut held = super::Held::default();
        for i in 0..MAX_WAITING {
            held.arrive(
                &super::Carry::default(),
                &cancels,
                0,
                message(&format!("r{i}"), BusKind::Request, 0),
                &TakeAll,
            )
            .await;
        }
        assert_eq!(held.q.len(), MAX_WAITING);
        // Not the agent's own: turned away.
        for (id, kind) in [("forged", BusKind::Response), ("req", BusKind::Request)] {
            held.arrive(
                &super::Carry::default(),
                &cancels,
                0,
                message(id, kind, 0),
                &TakeAll,
            )
            .await;
        }
        assert_eq!(held.q.len(), MAX_WAITING);
        let mut answer = message("answer", BusKind::Response, 1);
        if let super::Msg::Bus(a) = &mut answer {
            a.reply_to = Some("our_request".into());
        }
        held.arrive(&super::Carry::default(), &cancels, 0, answer, &TakeAll)
            .await;
        assert_eq!(held.q.len(), MAX_WAITING + 1, "it waits past the cap");
        assert_eq!(waiting(&held).last().map(String::as_str), Some("answer"));
        // It waits its turn under the rate, then starts after those before it.
        assert!(held.next(&limit).is_none());
        let mut started = Vec::new();
        for _ in 0..3 {
            *now.lock().unwrap() += WINDOW;
            while let Some(w) = held.next(&limit) {
                limit.start();
                started.push(w.m.id().to_string());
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
        let cancels = super::relayed::Cancels::default();
        let mut held = super::Held::default();
        struct RefuseAll;
        impl super::Screen for RefuseAll {
            fn admit(&self, _: &super::Msg) -> Result<(), String> {
                Err("Refused by the receiving session.".into())
            }
            fn place(
                &self,
                _: &super::Msg,
            ) -> Result<Option<super::agent_requests::Target>, String> {
                unreachable!("a refused sender is never placed")
            }
        }
        for i in 0..MAX_WAITING + 5 {
            held.arrive(
                &super::Carry::default(),
                &cancels,
                0,
                message(&format!("r{i}"), BusKind::Request, 0),
                &RefuseAll,
            )
            .await;
        }
        assert!(held.q.is_empty(), "refused on arrival: none waits");
        // A response isn't screened: it waits.
        held.arrive(
            &super::Carry::default(),
            &cancels,
            0,
            message("resp", BusKind::Response, 0),
            &RefuseAll,
        )
        .await;
        assert_eq!(waiting(&held), vec!["resp"]);
        // Fill the line, cancel one: its place is free again.
        for i in 1..MAX_WAITING {
            held.arrive(
                &super::Carry::default(),
                &cancels,
                0,
                message(&format!("w{i}"), BusKind::Request, 0),
                &TakeAll,
            )
            .await;
        }
        assert_eq!(held.q.len(), MAX_WAITING);
        held.arrive(
            &super::Carry::default(),
            &cancels,
            0,
            message("late", BusKind::Request, 0),
            &TakeAll,
        )
        .await;
        assert!(!waiting(&held).contains(&"late".to_string()));
        cancels.cancel(&super::bus::Transport, "w3");
        held.arrive(
            &super::Carry::default(),
            &cancels,
            0,
            message("late2", BusKind::Request, 0),
            &TakeAll,
        )
        .await;
        let ids = waiting(&held);
        assert!(!ids.contains(&"w3".to_string()), "the cancelled one left");
        assert_eq!(ids.last().map(String::as_str), Some("late2"));
        assert_eq!(ids.len(), MAX_WAITING);
        assert!(
            !cancels.is_cancelled(&super::bus::Transport, "w3"),
            "forgotten once dealt with"
        );
    }

    /// D125: `Held::room` is done when the limit has room for what waits,
    /// and never when nothing waits. Paused time: nothing sleeps.
    #[tokio::test(start_paused = true)]
    async fn room_comes_when_the_window_passes() {
        use super::relayed::limit::{MAX_TURNS, WINDOW};
        use std::time::Duration;
        let at = std::time::Instant::now();
        let limit = super::relayed::Limit::with_clock(std::sync::Arc::new(move || at));
        let cancels = super::relayed::Cancels::default();
        let mut held = super::Held::default();
        for _ in 0..MAX_TURNS {
            limit.start();
        }
        // Nothing waits: never done.
        assert!(tokio::time::timeout(WINDOW * 2, held.room(&limit))
            .await
            .is_err());
        held.arrive(
            &super::Carry::default(),
            &cancels,
            0,
            message("m", super::BusKind::Request, 0),
            &TakeAll,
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

    /// #457: the agent's log says why a check had no usable answer, on
    /// the line after the block; other notices are one line.
    #[test]
    fn a_check_with_no_answer_logs_why() {
        use telchar_core::auto_mode::{Notice, NO_VERDICT};
        let n = Notice {
            text: NO_VERDICT.into(),
            blocked: None,
            why: Some("no answer within 30 seconds".into()),
        };
        assert_eq!(
            super::log_lines(&n),
            vec![
                NO_VERDICT.to_string(),
                "Why auto mode's check had no usable answer: no answer within 30 seconds"
                    .to_string()
            ]
        );
        let n = Notice {
            text: "Auto mode paused".into(),
            blocked: None,
            why: None,
        };
        assert_eq!(super::log_lines(&n), vec!["Auto mode paused".to_string()]);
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

    fn tailbus_msg(id: &str, kind: telchar_core::tailbus_peer::Kind) -> super::Msg {
        super::Msg::Tailbus(telchar_core::tailbus_peer::Incoming {
            id: id.into(),
            kind,
            from: "coord@far-mac".into(),
            to: "worker@this-mac".into(),
            owner: None,
            body: "go".into(),
            reply_to: None,
            expects_reply: true,
            attachments: vec![],
            ask: None,
            answer: None,
        })
    }

    /// #436: a `repo:` or `task:` line below a tailbus request's first
    /// lines is refused: with the list and an example (the default, else
    /// the first repository, else `NAME`) and the offending line cut to 80
    /// characters, or, for an agent with no repositories, as a first-line
    /// `repo:` is. A local bus request's body is only the request, and
    /// another kind of tailbus message isn't screened for it.
    #[test]
    fn a_late_repo_line_is_refused_on_tailbus_only() {
        use telchar_core::agents::{Answers, Repository};
        use telchar_core::tailbus_peer::Kind;
        let with = |body: &str| {
            let mut m = tailbus_msg("t1", Kind::Request);
            if let super::Msg::Tailbus(t) = &mut m {
                t.body = body.into();
            }
            m
        };
        let agent = |default: Option<&str>, names: &[&str]| {
            let mut a = Answers::new("worker");
            for n in names {
                a.add_repository(Repository::named_from(format!("/w/{n}").into()));
            }
            a.default_repository = default.map(str::to_string);
            super::RepoAgent {
                answers: a,
                root: "/w/agents".into(),
                homes: vec![],
            }
        };
        let late = "Hi.\nrepo: beta\nLook";
        let r = agent(Some("beta"), &["alpha", "beta"]);
        let text = super::late_name_refusal("worker", Some(&r), &with(late)).unwrap();
        assert!(
            text.starts_with(
                "Refused: `repo:` and `task:` must be the first lines of the request, and \"repo: beta\" comes after other text. worker works in: alpha, beta (default). To name one, put `repo: NAME` on the request's first line"
            ),
            "{text}"
        );
        assert!(
            text.ends_with("\n\nrepo: beta\nFix the date test."),
            "{text}"
        );
        // No default: the first repository; none at all: `NAME`.
        let r = agent(None, &["alpha", "beta"]);
        let text = super::late_name_refusal("worker", Some(&r), &with(late)).unwrap();
        assert!(
            text.ends_with("\n\nrepo: alpha\nFix the date test."),
            "{text}"
        );
        let r = agent(None, &[]);
        let text = super::late_name_refusal("worker", Some(&r), &with(late)).unwrap();
        assert!(
            text.ends_with("\n\nrepo: NAME\nFix the date test."),
            "{text}"
        );
        // A long line is cut, on a character boundary.
        let r = agent(Some("alpha"), &["alpha"]);
        let long = format!("Hi.\nrepo: {}\nLook", "é".repeat(200));
        let text = super::late_name_refusal("worker", Some(&r), &with(&long)).unwrap();
        let quoted = format!("\"repo: {}…\"", "é".repeat(73));
        assert!(text.contains(&quoted), "{text}");
        assert!(!text.contains(&"é".repeat(74)), "{text}");
        // No repositories: refused as a first-line `repo:` is.
        assert_eq!(
            super::late_name_refusal("worker", None, &with(late)).as_deref(),
            Some("Refused: worker works in its own workspace and takes no repository or task.")
        );
        assert_eq!(
            super::late_name_refusal("worker", None, &with("Look around")),
            None
        );
        // Named at the top, or prose: not refused here.
        for body in [
            "repo: alpha\nHi.\nrepo: beta",
            "Look around",
            "Hi.\nTask: fix the flaky date test in utils.rs",
            "Hi.\n```\nrepo: beta\n```",
        ] {
            assert_eq!(
                super::late_name_refusal("worker", Some(&r), &with(body)),
                None,
                "{body:?}"
            );
        }
        // A local bus request, or a tailbus message that isn't a request.
        let mut bus = message("b1", super::BusKind::Request, 0);
        if let super::Msg::Bus(b) = &mut bus {
            b.body = late.into();
        }
        assert_eq!(super::late_name_refusal("worker", Some(&r), &bus), None);
        assert_eq!(super::late_name_refusal("worker", None, &bus), None);
        let mut notice = with(late);
        if let super::Msg::Tailbus(t) = &mut notice {
            t.kind = Kind::Notice;
        }
        assert_eq!(super::late_name_refusal("worker", Some(&r), &notice), None);
    }

    /// #439: the receive rules decide first. A sender they refuse (a deny,
    /// or an ask nobody here answers) gets only "Refused by the receiving
    /// session.", whatever its request names: a real repository, one the
    /// agent doesn't have, a late `repo:` line, an unreadable one, a bad
    /// `task`, or none; and so on the local bus. A sender they allow still
    /// gets each naming refusal, with the list. A local bus sender that
    /// isn't a foreground session gets D101's refusal, as before.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_receive_rules_decide_before_the_repository_checks() {
        use telchar_core::agents::{Answers, Repository};
        use telchar_core::permission::{Effect, Fixed, Gate, Reply, Rule};
        use telchar_core::tailbus_peer::Kind;
        let gate = Gate::new(
            vec![
                Rule::new("tailbus_receive", "spy@far-mac", Effect::Deny),
                Rule::new("tailbus_receive", "nosy@far-mac", Effect::Ask),
                Rule::new("bus_receive", "spy", Effect::Deny),
                Rule::new("bus_receive", "nosy", Effect::Ask),
                // Allowed by default in a session's rules.
                Rule::new("tailbus_receive", "coord@far-mac", Effect::Allow),
                Rule::new("bus_receive", "coord", Effect::Allow),
            ],
            std::sync::Arc::new(Fixed(Reply::Reject(None))),
        );
        let mut a = Answers::new("worker");
        for n in ["alpha", "beta"] {
            a.add_repository(Repository::named_from(format!("/w/{n}").into()));
        }
        a.default_repository = Some("alpha".into());
        let r = super::RepoAgent {
            answers: a,
            root: "/w/agents".into(),
            homes: vec![],
        };
        let tb = |from: &str, body: &str| {
            let mut m = tailbus_msg("t1", Kind::Request);
            if let super::Msg::Tailbus(t) = &mut m {
                t.from = from.into();
                t.body = body.into();
            }
            m
        };
        let bus = |from: &str, repo: Option<&str>, task: Option<&str>| {
            let mut m = message("b1", super::BusKind::Request, 0);
            if let super::Msg::Bus(b) = &mut m {
                b.from_name = from.into();
                b.from_kind = Some(super::SessionKind::Interactive);
                b.repo = repo.map(str::to_string);
                b.task = task.map(str::to_string);
            }
            m
        };
        let bodies = [
            "repo: beta\nLook",
            "repo: nope\nLook",
            "Hi.\nrepo: beta\nLook",
            "Look around",
            "Repository: beta\nLook",
            "repo: alpha\ntask: ../x\nLook",
        ];
        for repos in [Some(&r), None] {
            for from in ["spy@far-mac", "nosy@far-mac"] {
                for body in bodies {
                    let got = screen("worker", &gate, repos, &tb(from, body));
                    assert_eq!(
                        got.err().as_deref(),
                        Some(super::NOT_RECEIVED),
                        "{from} {body:?} {}",
                        repos.is_some()
                    );
                }
            }
            for from in ["spy", "nosy"] {
                for (repo, task) in [
                    (None, None),
                    (Some("beta"), None),
                    (Some("nope"), None),
                    (Some("/w/elsewhere"), None),
                    (Some("alpha"), Some("../x")),
                ] {
                    let got = screen("worker", &gate, repos, &bus(from, repo, task));
                    assert_eq!(
                        got.err().as_deref(),
                        Some(super::NOT_RECEIVED),
                        "{from} {repo:?} {task:?} {}",
                        repos.is_some()
                    );
                }
            }
        }
        // Allowed: each naming refusal, as before (#436, #437).
        let allowed = |m: &super::Msg| screen("worker", &gate, Some(&r), m).unwrap_err();
        for body in [
            "repo: nope\nLook",
            "Hi.\nrepo: beta\nLook",
            "repo: alpha\ntask: ../x\nLook",
        ] {
            let text = allowed(&tb("coord@far-mac", body));
            assert!(
                text.starts_with("Refused: ") && text.contains("alpha (default), beta"),
                "{body:?}: {text}"
            );
        }
        let text = allowed(&tb("coord@far-mac", "Repository: beta\nLook"));
        assert!(
            text.starts_with("Refused: ") && text.contains("Repository: beta"),
            "{text}"
        );
        let text = allowed(&bus("coord", Some("nope"), None));
        assert!(text.contains("alpha (default), beta"), "{text}");
        assert_eq!(
            screen(
                "worker",
                &gate,
                None,
                &tb("coord@far-mac", "repo: beta\nLook")
            ),
            Err(
                "Refused: worker works in its own workspace and takes no repository or task."
                    .into()
            )
        );
        // A sender that isn't a foreground session: D101's refusal.
        let mut m = bus("spy", Some("nope"), None);
        if let super::Msg::Bus(b) = &mut m {
            b.from_kind = Some(super::SessionKind::Run);
        }
        assert_eq!(
            screen("worker", &gate, Some(&r), &m),
            Err(refusal("worker", "spy", Some(super::SessionKind::Run)))
        );
    }

    /// #478: a request that waited is judged by the receive rules again as
    /// it starts, on both transports: a sender they took as it came, and
    /// refuse now (its saved approval removed meanwhile), gets only
    /// "Refused by the receiving session.", before its repository is
    /// checked again (#439), whatever it named. One they still take
    /// starts.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_waiting_request_is_judged_by_the_receive_rules_again_as_it_starts() {
        use telchar_core::agents::{Answers, Repository};
        use telchar_core::permission::{Effect, Fixed, Gate, Reply, Rule};
        use telchar_core::tailbus_peer::Kind;
        let dir = tempfile::tempdir().unwrap();
        let book = std::sync::Arc::new(
            telchar_core::approvals::Book::open(&dir.path().join("db")).unwrap(),
        );
        let mut gate = Gate::new(
            vec![
                Rule::new("tailbus_receive", "*", Effect::Ask),
                Rule::new("bus_receive", "*", Effect::Ask),
            ],
            // Nobody here answers an ask.
            std::sync::Arc::new(Fixed(Reply::Reject(None))),
        );
        gate.set_durable(book.clone(), "proj".into());
        let saved: Vec<String> = [
            ("tailbus_receive", "coord@far-mac"),
            ("bus_receive", "coord"),
            ("tailbus_receive", "kept@far-mac"),
            ("bus_receive", "kept"),
        ]
        .iter()
        .flat_map(|(a, r)| book.add("proj", a, &[r.to_string()]).unwrap())
        .filter(|s| s.resource.starts_with("coord"))
        .map(|s| s.id)
        .collect();
        let mut a = Answers::new("worker");
        a.add_repository(Repository::named_from("/w/alpha".into()));
        a.default_repository = Some("alpha".into());
        let r = super::RepoAgent {
            answers: a,
            root: "/w/agents".into(),
            homes: vec![],
        };
        let tb = |from: &str| {
            let mut m = tailbus_msg("t1", Kind::Request);
            if let super::Msg::Tailbus(t) = &mut m {
                t.from = from.into();
                t.body = "Look around".into();
            }
            m
        };
        let bus = |from: &str| {
            let mut m = message("b1", super::BusKind::Request, 0);
            if let super::Msg::Bus(b) = &mut m {
                b.from_name = from.into();
                b.from_kind = Some(super::SessionKind::Interactive);
            }
            m
        };
        let requests = [tb("coord@far-mac"), bus("coord")];
        // Taken as they come.
        for m in &requests {
            assert_eq!(screen("worker", &gate, None, m), Ok(None), "{}", m.from());
        }
        // Their approvals are removed while they wait.
        for id in saved {
            assert!(book.remove(&id).unwrap());
        }
        for m in &requests {
            assert_eq!(
                super::starts("worker", &gate, None, m),
                Err(super::NOT_RECEIVED.into()),
                "{}",
                m.from()
            );
            // Before its repository, gone or not (#439).
            assert_eq!(
                super::starts("worker", &gate, Some(&r), m),
                Err(super::NOT_RECEIVED.into()),
                "{}",
                m.from()
            );
        }
        // Senders still allowed start; with repositories, theirs is
        // checked again (here it isn't there).
        for m in [tb("kept@far-mac"), bus("kept")] {
            assert_eq!(super::starts("worker", &gate, None, &m), Ok(None));
            let text = super::starts("worker", &gate, Some(&r), &m).unwrap_err();
            assert!(text.starts_with("Refused: "), "{text}");
            assert_ne!(text, super::NOT_RECEIVED);
        }
    }

    /// [`super::Screening`], counting how often each step runs.
    struct Counted<'a> {
        inner: super::Screening<'a>,
        admits: std::cell::Cell<usize>,
        places: std::cell::Cell<usize>,
    }

    impl super::Screen for Counted<'_> {
        fn admit(&self, m: &super::Msg) -> Result<(), String> {
            self.admits.set(self.admits.get() + 1);
            super::Screen::admit(&self.inner, m)
        }

        fn place(&self, m: &super::Msg) -> Result<Option<super::agent_requests::Target>, String> {
            self.places.set(self.places.get() + 1);
            super::Screen::place(&self.inner, m)
        }
    }

    /// #439 with D125: `Held::arrive` checks a request's sender first, then
    /// the limits, then where it runs, each once. A sender the receive
    /// rules refuse gets only that refusal, even past the chain limit or
    /// the cap; an allowed one past either gets "Not taken", as before,
    /// even when what it names is wrong, with no repository checked; one
    /// within the limits gets the naming refusal.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_request_is_checked_by_sender_then_limits_then_naming() {
        use super::relayed::limit::MAX_WAITING;
        use super::relayed::MAX_HOPS;
        use super::BusKind;
        use telchar_core::agents::{Answers, Repository};
        use telchar_core::permission::{Effect, Fixed, Gate, Reply, Rule};
        use telchar_core::tailbus_peer::Kind;
        let gate = Gate::new(
            vec![
                Rule::new("tailbus_receive", "spy@far-mac", Effect::Deny),
                Rule::new("bus_receive", "spy", Effect::Deny),
                Rule::new("tailbus_receive", "coord@far-mac", Effect::Allow),
                Rule::new("bus_receive", "coord", Effect::Allow),
            ],
            std::sync::Arc::new(Fixed(Reply::Reject(None))),
        );
        let mut a = Answers::new("worker");
        for n in ["alpha", "beta"] {
            a.add_repository(Repository::named_from(format!("/w/{n}").into()));
        }
        a.default_repository = Some("alpha".into());
        let r = super::RepoAgent {
            answers: a,
            root: "/w/agents".into(),
            homes: vec![],
        };
        let bus = |id: &str, from: &str, hop: u32| {
            let mut m = message(id, BusKind::Request, hop);
            if let super::Msg::Bus(b) = &mut m {
                b.from_name = from.into();
                b.from_kind = Some(super::SessionKind::Interactive);
                b.repo = Some("nope".into());
            }
            m
        };
        let tb = |id: &str, from: &str| {
            let mut m = tailbus_msg(id, Kind::Request);
            if let super::Msg::Tailbus(t) = &mut m {
                t.from = from.into();
                t.body = "repo: nope\nLook".into();
            }
            m
        };
        let cancels = super::relayed::Cancels::default();
        // (request, others waiting, what it's answered, whether it's placed)
        let cases = [
            (bus("b1", "spy", MAX_HOPS), 0, "receive", false),
            (bus("b2", "spy", 0), MAX_WAITING, "receive", false),
            (tb("t1", "spy@far-mac"), MAX_WAITING, "receive", false),
            (bus("b3", "coord", MAX_HOPS), 0, "limit", false),
            (bus("b4", "coord", 0), MAX_WAITING, "limit", false),
            (tb("t2", "coord@far-mac"), MAX_WAITING, "limit", false),
            (bus("b5", "coord", 0), 0, "naming", true),
            (tb("t3", "coord@far-mac"), 0, "naming", true),
        ];
        refused();
        for (m, elsewhere, says, placed) in cases {
            let id = m.id().to_string();
            let screen = Counted {
                inner: super::Screening {
                    name: "worker",
                    gate: &gate,
                    repos: Some(&r),
                },
                admits: Default::default(),
                places: Default::default(),
            };
            let mut held = super::Held::default();
            let back = held
                .arrive(&super::Carry::default(), &cancels, elsewhere, m, &screen)
                .await;
            assert!(back.is_none() && held.q.is_empty(), "{id}: never waits");
            let got = refused();
            assert_eq!(got.len(), 1, "{id}: answered once: {got:?}");
            let text = &got[0].1;
            match says {
                "receive" => assert_eq!(text, super::NOT_RECEIVED, "{id}"),
                "limit" => {
                    assert!(text.starts_with("Not taken: "), "{id}: {text}");
                    assert!(!text.contains("alpha"), "{id}: {text}");
                }
                _ => assert!(
                    text.starts_with("Refused: ") && text.contains("alpha (default), beta"),
                    "{id}: {text}"
                ),
            }
            assert_eq!(screen.admits.get(), 1, "{id}: its sender checked once");
            assert_eq!(
                screen.places.get(),
                usize::from(placed),
                "{id}: placed only within the limits"
            );
        }
    }

    /// D126 with D125: tailbus messages wait in the same line as the local
    /// bus's, so the cap of 50 and the rate count both together; a tailbus
    /// message carries no hop count, so it's never refused as too far
    /// along a chain, where a bus one at the limit is.
    #[tokio::test]
    async fn both_transports_share_the_line_the_cap_and_the_rate() {
        use super::relayed::limit::{MAX_TURNS, MAX_WAITING, WINDOW};
        use super::BusKind;
        use telchar_core::tailbus_peer::Kind;
        let (limit, now) = hand_limit();
        let cancels = super::relayed::Cancels::default();
        let c = super::Carry::default();
        let mut held = super::Held::default();
        // Too far along on the bus: refused; tailbus: no count, it waits.
        held.arrive(
            &c,
            &cancels,
            0,
            message("far", BusKind::Request, 4),
            &TakeAll,
        )
        .await;
        held.arrive(&c, &cancels, 0, tailbus_msg("t0", Kind::Request), &TakeAll)
            .await;
        assert_eq!(waiting(&held), vec!["t0"]);
        for i in 1..MAX_WAITING {
            let m = if i % 2 == 0 {
                message(&format!("b{i}"), BusKind::Request, 0)
            } else {
                tailbus_msg(&format!("t{i}"), Kind::Request)
            };
            held.arrive(&c, &cancels, 0, m, &TakeAll).await;
        }
        assert_eq!(held.q.len(), MAX_WAITING);
        // Full, over both: neither transport's next one waits.
        held.arrive(
            &c,
            &cancels,
            0,
            tailbus_msg("t-over", Kind::Request),
            &TakeAll,
        )
        .await;
        held.arrive(
            &c,
            &cancels,
            0,
            message("b-over", BusKind::Request, 0),
            &TakeAll,
        )
        .await;
        held.arrive(
            &c,
            &cancels,
            0,
            tailbus_msg("n-over", Kind::Notice),
            &TakeAll,
        )
        .await;
        assert_eq!(held.q.len(), MAX_WAITING);
        // A message that starts no turn is handed back, not held.
        let p = tailbus_msg("p", Kind::Progress);
        assert_eq!(
            held.arrive(&c, &cancels, 0, p.clone(), &TakeAll).await,
            Some(p)
        );
        // The rate covers both: 30 start, in arrival order, then none
        // until the window passes.
        let mut started = Vec::new();
        while let Some(w) = held.next(&limit) {
            limit.start();
            started.push(w.m.id().to_string());
        }
        assert_eq!(started.len(), MAX_TURNS);
        assert_eq!(&started[..3], ["t0", "t1", "b2"]);
        *now.lock().unwrap() += WINDOW;
        assert!(held.next(&limit).is_some());
    }
}
