//! `telchar __agent NAME` (D101): what a headless agent's login service
//! runs. It reads the agent's `agent.json`, makes its environment the
//! agent's ([`telchar_core::agents::launch`]: its own `HOME`, `GNUPGHOME`
//! when it has a key, the saved `PATH`, no `TAILBUS_AGENT`), starts its
//! `gpg-agent` when it has a key, goes to its working folder, and runs
//! `telchar --headless --name NAME` there ([`crate::headless::run`],
//! called with the agent's name and its model, agent, read-only and asks
//! settings, not through argv).
//!
//! The agent's settings were applied when its answers were saved (its own
//! config, `AGENTS.md` and git config are generated then), so nothing here
//! writes to its folder.
//!
//! The environment is set before any thread starts ([`prepare`], from
//! `main`), so it's this process's own; then [`run`] serves.

use std::path::PathBuf;
use std::sync::OnceLock;
use telchar_core::agents::{self, Answers, Launch};

/// What [`prepare`] read before the environment became the agent's: its
/// answers, the agents' folder and the user's home folders (D110: a
/// request's repository is checked against them).
static READ: OnceLock<(Answers, PathBuf, Vec<PathBuf>)> = OnceLock::new();

fn log(line: impl AsRef<str>) {
    eprintln!(
        "telchar {}: {}",
        agents::CHILD_ARG,
        crate::render::safe(line.as_ref())
    );
}

/// When started as `telchar __agent NAME`: read the agent, make this
/// process's environment its own and go to its folder. Call before any
/// thread starts. Exits on a failure (the service manager retries).
pub fn prepare() -> Option<Launch> {
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(String::as_str) != Some(agents::CHILD_ARG) {
        return None;
    }
    match prepare_named(args.get(2).map(String::as_str)) {
        Ok(l) => Some(l),
        Err(e) => {
            log(e);
            std::process::exit(1);
        }
    }
}

fn prepare_named(name: Option<&str>) -> Result<Launch, String> {
    let name = name.ok_or("usage: telchar __agent NAME")?;
    // The user's folders first, before HOME becomes the agent's.
    let user = agents::UserDirs::for_agent().ok_or("can't find your home folder")?;
    let homes = telchar_core::folder::homes();
    let root = user.data.join("agents");
    let a = agents::load(&root, name)?;
    let _ = READ.set((a.clone(), root.clone(), homes));
    let layout = agents::Layout::new(&root, name)?;
    let l = agents::launch(&a, &layout, &user);
    agents::apply(&l);
    if l.gpg_first {
        if let Err(e) = agents::start_gpg_agent() {
            log(format!("{e} (signing will fail until it starts)"));
        }
    }
    std::env::set_current_dir(&l.cwd).map_err(|e| format!("{}: {e}", l.cwd.display()))?;
    if l.read_only {
        telchar_core::permission::set_read_only();
    }
    log(format!(
        "{name}: telchar {} in {}",
        l.args().join(" "),
        l.cwd.display()
    ));
    Ok(l)
}

/// Run the agent's headless session until SIGTERM: the exit code.
pub async fn run(l: Launch) -> i32 {
    telchar_core::providers::claude_agent::use_saved_token();
    // A broker it starts keeps the user's mailbox, not one in its HOME.
    let state_home = agents::user_state_dir()
        .parent()
        .map(std::path::Path::to_path_buf);
    let opts = crate::headless::Opts {
        name: l.name.clone(),
        session: None,
        model: l.model.clone(),
        agent: l.agent.clone(),
        // The folder was chosen in the wizard; nobody is here to confirm.
        any_folder: true,
        auto: l.auto,
        auto_mode: l.auto_mode,
        state_home,
        // Its repositories (D110): each request works in a worktree of
        // the one it names.
        repos: READ
            .get()
            .filter(|(a, _, _)| !a.repositories.is_empty())
            .map(|(a, root, homes)| crate::headless::RepoAgent {
                answers: a.clone(),
                root: root.clone(),
                homes: homes.clone(),
            }),
        // On tailbus too, when its answers say so (D126): `prepare` set
        // `TAILBUS_AGENT` to its name.
        tailbus: l.tailbus,
        // The user's tailbus folder, not one in the agent's own home
        // (#426), and where it says whether it got on.
        tailbus_home: Some(l.tailbus_home.clone()),
        tailbus_status: Some(l.tailbus_status.clone()),
        last_failure: Some(l.last_failure.clone()),
    };
    // `prepare` went to the folder; its read-only setting is set already.
    let cwd = match l.cwd.canonicalize() {
        Ok(c) => c,
        Err(e) => {
            let why = format!("{}: {e}", l.cwd.display());
            log(&why);
            stopped_off_tailbus(&l, &why);
            stopped(&l, &why);
            return 1;
        }
    };
    match crate::headless::run(cwd, opts).await {
        Ok(()) => 0,
        Err(e) => {
            log(format!("{e:#}"));
            stopped_off_tailbus(&l, &format!("{e:#}"));
            stopped(&l, &format!("{e:#}"));
            1
        }
    }
}

/// An agent that stops on a failure says why where the dashboard looks
/// (#451), not only in its log.
fn stopped(l: &Launch, why: &str) {
    let f = agents::Failure::Stopped {
        reason: why.to_string(),
    };
    if let Err(e) = agents::write_failure(&l.last_failure, &f) {
        log(format!("couldn't note why it stopped: {e}"));
    }
}

/// An agent on tailbus that stops on a failure says so where the
/// dashboard looks (#426), so one its service keeps restarting shows why,
/// not "joining" for ever.
fn stopped_off_tailbus(l: &Launch, why: &str) {
    if !l.tailbus {
        return;
    }
    let st = agents::TailbusStatus::Off {
        reason: format!("it stopped: {why}"),
    };
    if let Err(e) = agents::write_tailbus_status(&l.tailbus_status, &st) {
        log(format!("couldn't note that it's off tailbus: {e}"));
    }
}
