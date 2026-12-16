//! Telchar: a terminal coding agent.
//!
//! Besides the `telchar` binary, this crate lets you build your own
//! Telchar with native plugins compiled in:
//!
//! ```no_run
//! use std::sync::Arc;
//! use telchar::plugin::Plugin;
//!
//! struct Hello;
//! impl Plugin for Hello {
//!     fn id(&self) -> &str { "hello" }
//! }
//!
//! fn main() {
//!     telchar::main(vec![Arc::new(Hello)]);
//! }
//! ```

// The example's `fn main` is the point: it is the plugin binary's main.
// clippy 1.91 (the workspace rust-version) calls it needless.
#![allow(clippy::needless_doctest_main)]

mod acp;
mod agent_main;
#[cfg(unix)]
mod attach;
mod busctl;
mod claude_setup;
mod claude_token;
mod cli;
#[cfg(unix)]
mod configure;
mod contextctl;
mod headless;
mod headless_msg;
mod headless_queue;
mod headless_sign;
mod headless_wizard;
mod links;
#[cfg(all(unix, feature = "remote"))]
mod pair_image;
#[cfg(all(unix, feature = "remote"))]
mod pair_tty;
#[cfg(all(unix, feature = "remote"))]
mod remotectl;
mod render;
mod serve;
mod sessionctl;
mod split;
mod tui;
mod upgrade;

use std::sync::Arc;
pub use telchar_core as core;
pub use telchar_core::plugin;

pub(crate) use cli::{all_commands_with, connect_mcp, serve_bifrost_fetch};

/// Run the Telchar command line with these plugins installed (after the
/// built-in ones, such as `/goal`), then exit.
pub fn main(plugins: Vec<Arc<dyn plugin::Plugin>>) -> ! {
    // Code Mode programs run in a child copy of this binary.
    telchar_core::codemode::child_main_if_requested();
    // So does the shell daemon (`__shelld`), which `serve` starts.
    #[cfg(unix)]
    telchar_core::daemon::child_main_if_requested();
    // And the local bus's broker (`__busd`), which the first session on the
    // bus starts.
    #[cfg(unix)]
    telchar_core::bus::child_main_if_requested();
    // And the remote-access gateway (`__remoted`), which `/mobile`,
    // and `telchar remote start` start.
    #[cfg(all(unix, feature = "remote"))]
    telchar_core::remote::child_main_if_requested();
    // And the host of background sessions (`__host`, D92), which the login
    // service runs.
    #[cfg(unix)]
    telchar_core::host::child_main_if_requested();
    // And a headless agent (`__agent NAME`, D101), which its login service
    // runs: its environment is set here, before any thread starts.
    let agent = agent_main::prepare();
    // Before any thread starts: `serve` alone gets the server token, and no
    // child process inherits it.
    cli::take_server_token();
    cli::take_shell_handoff();
    // And a headless agent drops `TAILBUS_AGENT`, never on tailbus (D101).
    headless::drop_tailbus_agent();
    let mut all = plugin::builtin();
    all.extend(plugins);
    plugin::install(all);
    // An oMLX cluster tunnel whose Telchar crashed is stopped (D122).
    telchar_core::providers::omlx_tunnel::clean_orphans(&telchar_core::paths::state_dir());
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("starting the async runtime");
    let code = match agent {
        Some(l) => runtime.block_on(agent_main::run(l)),
        None => runtime.block_on(cli::entry()),
    };
    // Claude Code's processes stop here, each logged with why (#257).
    runtime.block_on(telchar_ai::claude_agent::close_on_quit());
    // So do the oMLX cluster tunnels this Telchar started (D122).
    telchar_core::providers::omlx_tunnel::stop_owned();
    drop(runtime);
    std::process::exit(code)
}
