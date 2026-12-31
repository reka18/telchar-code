//! End-to-end scenarios: the real `telchar` binary driven through
//! multi-turn coding tasks against a scripted model, across every front
//! end. They assert the files on disk, the session store, what the model
//! was sent and what the front end showed, because modules that pass their
//! own tests can still break each other once combined.
//!
//! Run them with
//!
//! ```text
//! cargo test -p telchar --test e2e
//! cargo test -p telchar --test e2e -- acp     # one group
//! ```
//!
//! Each test gets its own temp folder (a git project, `HOME`, config and
//! data folders, session database) and its own model server, so they run
//! in parallel and never read or write the user's real config, sessions
//! or `~/.claude`. Tests that need `git`, `python3` (the MCP fixtures) or
//! `script(1)` (the UI) pass with a "skipped" note when those are missing.
//!
//! - `harness`: the isolated world and the binary runner. A test that
//!   fails while its world is alive prints the world's report: the
//!   requests its model servers received and when, and its sessions'
//!   last records (#498); `report` tests it.
//! - `model`: the scripted OpenAI-compatible model (matchers → replies,
//!   every request recorded).
//! - `run_cli`: `run` (a read → edit → test fix, permission rules, piped
//!   input, commands), `session` diff/undo/redo/export/import, `stats`.
//! - `attachments`: `run -f` (D77): a bridge run gets its brief in the
//!   message, and a file that can't be taken (missing, special, too
//!   large, a guarded secret) stops the run before the model is called.
//! - `limits`: output-limit continuation, the step limit, retries, quota,
//!   content filter.
//! - `delegation`: the explore subagent, skills, custom commands, `review`.
//! - `acp`: `telchar acp` over stdin/stdout, through replay.
//! - `serve`: `telchar serve` over HTTP and SSE.
//! - `pty`: `telchar serve` terminals over HTTP and WebSockets.
//! - `mcp`: stdio MCP servers with and without Code Mode, MCP prompts.
//! - `automation`: `automation add`/`run-due`/`log`.
//! - `run_bridge`: `run` as a headless agent for a bridge: the prompt on
//!   stdin alone, `--effort`, `--tools`, `--no-tools`, `--no-mcp`,
//!   `--usage-log`.
//! - `run_withdrawn`: `run`'s terminal prompt for a request Claude Code
//!   withdraws (a fake `claude`): closed with a notice, typed keys dropped,
//!   an answer racing the withdrawal, no terminal.
//! - `auth_elsewhere`: signing in for another home or a file (`auth login
//!   --home` and `--to-file`), and `bridge` and `bus relay` as unknown
//!   commands (D101).
//! - `claude_setup`: choosing Claude without Claude Code (D114): the API
//!   or a subscription, the confirmed install from a fake release server
//!   (test key, fake installer, fake `claude`), the login after it, and
//!   every refusal (no, piped input, root, `--read-only`, a bad signature,
//!   a headless run).
//! - `headless`: `--headless --name` on the local bus only, never on
//!   tailbus (D101).
//! - `bifrost`: `run` on a fake Bifrost gateway: its model list per key,
//!   request ids, the usage log's costs and run total, and a gateway that
//!   serves only Bifrost's integration routes.
//! - `worktree`: `run -w`.
//! - `tui`: the interactive UI in a pseudo-terminal.
//! - `modes`: the permission modes (D113): the label, Shift+Tab's cycle,
//!   `--permission-mode` and `"permissionMode"`.
//! - `mouse`: the UI's mouse modes on every path that hands the terminal
//!   over (exit, `$EDITOR`, Ctrl+Z, a hand-off, a relaunch, a panic), and
//!   the wheel.
//! - `catalog`: the models.dev catalog: listing, resolution, background
//!   refresh.
//! - `swap`: `telchar models swap` and a provider's `swap` setting.
//! - `repo_config`: a repository's config is never read (in `run`, `serve`,
//!   `acp`, automations and the UI, against a loopback recorder), per-repo
//!   files apply, and `telchar trust` is gone.
//! - `folder`: starting outside a repository: the warning, the question
//!   at a terminal, the refusal in the home folder or `/` without one.
//! - `context`: `context stores`, `list`, `show` and `import` of a Telchar
//!   session, then a prompt carrying the import as user data.
//! - `context_claude`: the same for a Claude Code transcript, refused
//!   headless without a rule, and `/context-import` in the UI: the ask
//!   first, the pickers, the preview, a refusal importing nothing.
//! - `oc_cli`: OpenCode's CLI tests that need the binary (see PARITY.md).
//! - `remote`: `/mobile`'s `telchar remote mobile` at a pseudo-terminal with a fake
//!   phone claiming its code, every answer, and nothing on the network
//!   until you opt in.
//! - `session_audit`: reading sessions never creates the database, `debug
//!   paths` names it, `session list --children`, and `run` leaving
//!   `telchar.db` whole (on error and Ctrl-C too, and with another
//!   process holding it).
//! - `rename`: the upgrade from the old name (D76, D104): a 0.8 home's
//!   folders moved on the first run, with one summary; old variables, a
//!   repository's old folder and an old folder Telchar can't move reported,
//!   never read.
//! - `omlx`: oMLX from `/provider`: a key asked for, the port dialog,
//!   the address saved and used the next time.
//! - `outside`: a headless run whose shell commands name a repository
//!   beside the project (`git -C`, `rm`, `perl -i`, `cp`): all refused.

mod harness;
mod model;

mod acp;
mod agent_asks;
mod agents;
mod attachments;
mod auth_elsewhere;
mod automation;
mod background;
mod bifrost;
mod catalog;
mod claude_setup;
mod configure;
mod context;
mod context_claude;
mod delegation;
mod folder;
mod headless;
mod headless_tailbus;
mod leave;
mod limits;
mod mcp;
mod modes;
mod mouse;
mod oc_cli;
mod omlx;
mod outside;
mod pty;
#[cfg(all(unix, feature = "remote"))]
mod remote;
mod rename;
mod repo_config;
mod report;
mod run_bridge;
mod run_cli;
mod run_withdrawn;
mod sandbox;
mod select;
mod serve;
mod session_audit;
mod split;
mod swap;
mod tailbus_store;
mod tailbus_ui;
mod tui;
mod worktree;
