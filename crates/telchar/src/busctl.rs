//! `telchar bus`: look at the local bus (`peers`, `inbox`). Neither
//! sends. See `docs/bus.md`.

use anyhow::{anyhow, Result};
use std::path::PathBuf;
use std::time::Duration;
use telchar_core::bus::{self, client, Joined, Member, Role};

#[derive(clap::Subcommand)]
pub enum BusCmd {
    /// List the sessions on the bus.
    Peers {
        /// Print JSON.
        #[arg(long)]
        json: bool,
    },
    /// List the messages waiting for a session (default: the newest
    /// session in this folder).
    Inbox {
        /// The session's id.
        session: Option<String>,
        /// Print JSON.
        #[arg(long)]
        json: bool,
    },
}

fn observer() -> Member {
    Member {
        role: Role::Observer,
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
    }
}

/// An observer on the bus, or `None` when no broker runs.
async fn look() -> Option<bus::Bus> {
    let b = bus::Bus::join(
        observer(),
        client::Options {
            start: false,
            reconnect: false,
            ..Default::default()
        },
    );
    match b.ready(Duration::from_secs(2)).await {
        Joined::On(_) => Some(b),
        _ => None,
    }
}

pub async fn run(cwd: PathBuf, what: BusCmd) -> Result<()> {
    match what {
        BusCmd::Peers { json } => {
            let peers = match look().await {
                Some(b) => b.peers().await.map_err(|e| anyhow!(e))?,
                None => Vec::new(),
            };
            if json {
                println!("{}", serde_json::to_string_pretty(&peers)?);
            } else if peers.is_empty() {
                println!("No session is on the bus.");
            } else {
                for p in peers {
                    println!(
                        "{}  {}  {} · {}{}{}{}",
                        p.name,
                        p.project,
                        p.agent,
                        p.model,
                        telchar_core::tool::bus::describe_state(&p),
                        telchar_core::tool::bus::describe_load(&p),
                        if p.paused { " · paused" } else { "" },
                    );
                    // A headless agent's repositories (D110).
                    if !p.repositories.is_empty() {
                        println!(
                            "  repositories: {}",
                            telchar_core::tool::bus::describe_repos(
                                &p,
                                std::env::var_os("HOME").map(PathBuf::from).as_deref()
                            )
                        );
                    }
                }
            }
            Ok(())
        }
        BusCmd::Inbox { session, json } => {
            let session = match session {
                Some(s) => s,
                None => {
                    // Only reads the latest session: never creates the
                    // database (D73).
                    use crate::sessionctl;
                    let loc = telchar_core::store::location();
                    let in_cwd = || format!("no session in {}", sessionctl::shown(&cwd));
                    let Some(db) = sessionctl::open_existing(&loc)? else {
                        return Err(anyhow!("{}: {}", in_cwd(), sessionctl::missing(&loc)));
                    };
                    db.latest(&cwd.display().to_string())?
                        .ok_or_else(|| anyhow!(in_cwd()))?
                        .id
                }
            };
            let list = match look().await {
                Some(b) => b.inbox(Some(&session)).await.map_err(|e| anyhow!(e))?,
                None => Vec::new(),
            };
            if json {
                println!("{}", serde_json::to_string_pretty(&list)?);
            } else {
                println!("{}", telchar_core::tool::bus::describe_inbox(&list));
            }
            Ok(())
        }
    }
}
