//! Remote access from a phone: pairing a device with this machine by QR
//! code, and the gateway (`telchar __remoted`) the device connects to
//! over iroh. See `docs/remote.md`, `docs/remote-protocol.md` and
//! `docs/design/remote.md`.
//!
//! Nothing here touches the network until the user opts in (`/mobile`,
//! `telchar remote start`, or `remote.enabled: true`): only
//! [`gateway`] binds a socket, and only a gateway started by one of those
//! runs.
//!
//! - [`settings`]: the `remote.*` settings, read only from the global config.
//! - [`key`]: the machine key (`remote-key`), whose public key is the
//!   machine's node id.
//! - [`link`]: the pairing link (`telchar://pair?…`) and the check code.
//! - [`addrs`]: the direct addresses a link carries, and the full list a
//!   claim's answer gives.
//! - [`store`]: `remote.db`, the devices, their grants and the audit log.
//! - [`gateway`]: the gateway process and its endpoint.
//! - [`fds`]: the gateway's guard for when it runs out of file descriptors
//!   (#438).
//! - [`control`]: the gateway's local socket, which `telchar remote …`
//!   and `/mobile` use.
//! - [`watchdog`]: when a session starts a gateway that's gone (D85).
//! - [`holder`]: who holds the gateway's lock when no gateway answers
//!   (#427).
//! - [`photo`] and [`uploads`]: photos a device uploads for a message,
//!   checked, cleaned and kept until it's sent.
//! - [`session_files`]: opening one of a session's files (D105).
//! - [`artifacts`]: a session's bucket, its records, content and saves
//!   (D106).
//!
//! Without the `remote` cargo feature only [`settings`] and the paths are
//! built, so the secret-file guards and the config warnings still apply to
//! files a build with the feature left.
//!
//! # Security
//!
//! The local socket is this user's alone, as the bus's is: its directory is
//! `telchar-remote-<uid>` under the user's runtime directory, mode 0700;
//! both ends check the other's uid; every connection's first line carries
//! the token from the gateway's registration (0600, `O_NOFOLLOW`). The
//! remote files are guarded from the agent ([`crate::permission`]).

pub mod changes;
pub mod diff;
pub mod settings;
pub mod tap;

#[cfg(feature = "remote")]
pub mod addrs;
#[cfg(feature = "remote")]
pub mod artifacts;
#[cfg(feature = "remote")]
pub mod client;
#[cfg(feature = "remote")]
pub mod control;
#[cfg(feature = "remote")]
pub mod dns;
#[cfg(feature = "remote")]
pub mod fds;
#[cfg(feature = "remote")]
pub mod frames;
#[cfg(feature = "remote")]
pub mod gateway;
#[cfg(feature = "remote")]
pub mod guard;
#[cfg(feature = "remote")]
pub mod gwlog;
#[cfg(all(unix, feature = "remote"))]
pub mod holder;
#[cfg(feature = "remote")]
pub mod hosting;
#[cfg(feature = "remote")]
pub mod http;
#[cfg(feature = "remote")]
pub mod key;
#[cfg(feature = "remote")]
pub mod light;
#[cfg(feature = "remote")]
pub mod link;
#[cfg(feature = "remote")]
pub mod low;
pub mod mirror;
#[cfg(feature = "remote")]
pub mod output;
#[cfg(feature = "remote")]
pub mod owners;
#[cfg(feature = "remote")]
pub mod phone;
#[cfg(feature = "remote")]
pub mod photo;
#[cfg(feature = "remote")]
pub mod ports;
#[cfg(feature = "remote")]
pub mod ratelimit;
pub mod rebuild;
#[cfg(feature = "remote")]
pub mod route_table;
#[cfg(feature = "remote")]
pub mod routes;
#[cfg(feature = "remote")]
pub mod session_files;
#[cfg(feature = "remote")]
pub mod shares;
#[cfg(feature = "remote")]
pub mod store;
#[cfg(feature = "remote")]
pub mod uploads;
#[cfg(feature = "remote")]
pub mod watchdog;

#[cfg(all(test, feature = "remote"))]
mod addrs_tests;
#[cfg(all(test, unix, feature = "remote"))]
mod agents_tests;
#[cfg(all(test, unix, feature = "remote"))]
mod artifacts_tests;
#[cfg(all(test, unix, feature = "remote"))]
mod compression_tests;
#[cfg(all(test, unix, feature = "remote"))]
mod control2_tests;
#[cfg(all(test, unix, feature = "remote"))]
mod control_tests;
#[cfg(all(test, unix, feature = "remote"))]
mod files_tests;
#[cfg(all(test, feature = "remote"))]
mod fixture_tests;
#[cfg(all(test, unix, feature = "remote"))]
mod limits_tests;
#[cfg(all(test, unix, feature = "remote"))]
mod lowdata_tests;
#[cfg(all(test, unix, feature = "remote"))]
mod origin_tests;
#[cfg(all(test, unix, feature = "remote"))]
mod paging_tests;
#[cfg(all(test, unix, feature = "remote"))]
mod photo_tests;
#[cfg(all(test, unix, feature = "remote"))]
mod photos2_tests;
#[cfg(all(test, feature = "remote"))]
mod remote_tests;
#[cfg(all(test, unix, feature = "remote"))]
mod share_tests;
#[cfg(all(test, unix, feature = "remote"))]
mod watch_tests;

use std::path::PathBuf;

/// The hidden subcommand that runs the gateway.
pub const CHILD_ARG: &str = "__remoted";
/// The gateway's directory itself, instead of the one picked (tests, or to
/// keep two gateways apart).
pub const DIR_VAR: &str = "TELCHAR_REMOTE_DIR";

/// The ALPN a phone pairs on.
pub const PAIR_ALPN: &[u8] = b"telchar/pair/1";
/// The ALPN a paired device uses for everything else.
pub const REMOTE_ALPN: &[u8] = b"telchar/remote/1";

/// The wire names from before the hard cut at 1.0.0 (D79), which nothing
/// accepts any more: tests check each is refused. Spelled in pieces so the
/// old-name check (D76) doesn't count them.
#[cfg(all(test, feature = "remote"))]
pub(crate) mod old_wire {
    /// The project's name before 1.0.0.
    pub fn name() -> String {
        ["code", "sm", "ith"].concat()
    }
    pub fn pair_alpn() -> Vec<u8> {
        format!("{}/pair/1", name()).into_bytes()
    }
    pub fn remote_alpn() -> Vec<u8> {
        format!("{}/remote/1", name()).into_bytes()
    }
    pub fn media_type() -> String {
        format!("application/x-{}-events-1", name())
    }
    pub fn check_prefix() -> String {
        format!("{}-pair-check/1", name())
    }
}

/// Connection close codes (QUIC application error codes).
pub mod close {
    /// Try again later: the gateway is stopping, is too busy, or couldn't
    /// read its pairings.
    pub const STOPPING: u32 = 0;
    /// The device key isn't paired, or was revoked.
    pub const UNPAIRED: u32 = 1;
    /// An ALPN the gateway doesn't serve.
    pub const ALPN: u32 = 2;
    /// A pairing connection when no pairing code is live.
    pub const NO_CODE: u32 = 3;
    /// This device sent too many requests, ignoring 429s (D124): its
    /// connections are closed, and new ones closed at once for a while.
    /// It stays paired.
    pub const FLOOD: u32 = 4;
}

/// The control socket, registration and locks, in [`dir`].
pub const SOCKET: &str = "remote.sock";
pub const REGISTRATION: &str = "remote.json";
pub const LOCK: &str = "remote.lock";
pub const START_LOCK: &str = "start.lock";
/// Left by `telchar remote stop`, so the sessions don't start the gateway
/// again on their own (D85); `/mobile` and `telchar remote start` remove it.
pub const STOPPED: &str = "stopped";

/// The machine key's file name, in the data folder.
pub const KEY_FILE: &str = "remote-key";
/// The database's file name, in the data folder.
pub const DB_FILE: &str = "remote.db";

/// The folder photos wait in for their message, in the data folder.
pub const UPLOADS_DIR: &str = "remote-uploads";

/// The folder files shared from a phone arrive in, piece by piece, before
/// they move to their session's shared folder (D105), in the data folder.
pub const SHARES_DIR: &str = "remote-shares";

/// The machine key: `<data>/remote-key`.
pub fn key_path() -> PathBuf {
    crate::paths::data_dir().join(KEY_FILE)
}

/// The devices, grants and audit log: `<data>/remote.db`.
pub fn db_path() -> PathBuf {
    crate::paths::data_dir().join(DB_FILE)
}

/// Where the gateway's directory is, without creating it: `$TELCHAR_REMOTE_DIR`
/// when set (absolute, no `..`), else `telchar-remote-<uid>` under the
/// user's runtime directory, else `/tmp`.
#[cfg(unix)]
pub fn dir_path() -> std::io::Result<PathBuf> {
    use crate::daemon::fs;
    use std::path::Component;
    match std::env::var_os(DIR_VAR).filter(|v| !v.is_empty()) {
        Some(v) => {
            let p = PathBuf::from(v);
            if !p.is_absolute() || p.components().any(|c| c == Component::ParentDir) {
                return Err(std::io::Error::other(format!(
                    "{DIR_VAR} must be an absolute path without .."
                )));
            }
            Ok(p)
        }
        None => {
            Ok(fs::pick_base(&crate::bus::bases()).join(format!("telchar-remote-{}", fs::euid())))
        }
    }
}

/// [`dir_path`], created private ([`crate::daemon::fs::secure_dir`]).
#[cfg(unix)]
pub fn dir() -> std::io::Result<PathBuf> {
    let d = dir_path()?;
    crate::daemon::fs::secure_dir(&d)?;
    Ok(d)
}

/// The shell-command guards for `telchar remote …` (X2), as
/// `(pattern, asks)`, later ones winning: every `telchar remote`
/// command, and the gateway itself, asks; `id` and `status` (which only
/// read) are let through after.
pub fn shell_guard_patterns() -> Vec<(String, bool)> {
    let mut out = Vec::new();
    for at in ["", "*/"] {
        for p in ["telchar remote*", "telchar * remote*", "telchar __remoted*"] {
            out.push((format!("{at}{p}"), true));
        }
    }
    for at in ["", "*/"] {
        for sub in ["id", "status"] {
            out.push((format!("{at}telchar remote {sub}"), false));
            out.push((format!("{at}telchar remote {sub} --json"), false));
        }
    }
    out
}

/// For a binary's `main`: run as the gateway if started as one (this does
/// not return then).
#[cfg(all(unix, feature = "remote"))]
pub fn child_main_if_requested() {
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).is_some_and(|a| a == CHILD_ARG) {
        gateway::main(&args[2..]);
    }
}
