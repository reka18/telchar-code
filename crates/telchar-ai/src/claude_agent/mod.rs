//! Claude Code as a model provider (OpenCode's Claude Agent provider,
//! `plugin/provider/claude-agent`).
//!
//! Telchar runs the user's own `claude` (found on `PATH`, or set with
//! `$TELCHAR_CLAUDE_PATH`) and speaks to it the stream-json control
//! protocol the Claude Agent SDK speaks: one long-running process per
//! session, Claude Code's own system prompt with Telchar's instructions
//! appended, and Telchar's tools offered as the tools of an in-process
//! MCP server, so Telchar runs every tool call itself, with its own
//! permission checks (see [`tools`]). Claude Code signs in with its own
//! login (Telchar never reads, stores or passes it), or with a Claude
//! Code token the user saved in Telchar (see [`token`]), handed to it as
//! `CLAUDE_CODE_OAUTH_TOKEN`; Telchar tells Claude Code it is Telchar
//! that drives it.
//!
//! Claude Code keeps its own transcript; [`history`] keeps it in step with
//! Telchar's history, which stays the source of truth.
//!
//! A session's process lives as long as the session, as Claude Code's
//! does when it runs on its own (#257). How many processes run is capped
//! ([`Pool`]): a process belongs to one session for good once it carried a
//! turn, the least recently used idle one is stopped to make room, and a
//! session's process can be started ahead of its turn (see [`registry`]).

pub mod catalog;
pub mod convert;
pub mod guard;
pub mod history;
pub mod probe;
mod process;
pub mod query;
pub mod registry;
pub mod relay;
pub mod report;
mod session;
pub mod store;
pub mod tasks;
pub mod token;
pub mod tools;

use crate::{Error, EventStream, Interaction, Provider, Request, ToolChoice};
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

pub use registry::Registry;
pub use session::REPORT_GRACE;

/// The provider's id.
pub const ID: &str = "claude-agent";

/// What to do when Claude Code can't read its login because the macOS
/// keychain it keeps the login in is locked, as it is in an SSH session.
pub const LOCKED_KEYCHAIN: &str = "Claude Code can't read its login: your Mac keychain, where it keeps it, is locked in this session (as it is over SSH). Sign in with a Claude Code token instead, which works over SSH: /login, then Claude Pro/Max, then Claude Code token.";

/// What to do when Claude Code refuses the saved token.
pub const TOKEN_REJECTED: &str = "Claude Code didn't accept your saved Claude Code token: it may have expired or been revoked. Make a new one: /login, then Claude Pro/Max, then Claude Code token.";

/// Whether an error from Claude Code says it isn't signed in.
pub fn not_signed_in(message: &str) -> bool {
    let m = message.to_ascii_lowercase();
    [
        "not logged in",
        "claude auth login",
        "isn't signed in",
        "please run /login",
    ]
    .iter()
    .any(|k| m.contains(k))
}

/// Whether an error from Claude Code says its credential was refused.
fn refused(message: &str) -> bool {
    let m = message.to_ascii_lowercase();
    not_signed_in(message)
        || [
            "oauth 401",
            "401",
            "authentication_error",
            "invalid bearer",
            "token has expired",
            "revoked",
        ]
        .iter()
        .any(|k| m.contains(k))
}

/// Claude Code's sign-in error, or what to do instead: a refused saved
/// token says so; otherwise a locked keychain (`locked` is asked only for
/// a sign-in error) points to the token.
pub fn login_hint(message: &str, token_saved: bool, locked: impl FnOnce() -> bool) -> String {
    if token_saved {
        return if refused(message) {
            TOKEN_REJECTED.to_string()
        } else {
            message.to_string()
        };
    }
    if not_signed_in(message) && locked() {
        LOCKED_KEYCHAIN.to_string()
    } else {
        message.to_string()
    }
}

/// Credentials Claude Code ranks above a `claude setup-token` token (its
/// documented precedence): left out when the saved token is given, so the
/// token is what signs in.
pub const OUTRANKS_TOKEN: &[&str] = &["ANTHROPIC_AUTH_TOKEN", "ANTHROPIC_API_KEY"];

type TokenSource = fn() -> Option<String>;
static TOKEN_SOURCE: OnceLock<TokenSource> = OnceLock::new();

/// Where the saved Claude Code token comes from (Telchar's auth file;
/// set once at start).
pub fn set_token_source(f: TokenSource) {
    let _ = TOKEN_SOURCE.set(f);
}

/// The saved Claude Code token, if there is one.
pub fn saved_token() -> Option<String> {
    TOKEN_SOURCE.get().and_then(|f| f())
}

/// `env` with `token` as Claude Code's credential: set in
/// [`token::VAR`], with the credentials that would outrank it removed.
/// Unchanged without a token.
pub fn with_token(
    mut env: BTreeMap<String, String>,
    token: Option<&str>,
) -> BTreeMap<String, String> {
    if let Some(t) = token.filter(|t| !t.is_empty()) {
        for k in OUTRANKS_TOKEN {
            env.remove(*k);
        }
        env.insert(token::VAR.into(), t.to_string());
    }
    env
}

/// What [`keychain_locked`] answers instead of asking the system, once set.
static KEYCHAIN_CHECK: std::sync::OnceLock<fn() -> bool> = std::sync::OnceLock::new();

/// Answer [`keychain_locked`] with `check` for the rest of this process,
/// without asking the system: tests set it, so they never depend on (or
/// touch) the real keychain. Only the first call counts.
#[doc(hidden)]
pub fn set_keychain_check(check: fn() -> bool) {
    let _ = KEYCHAIN_CHECK.set(check);
}

/// Whether the default macOS keychain is locked, so Claude Code can't read
/// its login there. Never on other systems.
pub fn keychain_locked() -> bool {
    if let Some(check) = KEYCHAIN_CHECK.get() {
        return check();
    }
    #[cfg(target_os = "macos")]
    {
        use std::process::{Command, Stdio};
        // `show-keychain-info` fails for a locked keychain without asking.
        Command::new("/usr/bin/security")
            .arg("show-keychain-info")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|s| !s.success())
            .unwrap_or(false)
    }
    #[cfg(not(target_os = "macos"))]
    {
        false
    }
}

/// A turn's error when no `claude` is found: what to do at the computer,
/// as a phone shows it too (D114). A phone can't start the install.
pub const MISSING: &str = "Claude Code isn't installed on this computer. At its terminal, type /login and choose Claude to install it or use an API key.";

/// The same where nobody can be asked (`telchar run`, `--headless` and a
/// headless agent's answers): where the install can happen.
pub const MISSING_UNATTENDED: &str = "Claude Code isn't installed. At a terminal, run `telchar auth login claude-agent` to install it and sign in, or use `anthropic/…` with an API key.";

/// `error` for a run nobody attends: [`MISSING`] becomes
/// [`MISSING_UNATTENDED`]; any other error is kept.
pub fn unattended(error: &str) -> Option<&'static str> {
    error.contains(MISSING).then_some(MISSING_UNATTENDED)
}

/// Picks the `claude` to run.
pub const PATH_VAR: &str = "TELCHAR_CLAUDE_PATH";

/// What kind of request this is (`primary`, `title`, `generate` or
/// `compaction`), when the interaction does not say.
pub const KIND_HEADER: &str = "x-telchar-claude-agent-kind";
/// The session a forked session came from, on its primary requests.
pub const FORK_HEADER: &str = "x-telchar-claude-agent-fork-source";
/// The session a request belongs to.
pub const SESSION_HEADER: &str = "x-telchar-session-id";

/// Request options Telchar's session sets for this provider: the
/// agent's own prompt (its role), Telchar's instructions without the
/// date and environment Claude Code writes itself, the tool calls that
/// were stopped rather than run, and the session's folder.
pub const AGENT_OPTION: &str = "claudeCodeAgent";
pub const INSTRUCTIONS_OPTION: &str = "claudeCodeInstructions";
pub const ABORTED_OPTION: &str = "claudeCodeAborted";
pub const DIRECTORY_OPTION: &str = "claudeCodeDirectory";
/// Whose tools Claude Code runs (D96): `claude`, its own, or `telchar`
/// (also when unset), Telchar's. Only a session's own requests (not titles,
/// summaries or compactions) run Claude Code's own tools.
pub const TOOLS_OPTION: &str = "claudeCodeTools";
/// With Claude Code's own tools: a read-only run (D97), Claude Code's plan
/// mode with only its reading tools.
pub const READ_ONLY_OPTION: &str = "claudeCodeReadOnly";
/// With Claude Code's own tools: the paths no tool call may change (D92's
/// hosting files), each a path or `<path>/*`, and the folders no tool call
/// may read either (D105's buckets, `?<path>/*`, with `?!<path>/*` for the
/// session's own shared folder): see [`guard::Guard::new`].
pub const PROTECTED_OPTION: &str = "claudeCodeProtected";
/// With Claude Code's own tools: the names of Telchar's tools still
/// offered (those Claude Code has no own counterpart for: MCP servers
/// configured in Telchar, plugin tools, the local bus).
pub const KEEP_OPTION: &str = "claudeCodeKeep";
/// Show the turn Claude Code started by itself (D109) instead of sending
/// the conversation: the request reads that turn, sends nothing, and
/// records it as the reply to the history it carries (which ends with the
/// reports the turn took, [`report::message`]).
pub const ADOPT_OPTION: &str = "claudeCodeAdopt";
/// With Claude Code's own tools: send this command of Claude Code's own
/// (`/compact`, D119) as the user message, after the history Claude's
/// session already saw, instead of new input. Its reply is shown, never
/// recorded: Telchar's history doesn't change.
pub const COMMAND_OPTION: &str = "claudeCodeCommand";
/// The one command [`COMMAND_OPTION`] takes.
pub const COMPACT_COMMAND: &str = "/compact";

/// With Claude Code's own tools: the permission mode Telchar's session is
/// in (D113), as Claude Code names it (`default`, `plan`, `auto` or
/// `acceptEdits`). Unset: Claude Code's own settings decide. A read-only
/// run ignores it.
pub const PERMISSION_MODE_OPTION: &str = "claudeCodePermissionMode";
/// With Claude Code's own tools: the most turns Claude Code takes for one
/// message (`--max-turns`), a headless agent's step limit (D117). Unset,
/// as in every other session: no limit, as in Claude Code's own terminal.
pub const MAX_TURNS_OPTION: &str = "claudeCodeMaxTurns";
/// The raw finish reason of a turn Claude Code ended at its `--max-turns`
/// (its result's `error_max_turns`): a stop at the limit, not a failure
/// (D117).
pub const MAX_TURNS: &str = "error_max_turns";
/// The value of [`TOOLS_OPTION`] for Claude Code's own tools.
pub const OWN_TOOLS: &str = "claude";
/// The value of [`TOOLS_OPTION`] for Telchar's tools.
pub const TELCHAR_TOOLS: &str = "telchar";
/// Connection timeouts (milliseconds) from `settings.headerTimeout` and
/// `settings.chunkTimeout`.
pub const HEADER_TIMEOUT_OPTION: &str = "headerTimeout";
pub const CHUNK_TIMEOUT_OPTION: &str = "chunkTimeout";

/// A request's kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Primary,
    Title,
    Generate,
    Compaction,
}

impl Kind {
    pub fn parse(s: &str) -> Option<Kind> {
        Some(match s {
            "primary" => Kind::Primary,
            "title" => Kind::Title,
            "generate" => Kind::Generate,
            "compaction" => Kind::Compaction,
            _ => return None,
        })
    }
}

/// A random (version 4) UUID.
pub fn uuid() -> String {
    use ring::rand::SecureRandom;
    let mut b = [0u8; 16];
    let _ = ring::rand::SystemRandom::new().fill(&mut b);
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let h: String = b.iter().map(|x| format!("{x:02x}")).collect();
    format!(
        "{}-{}-{}-{}-{}",
        &h[0..8],
        &h[8..12],
        &h[12..16],
        &h[16..20],
        &h[20..32]
    )
}

type Which = Arc<dyn Fn() -> Option<PathBuf> + Send + Sync>;
type Env = Arc<dyn Fn() -> BTreeMap<String, String> + Send + Sync>;

/// Everything that reaches outside Telchar: which `claude` to run, the
/// environment it starts from, and where the provider keeps its records.
#[derive(Clone)]
pub struct Io {
    pub which: Which,
    pub env: Env,
    pub storage: PathBuf,
    /// Told of each change to Claude Code's transcripts (for tests).
    pub observe: Option<store::Observer>,
    /// Run a full login check when a chat's start lists models without a
    /// known context window.
    pub recheck: bool,
}

impl std::fmt::Debug for Io {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Io")
            .field("storage", &self.storage)
            .finish()
    }
}

/// `$TELCHAR_CLAUDE_PATH`, else `claude` on `PATH`, else the native
/// installer's `~/.local/bin/claude` (D114).
pub fn which(env: &BTreeMap<String, String>) -> Option<PathBuf> {
    locate(env).map(|f| f.path)
}

/// The `claude` Telchar runs, and where it was found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    pub path: PathBuf,
    /// Found only at `~/.local/bin/claude`, which isn't on `PATH`.
    pub fallback: bool,
}

/// The native installer's launcher under `home`.
pub fn native_launcher(home: &std::path::Path) -> PathBuf {
    home.join(".local/bin/claude")
}

/// [`which`], saying whether the copy is the `~/.local/bin` fallback: the
/// native installer doesn't change `PATH`, so a fresh install is often
/// only there (D114). `$HOME` is read from `env`.
pub fn locate(env: &BTreeMap<String, String>) -> Option<Found> {
    if let Some(p) = env.get(PATH_VAR).filter(|p| !p.is_empty()) {
        return Some(Found {
            path: PathBuf::from(p),
            fallback: false,
        });
    }
    if let Some(path) = env.get("PATH") {
        if let Some(p) = std::env::split_paths(path)
            .map(|d| d.join("claude"))
            .find(|p| is_executable(p))
        {
            return Some(Found {
                path: p,
                fallback: false,
            });
        }
    }
    let home = env.get("HOME").filter(|h| !h.is_empty())?;
    let p = native_launcher(std::path::Path::new(home));
    is_executable(&p).then_some(Found {
        path: p,
        fallback: true,
    })
}

/// What is said of the `claude` Telchar uses: its full path, and for the
/// `~/.local/bin` fallback how to run it yourself.
pub fn describe_found(found: &Found) -> String {
    let mut s = format!("Claude Code at {}", found.path.display());
    if found.fallback {
        s.push_str(&format!(". {}", PATH_NOTE));
    }
    s
}

/// The note for a `claude` found only at `~/.local/bin/claude`.
pub const PATH_NOTE: &str = "Claude Code is at ~/.local/bin/claude, which isn't on your PATH. Telchar uses it from there; add ~/.local/bin to PATH to run `claude` yourself.";

fn is_executable(p: &std::path::Path) -> bool {
    let Ok(m) = std::fs::metadata(p) else {
        return false;
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        m.is_file() && m.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        m.is_file()
    }
}

/// The process environment.
pub fn process_env() -> BTreeMap<String, String> {
    std::env::vars().collect()
}

/// Where the provider keeps its records: `$XDG_DATA_HOME/telchar/
/// claude-agent`, else `~/.local/share/telchar/claude-agent` (beside
/// Telchar's own data).
pub fn storage_dir() -> PathBuf {
    std::env::var_os("XDG_DATA_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            dirs::home_dir()
                .unwrap_or_else(|| PathBuf::from("."))
                .join(".local/share")
        })
        .join("telchar")
        .join(ID)
}

impl Io {
    /// The user's own `claude`, environment and Telchar data folder.
    pub fn real() -> Io {
        Io {
            which: Arc::new(|| which(&process_env())),
            env: Arc::new(|| with_token(process_env(), saved_token().as_deref())),
            storage: storage_dir(),
            observe: None,
            recheck: true,
        }
    }

    pub fn transcripts(&self) -> store::Transcripts {
        store::Transcripts {
            observe: self.observe.clone(),
            ..store::Transcripts::for_env(&(self.env)())
        }
    }
}

/// How long things may take.
///
/// A session's process has no idle limit (#257): like Claude Code on its
/// own, it lives as long as the session, so its MCP connections and the
/// grants it holds for the session last between turns. See [`registry`]
/// for what stops one.
#[derive(Debug, Clone, Copy)]
pub struct Timing {
    /// An unclaimed spare stops after this long: it never carried a
    /// conversation, so nothing is lost.
    pub spare: Duration,
    /// A turn left waiting for tool results after Telchar stopped running
    /// its session is interrupted after this long, so it holds its slot no
    /// longer. The process goes on, unless the interrupt isn't taken
    /// within this long again: then it stops.
    pub parked: Duration,
    /// `claude` must start within this.
    pub startup: Duration,
    /// How long a request waits for a process slot while every process
    /// is busy, before it fails.
    pub queue: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Timing {
            spare: Duration::from_secs(5 * 60),
            parked: Duration::from_secs(5 * 60),
            startup: Duration::from_secs(30),
            queue: Duration::from_secs(120),
        }
    }
}

/// How many `claude` processes a registry runs, and which it starts
/// before they are needed (`claude_agent` in the global config).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pool {
    /// Start a session's process as its turn begins, before the request
    /// is ready, so the request does not wait for Claude Code to start.
    pub prewarm: bool,
    /// Never-used processes kept ready for new sessions. Claude Code takes
    /// its system prompt and tools when it starts, so a spare is started
    /// like the session whose new process left room for it, and serves
    /// only a new session launched the same way (the model and effort may
    /// differ).
    pub spare: usize,
    /// The most processes at once: sessions', spares, side calls and
    /// login checks together.
    pub max_processes: usize,
}

impl Default for Pool {
    fn default() -> Self {
        Pool {
            prewarm: false,
            spare: 0,
            max_processes: DEFAULT_MAX_PROCESSES,
        }
    }
}

/// [`Pool::max_processes`] when not configured.
pub const DEFAULT_MAX_PROCESSES: usize = 4;

/// The highest [`Pool::max_processes`] takes.
pub const MAX_PROCESSES: usize = process::MAX_PROCESSES;

impl Pool {
    /// Within bounds: 1 to [`MAX_PROCESSES`] processes, and spares that
    /// leave room for at least one session's.
    pub fn clamped(self) -> Pool {
        let max_processes = self.max_processes.clamp(1, MAX_PROCESSES);
        Pool {
            prewarm: self.prewarm,
            spare: self.spare.min(max_processes - 1),
            max_processes,
        }
    }
}

static GLOBAL: OnceLock<Registry> = OnceLock::new();

/// The registry Telchar's requests use: the user's `claude`, for the
/// life of the process.
pub fn global() -> &'static Registry {
    GLOBAL.get_or_init(|| Registry::new(Io::real(), Timing::default()))
}

/// The registry Telchar's requests use, if any request used it yet.
pub fn started() -> Option<&'static Registry> {
    GLOBAL.get()
}

/// How long quitting Telchar waits for its Claude Code processes to stop
/// (each one's stop is logged, [`registry::PROCESS_LOG`]); what's left is
/// killed as Telchar exits.
pub const QUIT_WAIT: Duration = Duration::from_secs(5);

/// Stop every Claude Code process as Telchar quits, so each one's stop is
/// logged with why, within [`QUIT_WAIT`]. Nothing when no request used the
/// registry.
pub async fn close_on_quit() {
    if let Some(r) = started() {
        let _ = tokio::time::timeout(QUIT_WAIT, r.close()).await;
    }
}

/// The efforts Claude Code takes.
pub const EFFORTS: &[&str] = &["low", "medium", "high", "xhigh", "max"];

fn header<'a>(req: &'a Request, name: &str) -> Option<&'a str> {
    req.headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.as_str())
}

/// A request as the registry takes it.
pub fn agent_request(p: &Provider, req: &Request) -> Result<registry::Request, Error> {
    let kind = header(req, KIND_HEADER)
        .and_then(Kind::parse)
        .unwrap_or(match req.interaction {
            Interaction::Agent | Interaction::Subagent => Kind::Primary,
            Interaction::Background => Kind::Title,
            Interaction::Compaction => Kind::Compaction,
        });
    let session = header(req, SESSION_HEADER).map(str::to_string);
    let primary = kind == Kind::Primary;
    let adopt = primary && req.options.bool(ADOPT_OPTION) == Some(true);
    let branch = matches!(kind, Kind::Generate | Kind::Compaction);
    let flat = crate::flatten_namespaces(req);
    let tools = match (&req.tool_choice, primary || branch) {
        (Some(ToolChoice::None), _) | (_, false) => Vec::new(),
        _ => flat.tools.clone(),
    };
    let o = &req.options;
    let own = (primary && o.str(TOOLS_OPTION) == Some(OWN_TOOLS)).then(|| query::Own {
        read_only: o.bool(READ_ONLY_OPTION).unwrap_or(false),
        protected: o.strings(PROTECTED_OPTION).unwrap_or_default(),
    });
    // Only a mode Telchar sets, and never in a read-only run (D97, D113).
    let permission_mode = own
        .as_ref()
        .filter(|own| !own.read_only)
        .and_then(|_| o.str(PERMISSION_MODE_OPTION))
        .filter(|m| query::settable(m))
        .map(str::to_string);
    // A headless agent's step limit, on Claude Code's own tools only
    // (D117): on Telchar's tools, Telchar's own loop counts the steps.
    let max_turns = own
        .as_ref()
        .and_then(|_| o.int(MAX_TURNS_OPTION))
        .filter(|n| *n > 0)
        .map(|n| n.min(u32::MAX as i64) as u32);
    // A turn being shown calls none of Telchar's tools: its calls were
    // refused (D109), so none is read as one.
    let (tools, fallback_tools) = match &own {
        _ if adopt => (Vec::new(), Vec::new()),
        Some(own) => {
            let keep: HashSet<String> = o
                .strings(KEEP_OPTION)
                .unwrap_or_default()
                .into_iter()
                .collect();
            // A read-only run offers none of Telchar's tools.
            let kept = tools
                .iter()
                .filter(|t| !own.read_only && keep.contains(&t.name))
                .cloned()
                .collect();
            (kept, tools)
        }
        None => (tools, Vec::new()),
    };
    // Only Claude Code's own `/compact`, on its own tools (D119).
    let command = o
        .str(COMMAND_OPTION)
        .filter(|c| *c == COMPACT_COMMAND && own.is_some() && !adopt)
        .map(str::to_string);
    let effort = match o.get("effort") {
        None | Some(Value::Null) => None,
        Some(Value::String(e)) if EFFORTS.contains(&e.as_str()) => Some(e.clone()),
        Some(_) => {
            return Err(Error::Invalid(
                "Claude Agent effort must be low, medium, high, xhigh or max".into(),
            ))
        }
    };
    let system = if primary || branch {
        // Telchar's own base prompt is replaced by Claude Code's; the
        // session passes its instructions apart from it.
        query::preset(o.str(AGENT_OPTION), o.str(INSTRUCTIONS_OPTION))
    } else {
        query::utility(&req.system)
    };
    let connection = query::connection_env(
        Some(p.base_url.as_str()),
        &p.headers,
        &req.body,
        o.int(HEADER_TIMEOUT_OPTION).map(|n| n.max(0) as u64),
        o.int(CHUNK_TIMEOUT_OPTION).map(|n| n.max(0) as u64),
    );
    Ok(registry::Request {
        session_id: if primary { session.clone() } else { None },
        source_id: if primary {
            header(req, FORK_HEADER).map(str::to_string)
        } else if branch {
            session
        } else {
            None
        },
        model: req.model.clone(),
        effort,
        max_output: req.max_tokens,
        connection,
        directory: o.str(DIRECTORY_OPTION).map(PathBuf::from),
        system,
        prompt: history::from_messages(&req.messages),
        tools,
        aborted: o
            .strings(ABORTED_OPTION)
            .unwrap_or_default()
            .into_iter()
            .collect::<HashSet<_>>(),
        own,
        fallback_tools,
        adopt,
        permission_mode,
        max_turns,
        command,
    })
}

/// What of `messages` Claude Code would be given from Telchar's history
/// on session `session_id` rather than hold in its own session (D119, see
/// [`Registry::unseen`]).
pub fn unseen(session_id: &str, messages: &[crate::Message]) -> registry::Unseen {
    global().unseen(session_id, &history::from_messages(messages))
}

/// Whether `error` says `/compact` couldn't go to Claude Code as it hasn't
/// seen the history (D119): Telchar's own compaction does instead.
pub fn compact_unseen(error: &str) -> bool {
    error.contains(registry::COMMAND_NO_SESSION) || error.contains(registry::COMMAND_BEHIND)
}

/// Stream a request through `registry`.
pub fn stream_with(registry: &Registry, request: registry::Request) -> EventStream {
    use futures_util::StreamExt;
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    let (cancel, cancelled) = tokio::sync::watch::channel(false);
    let registry = registry.clone();
    let tools = request.known_tools().to_vec();
    let own = request.own.is_some();
    let max_turns = request.max_turns.is_some();
    let command = request.command.is_some();
    tokio::spawn(async move {
        let mut converter = convert::Converter::new(&tools)
            .with_hosted(own)
            .with_max_turns(max_turns)
            .with_command(command);
        let events = tx.clone();
        let mut emit = move |m: &Value| {
            for e in converter.push(m) {
                let _ = events.send(e);
            }
        };
        if let Err(e) = registry.run(request, &mut emit, cancelled).await {
            if e != registry::CANCELLED {
                let _ = tx.send(Err(convert::failure(e)));
            }
        }
    });
    // Dropping the stream cancels the request: the turn is interrupted and
    // drained in the background before the session takes another.
    struct Guard(tokio::sync::watch::Sender<bool>);
    impl Drop for Guard {
        fn drop(&mut self) {
            let _ = self.0.send(true);
        }
    }
    let guard = Guard(cancel);
    futures_util::stream::unfold((rx, guard), |(mut rx, guard)| async move {
        rx.recv().await.map(|e| (e, (rx, guard)))
    })
    .boxed()
}

/// Start the process a request's session will use, in the background
/// (see [`Registry::prewarm`]); nothing when prewarming is off.
pub fn prewarm(p: &Provider, req: &Request) {
    let registry = global();
    if !registry.pool().prewarm {
        return;
    }
    if let Ok(request) = agent_request(p, req) {
        registry.prewarm(request);
    }
}

/// [`Provider::stream`] for this provider.
pub async fn stream(p: &Provider, req: &Request) -> Result<EventStream, Error> {
    let request = agent_request(p, req)?;
    Ok(stream_with(global(), request))
}

#[cfg(test)]
mod keychain_tests {
    use super::*;
    use std::cell::Cell;

    const SIGNED_OUT: &str = "Not logged in · Run `claude auth login` in a terminal";

    #[test]
    fn sign_in_errors_are_recognised_in_any_case() {
        for m in [
            SIGNED_OUT,
            "NOT LOGGED IN",
            "Claude Code isn't signed in. Run …",
            "Invalid API key · Please run /login",
        ] {
            assert!(not_signed_in(m), "{m}");
        }
        for m in ["Anthropic is overloaded (529).", "rate limited", ""] {
            assert!(!not_signed_in(m), "{m}");
        }
    }

    #[test]
    fn a_locked_keychain_points_to_the_token() {
        let got = login_hint(SIGNED_OUT, false, || true);
        assert_eq!(got, LOCKED_KEYCHAIN);
        assert!(got.contains("Claude Code token"), "{got}");
        assert!(!got.contains("security "), "no command to type: {got}");
    }

    #[test]
    fn an_unlocked_keychain_keeps_claude_codes_message() {
        assert_eq!(login_hint(SIGNED_OUT, false, || false), SIGNED_OUT);
    }

    #[test]
    fn the_keychain_is_asked_only_about_sign_in_errors_without_a_token() {
        let asked = Cell::new(false);
        let ask = || {
            asked.set(true);
            true
        };
        let m = "Anthropic returned HTTP 500.";
        assert_eq!(login_hint(m, false, ask), m);
        assert!(!asked.get(), "no `security` run for other errors");
        let asked = Cell::new(false);
        let _ = login_hint(SIGNED_OUT, true, || {
            asked.set(true);
            true
        });
        assert!(!asked.get(), "a saved token makes the keychain irrelevant");
    }

    #[test]
    fn a_refused_token_says_to_make_a_new_one() {
        for m in [
            SIGNED_OUT,
            "OAuth 401: keeping the user-supplied CLAUDE_CODE_OAUTH_TOKEN instead of adopting the stored credential.",
            "API Error: 401 {\"type\":\"error\",\"error\":{\"type\":\"authentication_error\"}}",
            "OAuth token has expired",
        ] {
            assert_eq!(login_hint(m, true, || false), TOKEN_REJECTED, "{m}");
        }
        let other = "Anthropic is overloaded (529).";
        assert_eq!(login_hint(other, true, || false), other);
    }

    #[test]
    fn the_token_replaces_credentials_that_would_outrank_it() {
        let mut env = BTreeMap::new();
        env.insert("ANTHROPIC_API_KEY".to_string(), "sk-ant-api".to_string());
        env.insert("ANTHROPIC_AUTH_TOKEN".to_string(), "bearer".to_string());
        env.insert("PATH".to_string(), "/bin".to_string());
        let got = with_token(env.clone(), Some("sk-ant-oat01-x"));
        assert_eq!(
            got.get(token::VAR).map(String::as_str),
            Some("sk-ant-oat01-x")
        );
        assert!(!got.contains_key("ANTHROPIC_API_KEY"));
        assert!(!got.contains_key("ANTHROPIC_AUTH_TOKEN"));
        assert_eq!(got.get("PATH").map(String::as_str), Some("/bin"));
        // Without a saved token the environment is left alone.
        assert_eq!(with_token(env.clone(), None), env);
        assert_eq!(with_token(env.clone(), Some("")), env);
    }

    #[test]
    fn the_launch_environment_keeps_the_token() {
        let launch = query::Launch {
            env: with_token(BTreeMap::new(), Some("sk-ant-oat01-y")),
            ..Default::default()
        };
        assert_eq!(
            launch.environment().get(token::VAR).map(String::as_str),
            Some("sk-ant-oat01-y")
        );
    }

    #[test]
    fn checking_the_keychain_never_prompts_or_hangs() {
        let started = std::time::Instant::now();
        let _ = keychain_locked();
        assert!(started.elapsed() < Duration::from_secs(10));
        #[cfg(not(target_os = "macos"))]
        assert!(!keychain_locked());
    }
}

#[cfg(all(test, unix))]
mod locate_tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn exe(p: &std::path::Path) {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn env(pairs: &[(&str, &std::path::Path)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.display().to_string()))
            .collect()
    }

    #[test]
    fn the_local_bin_fallback_is_used_only_when_path_has_none() {
        let d = tempfile::tempdir().unwrap();
        let home = d.path().join("home");
        let bin = d.path().join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        // Nothing anywhere.
        assert_eq!(locate(&env(&[("PATH", &bin), ("HOME", &home)])), None);
        // Only the native installer's copy: found, and marked.
        exe(&native_launcher(&home));
        let f = locate(&env(&[("PATH", &bin), ("HOME", &home)])).unwrap();
        assert_eq!(f.path, home.join(".local/bin/claude"));
        assert!(f.fallback);
        let said = describe_found(&f);
        assert!(said.contains(&f.path.display().to_string()), "{said}");
        assert!(said.contains("isn't on your PATH"), "{said}");
        // One on PATH wins, with no note.
        exe(&bin.join("claude"));
        let f = locate(&env(&[("PATH", &bin), ("HOME", &home)])).unwrap();
        assert_eq!(f.path, bin.join("claude"));
        assert!(!f.fallback);
        assert!(!describe_found(&f).contains("PATH"));
        // $TELCHAR_CLAUDE_PATH wins over both.
        let chosen = d.path().join("chosen");
        let mut e = env(&[("PATH", &bin), ("HOME", &home)]);
        e.insert(PATH_VAR.into(), chosen.display().to_string());
        assert_eq!(which(&e), Some(chosen));
    }

    #[test]
    fn a_fallback_that_isnt_executable_or_no_home_finds_nothing() {
        let d = tempfile::tempdir().unwrap();
        let home = d.path().join("home");
        let p = native_launcher(&home);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, "not a program").unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(locate(&env(&[("HOME", &home)])), None);
        // A folder named claude isn't a program either.
        std::fs::remove_file(&p).unwrap();
        std::fs::create_dir_all(&p).unwrap();
        assert_eq!(locate(&env(&[("HOME", &home)])), None);
        assert_eq!(locate(&BTreeMap::new()), None);
        let mut empty = BTreeMap::new();
        empty.insert("HOME".to_string(), String::new());
        assert_eq!(locate(&empty), None);
    }
}
