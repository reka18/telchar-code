//! Choosing Claude without Claude Code (D114): the API or a subscription,
//! and for a subscription Claude Code installed with consent, then its
//! login.
//!
//! The install does the native installer's steps (`install.sh`), with
//! Telchar doing the checks: the release manifest's OpenPGP signature
//! against Anthropic's key pinned here ([`pgp`]), the binary's SHA256
//! against the manifest, its macOS code signature, and the version it
//! reports. Only then is the binary's own `claude install <version>` run,
//! as the user. Nothing is piped into a shell and `install.sh` is never
//! run.
//!
//! Only the user's own pick starts it, at a terminal: the answer is read
//! from the terminal and the default is no. Never as root, never with
//! `sudo`, never in a `--read-only` process. Nothing from it is logged
//! or put in the transcript: its output goes to the terminal only.

mod pgp;
pub mod release;

use anyhow::{anyhow, Context, Result};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use telchar_ai::claude_agent::Found;

/// Anthropic's Claude Code release key, from
/// `https://downloads.claude.ai/keys/claude-code.asc` (fetched 2026-12-09).
const PINNED_KEY: &str = include_str!("claude-code.asc");
/// Its fingerprint, as Claude Code's setup page gives it.
pub const FINGERPRINT: &str = "31DDDE24DDFAB679F42D7BD2BAA929FF1A7ECACE";
/// The Apple team that signs Claude Code's macOS binaries ("Developer ID
/// Application: Anthropic PBC (Q6L2SF6YDW)", read from a release with
/// `codesign -dvv` on 2026-12-09).
const APPLE_TEAM: &str = "Q6L2SF6YDW";

pub const SETUP_URL: &str = telchar_ai::claude_agent::catalog::SETUP_URL;

/// The question asked when Claude is picked and no `claude` is found.
pub const CHOICE_TITLE: &str = "How do you want to use Claude?";
/// Its rows: label and what it means.
pub const SUBSCRIPTION: (&str, &str) = (
    "Use your Claude subscription",
    "Pro, Max, Team or Enterprise, through Claude Code (installs it)",
);
pub const API: (&str, &str) = ("Use the API", "An Anthropic API key, billed per token");

/// What is said when a run without a terminal can't ask (`--headless`,
/// `telchar run`, `telchar auth login` piped).
pub const NO_TERMINAL: &str = telchar_ai::claude_agent::MISSING_UNATTENDED;

/// A turn's error where nobody can be asked (`telchar run`,
/// `--headless`): the missing-Claude-Code one becomes [`NO_TERMINAL`],
/// which says where the install can happen. The interactive UI (and a
/// phone) keep the turn's own text, which says what to do at the
/// computer; the UI adds its `/login` notice.
pub fn without_terminal(e: anyhow::Error) -> anyhow::Error {
    match telchar_ai::claude_agent::unattended(&format!("{e:#}")) {
        Some(t) => anyhow!("{t}"),
        None => e,
    }
}

/// Refused with no home folder to install into.
pub const NO_HOME: &str = "HOME isn't set, so there's no home folder to install Claude Code into. Set HOME, then try again.";

/// Refused as root.
pub const ROOT: &str = "Run Telchar as yourself to install Claude Code: it installs into your home folder, never as root.";

/// The manual steps: Anthropic's own install line, Homebrew's on macOS
/// with `brew`, and the setup page.
pub fn manual_steps(brew: bool) -> String {
    let mut s = String::from(
        "To install Claude Code yourself, run in a terminal:\n  curl -fsSL https://claude.ai/install.sh | bash\n",
    );
    if brew {
        s.push_str("or, with Homebrew:\n  brew install --cask claude-code\n");
    }
    s.push_str(&format!(
        "then sign in with `claude auth login`. Other ways (apt, dnf, apk, npm): {SETUP_URL}"
    ));
    s
}

/// The manual steps for this machine.
pub fn manual_steps_here() -> String {
    let env = telchar_ai::claude_agent::process_env();
    manual_steps(find_brew(&env, std::env::consts::OS).is_some())
}

/// Homebrew's `brew` on `env`'s `PATH`, looked for on macOS only: the one
/// lookup for the Homebrew row and the manual steps.
fn find_brew(env: &std::collections::BTreeMap<String, String>, os: &str) -> Option<PathBuf> {
    (os == "macos").then(|| on_path(env, "brew")).flatten()
}

/// What a read-only process says instead of installing (D97).
pub fn read_only_steps() -> String {
    format!(
        "This Telchar was started with --read-only, so it doesn't install anything.\n{}",
        manual_steps_here()
    )
}

/// The `claude` Telchar uses here.
pub fn find() -> Option<Found> {
    telchar_ai::claude_agent::locate(&telchar_ai::claude_agent::process_env())
}

/// Test builds only: what a test swaps in (a fake release server, its
/// key, a fake `codesign`, running as root). A release build reads none of
/// these.
#[derive(Debug, Default, Clone)]
struct Hooks {
    base: Option<String>,
    key: Option<PathBuf>,
    codesign: Option<PathBuf>,
    root: bool,
    /// A unit test's stand-in for Ctrl-C: pressed while this file exists.
    /// Never read from the environment.
    stop_file: Option<PathBuf>,
}

fn hooks() -> Hooks {
    if !cfg!(debug_assertions) {
        return Hooks::default();
    }
    let var = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
    Hooks {
        base: var("TELCHAR_CLAUDE_DOWNLOADS_URL"),
        key: var("TELCHAR_CLAUDE_TEST_KEY").map(PathBuf::from),
        codesign: var("TELCHAR_CLAUDE_TEST_CODESIGN").map(PathBuf::from),
        root: var("TELCHAR_CLAUDE_TEST_ROOT").is_some(),
        stop_file: None,
    }
}

/// The key manifests must be signed with: the pinned one, its fingerprint
/// checked; a test build may swap in a test key.
fn trusted_key(h: &Hooks) -> Result<pgp::Key> {
    if let Some(p) = &h.key {
        let text = std::fs::read_to_string(p)?;
        return pgp::Key::from_armored(&text).map_err(|e| anyhow!(e));
    }
    pinned_key()
}

fn pinned_key() -> Result<pgp::Key> {
    let key = pgp::Key::from_armored(PINNED_KEY).map_err(|e| anyhow!(e))?;
    if key.fingerprint() != FINGERPRINT {
        return Err(anyhow!(
            "the Claude Code release key compiled into Telchar has the wrong fingerprint"
        ));
    }
    Ok(key)
}

/// The key's fingerprint as shown.
pub fn fingerprint_shown() -> String {
    pgp::grouped(FINGERPRINT)
}

/// Talking to the person at the terminal.
pub trait Term: Send {
    fn say(&mut self, text: &str);
    /// A line typed after `prompt`; `None` when input ended or Ctrl-C was
    /// pressed.
    fn ask(&mut self, prompt: &str) -> Option<String>;
}

/// Whether `a` is a yes.
pub fn is_yes(a: &str) -> bool {
    crate::cli::is_yes(a)
}

/// The numbered rows `rows` with `prompt`: the index picked, `default`
/// for an empty answer, `None` to stop.
fn pick(
    term: &mut dyn Term,
    rows: &[(&str, &str)],
    prompt: &str,
    default: Option<usize>,
) -> Option<usize> {
    let w = rows.iter().map(|r| r.0.chars().count()).max().unwrap_or(0);
    for (i, (label, detail)) in rows.iter().enumerate() {
        term.say(&format!("  {}. {label:<w$}   {detail}", i + 1));
    }
    loop {
        let a = term.ask(prompt)?;
        let a = a.trim();
        if a.is_empty() {
            return default;
        }
        match a.parse::<usize>() {
            Ok(n) if (1..=rows.len()).contains(&n) => return Some(n - 1),
            _ => term.say(&format!("Type a number from 1 to {}.", rows.len())),
        }
    }
}

/// Proof that the person picked "Use your Claude subscription" in the
/// sign-in picker: [`install`] takes one, and only [`choose`] (`telchar
/// auth login` at a terminal) and [`picked_in_dialog`] (`/login`) make
/// one, from that pick. No tool, bus or phone route can make one, so none
/// can start an install.
#[derive(Debug)]
pub struct Picked(());

/// What was picked at "How do you want to use Claude?".
#[derive(Debug)]
pub enum Choice {
    Subscription(Picked),
    Api,
    /// Sign out of the saved login (offered when there is one).
    SignOut,
}

/// The sign-out row, offered when the provider has a saved login.
pub const SIGN_OUT: (&str, &str) = ("Sign out", "remove the saved login");

/// The choice at the terminal; `None` to stop. Enter takes the
/// subscription, which still asks before installing.
pub fn choose(term: &mut Tty, sign_out: bool) -> Option<Choice> {
    choose_on(term, sign_out)
}

fn choose_on(term: &mut dyn Term, sign_out: bool) -> Option<Choice> {
    term.say(CHOICE_TITLE);
    term.say("");
    let mut rows = vec![SUBSCRIPTION, API];
    if sign_out {
        rows.push(SIGN_OUT);
    }
    Some(
        match pick(term, &rows, "Which (number, Enter for 1): ", Some(0))? {
            0 => Choice::Subscription(Picked(())),
            1 => Choice::Api,
            _ => Choice::SignOut,
        },
    )
}

/// The `telchar headless` wizard's pick: a [`Picked`] only while its
/// step 4 asks "How do you want to use Claude?" with the subscription
/// selected.
pub fn picked_in_wizard(w: &crate::headless_wizard::wizard::Wizard) -> Option<Picked> {
    w.subscription_picked().then_some(Picked(()))
}

/// `/login`'s pick: a [`Picked`] only when the dialog shows "Use your
/// Claude subscription" picked for `choice`.
pub fn picked_in_dialog(view: &crate::tui::login_view::LoginView, choice: usize) -> Option<Picked> {
    view.subscription_picked(choice).then_some(Picked(()))
}

/// How the subscription path ended.
#[derive(Debug, PartialEq)]
pub enum Outcome {
    /// Claude Code is installed and signed in with its own login.
    SignedIn(Found),
    /// A Claude Code token to save (from `claude setup-token`, or pasted).
    Token(crate::cli::Secret),
    /// Installed (or found), not signed in.
    NotSignedIn(Found),
    /// `claude setup-token` printed no token Telchar could read: ask for
    /// it to be pasted.
    PasteToken,
    /// The person chose the API instead.
    UseApi,
    /// Stopped, refused or declined: nothing more to do.
    Stopped,
}

/// Set by Ctrl-C while the install runs.
static STOP: AtomicBool = AtomicBool::new(false);

extern "C" fn on_interrupt(_: libc::c_int) {
    STOP.store(true, Ordering::SeqCst);
}

/// How many [`Interrupts`] live: while any does, a Ctrl-C sets [`STOP`].
#[cfg(unix)]
static CATCHING: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Ctrl-C stops the install, not Telchar: while this lives, an interrupt
/// only sets [`STOP`] (and breaks a prompt's read).
struct Interrupts {
    #[cfg(unix)]
    before: libc::sigaction,
}

impl Interrupts {
    fn catch() -> Interrupts {
        STOP.store(false, Ordering::SeqCst);
        #[cfg(unix)]
        // SAFETY: installing a handler that only stores to an atomic; no
        // SA_RESTART, so a blocked read returns EINTR.
        unsafe {
            let mut sa: libc::sigaction = std::mem::zeroed();
            sa.sa_sigaction = on_interrupt as *const () as usize;
            libc::sigemptyset(&mut sa.sa_mask);
            sa.sa_flags = 0;
            let mut before: libc::sigaction = std::mem::zeroed();
            libc::sigaction(libc::SIGINT, &sa, &mut before);
            CATCHING.fetch_add(1, Ordering::SeqCst);
            Interrupts { before }
        }
        #[cfg(not(unix))]
        Interrupts {}
    }
}

impl Drop for Interrupts {
    fn drop(&mut self) {
        #[cfg(unix)]
        // SAFETY: restoring the disposition saved in `catch`.
        unsafe {
            libc::sigaction(libc::SIGINT, &self.before, std::ptr::null_mut());
        }
        #[cfg(unix)]
        CATCHING.fetch_sub(1, Ordering::SeqCst);
    }
}

fn stopped() -> bool {
    STOP.load(Ordering::SeqCst)
}

/// Forget a Ctrl-C once it has been acted on, so the next question waits
/// for an answer.
fn clear_stop() {
    STOP.store(false, Ordering::SeqCst);
}

/// Whether Ctrl-C was pressed since it was last acted on; acts on it.
fn take_stop() -> bool {
    STOP.swap(false, Ordering::SeqCst)
}

/// The terminal: messages on stderr, answers read from standard input,
/// which must be a terminal (piped input can't answer).
pub struct Tty {
    _interrupts: Interrupts,
}

impl Tty {
    /// `None` when standard input isn't a terminal.
    pub fn open() -> Option<Tty> {
        use std::io::IsTerminal;
        std::io::stdin().is_terminal().then(|| Tty {
            _interrupts: Interrupts::catch(),
        })
    }

    /// "Press Enter to go back": waits for a key even when a Ctrl-C was
    /// pressed before it (that one was for the step it stopped, and the
    /// message that step printed must stay readable). A Ctrl-C here goes
    /// back too.
    pub fn pause(&mut self, prompt: &str) {
        clear_stop();
        let _ = self.ask(prompt);
    }
}

impl Term for Tty {
    fn say(&mut self, text: &str) {
        eprintln!("{text}");
    }

    fn ask(&mut self, prompt: &str) -> Option<String> {
        use std::io::Write;
        // A Ctrl-C not yet acted on (pressed after the step before this
        // question had ended, or while this question was being drawn)
        // stops at this question: forgetting it would leave the question
        // waiting for an answer the Ctrl-C meant not to give (#363). A
        // Ctrl-C that stopped an earlier step was acted on there.
        eprint!("{prompt}");
        let _ = std::io::stderr().flush();
        let mut line = Vec::new();
        loop {
            if take_stop() {
                eprintln!();
                return None;
            }
            // Wait for input a tenth of a second at a time: the signal may
            // go to another thread (the TUI reads here on a blocking
            // thread), so a read alone could miss the Ctrl-C.
            let mut fd = libc::pollfd {
                fd: 0,
                events: libc::POLLIN,
                revents: 0,
            };
            // SAFETY: polling one valid pollfd.
            let ready = unsafe { libc::poll(&mut fd, 1, 100) };
            if ready == 0 {
                continue;
            }
            if ready < 0 {
                if std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
                    continue;
                }
                eprintln!();
                return None;
            }
            let mut b = [0u8; 1];
            // SAFETY: reading one byte from standard input into `b`.
            let n = unsafe { libc::read(0, b.as_mut_ptr().cast(), 1) };
            match n {
                1 if b[0] == b'\n' => break,
                1 => line.push(b[0]),
                0 => return None,
                _ => {
                    if std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
                        continue;
                    }
                    eprintln!();
                    return None;
                }
            }
            if line.len() > 4096 {
                return None;
            }
        }
        // A Ctrl-C that came with the line (or just before its Enter)
        // still stops: the Enter mustn't take the default.
        if take_stop() {
            eprintln!();
            return None;
        }
        Some(
            String::from_utf8_lossy(&line)
                .trim_end_matches('\r')
                .to_string(),
        )
    }
}

/// Where things are, and what may be swapped in a test.
#[derive(Debug, Clone)]
pub struct Setup {
    pub base: String,
    pub home: PathBuf,
    pub lock: PathBuf,
    pub system: release::System,
    pub root: bool,
    pub read_only: bool,
    /// The environment `claude` is looked for with (`PATH`, `HOME`,
    /// `$TELCHAR_CLAUDE_PATH`).
    pub env: std::collections::BTreeMap<String, String>,
    /// Homebrew's `brew`, on macOS when it's on `PATH`: the second way to
    /// install (D114, Q3).
    pub brew: Option<PathBuf>,
    hooks: Hooks,
}

/// An executable `name` in the directories of `env`'s `PATH`.
fn on_path(env: &std::collections::BTreeMap<String, String>, name: &str) -> Option<PathBuf> {
    let path = env.get("PATH")?;
    std::env::split_paths(path)
        .map(|d| d.join(name))
        .find(|p| telchar_core::format::is_executable(p))
}

/// What a child the setup runs (a check, the installer, `brew`, Claude
/// Code's login) gets of the environment (#376).
#[derive(Debug, Clone, Copy)]
enum Vars<'a> {
    /// This process's own, inherited as it is: for a check run with no
    /// setup ([`version_problem`], [`logged_in`], [`auth_login_on_terminal`]).
    Process,
    /// A setup's `HOME` and `PATH` (each left out where the setup has
    /// none), the rest inherited. [`Setup::here`]'s are this process's
    /// own, so a real setup's children get exactly what they would
    /// inherit; a test's setup gives them the test's home and `PATH`.
    Of(&'a std::collections::BTreeMap<String, String>),
}

impl Vars<'_> {
    fn apply(self, cmd: &mut std::process::Command) -> &mut std::process::Command {
        if let Vars::Of(env) = self {
            for k in ["HOME", "PATH"] {
                match env.get(k) {
                    Some(v) => cmd.env(k, v),
                    None => cmd.env_remove(k),
                };
            }
        }
        cmd
    }
}

impl Setup {
    /// This machine's.
    pub fn here() -> Setup {
        let h = hooks();
        Setup {
            base: h
                .base
                .clone()
                .unwrap_or_else(|| release::DOWNLOADS.to_string()),
            home: std::env::var_os("HOME")
                .filter(|h| !h.is_empty())
                .map(PathBuf::from)
                .unwrap_or_default(),
            lock: telchar_core::paths::state_dir().join("claude-install.lock"),
            system: release::this_system(),
            // SAFETY: geteuid has no preconditions.
            root: h.root || unsafe { libc::geteuid() } == 0,
            read_only: telchar_core::permission::read_only(),
            env: telchar_ai::claude_agent::process_env(),
            brew: None,
            hooks: h,
        }
        .with_brew()
    }

    /// `brew` looked for on this setup's `PATH`, on macOS only.
    fn with_brew(mut self) -> Setup {
        self.brew = find_brew(&self.env, self.system.os);
        self
    }

    /// The `claude` this setup finds.
    /// Whether Ctrl-C was pressed and not yet acted on.
    fn stopped(&self) -> bool {
        match &self.hooks.stop_file {
            Some(f) => f.exists(),
            None => stopped(),
        }
    }

    /// Forget a Ctrl-C that has been acted on.
    fn clear_stop(&self) {
        match &self.hooks.stop_file {
            Some(f) => {
                let _ = std::fs::remove_file(f);
            }
            None => clear_stop(),
        }
    }

    /// What its children get of the environment.
    fn vars(&self) -> Vars<'_> {
        Vars::Of(&self.env)
    }

    /// Give `cmd` what this setup's children get of the environment: its
    /// HOME and PATH (#376), for a child run outside this module, such as
    /// the wizard's `claude setup-token`.
    pub fn child_env(&self, cmd: &mut std::process::Command) {
        self.vars().apply(cmd);
    }

    pub fn find(&self) -> Option<Found> {
        telchar_ai::claude_agent::locate(&self.env)
    }
}

/// The subscription path at the terminal: install Claude Code when it's
/// missing (after the confirmation), then sign it in.
pub async fn subscription(term: &mut dyn Term, setup: &Setup, picked: Picked) -> Outcome {
    let o = subscription_steps(term, setup, picked).await;
    // Every Ctrl-C has been acted on by now: none is left to skip what the
    // caller asks next.
    setup.clear_stop();
    o
}

async fn subscription_steps(term: &mut dyn Term, setup: &Setup, picked: Picked) -> Outcome {
    let found = match setup.find() {
        Some(f) => f,
        None => match install_with_retry(term, setup, &picked).await {
            Some(Ok(f)) => f,
            Some(Err(o)) => return o,
            None => return Outcome::Stopped,
        },
    };
    login(term, &found, &|| setup.stopped(), setup.vars())
}

/// For a headless agent (the wizard): Claude Code installed when it's
/// missing (the same confirmation, and the Homebrew row), without its
/// login: the agent signs in with a token made next by `token` (the
/// wizard's `claude setup-token`, given the copy's path). Its copy is
/// checked first as [`login`] checks it: one below Telchar's minimum is
/// refused, naming how that copy updates, and no token is made.
pub async fn install_for_agent(
    term: &mut dyn Term,
    setup: &Setup,
    picked: Picked,
    token: &mut dyn FnMut(&Path) -> Result<Option<String>, String>,
) -> ForAgent {
    let r = match install_for_agent_steps(term, setup, picked).await {
        Ok(found) => {
            // A Ctrl-C since the install (or the check of a copy already
            // here) ended stops before the token step: Claude Code stays
            // installed, and that is what is said (#368). One during
            // `claude setup-token` is its own (Telchar ignores it then).
            if setup.stopped() {
                ForAgent::TokenStopped(found)
            } else {
                term.say("\nNow a Claude Code token for the agent (`claude setup-token`):\n");
                let made = token(&found.path);
                ForAgent::Ready(found, made)
            }
        }
        Err(e) => e,
    };
    if let ForAgent::TokenStopped(found) = &r {
        term.say(&token_stopped_message(&found.path));
    }
    // Every Ctrl-C has been acted on by now, and the wizard's "Press
    // Enter to go back" must wait: none is left pending.
    setup.clear_stop();
    r
}

/// What is said when a Ctrl-C stopped the wizard before `claude
/// setup-token` started: Claude Code is installed at `claude`, and how to
/// make the token later.
pub fn token_stopped_message(claude: &Path) -> String {
    format!(
        "Claude Code is installed at {p}. The token step was stopped before `claude setup-token` started, so no token was made. To make it, pick \"{}\" in the wizard, or run `{p} setup-token` and paste the token it prints.",
        TOKEN_SOURCE_LABEL,
        p = claude.display(),
    )
}

/// The wizard's row that runs `claude setup-token`.
pub const TOKEN_SOURCE_LABEL: &str = "run claude setup-token now";

async fn install_for_agent_steps(
    term: &mut dyn Term,
    setup: &Setup,
    picked: Picked,
) -> Result<Found, ForAgent> {
    let found = match setup.find() {
        Some(f) => f,
        None => match install_with_retry(term, setup, &picked).await {
            Some(Ok(f)) => f,
            Some(Err(Outcome::UseApi)) => return Err(ForAgent::UseApi),
            _ => return Err(ForAgent::Stopped),
        },
    };
    // A Ctrl-C that ended the version check stopped before the token
    // step: the copy is installed (its version is checked again at the
    // wizard's review), which "run the same command again" wouldn't say
    // in the wizard.
    match version_check(
        &found,
        INSTALLED_CHECK_LIMIT,
        &|| setup.stopped(),
        setup.vars(),
    ) {
        Some(Unusable::Stopped(_)) => Err(ForAgent::TokenStopped(found)),
        Some(Unusable::Other(why)) => {
            term.say(&why);
            Err(ForAgent::TooOld(why))
        }
        None => Ok(found),
    }
}

/// How [`install_for_agent`] ended.
#[derive(Debug, PartialEq)]
pub enum ForAgent {
    /// Installed (or found, and new enough), with the token step's
    /// outcome.
    Ready(Found, Result<Option<String>, String>),
    /// Installed (or found), but a Ctrl-C stopped before `claude
    /// setup-token` started: no token was made.
    TokenStopped(Found),
    UseApi,
    /// Nothing installed.
    Stopped,
    /// Below Telchar's minimum version: what to run.
    TooOld(String),
}

/// Why the copy at `found` can't be used: its version below Telchar's
/// minimum (or unknown), with `brew upgrade claude-code` for a Homebrew
/// cask and `claude update` otherwise.
pub fn version_problem(found: &Found) -> Option<String> {
    version_problem_in(found, INSTALLED_CHECK_LIMIT, &stopped, Vars::Process)
}

/// How long an installed copy's `claude --version` may take: its first
/// run after an install can be slow, and giving up on a working copy
/// would wrongly say Claude wasn't set up.
const INSTALLED_CHECK_LIMIT: std::time::Duration = std::time::Duration::from_secs(120);

/// [`version_problem`] with `--version` given `limit` and run with
/// `vars`. A check that didn't finish (it ran out of time, or a Ctrl-C
/// ended it) says Claude Code is installed and to try again, not that it
/// reported no version.
fn version_problem_in(
    found: &Found,
    limit: std::time::Duration,
    stop: &dyn Fn() -> bool,
    vars: Vars,
) -> Option<String> {
    version_check(found, limit, stop, vars).map(|u| match u {
        Unusable::Stopped(why) | Unusable::Other(why) => why,
    })
}

/// Why a copy can't be used yet, and what to say.
enum Unusable {
    /// A Ctrl-C ended its version check.
    Stopped(String),
    /// Its version is too old or unknown, or the check ran out of time.
    Other(String),
}

/// [`version_problem_in`], telling a check a Ctrl-C ended from the rest.
fn version_check(
    found: &Found,
    limit: std::time::Duration,
    stop: &dyn Fn() -> bool,
    vars: Vars,
) -> Option<Unusable> {
    let installed = |how: &str| {
        format!(
            "Claude Code is installed at {}, but its version check ({} --version) {how}. Run the same command again to finish setting it up.",
            found.path.display(),
            found.path.display(),
        )
    };
    let version = match reported_version_within(&found.path, limit, vars) {
        Ok(v) => Some(v),
        Err(e) => {
            if timed_out(&e) {
                return Some(Unusable::Other(installed(&format!(
                    "didn't finish within {} seconds",
                    limit.as_secs()
                ))));
            }
            if stop() {
                return Some(Unusable::Stopped(installed("was stopped")));
            }
            None
        }
    };
    telchar_ai::claude_agent::probe::version_error_at(version.as_deref(), &found.path)
        .map(Unusable::Other)
}

/// Whether `e` is [`output_within`]'s time limit.
fn timed_out(e: &anyhow::Error) -> bool {
    e.downcast_ref::<std::io::Error>()
        .is_some_and(|e| e.kind() == std::io::ErrorKind::TimedOut)
}

/// Install, offering after a failure to try again, the API, or the manual
/// steps.
async fn install_with_retry(
    term: &mut dyn Term,
    setup: &Setup,
    picked: &Picked,
) -> Option<Result<Found, Outcome>> {
    if setup.read_only {
        term.say(&read_only_steps());
        return None;
    }
    loop {
        let r = match how_to_install(term, setup)? {
            How::Native => install(term, setup, picked).await,
            How::Homebrew => brew_install(term, setup, picked).await,
        };
        if r.is_err() {
            // A Ctrl-C during the attempt ended it (or came as it failed):
            // the failure below is its answer, and the questions after it
            // wait for one of their own.
            setup.clear_stop();
        }
        match r {
            Ok(f) => return Some(Ok(f)),
            Err(Failure::Declined) => {
                term.say("Nothing was installed.");
                return None;
            }
            Err(Failure::Refused(why)) => {
                term.say(&why);
                let a = term.ask("Use an Anthropic API key instead? [y/N] ")?;
                return is_yes(&a).then_some(Err(Outcome::UseApi));
            }
            Err(Failure::Failed(why)) => {
                term.say(&format!("\nClaude Code wasn't installed: {why}"));
                let rows = [
                    ("Try again", ""),
                    ("Use the API instead", "an Anthropic API key"),
                    ("Show the manual steps", ""),
                ];
                match pick(term, &rows, "Which (number, Enter to stop): ", None)? {
                    0 => continue,
                    1 => return Some(Err(Outcome::UseApi)),
                    _ => {
                        term.say(&manual_steps(setup.brew.is_some()));
                        return None;
                    }
                }
            }
        }
    }
}

/// The ways to install.
#[derive(Debug, Clone, Copy, PartialEq)]
enum How {
    Native,
    Homebrew,
}

/// The "How to install" rows, on macOS with `brew`: the native installer
/// first, as Anthropic's docs recommend it.
pub const HOW_ROWS: [(&str, &str); 2] = [
    (
        "Claude Code's installer",
        "recommended by Anthropic; updates itself",
    ),
    (
        "Homebrew",
        "brew install --cask claude-code; doesn't update itself",
    ),
];

/// Which way to install: asked only on macOS with `brew` (none else);
/// `None` to stop.
fn how_to_install(term: &mut dyn Term, setup: &Setup) -> Option<How> {
    if setup.brew.is_none() || setup.read_only {
        return Some(How::Native);
    }
    term.say("\nInstall Claude Code\n");
    Some(
        match pick(term, &HOW_ROWS, "Which (number, Enter for 1): ", Some(0))? {
            0 => How::Native,
            _ => How::Homebrew,
        },
    )
}

/// What the Homebrew row runs.
pub const BREW_ARGS: [&str; 3] = ["install", "--cask", "claude-code"];

/// The Homebrew row's confirmation.
pub fn brew_confirmation() -> String {
    "\
Install Claude Code with Homebrew

Telchar will run, as you:
  brew install --cask claude-code

Homebrew checks the download. Homebrew's copy doesn't update itself:
update it with `brew upgrade claude-code`. Its cask follows Claude
Code's stable channel, about a week behind the latest release.
"
    .to_string()
}

/// The Homebrew row: the refusals [`install`] has, the confirmation
/// (default no), then `brew install --cask claude-code` as you.
pub async fn brew_install(
    term: &mut dyn Term,
    setup: &Setup,
    _picked: &Picked,
) -> Result<Found, Failure> {
    refusals(setup)?;
    let Some(brew) = setup.brew.clone() else {
        return Err(Failure::Refused("Homebrew isn't installed here.".into()));
    };
    let _lock = lock(&setup.lock, term).await?;
    if let Some(f) = setup.find() {
        return Ok(f);
    }
    term.say("");
    term.say(&brew_confirmation());
    match term.ask("Install it? [y/N] ") {
        Some(a) if is_yes(&a) => {}
        _ => return Err(Failure::Declined),
    }
    term.say("Running `brew install --cask claude-code`…\n");
    let mut cmd = std::process::Command::new(&brew);
    setup.vars().apply(&mut cmd).args(BREW_ARGS);
    let status = crate::claude_token::run_interruptible(&mut cmd)
        .map_err(|e| Failure::Failed(format!("running brew: {e}")))?;
    if !status.success() {
        return Err(Failure::Failed(format!(
            "brew install --cask claude-code exited with {status}; its output is above"
        )));
    }
    let Some(found) = setup.find() else {
        return Err(Failure::Failed(
            "brew install finished, but Telchar can't find claude on your PATH".into(),
        ));
    };
    term.say(&format!("\nClaude Code at {}", found.path.display()));
    Ok(found)
}

/// What stops an install before anything is fetched or run.
fn refusals(setup: &Setup) -> Result<(), Failure> {
    if setup.read_only {
        return Err(Failure::Refused(read_only_steps()));
    }
    if setup.root {
        return Err(Failure::Refused(ROOT.into()));
    }
    if !setup.home.is_absolute() {
        return Err(Failure::Refused(NO_HOME.into()));
    }
    Ok(())
}

/// Why an install didn't happen.
#[derive(Debug, PartialEq)]
pub enum Failure {
    /// The person said no (or stopped at the question).
    Declined,
    /// It can't happen here (root, an unsupported system): no retry.
    Refused(String),
    /// A step failed: which and why.
    Failed(String),
}

/// Removes the download folder however the install ends.
struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// An exclusive lock on `path`, waiting while another Telchar holds it.
struct Lock(#[allow(dead_code)] std::fs::File);

async fn lock(path: &Path, term: &mut dyn Term) -> Result<Lock, Failure> {
    if let Some(dir) = path.parent() {
        let _ = telchar_core::paths::private_dir(dir);
    }
    let f = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path)
        .map_err(|e| Failure::Failed(format!("couldn't create {}: {e}", path.display())))?;
    let mut said = false;
    loop {
        #[cfg(unix)]
        {
            use std::os::unix::io::AsRawFd;
            // SAFETY: flock on a file descriptor this function owns.
            if unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
                return Ok(Lock(f));
            }
        }
        #[cfg(not(unix))]
        return Ok(Lock(f));
        #[allow(unreachable_code)]
        {
            if !said {
                term.say("Another Telchar is installing Claude Code; waiting for it…");
                said = true;
            }
            if stopped() {
                return Err(Failure::Declined);
            }
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        }
    }
}

/// Free bytes on the file system holding `path`.
fn free_space(path: &Path) -> Option<u64> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        let c = std::ffi::CString::new(path.as_os_str().as_bytes()).ok()?;
        // SAFETY: statvfs on a NUL-terminated path into a zeroed struct.
        unsafe {
            let mut s: libc::statvfs = std::mem::zeroed();
            (libc::statvfs(c.as_ptr(), &mut s) == 0).then(|| s.f_bavail as u64 * s.f_frsize as u64)
        }
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        None
    }
}

fn megabytes(n: u64) -> String {
    format!("{} MB", n.div_ceil(1024 * 1024))
}

/// Whether a shell Claude Code can use is installed (it needs bash or
/// zsh).
fn has_shell() -> bool {
    ["bash", "zsh"]
        .iter()
        .any(|s| telchar_core::format::which(s).is_some())
}

/// The confirmation's text.
pub fn confirmation(build: &release::Build, url: &str) -> String {
    format!(
        "\
Install Claude Code

Telchar will download Claude Code {v} for {p} from
  {url}
check it against Anthropic's signed release manifest
  (key {fp})
and run its own installer, `claude install {v}`, as you, not as root.
This is what https://claude.ai/install.sh does.

  Installs to   ~/.local/bin/claude -> ~/.local/share/claude/versions/{v}
  Updates       Claude Code updates itself (claude update)
  Remove it     rm -f ~/.local/bin/claude && rm -rf ~/.local/share/claude
  Needs         {size} of disk and 512 MB of free memory
",
        v = build.version,
        p = build.platform,
        fp = fingerprint_shown(),
        size = megabytes(build.size),
    )
}

/// Where downloads go: a new owner-only folder in `~/.claude/downloads`,
/// where Anthropic's `install.sh` downloads too (`DOWNLOAD_DIR=
/// "$HOME/.claude/downloads"`, read 2026-12-09), not the temporary folder,
/// which may be mounted noexec. The folder above it must be yours and
/// writable by you alone, so nobody else can swap the new folder.
fn download_dir(home: &Path) -> Result<PathBuf> {
    let parent = home.join(".claude").join("downloads");
    let mut b = std::fs::DirBuilder::new();
    b.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        b.mode(0o700);
    }
    b.create(&parent)
        .with_context(|| format!("creating {}", parent.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let m = std::fs::symlink_metadata(&parent)?;
        // SAFETY: geteuid has no preconditions.
        let me = unsafe { libc::geteuid() };
        if !m.is_dir() || m.uid() != me || m.mode() & 0o022 != 0 {
            anyhow::bail!(
                "{} must be a folder of yours that only you can write to",
                parent.display()
            );
        }
    }
    Ok(telchar_core::paths::new_private_dir_in(
        &parent, "telchar-",
    )?)
}

/// Explain a refusal to run the download (a folder mounted noexec).
fn noexec(e: anyhow::Error, dir: &Path) -> anyhow::Error {
    let denied = e
        .chain()
        .filter_map(|c| c.downcast_ref::<std::io::Error>())
        .any(|io| io.kind() == std::io::ErrorKind::PermissionDenied);
    if denied {
        anyhow!(
            "{e:#}: the system won't run programs from {} (is it on a file system mounted noexec?)",
            dir.display()
        )
    } else {
        e
    }
}

/// One install: work out the release, verify its manifest, ask, then
/// download, check and run `claude install <version>`.
pub async fn install(
    term: &mut dyn Term,
    setup: &Setup,
    _picked: &Picked,
) -> Result<Found, Failure> {
    refusals(setup)?;
    let platform = release::platform(setup.system).map_err(Failure::Refused)?;
    if platform.ends_with("-musl") && !has_shell() {
        return Err(Failure::Refused(
            "Claude Code needs bash: `apk add bash`, then try again.".into(),
        ));
    }
    let _lock = lock(&setup.lock, term).await?;
    // Another Telchar may have installed it meanwhile.
    if let Some(f) = setup.find() {
        return Ok(f);
    }
    let failed = |step: &str, e: anyhow::Error| Failure::Failed(format!("{step}: {e:#}"));
    let stop = || setup.stopped();
    // A check that a Ctrl-C ended (it reaches the check too) is the
    // Ctrl-C's doing: it stops, not a signature or version failure.
    let failed_unless_stopped = |step: &str, e: anyhow::Error| {
        if setup.stopped() {
            Failure::Declined
        } else {
            failed(step, e)
        }
    };
    term.say("Looking up the newest Claude Code release…");
    let client = release::client(&setup.base).map_err(|e| failed("downloading", e))?;
    let version = release::latest(&client, &setup.base, &stop)
        .await
        .map_err(|e| failed("finding the newest release", e))?;
    if let Some(why) = telchar_ai::claude_agent::probe::version_error(Some(&version)) {
        return Err(Failure::Failed(format!(
            "the newest release on downloads.claude.ai is {version}, which Telchar can't use: {why} Nothing was downloaded."
        )));
    }
    let (manifest, signature) = release::manifest(&client, &setup.base, &version, &stop)
        .await
        .map_err(|e| failed("downloading the release manifest", e))?;
    let key = trusted_key(&setup.hooks).map_err(|e| failed("reading Anthropic's key", e))?;
    if let Err(why) = key.verify(&manifest, &signature) {
        return Err(Failure::Failed(format!(
            "the release manifest isn't signed by the key Telchar knows ({why}). Nothing was downloaded.\n{}",
            manual_steps_here()
        )));
    }
    let build = release::build(&manifest, &version, &platform)
        .map_err(|e| failed("reading the signed manifest", e))?;
    let url = release::binary_url(&setup.base, &build.version, &build.platform);
    term.say("");
    term.say(&confirmation(&build, &url));
    match term.ask("Install it? [y/N] ") {
        Some(a) if is_yes(&a) => {}
        _ => return Err(Failure::Declined),
    }
    let dir = download_dir(&setup.home)
        .map_err(|e| failed("making a private folder for the download", e))?;
    let _scratch = Scratch(dir.clone());
    if let Some(free) = free_space(&dir) {
        if free < build.size.saturating_mul(2) {
            return Err(Failure::Failed(format!(
                "not enough disk space: {} free in {}, about {} needed",
                megabytes(free),
                dir.display(),
                megabytes(build.size.saturating_mul(2))
            )));
        }
    }
    let binary = dir.join("claude");
    term.say(&format!(
        "Downloading Claude Code {} ({})…",
        build.version,
        megabytes(build.size)
    ));
    release::download(&client, &url, &binary, build.size, &build.checksum, &stop)
        .await
        .map_err(|e| failed("downloading Claude Code", e))?;
    // A Ctrl-C as the download ended stops here: nothing is installed
    // (the download folder and the lock go with this return).
    if setup.stopped() {
        return Err(Failure::Declined);
    }
    term.say("Checked its SHA256 against the signed manifest.");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o700))
            .map_err(|e| failed("making it runnable", e.into()))?;
    }
    if cfg!(target_os = "macos") {
        codesign(&binary, setup.hooks.codesign.as_deref(), setup.vars())
            .map_err(|e| failed_unless_stopped("checking its code signature", e))?;
        term.say("Checked its code signature (Anthropic PBC).");
    }
    let reported = reported_version_within(&binary, CHECK_LIMIT, setup.vars())
        .map_err(|e| failed_unless_stopped("running it", noexec(e, &dir)))?;
    if setup.stopped() {
        return Err(Failure::Declined);
    }
    if reported != build.version {
        return Err(Failure::Failed(format!(
            "checking its version: it reports {reported:?}, not {}",
            build.version
        )));
    }
    term.say(&format!(
        "It reports version {reported}. Running `claude install {reported}`…\n"
    ));
    // A Ctrl-C since the download ended stops before anything is
    // installed (`claude install` itself ignores it in Telchar).
    if setup.stopped() {
        return Err(Failure::Declined);
    }
    let mut cmd = std::process::Command::new(&binary);
    setup.vars().apply(&mut cmd);
    // Exactly the version the confirmation showed, not whatever `latest`
    // names by now.
    cmd.args(["install", build.version.as_str()])
        .current_dir(&dir)
        .env("HOME", &setup.home);
    let status =
        crate::upgrade::retry_while_busy(|| crate::claude_token::run_interruptible(&mut cmd))
            .map_err(|e| failed("running claude install", noexec(e.into(), &dir)))?;
    if !status.success() {
        #[cfg(unix)]
        {
            use std::os::unix::process::ExitStatusExt;
            if status.signal().is_some() {
                return Err(Failure::Failed("claude install was stopped".into()));
            }
            if status.code() == Some(137) {
                return Err(Failure::Failed("claude install was killed (exit 137): the system may have run out of memory; Claude Code needs about 512 MB free to install".into()));
            }
        }
        return Err(Failure::Failed(format!(
            "claude install exited with {status}; its output is above"
        )));
    }
    drop(_scratch);
    let Some(found) = setup.find() else {
        return Err(Failure::Failed(format!(
            "claude install finished, but no claude is at {}",
            telchar_ai::claude_agent::native_launcher(&setup.home).display()
        )));
    };
    term.say(&format!(
        "\nClaude Code {} at {}",
        build.version,
        found.path.display()
    ));
    if found.fallback {
        term.say(telchar_ai::claude_agent::PATH_NOTE);
    }
    Ok(found)
}

/// How long a check run on the way (`claude --version`, `claude auth
/// status`, `codesign --verify`) may take before Telchar gives up on it:
/// each answers in well under a second, so one still running has hung.
const CHECK_LIMIT: std::time::Duration = std::time::Duration::from_secs(30);

/// `cmd`'s output, with standard input closed, if it ends within `limit`;
/// otherwise it's killed and this fails. A Ctrl-C reaches it as well (it
/// runs in Telchar's process group), ending it sooner.
fn output_within(
    cmd: &mut std::process::Command,
    limit: std::time::Duration,
) -> std::io::Result<std::process::Output> {
    use std::io::Read;
    use std::process::Stdio;
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = crate::upgrade::retry_while_busy(|| cmd.spawn())?;
    // Read both pipes on their own threads so a chatty child can't fill
    // one and stall. The caller isn't held up past `limit` (and about a
    // second after the child exits) by a grandchild that keeps a pipe
    // open: that grandchild, and the thread reading its pipe, live on
    // until it closes the pipe.
    let drain = |p: Option<Box<dyn Read + Send>>| {
        let (tx, rx) = std::sync::mpsc::channel();
        if let Some(mut p) = p {
            std::thread::spawn(move || {
                let mut buf = Vec::new();
                let _ = p.read_to_end(&mut buf);
                let _ = tx.send(buf);
            });
        }
        rx
    };
    let out = drain(child.stdout.take().map(|p| Box::new(p) as _));
    let err = drain(child.stderr.take().map(|p| Box::new(p) as _));
    let started = std::time::Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {}
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(e);
            }
        }
        if started.elapsed() >= limit {
            let _ = child.kill();
            let _ = child.wait();
            return Err(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                format!(
                    "{} didn't finish within {} seconds",
                    Path::new(cmd.get_program()).display(),
                    limit.as_secs()
                ),
            ));
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    };
    #[cfg(unix)]
    await_interrupt(&status, INTERRUPT_LIMIT);
    // What the pipes held, waiting at most a second in all for them to
    // close.
    let closed_by = std::time::Instant::now() + std::time::Duration::from_secs(1);
    let collect = |rx: std::sync::mpsc::Receiver<Vec<u8>>| {
        rx.recv_timeout(closed_by.saturating_duration_since(std::time::Instant::now()))
            .unwrap_or_default()
    };
    Ok(std::process::Output {
        status,
        stdout: collect(out),
        stderr: collect(err),
    })
}

/// How long [`await_interrupt`] waits for this process to see a Ctrl-C
/// that ended a child.
const INTERRUPT_LIMIT: std::time::Duration = std::time::Duration::from_secs(2);

/// A Ctrl-C reaches a check (it runs in Telchar's process group) and
/// Telchar together, but Telchar's handler can run a moment after the
/// check is seen gone: the kernel hands the signal to one of Telchar's
/// threads, which may not be scheduled yet. Read before then, a check the
/// Ctrl-C ended looks like a failed one ("did not report its version"),
/// and [`STOP`], set late, ends the "Press Enter to go back" that follows
/// at once (#423). So, while Ctrl-C is caught, a check ended by SIGINT
/// (or exiting 130, as one that caught the Ctrl-C itself does) waits, at
/// most `limit` (for a SIGINT sent to the check alone), until the handler
/// has run.
#[cfg(unix)]
fn await_interrupt(status: &std::process::ExitStatus, limit: std::time::Duration) {
    use std::os::unix::process::ExitStatusExt;
    let interrupted = status.signal() == Some(libc::SIGINT) || status.code() == Some(130);
    if !interrupted || CATCHING.load(Ordering::SeqCst) == 0 {
        return;
    }
    let until = std::time::Instant::now() + limit;
    while !stopped() && std::time::Instant::now() < until {
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

/// `codesign --verify --strict`, requiring Anthropic's Apple team.
fn codesign(binary: &Path, program: Option<&Path>, vars: Vars) -> Result<()> {
    let program = program.unwrap_or(Path::new("/usr/bin/codesign"));
    let out = output_within(
        vars.apply(&mut std::process::Command::new(program))
            .arg("--verify")
            .arg("--strict")
            .arg(format!(
                "-R=anchor apple generic and certificate leaf[subject.OU] = \"{APPLE_TEAM}\""
            ))
            .arg(binary),
        CHECK_LIMIT,
    )?;
    if !out.status.success() {
        let why = String::from_utf8_lossy(&out.stderr);
        return Err(anyhow!(
            "it isn't signed by Anthropic PBC ({})",
            crate::render::safe(why.trim())
        ));
    }
    Ok(())
}

/// The version `<binary> --version` reports (`2.1.341 (Claude Code)`)
/// within `limit`, run with `vars`.
fn reported_version_within(
    binary: &Path,
    limit: std::time::Duration,
    vars: Vars,
) -> Result<String> {
    let out = output_within(
        vars.apply(&mut std::process::Command::new(binary))
            .arg("--version"),
        limit,
    )?;
    if !out.status.success() {
        return Err(anyhow!("{} --version failed", binary.display()));
    }
    Ok(String::from_utf8_lossy(&out.stdout)
        .split_whitespace()
        .next()
        .unwrap_or_default()
        .chars()
        .take(64)
        .collect())
}

/// Whether Claude Code says it's logged in (`claude auth status` exits 0
/// within [`CHECK_LIMIT`]).
pub fn logged_in(claude: &Path) -> bool {
    logged_in_with(claude, Vars::Process)
}

/// [`logged_in`], run with `vars`.
fn logged_in_with(claude: &Path, vars: Vars) -> bool {
    output_within(
        vars.apply(&mut std::process::Command::new(claude))
            .args(["auth", "status"]),
        CHECK_LIMIT,
    )
    .is_ok_and(|o| o.status.success())
}

/// Run `claude auth login` on this terminal (Claude Code's own browser
/// flow, with the pasted code over SSH), then check `claude auth status`.
pub fn auth_login_on_terminal(claude: &Path) -> Result<bool> {
    auth_login_on_terminal_with(claude, Vars::Process)
}

/// [`auth_login_on_terminal`], both runs with `vars`.
fn auth_login_on_terminal_with(claude: &Path, vars: Vars) -> Result<bool> {
    eprintln!("\nSigning in with Claude Code's own login (`claude auth login`)…\n");
    let mut cmd = std::process::Command::new(claude);
    vars.apply(&mut cmd).args(["auth", "login"]);
    crate::claude_token::run_interruptible(&mut cmd)?;
    Ok(logged_in_with(claude, vars))
}

/// The login rows after the install: Claude Code's own first.
pub const LOGIN_ROWS: [(&str, &str); 2] = [
    (
        "Use Claude Code's own login",
        "claude auth login; keeps Remote Control and claude.ai connectors",
    ),
    (
        "Create a Claude Code token",
        "works over SSH with no keychain; saved by Telchar",
    ),
];

/// Sign in a working `claude`: its version checked first (`stop`: whether
/// a Ctrl-C ended that check), each of its runs with `vars`.
fn login(term: &mut dyn Term, found: &Found, stop: &dyn Fn() -> bool, vars: Vars) -> Outcome {
    if let Some(why) = version_problem_in(found, INSTALLED_CHECK_LIMIT, stop, vars) {
        term.say(&why);
        return Outcome::Stopped;
    }
    if logged_in_with(&found.path, vars) {
        term.say("Claude Code is signed in.");
        return Outcome::SignedIn(found.clone());
    }
    term.say("\nSign in to your Claude subscription\n");
    match pick(term, &LOGIN_ROWS, "Which (number, Enter for 1): ", Some(0)) {
        None => Outcome::NotSignedIn(found.clone()),
        Some(0) => match auth_login_on_terminal_with(&found.path, vars) {
            Ok(true) => Outcome::SignedIn(found.clone()),
            Ok(false) => {
                term.say(&telchar_ai::claude_agent::login_hint(
                    "Claude Code isn't signed in.",
                    false,
                    telchar_ai::claude_agent::keychain_locked,
                ));
                Outcome::NotSignedIn(found.clone())
            }
            Err(e) => {
                term.say(&format!("couldn't run claude auth login: {e}"));
                Outcome::NotSignedIn(found.clone())
            }
        },
        Some(_) => {
            match crate::claude_token::create_on_terminal_at(&found.path, |c| {
                vars.apply(c);
            }) {
                Ok(Some(t)) => Outcome::Token(crate::cli::Secret(t)),
                Ok(None) => {
                    term.say("Telchar couldn't find the token in Claude Code's output; paste it instead.");
                    Outcome::PasteToken
                }
                Err(e) => {
                    term.say(&format!("{e:#}"));
                    Outcome::NotSignedIn(found.clone())
                }
            }
        }
    }
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
